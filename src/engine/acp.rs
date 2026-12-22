//! Agents that speak the Agent Client Protocol (ACP): JSON-RPC 2.0, one JSON object per line on
//! the agent's stdin and stdout. noname is the client: it starts the agent once, opens a session
//! and sends each message as `session/prompt`; the agent reports its work as `session/update`
//! notifications and asks before actions with `session/request_permission`.
//!
//! Protocol: <https://agentclientprotocol.com>. noname offers no file system or terminal to the
//! agent, so agents use their own tools.

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use super::claude;
use super::{Call, Engine, Ev, Prompt, Reply, one, spawn_err, sv, tail};
use crate::{Ln, St, Tk};

/// What a request noname sent is waiting for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    Init,
    New,
    Load,
    Prompt,
    Other,
}

/// An ACP agent as an [`Engine`].
pub(crate) struct Acp {
    name: String,
    /// The whole command line when the agent is not a known one by name.
    raw: Option<String>,
    /// Command line of the agent, with noname's extra arguments at the end.
    cmd: Vec<String>,
    ch: Option<Child>,
    out: Option<Box<dyn Write + Send>>,
    rx: Option<Receiver<Value>>,
    /// The last lines the agent wrote to stderr, for error messages.
    err: Arc<Mutex<String>>,
    id: u64,
    wait: HashMap<u64, Want>,
    sid: Option<String>,
    /// Whether the agent replays a loaded session right now; that history is not shown again.
    loading: bool,
    can_load: bool,
    can_img: bool,
    /// The prompt waiting for the session to be ready.
    queued: Option<Vec<Value>>,
    /// Id of the running `session/prompt`.
    prompt: Option<u64>,
    mode: usize,
    turn: u32,
    seg: u32,
    msg: String,
    think: String,
    tools: HashMap<String, Value>,
    /// Permission questions waiting for the user, oldest first and shown one at a time: request
    /// id, options and the question as the chat shows it.
    asks: VecDeque<(Value, Vec<Value>, String)>,
    cmds: Vec<(String, String)>,
    model: String,
    env: Vec<std::path::PathBuf>,
    primed: bool,
    carry: Option<String>,
}

