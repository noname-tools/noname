//! A server behind a streamable HTTP address. Each message is one POST through the system curl,
//! set up as the native engine does it, so neither headers nor bodies are on a command line.

use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use super::client::{Fail, Inbox, Until};
use crate::engine::native::http as curl;

/// The largest answer that is read.
const MAXBODY: usize = 8 << 20;
/// How long a message that nobody waits for may take to go out.
const ASIDE: Duration = Duration::from_secs(10);
/// How long the old SSE transport is given to name its endpoint.
const OLD_SSE: Duration = Duration::from_secs(3);
/// Headers noname sets itself, which the config cannot replace.
const OWN: [&str; 7] = [
    "accept",
    "content-type",
    "mcp-method",
    "mcp-name",
    "mcp-protocol-version",
    "mcp-session-id",
    "expect",
];

/// Which kind of revision the requests are for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Era {
    /// Without a handshake, each request says what it is.
    Modern,
    /// After `initialize`.
    Handshake,
}

struct Inner {
    url: String,
    headers: Vec<(String, String)>,
    inbox: Arc<Inbox>,
    /// The revision to name in `MCP-Protocol-Version`, none before the handshake.
    version: Mutex<Option<String>>,
    modern: AtomicBool,
    session: Mutex<Option<String>>,
    /// The curl of the stream that waits for list changes.
    listener: Mutex<Option<Child>>,
    closed: AtomicBool,
}

/// The connection to one server.
pub(super) struct Http(Arc<Inner>);

/// A curl at work, with the lines of its output.
struct Running {
    child: Option<Child>,
    lines: Receiver<String>,
}

/// The start of a response.
#[derive(Default)]
struct Head {
    status: u16,
    events: bool,
    session: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `s` as the value of an `Mcp-Name` or `Mcp-Param-*` header: as it is when a header can carry
/// it, else in the specified Base64 form.
pub(super) fn header_value(s: &str) -> String {
    let plain = s.chars().all(|c| (' '..='~').contains(&c) || c == '\t')
        && s.trim_matches([' ', '\t']) == s
        && !(s.starts_with("=?base64?") && s.ends_with("?="));
    if plain {
        s.to_string()
    } else {
        format!("=?base64?{}?=", crate::img::b64(s.as_bytes()))
    }
}

impl Running {
    fn start(url: &str, headers: &[(String, String)], body: Option<&str>) -> Result<Running, Fail> {
        let cfg = format!(
            "include\nsuppress-connect-headers\ngloboff\n{}",
            curl::config(url, headers, body)
        );
        let mut child = curl::spawn(cfg).map_err(Fail::Gone)?;
        let Some(out) = child.stdout.take() else {
            crate::proc::reap(&mut child);
            return Err(Fail::Gone("curl has no stdout".into()));
        };
        let (tx, lines) = sync_channel(16);
        thread::spawn(move || {
            for l in crate::sys::lines(out) {
                if tx.send(l).is_err() {
                    return;
                }
            }
        });
        Ok(Running {
            child: Some(child),
            lines,
        })
    }