impl Acp {
    /// The agent named `n` (a known or user-added one, else a whole command line), started with
    /// the extra arguments `args`.
    pub(crate) fn new(n: &str, args: Vec<String>) -> Self {
        let (name, raw, line) = match super::reg::acp_cmd(n) {
            Some(c) => (n.to_string(), None, c),
            None => ("acp".to_string(), Some(n.to_string()), n.to_string()),
        };
        let mut cmd = words(&line);
        cmd.extend(args);
        Acp {
            name,
            raw,
            cmd,
            ch: None,
            out: None,
            rx: None,
            err: Arc::new(Mutex::new(String::new())),
            id: 0,
            wait: HashMap::new(),
            sid: None,
            loading: false,
            can_load: false,
            can_img: false,
            queued: None,
            prompt: None,
            mode: 0,
            turn: 0,
            seg: 0,
            msg: String::new(),
            think: String::new(),
            tools: HashMap::new(),
            asks: VecDeque::new(),
            cmds: vec![],
            model: String::new(),
            env: vec![],
            primed: false,
            carry: None,
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let Some(bin) = self.cmd.first() else {
            return Err("the engine needs an agent name or a command".into());
        };
        let mut cmd = Command::new(crate::sys::bin(bin));
        cmd.args(&self.cmd[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        claude::guard_pub(&mut cmd);
        let mut ch = cmd.spawn().map_err(|e| spawn_err(&self.name, &e))?;
        claude::track_child(&ch);
        let (Some(inp), Some(out), Some(er)) =
            (ch.stdin.take(), ch.stdout.take(), ch.stderr.take())
        else {
            claude::reap_pub(&mut ch);
            return Err(format!("{} has no pipes", self.name));
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(crate::sys::QCAP);
        thread::spawn(move || {
            for l in crate::sys::lines(out) {
                if let Ok(v) = serde_json::from_str::<Value>(&l)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
            // the receiver is gone only when the engine was dropped
            let _ = tx.send(json!({"_eof": true}));
        });
        let err = Arc::clone(&self.err);
        thread::spawn(move || {
            let mut r = BufReader::new(er);
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut e) = err.lock() {
                    e.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if e.len() > 4000 {
                        let cut = e.len() - 2000;
                        let cut = (cut..e.len()).find(|&i| e.is_char_boundary(i)).unwrap_or(0);
                        e.drain(..cut);
                    }
                }
            }
        });
        self.ch = Some(ch);
        self.out = Some(Box::new(inp));
        self.rx = Some(rx);
        self.call(
            Want::Init,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
                "clientInfo": {"name": "noname", "version": env!("CARGO_PKG_VERSION")},
            }),
        );
        Ok(())
    }

    fn kill(&mut self) {
        if let Some(mut ch) = self.ch.take() {
            claude::untrack_pid(ch.id() as i32);
            claude::reap_pub(&mut ch);
        }
        self.out = None;
        self.rx = None;
        self.wait.clear();
        self.prompt = None;
        self.queued = None;
        self.asks.clear();
        self.loading = false;
    }

    fn write(&mut self, v: &Value) {
        if let Some(o) = &mut self.out {
            // a dead agent is noticed through its closed output, not here
            if writeln!(o, "{v}").and_then(|()| o.flush()).is_err() {
                self.out = None;
            }
        }
    }

    fn call(&mut self, w: Want, method: &str, params: Value) -> u64 {
        self.id += 1;
        let id = self.id;
        self.wait.insert(id, w);
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn cwd() -> String {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// Opens or loads the session once the agent is initialized.
    fn open(&mut self) -> Vec<Ev> {
        let mut out = vec![];
        match self.sid.clone() {
            Some(s) if self.can_load => {
                self.loading = true;
                self.call(
                    Want::Load,
                    "session/load",
                    json!({"sessionId": s, "cwd": Self::cwd(), "mcpServers": []}),
                );
            }
            old => {
                if old.is_some() {
                    out.push(Ev::Reply(format!(
                        "**{}:** cannot resume sessions, starting a new one",
                        self.name
                    )));
                }
                self.sid = None;
                self.call(
                    Want::New,
                    "session/new",
                    json!({"cwd": Self::cwd(), "mcpServers": []}),
                );
            }
        }
        out
    }

    /// Sends the queued prompt once the session is ready. A stopped prompt has to answer first:
    /// agents refuse a new prompt while the old one still runs.
    fn flush(&mut self) {
        if self.wait.values().any(|w| *w != Want::Other) {
            return;
        }
        let Some(sid) = self.sid.clone() else {
            return;
        };
        let Some(mut blocks) = self.queued.take() else {
            return;
        };
        if !self.can_img {
            blocks.retain(|b| b["type"] != "image");
        }
        self.turn += 1;
        self.seg = 0;
        self.msg.clear();
        self.think.clear();
        self.tools.clear();
        let id = self.call(
            Want::Prompt,
            "session/prompt",
            json!({"sessionId": sid, "prompt": blocks}),
        );
        self.prompt = Some(id);
    }

    /// A failed start, session or prompt: the message and the end of the turn.
    fn fail(&mut self, m: &str) -> Vec<Ev> {
        self.prompt = None;
        self.queued = None;
        self.loading = false;
        let mut m = one(m, 200);
        let e = self.err.lock().map(|e| e.clone()).unwrap_or_default();
        if let Some(l) = e.lines().rev().find(|l| !l.trim().is_empty()) {
            m = format!("{m} ({})", one(l, 160));
        }
        vec![Ev::Reply(format!("**{}:** {m}", self.name)), Ev::Done]
    }

    fn response(&mut self, id: u64, v: &Value) -> Vec<Ev> {
        let Some(w) = self.wait.remove(&id) else {
            return vec![];
        };
        if w == Want::Prompt && self.prompt != Some(id) {
            // the answer to a prompt the user stopped
            self.flush();
            return vec![];
        }
        if let Some(e) = v.get("error") {
            if w == Want::Other {
                return vec![];
            }
            let mut m = sv(e, "message");
            if w == Want::Load {
                self.loading = false;
                self.sid = None;
                let mut out = vec![Ev::Reply(format!(
                    "**{}:** cannot resume the session ({}), starting a new one",
                    self.name,
                    one(&m, 160)
                ))];
                out.extend(self.open());
                return out;
            }
            if w == Want::Init || w == Want::New {
                m = format!("{m}; sign in to {} first if it needs that", self.name);
                // without a session the agent is no use: the next message starts it again
                self.kill();
            }
            return self.fail(&m);
        }
        let r = &v["result"];
        match w {
            Want::Init => {
                self.can_load = r["agentCapabilities"]["loadSession"] == true;
                self.can_img = r["agentCapabilities"]["promptCapabilities"]["image"] == true;
                self.open()
            }
            Want::New => {
                self.sid = r["sessionId"].as_str().map(String::from);
                let m = r["models"]["currentModelId"]
                    .as_str()
                    .map(String::from)
                    .or_else(|| {
                        r["configOptions"].as_array().and_then(|a| {
                            a.iter()
                                .find(|o| o["category"] == "model" || o["id"] == "model")
                                .and_then(|o| o["currentValue"].as_str().map(String::from))
                        })
                    });
                self.flush();
                match m.filter(|m| !m.is_empty()) {
                    Some(m) => {
                        self.model = m.clone();
                        vec![Ev::Model(m)]
                    }
                    None => vec![],
                }
            }
            Want::Load => {
                self.loading = false;
                self.flush();
                vec![]
            }
            Want::Prompt => {
                self.prompt = None;
                let mut v = vec![];
                match sv(r, "stopReason").as_str() {
                    "refusal" => v.push(Ev::Reply(format!("**{}:** refused", self.name))),
                    "cancelled" => {}
                    why => {
                        let cut = match why {
                            "max_tokens" => "the token limit",
                            "max_turn_requests" => "the request limit for one turn",
                            _ => "",
                        };
                        if !cut.is_empty() {
                            v.push(Ev::Reply(format!(
                                "**{}:** stopped early, it reached {cut}",
                                self.name
                            )));
                        }
                        let u = &r["usage"];
                        let tok = u["totalTokens"].as_u64().unwrap_or_else(|| {
                            u["inputTokens"].as_u64().unwrap_or(0)
                                + u["outputTokens"].as_u64().unwrap_or(0)
                        });
                        if tok > 0 {
                            v.push(Ev::Recap { tok, secs: None });
                        }
                    }
                }
                v.push(Ev::Done);
                v
            }
            Want::Other => vec![],
        }
    }

    fn request(&mut self, id: Value, m: &str, p: &Value) -> Vec<Ev> {
        if m != "session/request_permission" {
            self.write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("noname does not offer {m}")}}));
            return vec![];
        }
        let tc = &p["toolCall"];
        let key = sv(tc, "toolCallId");
        let t = match self.tools.get(&key) {
            Some(old) => merge(old, tc),
            None => tc.clone(),
        };
        if self.prompt.is_none() {
            // a stopped turn asks no more questions
            self.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}}));
            return vec![];
        }
        let opts = p["options"].as_array().cloned().unwrap_or_default();
        let kind = sv(&t, "kind");
        let edit = matches!(kind.as_str(), "edit" | "delete" | "move");
        let auto = match self.mode {
            3 | 4 => Some('y'),
            1 if edit => Some('y'),
            2 if edit || kind == "execute" => Some('n'),
            _ => None,
        };
        if let Some(c) = auto {
            self.choose(&id, &opts, c);
            return vec![];
        }
        let (_, nm, a) = label(&t);
        let what = if a.is_empty() {
            nm
        } else {
            format!("{nm}  {a}")
        };
        self.asks.push_back((id, opts, what.clone()));
        if self.asks.len() == 1 {
            vec![Ev::Ask(what)]
        } else {
            vec![]
        }
    }

    /// Answers the permission request `id` with the option of `opts` that `c` picks.
    fn choose(&mut self, id: &Value, opts: &[Value], c: char) {
        let kinds: &[&str] = match c {
            'a' => &["allow_always", "allow_once"],
            'y' => &["allow_once", "allow_always"],
            _ => &["reject_once", "reject_always"],
        };
        let pick = kinds
            .iter()
            .find_map(|k| opts.iter().find(|o| o["kind"] == *k))
            .map(|o| sv(o, "optionId"));
        let outcome = match pick {
            Some(o) => json!({"outcome": "selected", "optionId": o}),
            None => json!({"outcome": "cancelled"}),
        };
        self.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}}));
    }

    fn update(&mut self, u: &Value) -> Vec<Ev> {
        if self.loading {
            return vec![];
        }
        let kind = sv(u, "sessionUpdate");
        if self.prompt.is_none() && kind != "available_commands_update" {
            // the rest of a stopped turn: its blocks are already marked interrupted
            return vec![];
        }
        let text = || u["content"]["text"].as_str().unwrap_or("").to_string();
        match kind.as_str() {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let think = kind == "agent_thought_chunk";
                let mid = sv(u, "messageId");
                let mid = mid.split(':').next().unwrap_or("").to_string();
                if !mid.is_empty() && mid != self.msg {
                    self.msg = mid;
                    self.seg += 1;
                    self.think.clear();
                }
                let key = format!(
                    "{}.{}{}",
                    self.turn,
                    self.seg,
                    if think { 'h' } else { 't' }
                );
                if think {
                    self.think.push_str(&text());
                    vec![Ev::Msg {
                        key,
                        think: true,
                        text: self.think.trim().to_string(),
                    }]
                } else {
                    vec![Ev::Delta {
                        key,
                        text: text(),
                        done: false,
                    }]
                }
            }
            "tool_call" | "tool_call_update" => {
                let key = sv(u, "toolCallId");
                let t = match self.tools.get(&key) {
                    Some(old) => merge(old, u),
                    None => {
                        self.seg += 1;
                        self.think.clear();
                        u.clone()
                    }
                };
                self.tools.insert(key.clone(), t.clone());
                vec![Ev::Call {
                    key: format!("{}.{key}", self.turn),
                    call: call(&t),
                }]
            }
            "plan" => vec![Ev::Todo(
                u["entries"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|e| {
                                let st = match sv(e, "status").as_str() {
                                    "completed" => 2,
                                    "in_progress" => 1,
                                    _ => 0,
                                };
                                (st, sv(e, "content"))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            )],
            "available_commands_update" => {
                self.cmds = u["availableCommands"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|c| (sv(c, "name"), one(&sv(c, "description"), 80)))
                            .filter(|(n, _)| !n.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                vec![]
            }
            _ => vec![],
        }
    }
}

impl Drop for Acp {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The words of the command line `line`, split at whitespace outside quotes. Single and double
/// quotes group words; inside double quotes `\"` and `\\` stand for `"` and `\`. Other
/// backslashes are kept, so Windows paths need no escaping.
fn words(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut w = String::new();
    let mut started = false;
    let mut quote = None;
    let mut cs = line.chars().peekable();
    while let Some(c) = cs.next() {
        match (quote, c) {
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut w));
                    started = false;
                }
            }
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') if matches!(cs.peek(), Some('"' | '\\')) => {
                w.extend(cs.next());
            }
            (_, c) => {
                w.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(w);
    }
    out
}

/// `old` with the fields of the update `new` laid over it.
fn merge(old: &Value, new: &Value) -> Value {
    let mut t = old.clone();
    if let (Some(o), Some(n)) = (t.as_object_mut(), new.as_object()) {
        for (k, v) in n {
            if !v.is_null() {
                o.insert(k.clone(), v.clone());
            }
        }
    }
    t
}

/// Kind, name and argument of the tool call `t`, for the chat.
fn label(t: &Value) -> (Tk, String, String) {
    let k = match sv(t, "kind").as_str() {
        "read" => Tk::Read,
        "edit" | "delete" | "move" => Tk::Edit,
        "execute" => Tk::Bash,
        "search" => Tk::Grep,
        "fetch" => Tk::Web,
        _ => Tk::Oth,
    };
    let title = sv(t, "title");
    let nm = if title.is_empty() {
        sv(t, "kind")
    } else {
        one(&title, 60)
    };
    let cwd = Acp::cwd();
    let path = t["locations"][0]["path"]
        .as_str()
        .map(|p| p.strip_prefix(&format!("{cwd}/")).unwrap_or(p).to_string());
    let ri = &t["rawInput"];
    let a = path
        .or_else(|| {
            [
                "command",
                "cmd",
                "path",
                "filePath",
                "file_path",
                "pattern",
                "query",
                "url",
            ]
            .iter()
            .find_map(|k| match &ri[*k] {
                Value::String(s) => Some(s.clone()),
                Value::Array(a) => Some(
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                _ => None,
            })
        })
        .map(|a| one(&a, 140))
        .unwrap_or_default();
    (k, nm, a)
}

/// The chat block of the tool call `t`.
fn call(t: &Value) -> Call {
    let (k, nm, a) = label(t);
    let st = match sv(t, "status").as_str() {
        "completed" => St::Ok,
        "failed" => St::Err,
        _ => St::Run,
    };
    let mut out = String::new();
    let mut body: Vec<Ln> = vec![];
    for c in t["content"].as_array().into_iter().flatten() {
        match sv(c, "type").as_str() {
            "content" => {
                out.push_str(c["content"]["text"].as_str().unwrap_or(""));
                out.push('\n');
            }
            "diff" => {
                let new = sv(c, "newText");
                body.extend(
                    new.lines()
                        .enumerate()
                        .take(12)
                        .map(|(i, l)| Ln::A(i + 1, one(l, 200))),
                );
            }
            _ => {}
        }
    }
    let out = claude::strip_pub(&out);
    let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    body.extend(tail(&ls));
    let sum = match st {
        St::Err => ls
            .last()
            .map(|l| one(l, 48))
            .unwrap_or_else(|| "failed".into()),
        St::Ok if k == Tk::Edit => "edited".into(),
        St::Ok => ls
            .last()
            .map(|l| one(l, 48))
            .unwrap_or_else(|| "done".into()),
        _ => String::new(),
    };
    Call {
        k,
        nm,
        a,
        st,
        sum,
        body,
    }
}

impl Engine for Acp {
    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> String {
        format!("acp:{}", self.raw.as_deref().unwrap_or(&self.name))
    }

    fn resumable(&self) -> bool {
        // `-r` finds agents by name only; a command line does not fit in its value
        self.raw.is_none()
    }

    fn model(&self) -> String {
        if self.model.is_empty() {
            self.name.to_string()
        } else {
            self.model.clone()
        }
    }

    fn send(&mut self, p: &Prompt) -> Result<(), String> {
        let sk = super::skills(&self.env);
        let mut pre = vec![];
        if !self.primed && self.sid.is_none() && !sk.is_empty() && !p.text.starts_with('/') {
            pre.push(super::skill_text(&sk));
        }
        let carry = if p.text.starts_with('/') {
            None
        } else {
            self.carry.take()
        };
        pre.extend(carry.clone());
        pre.push(p.text.to_string());
        let primed = std::mem::replace(&mut self.primed, true);
        self.mode = p.mode;
        let mut blocks: Vec<Value> = p
            .imgs
            .iter()
            .map(|(m, b)| json!({"type": "image", "mimeType": m, "data": crate::img::b64(b)}))
            .collect();
        blocks.push(json!({"type": "text", "text": pre.join("\n\n---\n\n")}));
        if self.out.is_none() {
            self.kill();
            self.queued = Some(blocks);
            if let Err(e) = self.start() {
                // nothing was sent: the next message brings the skills and the kept chat along
                self.queued = None;
                self.carry = carry;
                self.primed = primed;
                return Err(e);
            }
            return Ok(());
        }
        self.queued = Some(blocks);
        self.flush();
        Ok(())
    }

    fn poll(&mut self) -> Vec<Ev> {
        let raw: Vec<Value> = match &self.rx {
            Some(r) => r.try_iter().collect(),
            None => return vec![],
        };
        let mut v = vec![];
        for e in raw {
            v.extend(self.ingest(e));
        }
        v
    }

    fn ingest(&mut self, e: Value) -> Vec<Ev> {
        if e["_eof"] == true {
            // a stopped prompt that has not answered yet is no reason to report the exit
            let busy = self.prompt.is_some()
                || self.queued.is_some()
                || self
                    .wait
                    .iter()
                    .any(|(id, w)| *w != Want::Prompt || self.prompt == Some(*id));
            self.kill();
            return if busy {
                self.fail(&format!("{} exited", self.name))
            } else {
                vec![]
            };
        }
        let m = sv(&e, "method");
        match (e.get("id").cloned(), m.is_empty()) {
            (Some(id), true) => match id.as_u64() {
                Some(n) => self.response(n, &e),
                None => vec![],
            },
            (Some(id), false) => self.request(id, &m, &e["params"]),
            (None, false) if m == "session/update" => self.update(&e["params"]["update"]),
            _ => vec![],
        }
    }

    fn stop(&mut self) -> bool {
        while let Some((id, _, _)) = self.asks.pop_front() {
            self.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}}));
        }
        if self.prompt.take().is_some()
            && let Some(s) = self.sid.clone()
        {
            self.write(
                &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": s}}),
            );
        }
        self.queued = None;
        true
    }

    fn reset(&mut self) {
        self.kill();
        self.sid = None;
        self.primed = false;
        self.carry = None;
    }

    fn resume(&mut self, id: &str) {
        self.kill();
        self.sid = Some(id.to_string());
        self.carry = None;
    }

    fn session(&self) -> Option<String> {
        self.sid.clone()
    }

    fn command(&mut self, c: &str, arg: &str) -> Reply {
        if self.cmds.iter().any(|(n, _)| n == c) {
            Reply::Send(if arg.is_empty() {
                format!("/{c}")
            } else {
                format!("/{c} {arg}")
            })
        } else {
            Reply::Unknown
        }
    }

    fn commands(&self) -> Vec<(String, String)> {
        self.cmds.clone()
    }

    fn limits(&self) -> bool {
        false
    }

    fn answer(&mut self, c: char) -> Vec<Ev> {
        let Some((id, opts, _)) = self.asks.pop_front() else {
            return vec![];
        };
        self.choose(&id, &opts, c);
        // the next waiting question takes the answered one's place
        self.asks
            .front()
            .map(|(_, _, what)| vec![Ev::Ask(what.clone())])
            .unwrap_or_default()
    }

    fn set_env(&mut self, dirs: Vec<std::path::PathBuf>) {
        self.env = dirs;
    }

    fn rewind(&mut self, back: usize, kept: &str) -> Result<Option<super::Cut>, String> {
        if back == 0 {
            return Ok(None);
        }
        // ACP has no way to cut a session: a new one hears the kept chat first
        self.reset();
        self.carry = super::carry_text(kept);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{App, B};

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
    }

    /// An agent whose output is fed by the test, already asked to initialize (request 1).
    fn agent(mode: usize) -> (App, Sink) {
        let s = Sink::default();
        let mut e = Acp::new("opencode", vec![]);
        e.out = Some(Box::new(s.clone()));
        e.call(Want::Init, "initialize", json!({}));
        let mut a = App::with_engine(Box::new(e)).expect("app");
        a.mode = mode;
        a.inp = "Read notes.txt and tell me its last word, prefixed with ANSWER:".into();
        a.submit();
        (a, s)
    }

    #[test]
    fn a_recorded_opencode_turn_shows_thinking_the_tool_and_the_answer() {
        let (mut a, s) = agent(0);
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/acp/opencode.jsonl"
        ))
        .expect("fixture exists");
        for l in src.lines() {
            a.feed(serde_json::from_str(l).expect("fixture lines are JSON"));
        }
        let sent = s.sent();
        let methods: Vec<String> = sent.iter().map(|v| sv(v, "method")).collect();
        assert_eq!(methods, ["initialize", "session/new", "session/prompt"]);
        assert_eq!(
            sent[2]["params"]["sessionId"],
            "ses_d6c268feeffeOIKPBbj1voSllE"
        );
        assert!(!a.busy);
        assert_eq!(a.mname, "ollama/qwen3.8-abliterated-32k");
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Th(t) if t.contains("last word")))
        );
        assert!(a.bs.iter().any(|b| matches!(b, B::Tl(t)
            if t.k == Tk::Read && t.st == St::Ok && t.body.iter().any(|l| matches!(l, Ln::P(x) if x == "4: delta")))));
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::T(t) if t == "ANSWER: delta"))
        );
        let e = a.en.as_ref().expect("engine");
        assert_eq!(
            e.session().as_deref(),
            Some("ses_d6c268feeffeOIKPBbj1voSllE")
        );
        assert!(e.commands().iter().any(|(n, _)| n == "review"));
    }

    fn ready(a: &mut App) {
        a.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1, "agentCapabilities": {}}}));
        a.feed(json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s1"}}));
    }

    fn perm(a: &mut App, kind: &str) {
        a.feed(json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": {"toolCallId": "c1", "title": "edit", "kind": kind, "locations": [{"path": "/x/a.rs"}]},
            "options": [
                {"optionId": "once", "name": "Allow", "kind": "allow_once"},
                {"optionId": "always", "name": "Always", "kind": "allow_always"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            ],
        }}));
    }

    fn perm_id(a: &mut App, id: u64, kind: &str, title: &str) {
        a.feed(
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
                "sessionId": "s1",
                "toolCall": {"toolCallId": format!("c{id}"), "title": title, "kind": kind},
                "options": [
                    {"optionId": "once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "no", "name": "Reject", "kind": "reject_once"},
                ],
            }}),
        );
    }

    fn outcome(s: &Sink, id: u64) -> Value {
        s.sent()
            .into_iter()
            .rfind(|v| v["id"] == id && v.get("method").is_none())
            .map(|v| v["result"]["outcome"].clone())
            .unwrap_or(Value::Null)
    }

    #[test]
    fn several_permission_questions_are_asked_one_after_another() {
        let (mut a, s) = agent(0);
        ready(&mut a);
        perm_id(&mut a, 7, "edit", "first");
        perm_id(&mut a, 8, "edit", "second");
        let asks = |a: &App| a.bs.iter().filter(|b| matches!(b, B::Ask(_))).count();
        assert_eq!(asks(&a), 1, "only the oldest question is shown");
        a.answer('y');
        assert_eq!(outcome(&s, 7)["optionId"], "once");
        assert_eq!(outcome(&s, 8), Value::Null);
        assert!(a.ask.is_some(), "the second question takes its place");
        assert!(matches!(a.bs.last(), Some(B::Ask(q)) if q.cmd.contains("second")));
        a.answer('n');
        assert_eq!(outcome(&s, 8)["optionId"], "no");
        assert!(a.ask.is_none());
    }

    #[test]
    fn an_automatic_answer_leaves_the_open_question_alone() {
        let (mut a, s) = agent(1);
        ready(&mut a);
        perm_id(&mut a, 7, "execute", "run");
        assert!(a.ask.is_some());
        perm_id(&mut a, 8, "edit", "write");
        assert_eq!(outcome(&s, 8)["optionId"], "once");
        assert_eq!(outcome(&s, 7), Value::Null);
        a.answer('n');
        assert_eq!(outcome(&s, 7)["optionId"], "no");
    }

    #[test]
    fn stopping_cancels_every_waiting_question() {
        let (mut a, s) = agent(0);
        ready(&mut a);
        perm_id(&mut a, 7, "edit", "first");
        perm_id(&mut a, 8, "edit", "second");
        a.stop();
        for id in [7, 8] {
            assert_eq!(outcome(&s, id), json!({"outcome": "cancelled"}));
        }
    }

    fn answered(s: &Sink) -> Value {
        s.sent()
            .into_iter()
            .rfind(|v| v["id"] == 7)
            .map(|v| v["result"]["outcome"].clone())
            .unwrap_or(Value::Null)
    }

    #[test]
    fn permission_questions_reach_the_user_and_carry_the_chosen_option() {
        let (mut a, s) = agent(0);
        ready(&mut a);
        perm(&mut a, "edit");
        assert!(a.ask.is_some());
        a.answer('a');
        assert_eq!(
            answered(&s),
            json!({"outcome": "selected", "optionId": "always"})
        );
        perm(&mut a, "edit");
        a.answer('n');
        assert_eq!(
            answered(&s),
            json!({"outcome": "selected", "optionId": "no"})
        );
    }

    #[test]
    fn modes_answer_some_questions_without_asking() {
        let (mut a, s) = agent(4);
        ready(&mut a);
        perm(&mut a, "execute");
        assert!(a.ask.is_none());
        assert_eq!(
            answered(&s),
            json!({"outcome": "selected", "optionId": "once"})
        );
        let (mut a, s) = agent(2);
        ready(&mut a);
        perm(&mut a, "edit");
        assert!(a.ask.is_none());
        assert_eq!(
            answered(&s),
            json!({"outcome": "selected", "optionId": "no"})
        );
    }

    #[test]
    fn resuming_without_load_support_says_so_and_starts_new() {
        let s = Sink::default();
        let mut e = Acp::new("opencode", vec![]);
        e.sid = Some("old".into());
        e.out = Some(Box::new(s.clone()));
        e.call(Want::Init, "initialize", json!({}));
        let mut a = App::with_engine(Box::new(e)).expect("app");
        a.inp = "hi".into();
        a.submit();
        a.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1, "agentCapabilities": {}}}));
        assert!(s.sent().iter().any(|v| v["method"] == "session/new"));
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::T(t) if t.contains("cannot resume")))
        );
    }

    #[test]
    fn a_failed_resume_starts_a_new_session_and_sends_the_prompt() {
        let s = Sink::default();
        let mut e = Acp::new("opencode", vec![]);
        e.sid = Some("gone".into());
        e.out = Some(Box::new(s.clone()));
        e.call(Want::Init, "initialize", json!({}));
        let mut a = App::with_engine(Box::new(e)).expect("app");
        a.inp = "hi".into();
        a.submit();
        a.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}}));
        a.feed(json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000, "message": "no such session"}}));
        assert!(a.busy);
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::T(t) if t.contains("no such session")))
        );
        a.feed(json!({"jsonrpc": "2.0", "id": 3, "result": {"sessionId": "fresh"}}));
        let sent = s.sent();
        let methods: Vec<String> = sent.iter().map(|v| sv(v, "method")).collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "session/load",
                "session/new",
                "session/prompt"
            ]
        );
        assert_eq!(sent[3]["params"]["sessionId"], "fresh");
        assert_eq!(
            a.en.as_ref().and_then(|e| e.session()).as_deref(),
            Some("fresh")
        );
    }

    #[test]
    fn auto_mode_allows_without_asking() {
        let (mut a, s) = agent(3);
        ready(&mut a);
        perm(&mut a, "execute");
        assert!(a.ask.is_none());
        assert_eq!(
            answered(&s),
            json!({"outcome": "selected", "optionId": "once"})
        );
    }

    #[test]
    fn stopping_cancels_the_turn_and_ignores_its_late_answer() {
        let (mut a, s) = agent(0);
        ready(&mut a);
        assert!(a.busy);
        a.stop();
        assert!(!a.busy);
        assert!(
            s.sent()
                .iter()
                .any(|v| v["method"] == "session/cancel" && v["params"]["sessionId"] == "s1")
        );
        a.inp = "next".into();
        a.submit();
        assert!(a.busy);
        let prompts = |s: &Sink| {
            s.sent()
                .iter()
                .filter(|v| v["method"] == "session/prompt")
                .count()
        };
        assert_eq!(
            prompts(&s),
            1,
            "the next prompt waits for the stopped one to answer"
        );
        a.feed(json!({"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "cancelled"}}));
        assert_eq!(prompts(&s), 2);
        assert!(a.busy, "the stopped turn's answer must not end the new one");
        a.feed(json!({"jsonrpc": "2.0", "id": 4, "result": {"stopReason": "end_turn"}}));
        assert!(!a.busy);
    }

    #[test]
    fn updates_of_a_stopped_turn_change_nothing() {
        let (mut a, s) = agent(0);
        ready(&mut a);
        a.feed(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls", "kind": "execute", "status": "in_progress",
        }}}));
        a.stop();
        a.feed(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
        }}}));
        a.feed(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {
            "sessionUpdate": "agent_message_chunk", "messageId": "m9", "content": {"type": "text", "text": "late words"},
        }}}));
        perm_id(&mut a, 9, "edit", "late");
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Tl(t) if t.st == St::Err))
        );
        assert!(
            !a.bs
                .iter()
                .any(|b| matches!(b, B::T(t) if t.contains("late words")))
        );
        assert!(a.ask.is_none());
        assert_eq!(outcome(&s, 9), json!({"outcome": "cancelled"}));
    }

    #[test]
    fn an_agent_exiting_after_a_stopped_turn_is_not_an_error() {
        let (mut a, _s) = agent(0);
        ready(&mut a);
        a.stop();
        let n = a.bs.len();
        a.feed(json!({"_eof": true}));
        assert_eq!(a.bs.len(), n, "an idle agent exiting says nothing");
        assert!(!a.busy);
    }

    #[test]
    fn a_turn_cut_short_by_a_limit_says_so() {
        for (why, says) in [
            ("max_tokens", "token limit"),
            ("max_turn_requests", "request limit"),
        ] {
            let (mut a, _s) = agent(0);
            ready(&mut a);
            a.feed(json!({"jsonrpc": "2.0", "id": 3, "result": {"stopReason": why}}));
            assert!(!a.busy);
            assert!(
                a.bs.iter()
                    .any(|b| matches!(b, B::T(t) if t.contains(says))),
                "{why}"
            );
        }
    }

    #[test]
    fn a_failed_session_says_why_and_ends_the_turn() {
        let (mut a, _s) = agent(0);
        a.feed(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}));
        a.feed(json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000, "message": "Authentication required"}}));
        assert!(!a.busy);
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::T(t) if t.contains("Authentication required")))
        );
    }

    #[test]
    fn a_failed_session_restarts_the_agent_on_the_next_message() {
        let s = Sink::default();
        let mut e = Acp::new("/nonexistent/noname-test-agent", vec![]);
        e.out = Some(Box::new(s.clone()));
        e.call(Want::Init, "initialize", json!({}));
        e.ingest(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}));
        let evs = e.ingest(
            json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000, "message": "nope"}}),
        );
        assert!(matches!(evs.last(), Some(Ev::Done)));
        let p = Prompt {
            text: "hi",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        assert!(
            e.send(&p).is_err(),
            "the message must start the agent again, not vanish"
        );
    }

    #[test]
    fn a_failed_start_keeps_the_chat_for_the_next_message() {
        let mut e = Acp::new("/nonexistent/noname-test-agent", vec![]);
        e.carry = Some("kept chat".into());
        let p = Prompt {
            text: "hi",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        assert!(e.send(&p).is_err());
        assert_eq!(e.carry.as_deref(), Some("kept chat"));
        assert!(!e.primed);
    }

    #[test]
    fn known_agents_and_custom_commands_start_the_right_program() {
        let e = Acp::new("gemini", vec!["-m".into(), "x".into()]);
        assert_eq!(
            (e.name.as_str(), e.cmd.join(" ").as_str()),
            ("gemini", "gemini --acp -m x")
        );
        let e = Acp::new("my-agent --stdio", vec![]);
        assert_eq!(
            (e.name.as_str(), e.cmd.join(" ").as_str()),
            ("acp", "my-agent --stdio")
        );
    }

    #[test]
    fn only_named_agents_get_a_resume_hint() {
        let mut e = Acp::new("gemini", vec![]);
        e.sid = Some("abc".into());
        let a = App::with_engine(Box::new(e)).expect("app");
        let hint = a.resume_args();
        assert_eq!(hint, "-r acp:gemini:abc");
        assert_eq!(
            crate::resumed_engine(hint.trim_start_matches("-r ")),
            Some(("acp:gemini".into(), "abc".into()))
        );
        let mut e = Acp::new("my-agent --stdio", vec![]);
        e.sid = Some("abc".into());
        assert_eq!(e.id(), "acp:my-agent --stdio");
        let a = App::with_engine(Box::new(e)).expect("app");
        assert_eq!(a.resume_args(), "");
    }

    #[test]
    fn command_lines_keep_quoted_words_together() {
        assert_eq!(
            words(r#"  "/opt/My Agent/bin" --name 'a b' -x"y z" "say \"hi\"" C:\a\b ''  "#),
            [
                "/opt/My Agent/bin",
                "--name",
                "a b",
                "-xy z",
                r#"say "hi""#,
                r"C:\a\b",
                ""
            ]
        );
        let e = Acp::new(r#""my agent" --stdio"#, vec![]);
        assert_eq!(e.cmd, ["my agent", "--stdio"]);
    }
}