    /// The next line, `None` at the end of the output.
    fn line(&mut self, until: Until) -> Result<Option<String>, Fail> {
        loop {
            match self.lines.recv_timeout(until.slice()?) {
                Ok(l) => return Ok(Some(l)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    /// Why curl ended without an answer.
    fn failed(&mut self) -> Fail {
        match self.child.take().map(|mut c| curl::finish(&mut c)) {
            Some(Err(e)) => Fail::Gone(e),
            _ => Fail::Bad("it sent no answer".into()),
        }
    }

    fn head(&mut self, until: Until) -> Result<Head, Fail> {
        loop {
            let Some(first) = self.line(until)? else {
                return Err(self.failed());
            };
            if first.is_empty() {
                continue;
            }
            let Some(status) = first
                .strip_prefix("HTTP/")
                .and_then(|r| r.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
            else {
                return Err(self.failed());
            };
            let mut head = Head {
                status,
                ..Head::default()
            };
            while let Some(l) = self.line(until)?.filter(|l| !l.is_empty()) {
                let Some((k, v)) = l.split_once(':') else {
                    continue;
                };
                let v = v.trim();
                if k.eq_ignore_ascii_case("content-type") {
                    head.events = v.to_ascii_lowercase().contains("text/event-stream");
                } else if k.eq_ignore_ascii_case("mcp-session-id")
                    && v.chars().all(|c| c.is_ascii_graphic())
                {
                    head.session = Some(v.to_string());
                }
            }
            if !(100..200).contains(&status) {
                return Ok(head);
            }
        }
    }

    /// The rest of the response as one text.
    fn body(&mut self, until: Until) -> Result<String, Fail> {
        let mut body = String::new();
        while let Some(l) = self.line(until)? {
            if l.starts_with(curl::MARK) {
                break;
            }
            if body.len() + l.len() > MAXBODY {
                return Err(Fail::Bad("its answer is too large".into()));
            }
            body.push_str(&l);
            body.push('\n');
        }
        Ok(body)
    }

    /// The next event of an event stream, `None` at its end.
    fn event(&mut self, until: Until) -> Result<Option<String>, Fail> {
        let mut data: Option<String> = None;
        loop {
            let line = self.line(until)?;
            match line.as_deref() {
                None => return Ok(data),
                Some("") if data.is_some() => return Ok(data),
                Some(l) if l.starts_with(curl::MARK) => return Ok(data),
                Some(l) => {
                    let Some(piece) = l.strip_prefix("data:") else {
                        continue;
                    };
                    let piece = piece.strip_prefix(' ').unwrap_or(piece);
                    let d = data.get_or_insert_default();
                    if d.len() + piece.len() > MAXBODY {
                        return Err(Fail::Bad("its answer is too large".into()));
                    }
                    if !d.is_empty() {
                        d.push('\n');
                    }
                    d.push_str(piece);
                }
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            crate::proc::bury(&mut c, || ());
        }
    }
}

impl Inner {
    fn headers(&self, msg: Option<&Value>) -> Vec<(String, String)> {
        let mut h: Vec<(String, String)> = self
            .headers
            .iter()
            .filter(|(k, _)| !OWN.iter().any(|o| k.eq_ignore_ascii_case(o)))
            .cloned()
            .collect();
        let mut add = |k: &str, v: &str| h.push((k.into(), v.into()));
        add("Accept", "application/json, text/event-stream");
        add("Expect", "");
        if let Some(v) = lock(&self.version).as_deref() {
            add("MCP-Protocol-Version", v);
        }
        if let Some(s) = lock(&self.session).as_deref() {
            add("Mcp-Session-Id", s);
        }
        if self.modern.load(Ordering::Relaxed)
            && let Some(method) = msg.and_then(|m| m["method"].as_str())
        {
            add("Mcp-Method", method);
            if let Some(name) = msg.and_then(|m| m["params"]["name"].as_str()) {
                add("Mcp-Name", &header_value(name));
            }
        }
        h
    }

    /// POSTs `msg` and returns curl and the start of the response.
    fn post(
        &self,
        msg: &Value,
        extra: &[(String, String)],
        until: Until,
    ) -> Result<(Running, Head), Fail> {
        let mut headers = self.headers(Some(msg));
        headers.extend_from_slice(extra);
        let mut run = Running::start(&self.url, &headers, Some(&msg.to_string()))?;
        let head = run.head(until)?;
        if head.status >= 400 {
            let body = run.body(until)?;
            return Err(match serde_json::from_str::<Value>(&body) {
                Ok(v) if v["error"].is_object() => Fail::Rpc {
                    code: v["error"]["code"].as_i64().unwrap_or(0),
                    message: self.inbox.redact(&super::client::clean(
                        v["error"]["message"].as_str().unwrap_or(""),
                    )),
                    data: v["error"]["data"].clone(),
                    status: head.status,
                },
                _ => Fail::Http(head.status),
            });
        }
        Ok((run, head))
    }

    /// Takes the message `text` of a response stream; returns the answer to request `id`.
    fn heard(self: &Arc<Inner>, text: &str, id: &Value) -> Option<Value> {
        if text.trim().is_empty() {
            return None;
        }
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            self.inbox.note(&format!("not a message: {text}"));
            return None;
        };
        let all = match v {
            Value::Array(a) => a,
            v => vec![v],
        };
        let mut found = None;
        for v in all {
            if v.get("method").is_some() {
                if let Some(answer) = self.inbox.take(&v) {
                    self.post_aside(answer);
                }
            } else if v["id"] == *id {
                found = Some(v);
            }
        }
        found
    }

    fn post_aside(self: &Arc<Inner>, msg: Value) {
        let me = self.clone();
        thread::spawn(move || {
            if let Err(f) = me.post(&msg, &[], Until::after(ASIDE, &me.closed)) {
                me.inbox.note(&format!("not sent: {}", f.why()));
            }
        });
    }
}

impl Http {
    pub(super) fn new(url: &str, headers: &[(String, String)], inbox: Arc<Inbox>) -> Http {
        Http(Arc::new(Inner {
            url: url.to_string(),
            headers: headers.to_vec(),
            inbox,
            version: Mutex::new(None),
            modern: AtomicBool::new(false),
            session: Mutex::new(None),
            listener: Mutex::new(None),
            closed: AtomicBool::new(false),
        }))
    }

    /// Sets what the coming requests say about the revision they use.
    pub(super) fn speaks(&self, version: Option<&str>, era: Era) {
        *lock(&self.0.version) = version.map(String::from);
        self.0.modern.store(era == Era::Modern, Ordering::Relaxed);
        if version.is_none() {
            *lock(&self.0.session) = None;
        }
    }

    pub(super) fn has_session(&self) -> bool {
        lock(&self.0.session).is_some()
    }

    /// Sends the request `msg` with the headers `extra` and waits for its answer.
    pub(super) fn send(
        &self,
        msg: &Value,
        extra: &[(String, String)],
        until: Until,
    ) -> Result<Value, Fail> {
        let (mut run, head) = self.0.post(msg, extra, until)?;
        if head.session.is_some() && msg["method"] == "initialize" {
            *lock(&self.0.session) = head.session;
        }
        let id = &msg["id"];
        if head.events {
            while let Some(text) = run.event(until)? {
                if let Some(v) = self.0.heard(&text, id) {
                    return Ok(v);
                }
            }
        } else {
            let body = run.body(until)?;
            if let Some(v) = self.0.heard(&body, id) {
                return Ok(v);
            }
        }
        Err(run.failed())
    }

    /// Sends the notification `msg` and waits until the server took it.
    pub(super) fn notify(&self, msg: &Value, until: Until) -> Result<(), Fail> {
        let (mut run, _) = self.0.post(msg, &[], until)?;
        run.body(until).map(drop)
    }

    /// Sends `msg` without anyone waiting for it.
    pub(super) fn post_aside(&self, msg: Value) {
        self.0.post_aside(msg);
    }

    /// Whether the address is a server of the old HTTP+SSE transport, which names its endpoint
    /// as the first event of a GET.
    pub(super) fn is_old_sse(&self, until: Until) -> bool {
        let until = Until {
            deadline: until.deadline.min(std::time::Instant::now() + OLD_SSE),
            stop: until.stop,
        };
        let asked = self.sse_endpoint(until);
        if let Err(f) = &asked {
            self.0
                .inbox
                .note(&format!("no old SSE transport: {}", f.why()));
        }
        asked == Ok(true)
    }

    fn sse_endpoint(&self, until: Until) -> Result<bool, Fail> {
        let mut headers = self.0.headers(None);
        headers.retain(|(k, _)| k != "Accept");
        headers.push(("Accept".into(), "text/event-stream".into()));
        let mut run = Running::start(&self.0.url, &headers, None)?;
        if !run.head(until)?.events {
            return Ok(false);
        }
        while let Some(l) = run.line(until)? {
            if l.strip_prefix("event:")
                .is_some_and(|e| e.trim() == "endpoint")
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Holds a stream open for list changes: the response of `subscribe` for a modern server, a
    /// GET stream for one before.
    pub(super) fn listen(&self, subscribe: Option<Value>) {
        let me = self.0.clone();
        thread::spawn(move || {
            let headers = me.headers(subscribe.as_ref());
            let body = subscribe.as_ref().map(Value::to_string);
            let mut run = match Running::start(&me.url, &headers, body.as_deref()) {
                Ok(r) => r,
                Err(f) => {
                    me.inbox.note(&format!("no list changes: {}", f.why()));
                    return;
                }
            };
            {
                let mut listener = lock(&me.listener);
                if me.closed.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(mut old) = std::mem::replace(&mut *listener, run.child.take()) {
                    crate::proc::bury(&mut old, || ());
                }
            }
            let until = Until::after(Duration::from_secs(365 * 24 * 3600), &me.closed);
            let id = subscribe.map_or(Value::Null, |m| m["id"].clone());
            match run.head(until) {
                Ok(head) if head.events => {
                    while let Ok(Some(text)) = run.event(until) {
                        me.heard(&text, &id);
                    }
                }
                Ok(head) => me
                    .inbox
                    .note(&format!("no list changes: HTTP {}", head.status)),
                Err(f) => me.inbox.note(&format!("no list changes: {}", f.why())),
            }
        });
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Relaxed);
        if let Some(mut c) = lock(&self.0.listener).take() {
            crate::proc::bury(&mut c, || ());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_a_header_cannot_carry_goes_in_base64() {
        assert_eq!(header_value("us-west1"), "us-west1");
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(header_value("line1\nline2"), "=?base64?bGluZTEKbGluZTI=?=");
        assert_eq!(
            header_value("=?base64?literal?="),
            "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="
        );
        assert!(header_value("Hello, 世界").starts_with("=?base64?"));
    }
}
