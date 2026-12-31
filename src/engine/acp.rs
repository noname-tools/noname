//! Agents that speak the Agent Client Protocol (ACP): JSON-RPC 2.0, one JSON object per line on
//! the agent's stdin and stdout. noname is the client: it starts the agent once, opens a session
//! and sends each message as `session/prompt`; the agent reports its work as `session/update`
//! notifications and asks before actions with `session/request_permission`.
//!
//! Protocol: <https://agentclientprotocol.com>. noname offers no file system or terminal to the
//! agent, so agents use their own tools. MCP servers are passed on to the agent, which connects
//! them itself. noname's permission rules answer the requests they cover, see [`crate::rules`].

mod allowed;
mod choices;
mod list;
mod mcp;
mod prefixed;
#[cfg(test)]
mod settings_tests;
mod wanted;

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use super::cli::Log;
use super::{Call, Can, Engine, Ev, McpList, Prompt, Reply, Version, one, spawn_err, sv, tail};
use crate::mcp::{Hub, Paths};
use crate::proc;
use crate::rules::{self, Decision, Places, Rules};
use crate::{Ln, St, Tk};

mod session;

pub(crate) use self::choices::{Choices, Set};
use self::session::{Abilities, Side};

/// What a request noname sent is waiting for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    Init,
    New,
    Load,
    Choose,
    Prompt,
    Title,
    Fork,
    SideFork,
    SideMode,
    SidePrompt,
    Other,
}

/// A permission request that waits for the user.
struct Waiting {
    /// The request id.
    id: Value,
    /// The options the agent offers.
    opts: Vec<Value>,
    /// The tool call it is about.
    tool: Value,
    /// The rules "always in this project" would write.
    save: Vec<String>,
}

impl Waiting {
    fn question(&self) -> Ev {
        let what = question(&self.tool);
        if self.save.is_empty() {
            Ev::Ask(what)
        } else {
            Ev::AskRule(what, self.save.clone())
        }
    }
}

impl Want {
    /// Whether a message has to wait for the answer to this.
    fn holds_messages(self) -> bool {
        !matches!(
            self,
            Want::Title | Want::SideFork | Want::SideMode | Want::SidePrompt | Want::Other
        )
    }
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
    /// Whether the agent can list its sessions, once it said.
    can_list: Option<bool>,
    /// Whether the agent answered `initialize`.
    initialized: bool,
    /// Variables the agent is started with, besides noname's own.
    pub(crate) vars: Vec<(&'static str, String)>,
    pub(crate) choices: Choices,
    /// The setting and value of the running request for one.
    choosing: Option<(Set, String)>,
    /// The prompt waiting for the session to be ready, its text last.
    queued: Option<Vec<Value>>,
    /// Id of the running `session/prompt`.
    prompt: Option<u64>,
    mode: usize,
    turn: u32,
    seg: u32,
    msg: String,
    think: String,
    tools: HashMap<String, Value>,
    /// Permission questions waiting for the user, oldest first and shown one at a time.
    asks: VecDeque<Waiting>,
    /// The tool calls a rule denied, with the line their block shows.
    denied: HashMap<String, String>,
    /// What was last said about a broken rules file.
    warned: Option<String>,
    /// Folder with the permission rules.
    cfg: std::path::PathBuf,
    cmds: Vec<(String, String)>,
    model: String,
    env: Vec<std::path::PathBuf>,
    /// Whether the session knows the environment's skills.
    primed: bool,
    /// The chat a new session hears with its first message, kept until one gets it.
    carry: Option<String>,
    /// Events for the chat that came up while a message was sent.
    notes: Vec<Ev>,
    servers: mcp::Servers,
    /// Set when the agent names MCP tools `<server>_<tool>`.
    prefixed: Option<prefixed::Prefixed>,
    /// Set when noname has to remember `a` itself.
    allowed: Option<allowed::Allowed>,
    able: Abilities,
    /// The name asked for with `/rename`, until the agent confirms it.
    title: String,
    /// The name the copy asked for gets.
    fork_name: String,
    side: Option<Side>,
    /// The sessions of side questions, whose updates stay out of the chat.
    side_ids: Vec<String>,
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
            can_list: None,
            initialized: false,
            vars: vec![],
            choices: Choices::default(),
            choosing: None,
            queued: None,
            prompt: None,
            mode: 0,
            turn: 0,
            seg: 0,
            msg: String::new(),
            think: String::new(),
            tools: HashMap::new(),
            asks: VecDeque::new(),
            denied: HashMap::new(),
            warned: None,
            cfg: std::path::PathBuf::from(crate::sys::cfgdir()),
            cmds: vec![],
            model: String::new(),
            env: vec![],
            primed: false,
            carry: None,
            notes: vec![],
            servers: mcp::Servers::new(),
            prefixed: None,
            allowed: None,
            able: Abilities::default(),
            title: String::new(),
            fork_name: String::new(),
            side: None,
            side_ids: vec![],
        }
    }

    /// The agent `name`, started with the command line `cmd`.
    pub(crate) fn with_command(name: &str, cmd: Vec<String>) -> Self {
        let mut a = Acp::new(name, vec![]);
        a.cmd = cmd;
        a
    }

    fn start(&mut self) -> Result<(), String> {
        let Some(bin) = self.cmd.first() else {
            return Err("the engine needs an agent name or a command".into());
        };
        let mut cmd = Command::new(crate::sys::bin(bin));
        cmd.args(&self.cmd[1..])
            .envs(self.vars.iter().map(|(k, v)| (*k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        proc::guard(&mut cmd);
        let mut ch = cmd.spawn().map_err(|e| spawn_err(&self.name, &e))?;
        proc::track_child(&ch);
        let (Some(inp), Some(out), Some(er)) =
            (ch.stdin.take(), ch.stdout.take(), ch.stderr.take())
        else {
            proc::reap(&mut ch);
            return Err(format!("{} has no pipes", self.name));
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(crate::sys::QCAP);
        thread::spawn(move || {
            let note = |t: String| {
                // the receiver is gone only when the engine was dropped
                let _ = tx.send(json!({"_note": t}));
            };
            let mut log = Log::from_env(&note);
            for l in crate::sys::lines(out) {
                log.line(&l, &note);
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
        self.out = Some(Box::new(crate::sys::Pipe::new(inp)));
        self.rx = Some(rx);
        self.initialized = false;
        self.call(Want::Init, "initialize", handshake());
        Ok(())
    }

    /// Whether the agent's process runs.
    pub(crate) fn running(&self) -> bool {
        self.out.is_some()
    }

    /// Whether the agent answered `initialize` since it was last started.
    pub(crate) fn initialized(&self) -> bool {
        self.initialized
    }

    /// The messages of the agent that came in and were not read yet.
    pub(crate) fn drain(&mut self) -> Vec<Value> {
        self.rx
            .as_ref()
            .map(|r| r.try_iter().collect())
            .unwrap_or_default()
    }

    /// The events that came up without a message of the agent.
    pub(crate) fn notes(&mut self) -> Vec<Ev> {
        std::mem::take(&mut self.notes)
    }

    /// Whether a message is being answered.
    pub(crate) fn prompting(&self) -> bool {
        self.prompt.is_some()
    }

    /// The model the session runs on, else the picked one.
    fn reported_model(&mut self) -> Vec<Ev> {
        let m = self
            .choices
            .current(Set::Model)
            .or_else(|| self.choices.chosen(Set::Model))
            .filter(|m| *m != self.model)
            .map(String::from);
        match m {
            Some(m) => {
                self.model = m.clone();
                vec![Ev::Model(m)]
            }
            None => vec![],
        }
    }

    /// Takes the settings of the session that was just opened.
    fn opened(&mut self, r: &Value) {
        self.choices.opened(r);
        super::models::offer(&self.id(), self.choices.models());
    }

    fn kill(&mut self) {
        if let Some(mut ch) = self.ch.take() {
            proc::bury(&mut ch, || ());
        }
        self.out = None;
        self.rx = None;
        self.wait.clear();
        self.prompt = None;
        self.queued = None;
        self.asks.clear();
        self.servers.clear();
        self.loading = false;
        self.able = Abilities::default();
        if self.side.take().is_some() {
            self.notes
                .push(Ev::SideEnd(Some(format!("{} stopped", self.name))));
        }
        self.choosing = None;
    }

    fn write(&mut self, v: &Value) {
        super::send_line(&mut self.out, v);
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

    /// Opens or loads the session once the agent is initialized, after the questions about MCP
    /// servers that are new to the project.
    fn open(&mut self) -> Vec<Ev> {
        self.ask_servers().unwrap_or_else(|| self.session())
    }

    fn session(&mut self) -> Vec<Ev> {
        let mut out = vec![];
        match self.sid.clone() {
            Some(s) if self.can_load => {
                self.loading = true;
                self.call(
                    Want::Load,
                    "session/load",
                    json!({"sessionId": s, "cwd": Self::cwd(), "mcpServers": self.servers.list()}),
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
                self.primed = false;
                self.call(
                    Want::New,
                    "session/new",
                    json!({"cwd": Self::cwd(), "mcpServers": self.servers.list()}),
                );
            }
        }
        out
    }

    /// Sends the queued prompt once the session is ready and set as wanted. A stopped prompt has
    /// to answer first: agents refuse a new prompt while the old one still runs.
    fn flush(&mut self) {
        if self.servers.holding() || self.wait.values().any(|w| w.holds_messages()) {
            return;
        }
        let Some(sid) = self.sid.clone() else {
            return;
        };
        if self.queued.is_some()
            && let Some((set, value, method, params)) = self.choices.next(&sid)
        {
            self.choosing = Some((set, value));
            self.call(Want::Choose, method, params);
            return;
        }
        let Some(mut blocks) = self.queued.take() else {
            return;
        };
        if !self.can_img && blocks.iter().any(|b| b["type"] == "image") {
            self.notes.push(Ev::Sys(format!(
                "{} takes no images, the message went without them",
                self.name
            )));
            blocks.retain(|b| b["type"] != "image");
        }
        if let Some(b) = blocks.last_mut() {
            b["text"] = json!(self.opening(sv(b, "text")));
        }
        self.turn += 1;
        self.seg = 0;
        self.msg.clear();
        self.think.clear();
        self.tools.clear();
        self.denied.clear();
        let id = self.call(
            Want::Prompt,
            "session/prompt",
            json!({"sessionId": sid, "prompt": blocks}),
        );
        self.prompt = Some(id);
    }

    /// `text` as it goes to the session: the first message that is no command brings the skills
    /// and the kept chat along.
    fn opening(&mut self, text: String) -> String {
        if text.starts_with('/') {
            return text;
        }
        let mut pre = vec![];
        if !std::mem::replace(&mut self.primed, true) {
            let sk = super::skills(&self.env);
            if !sk.is_empty() {
                pre.push(super::skill_text(&sk));
            }
        }
        pre.extend(self.carry.take());
        pre.push(text);
        pre.join("\n\n---\n\n")
    }

    /// Cancels every permission question that waits for the user.
    fn unask(&mut self) {
        while let Some(Waiting { id, .. }) = self.asks.pop_front() {
            self.write(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}}));
        }
    }

    /// A failed start, session or prompt: the message and the end of the turn.
    fn fail(&mut self, m: &str) -> Vec<Ev> {
        self.unask();
        self.prompt = None;
        self.queued = None;
        self.loading = false;
        self.servers.clear();
        let mut m = one(m, 200);
        let e = self.err.lock().map(|e| e.clone()).unwrap_or_default();
        if let Some(l) = e.lines().rev().find(|l| !l.trim().is_empty()) {
            m = format!("{m} ({})", one(l, 160));
        }
        vec![
            Ev::Reply(format!("**{}:** {m}", self.name)),
            Ev::Failed,
            Ev::Done,
        ]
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
        if matches!(
            w,
            Want::Title | Want::Fork | Want::SideFork | Want::SideMode | Want::SidePrompt
        ) {
            return self.session_response(w, id, v);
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
            if w == Want::Choose
                && let Some((_, value)) = self.choosing.take()
            {
                m = format!("could not switch to {value}: {m}  ·  pick another with /model");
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
                self.initialized = true;
                self.can_load = r["agentCapabilities"]["loadSession"] == true;
                self.can_img = r["agentCapabilities"]["promptCapabilities"]["image"] == true;
                self.servers.http = Some(r["agentCapabilities"]["mcpCapabilities"]["http"] == true);
                self.able.greeted(r);
                self.can_list = Some(
                    self.can_load
                        && r["agentCapabilities"]["sessionCapabilities"]["list"].is_object(),
                );
                self.open()
            }
            Want::New => {
                self.sid = r["sessionId"].as_str().map(String::from);
                self.able.opened(r);
                self.opened(r);
                self.flush();
                self.reported_model()
            }
            Want::Load => {
                self.loading = false;
                self.able.opened(r);
                self.opened(r);
                self.flush();
                self.reported_model()
            }
            Want::Choose => {
                if let Some((set, value)) = self.choosing.take() {
                    self.choices.changed(set, &value, r);
                }
                self.flush();
                self.reported_model()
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
                            u["inputTokens"]
                                .as_u64()
                                .unwrap_or(0)
                                .saturating_add(u["outputTokens"].as_u64().unwrap_or(0))
                        });
                        if tok > 0 {
                            v.push(Ev::Recap { tok, secs: None });
                        }
                    }
                }
                v.push(Ev::Done);
                v
            }
            _ => vec![],
        }
    }

    fn request(&mut self, id: Value, m: &str, p: &Value) -> Vec<Ev> {
        if m != "session/request_permission" {
            self.write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("noname does not offer {m}")}}));
            return vec![];
        }
        if self.of_side(p) {
            // a side question gets no permission for anything
            let opts = p["options"].as_array().cloned().unwrap_or_default();
            self.choose(&id, &opts, 'n');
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
        let w = Waiting {
            id,
            opts: p["options"].as_array().cloned().unwrap_or_default(),
            tool: t,
            save: vec![],
        };
        let mut out = vec![];
        if let Some(w) = self.ruled(w, &mut out) {
            if self.asks.is_empty() {
                out.push(w.question());
            }
            self.asks.push_back(w);
        }
        out
    }

    fn places(&self) -> Places {
        Places {
            cfg: self.cfg.clone(),
            ..Places::here()
        }
    }

    /// Answers the request `w` where the rules or the mode decide it, and hands it back where the
    /// user has to.
    fn ruled(&mut self, mut w: Waiting, out: &mut Vec<Ev>) -> Option<Waiting> {
        let rules = Rules::load(&self.places());
        if let Some(m) = rules.broken()
            && self.warned.as_deref() != Some(m)
        {
            self.warned = Some(m.to_string());
            out.push(Ev::Reply(format!("**permissions:** {m}")));
        }
        w.save = vec![];
        let request = match &self.prefixed {
            Some(p) => p.request(&self.servers.names(), &mut w.tool),
            None => wanted::request(&w.tool),
        };
        let decision = match &self.allowed {
            Some(a) => a.decide(rules, &request, &w.tool, self.mode),
            None => rules.decide(&request, self.mode),
        };
        match decision {
            Decision::Run => self.choose(&w.id, &w.opts, 'y'),
            Decision::RunByRule => {
                let Some(once) = w.opts.iter().find(|o| o["kind"] == "allow_once") else {
                    return Some(w);
                };
                let once = std::slice::from_ref(once).to_vec();
                self.choose(&w.id, &once, 'y');
            }
            Decision::Denied(rule) => {
                self.choose(&w.id, &w.opts, 'n');
                out.push(self.deny(&w.tool, &rule));
            }
            Decision::Refused => self.choose(&w.id, &w.opts, 'n'),
            Decision::Ask(save) => {
                w.save = save;
                return Some(w);
            }
        }
        None
    }

    /// The block of the tool call `t`, saying that `rule` denied it.
    fn deny(&mut self, t: &Value, rule: &str) -> Ev {
        let id = sv(t, "toolCallId");
        if !self.tools.contains_key(&id) {
            self.seg += 1;
            self.think.clear();
        }
        self.tools.insert(id.clone(), t.clone());
        self.denied
            .insert(id.clone(), format!("denied by your rule {rule}"));
        self.block(&id, t)
    }

    /// The chat block of the tool call `t` with the id `id`.
    fn block(&self, id: &str, t: &Value) -> Ev {
        let mut call = call(t);
        if let Some(line) = self.denied.get(id) {
            call.st = St::Err;
            call.sum = one(line, 80);
        }
        Ev::Call {
            key: format!("{}.{id}", self.turn),
            call,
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
        let kind = sv(u, "sessionUpdate");
        if kind == "session_info_update" {
            return u["title"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(|t| Ev::Title(t.to_string()))
                .into_iter()
                .collect();
        }
        if self.loading {
            return vec![];
        }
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
                vec![self.block(&key, &t)]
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

/// The parameters of `initialize`: noname offers no file system or terminal.
fn handshake() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "noname", "version": env!("CARGO_PKG_VERSION")},
    })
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

/// Path `p` as the chat shows it, relative to the working folder when it is in there.
fn short(p: &str) -> &str {
    p.strip_prefix(&format!("{}/", Acp::cwd())).unwrap_or(p)
}

/// The first of `keys` that the tool input `ri` has, as text.
fn input(ri: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match &ri[*k] {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(
            a.iter()
                .filter_map(|x| x.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    })
}

/// Where a tool input may hold the command.
const COMMAND: [&str; 2] = ["command", "cmd"];
/// Where a tool input without a command may say what it is about.
const ABOUT: [&str; 6] = ["path", "filePath", "file_path", "pattern", "query", "url"];
/// Where the input of an edit may name the files it changes. An agent that moves a file may give only
/// the old place as a location.
const PATHS: [&str; 12] = [
    "path",
    "filePath",
    "file_path",
    "source",
    "from",
    "old_path",
    "oldPath",
    "destination",
    "to",
    "new_path",
    "newPath",
    "target",
];

/// The files the tool call `t` names in its locations and diffs, and in the input of an edit, each once.
fn files(t: &Value) -> Vec<&str> {
    let mut v = vec![];
    let named = [&t["locations"], &t["content"]];
    let named = named
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|x| x["path"].as_str());
    let edit = matches!(t["kind"].as_str(), Some("edit" | "delete" | "move"));
    let given = PATHS.iter().filter(|_| edit).flat_map(|k| {
        let x = &t["rawInput"][*k];
        x.as_array().map_or(std::slice::from_ref(x), Vec::as_slice)
    });
    for p in named.chain(given.filter_map(Value::as_str)) {
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

/// The permission question for the tool call `t`. Unlike the chat line of the call it is not
/// cut: the whole title and the whole command, else all paths, else what the input holds.
fn question(t: &Value) -> String {
    let mut title = match sv(t, "title") {
        x if x.trim().is_empty() => sv(t, "kind"),
        x => x,
    };
    let ri = &t["rawInput"];
    // a link in the project may lead out of it, so the place it leads to is shown
    let mut paths: Vec<String> = vec![];
    for p in files(t) {
        let at = std::path::Path::new(&Acp::cwd()).join(p);
        let p = super::native::tools::guarded(p, &[])
            .filter(|f| std::path::Path::new(f) != at)
            .unwrap_or_else(|| short(p).to_string());
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    let a = input(ri, &COMMAND)
        .or_else(|| (!paths.is_empty()).then(|| paths.join("\n")))
        .or_else(|| input(ri, &ABOUT))
        .or_else(|| {
            let some = ri.as_object().is_some_and(|o| !o.is_empty());
            some.then(|| ri.to_string())
        })
        .unwrap_or_default();
    // the tool's own name says more than a title that only repeats what follows
    let name = sv(t, "name");
    if !a.is_empty() && !name.is_empty() {
        title = name;
    }
    if a.is_empty() || a == title {
        title
    } else {
        format!("{title}  {a}")
    }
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
    // opencode names the tool; the title then only repeats the argument
    let name = sv(t, "name");
    let nm = if !name.is_empty() {
        one(&name, 60)
    } else if title.is_empty() {
        sv(t, "kind")
    } else {
        one(&title, 60)
    };
    let ri = &t["rawInput"];
    let location = || {
        t["locations"][0]["path"]
            .as_str()
            .map(|p| short(p).to_string())
    };
    let a = match (name.is_empty(), k) {
        // a command's location is only the folder it runs in
        (false, Tk::Bash) => input(ri, &COMMAND),
        (false, Tk::Grep) => input(ri, &["pattern", "query"]).or_else(location),
        _ => location()
            .or_else(|| input(ri, &COMMAND))
            .or_else(|| input(ri, &ABOUT)),
    };
    (k, nm, a.map(|a| one(&a, 140)).unwrap_or_default())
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
    let out = crate::text::strip(&out);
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
        self.mode = p.mode;
        let mut blocks: Vec<Value> = p
            .imgs
            .iter()
            .map(|(m, b)| json!({"type": "image", "mimeType": m, "data": crate::img::b64(b)}))
            .collect();
        blocks.push(json!({"type": "text", "text": p.text}));
        self.withdraw_server();
        if self.out.is_none() {
            self.kill();
            self.queued = Some(blocks);
            if let Err(e) = self.start() {
                self.queued = None;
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
            None => return std::mem::take(&mut self.notes),
        };
        let mut v = std::mem::take(&mut self.notes);
        for e in raw {
            v.extend(self.ingest(e));
            v.append(&mut self.notes);
        }
        v
    }

    fn ingest(&mut self, e: Value) -> Vec<Ev> {
        if let Some(note) = e["_note"].as_str() {
            return vec![Ev::Sys(note.to_string())];
        }
        if e["_eof"] == true {
            // a stopped prompt that has not answered yet is no reason to report the exit
            let busy = self.prompt.is_some()
                || self.queued.is_some()
                || self.wait.iter().any(|(id, w)| match w {
                    Want::Prompt => self.prompt == Some(*id),
                    w => w.holds_messages(),
                });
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
            (None, false) if m == "session/update" && self.of_side(&e["params"]) => {
                self.side_update(&e["params"])
            }
            (None, false) if m == "session/update" => self.update(&e["params"]["update"]),
            _ => vec![],
        }
    }

    fn stop(&mut self) -> bool {
        if self.servers.holding() {
            self.kill();
            return true;
        }
        self.servers.clear();
        self.unask();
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

    fn can(&self, c: Can) -> bool {
        // until the agent said what it can, the command is offered and asks for a message
        let has = |able: bool| !self.able.known || able;
        match c {
            Can::Rename => has(self.able.title),
            Can::Branch | Can::Btw => has(self.able.fork),
            Can::Compact | Can::Context | Can::Effort => false,
        }
    }

    fn rename(&mut self, title: &str) -> Result<(), String> {
        self.name_session(title)
    }

    fn branch(&mut self, name: &str) -> Result<(), String> {
        self.fork_session(name)
    }

    fn btw(&mut self, q: &str, _effort: &str) -> Result<(), String> {
        self.ask_aside(q)
    }

    fn btw_close(&mut self) {
        self.drop_side();
    }

    fn version(&self) -> Version {
        self.able
            .version
            .clone()
            .map_or(Version::Unknown, Version::Known)
    }

    fn reset(&mut self) {
        self.kill();
        self.sid = None;
        self.primed = false;
        self.carry = None;
        self.warned = None;
        self.allowed.iter_mut().for_each(allowed::Allowed::clear);
    }

    fn resume(&mut self, id: &str) {
        self.kill();
        self.sid = Some(id.to_string());
        self.primed = true;
        self.carry = None;
        self.allowed.iter_mut().for_each(allowed::Allowed::clear);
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
        } else if c == "model"
            && !arg.is_empty()
            && (!self.initialized || !self.choices.models().is_empty())
        {
            self.choices.choose(Set::Model, arg);
            Reply::Model(arg.to_string())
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

    fn lists_sessions(&self) -> bool {
        self.can_list != Some(false)
    }

    fn sessions(&self) -> Result<super::List, String> {
        let cwd = Self::cwd();
        let (name, cmd, vars) = (self.name.clone(), self.cmd.clone(), self.vars.clone());
        let current = self.sid.clone();
        Ok(Box::new(move || {
            list::run(&name, &cmd, &vars, &cwd, current.as_deref())
        }))
    }

    fn carry(&mut self, c: String) -> Option<String> {
        self.carry.get_or_insert(c);
        None
    }

    fn set_mode(&mut self, m: usize) {
        self.mode = m;
    }

    fn mcp_servers(&self) -> Option<McpList> {
        let (http, withheld) = (self.servers.http, self.servers.withheld());
        Some(Box::new(move || {
            let hub = Hub::new(Paths::here());
            hub.reload();
            Ok(mcp::shown(hub.passed_on(http).1, withheld))
        }))
    }

    fn follows_rules(&self) -> bool {
        true
    }

    fn lists_mcp(&self) -> bool {
        true
    }

    fn mcp(&mut self, act: Option<(&str, bool)>) -> Option<String> {
        self.mcp_panel(act)
    }

    fn answer(&mut self, mut c: char) -> Vec<Ev> {
        if let Some(out) = self.answered_server(c) {
            return out;
        }
        let Some(w) = self.asks.pop_front() else {
            return vec![];
        };
        let mut out = vec![];
        if c == 'p' && !w.save.is_empty() {
            if let Err(m) = rules::remember(&self.places(), &w.save) {
                let m = format!("**permissions:** the rule was not saved: {m}");
                out.push(Ev::Reply(m));
            }
            c = 'y';
        }
        if c == 'a'
            && let Some(allowed) = &mut self.allowed
        {
            allowed.add(&w.tool, &w.save);
            c = 'y';
        }
        self.choose(&w.id, &w.opts, c);
        // the next waiting question takes the answered one's place, unless the rules now answer it
        while let Some(next) = self.asks.pop_front() {
            if let Some(next) = self.ruled(next, &mut out) {
                out.push(next.question());
                self.asks.push_front(next);
                break;
            }
        }
        out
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
        e.cfg = "/nonexistent/noname-rules".into();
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

    /// An agent in permission mode `mode` whose rules are those of the lists, in their own folder.
    fn ruled(tag: &str, mode: usize, rules: Value) -> (App, Sink, crate::scratch::Scratch) {
        let d = crate::scratch::Scratch::new(tag);
        let text = json!({ "permissions": rules }).to_string();
        std::fs::write(d.join("permissions.json"), text).expect("written");
        let s = Sink::default();
        let mut e = Acp::new("opencode", vec![]);
        e.out = Some(Box::new(s.clone()));
        e.cfg = d.path().to_path_buf();
        e.call(Want::Init, "initialize", json!({}));
        let mut a = App::with_engine(Box::new(e)).expect("app");
        a.mode = mode;
        a.inp = "go".into();
        a.submit();
        ready(&mut a);
        (a, s, d)
    }

    /// Asks to run `command`, with the options of the kinds `options`.
    fn run_request(a: &mut App, id: u64, command: &str, options: &[&str]) {
        let options: Vec<Value> = options
            .iter()
            .map(|k| json!({"optionId": k, "name": k, "kind": k}))
            .collect();
        a.feed(
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
                "sessionId": "s1",
                "toolCall": {"toolCallId": format!("c{id}"), "title": "Run", "kind": "execute",
                    "rawInput": {"command": command}},
                "options": options,
            }}),
        );
    }

    const ALL: [&str; 3] = ["allow_once", "allow_always", "reject_once"];

    fn question_of(a: &App) -> Option<&crate::Ask> {
        match a.bs.get(a.ask?)? {
            B::Ask(k) => Some(k),
            _ => None,
        }
    }

    #[test]
    fn a_deny_rule_rejects_the_request_and_says_so_on_the_call() {
        let (mut a, s, _d) = ruled("acp-deny", 4, json!({"deny": ["Bash(rm *)"]}));
        run_request(&mut a, 7, "ls && rm x", &ALL);
        assert!(a.ask.is_none());
        assert_eq!(outcome(&s, 7)["optionId"], "reject_once");
        let line = |a: &App| {
            a.bs.iter().find_map(|b| match b {
                B::Tl(t) => Some((t.st, t.sum.clone())),
                _ => None,
            })
        };
        let want = Some((St::Err, "denied by your rule Bash(rm *)".to_string()));
        assert_eq!(line(&a), want);
        a.feed(
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "c7", "status": "failed",
            "content": [{"type": "content", "content": {"type": "text", "text": "rejected"}}]}}}),
        );
        assert_eq!(line(&a), want);
    }

    #[test]
    fn an_allow_rule_answers_once_and_never_always() {
        let (mut a, s, _d) = ruled("acp-allow", 0, json!({"allow": ["Bash(ls *)"]}));
        run_request(&mut a, 7, "ls -l", &["allow_always", "allow_once"]);
        assert!(a.ask.is_none());
        assert_eq!(outcome(&s, 7)["optionId"], "allow_once");
        run_request(&mut a, 8, "ls -l", &["allow_always", "reject_once"]);
        assert!(question_of(&a).is_some_and(|k| k.save.is_empty()));
    }

    #[test]
    fn an_ask_rule_asks_in_auto_mode() {
        let (mut a, _s, _d) = ruled("acp-ask", 3, json!({"ask": ["Bash(git push *)"]}));
        run_request(&mut a, 7, "ls", &ALL);
        assert!(a.ask.is_none());
        run_request(&mut a, 8, "git push", &ALL);
        assert!(question_of(&a).is_some_and(|k| k.save.is_empty()));
    }

    #[test]
    fn p_saves_the_rule_and_answers_the_waiting_requests_it_covers() {
        let (mut a, s, d) = ruled("acp-save", 0, json!({}));
        run_request(&mut a, 7, "cargo test", &ALL);
        run_request(&mut a, 8, "cargo test -p x", &ALL);
        run_request(&mut a, 9, "cargo build", &ALL);
        let save = question_of(&a).map(|k| k.save.clone());
        assert_eq!(save, Some(vec!["Bash(cargo test *)".to_string()]));
        a.answer('p');
        assert_eq!(outcome(&s, 7)["optionId"], "allow_once");
        assert_eq!(outcome(&s, 8)["optionId"], "allow_once");
        let next = question_of(&a).map(|k| k.cmd.clone());
        assert!(next.is_some_and(|c| c.contains("cargo build")));
        let places = Places {
            cfg: d.path().to_path_buf(),
            ..Places::here()
        };
        let text = std::fs::read_to_string(places.project()).expect("written");
        assert!(text.contains("Bash(cargo test *)"), "{text}");
    }

    #[test]
    fn a_broken_rules_file_is_said_once_and_asks_in_bypass() {
        let (mut a, _s, d) = ruled("acp-broken", 4, json!({}));
        std::fs::write(d.join("permissions.json"), "{").expect("written");
        run_request(&mut a, 7, "ls", &ALL);
        a.answer('n');
        run_request(&mut a, 8, "ls", &ALL);
        assert!(a.ask.is_some());
        let told =
            a.bs.iter()
                .filter(|b| matches!(b, B::T(t) | B::Sys(t) if t.contains("broken")));
        assert_eq!(told.count(), 1);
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
                "toolCall": {"toolCallId": format!("c{id}"), "title": title, "kind": kind, "locations": [{"path": "src/lib.rs"}]},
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
    fn accept_edits_asks_about_files_beyond_the_project() {
        let calls = [
            json!({"kind": "delete", "locations": [{"path": "/etc/hosts"}]}),
            json!({"kind": "edit", "content": [{"type": "diff", "path": "/etc/hosts", "oldText": "a", "newText": "b"}]}),
            json!({"kind": "edit", "rawInput": {"filePath": "/etc/hosts"}}),
            json!({"kind": "move", "locations": [{"path": "src/lib.rs"}, {"path": ".git/config"}]}),
            json!({"kind": "move", "locations": [{"path": "src/lib.rs"}],
                "rawInput": {"source": "src/lib.rs", "destination": "/etc/hosts"}}),
            json!({"kind": "edit", "title": "change what .git holds"}),
        ];
        for mut call in calls {
            call["toolCallId"] = json!("c1");
            if call["title"].is_null() {
                call["title"] = json!("change");
            }
            let (mut a, s) = agent(1);
            ready(&mut a);
            a.feed(json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {
                "sessionId": "s1", "toolCall": call,
                "options": [{"optionId": "once", "name": "Allow", "kind": "allow_once"}]}}));
            let ask = a.ask.map(|i| match &a.bs[i] {
                B::Ask(k) => k.cmd.clone(),
                _ => String::new(),
            });
            let ask = ask.unwrap_or_else(|| panic!("no question: {}", answered(&s)));
            assert!(ask.contains("/etc/hosts") || ask.contains(".git"), "{ask}");
        }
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
    fn huge_token_counts_do_not_crash() {
        let (mut a, _s) = agent(0);
        ready(&mut a);
        let u = json!({"inputTokens": u64::MAX, "outputTokens": 5});
        a.feed(
            json!({"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn", "usage": u}}),
        );
        assert!(!a.busy);
        assert!(a.bs.iter().any(|b| matches!(b, B::Rc(..))));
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

    fn prompts(s: &Sink) -> Vec<String> {
        s.sent()
            .iter()
            .filter(|v| v["method"] == "session/prompt")
            .map(|v| v["params"]["prompt"].to_string())
            .collect()
    }

    fn say(a: &mut App, s: &str) {
        a.inp = s.into();
        a.submit();
    }

    /// Like [`agent`], but the chat of another engine goes along and nothing was sent yet.
    fn switched() -> (App, Sink) {
        let s = Sink::default();
        let mut e = Acp::new("opencode", vec![]);
        e.out = Some(Box::new(s.clone()));
        e.call(Want::Init, "initialize", json!({}));
        let mut a = App::with_engine(Box::new(e)).expect("app");
        a.carry = Some("kept chat".into());
        (a, s)
    }

    #[test]
    fn a_stop_before_the_session_is_ready_keeps_the_chat() {
        let (mut a, s) = switched();
        say(&mut a, "first");
        a.stop();
        say(&mut a, "second");
        ready(&mut a);
        let p = prompts(&s);
        assert!(p.len() == 1 && p[0].contains("kept chat") && p[0].contains("second"));
        a.feed(json!({"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn"}}));
        say(&mut a, "third");
        assert!(!prompts(&s)[1].contains("kept chat"));
    }

    #[test]
    fn a_failed_session_keeps_the_chat() {
        let mut e = Acp::new("opencode", vec![]);
        e.out = Some(Box::new(Sink::default()));
        e.call(Want::Init, "initialize", json!({}));
        assert_eq!(e.carry("kept chat".into()), None);
        let p = Prompt {
            text: "hi",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        e.send(&p).expect("the agent runs");
        e.ingest(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1}}));
        e.ingest(json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000, "message": "Authentication required"}}));
        assert_eq!(e.opening("hi".into()), "kept chat\n\n---\n\nhi");
    }

    #[test]
    fn the_permission_question_shows_the_whole_command() {
        let ask = |call: Value| {
            let (mut a, _s) = agent(0);
            ready(&mut a);
            a.feed(json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": {
                "sessionId": "s1", "toolCall": call,
                "options": [{"optionId": "once", "name": "Allow", "kind": "allow_once"}],
            }}));
            match a.bs.last() {
                Some(B::Ask(q)) => q.cmd.clone(),
                _ => panic!("no question"),
            }
        };
        let long = format!("echo {}\necho second", "x".repeat(300));
        let q = ask(
            json!({"toolCallId": "c", "title": "Shell", "kind": "execute",
            "locations": [{"path": "/tmp"}], "rawInput": {"command": long}}),
        );
        assert_eq!(q, format!("Shell  {long}"));
        let q = ask(json!({"toolCallId": "c", "title": long, "kind": "execute"}));
        assert_eq!(q, long);
        let q = ask(json!({"toolCallId": "c", "title": "Move", "kind": "move",
            "locations": [{"path": "/a"}, {"path": "/b"}]}));
        assert_eq!(q, "Move  /a\n/b");
        let q = ask(json!({"toolCallId": "c", "title": "Run", "kind": "execute",
            "rawInput": {"script": "a"}}));
        assert_eq!(q, r#"Run  {"script":"a"}"#);
    }

    #[cfg(unix)]
    #[test]
    fn a_question_shows_where_a_link_leads() {
        let d = crate::scratch::Scratch::new("acp-link");
        let (real, link) = (d.join("real.txt"), d.join("notes.txt"));
        std::fs::write(&real, "x").expect("there is room for it");
        std::os::unix::fs::symlink(&real, &link).expect("the folder is ours");
        let q = question(&json!({"title": "Edit", "locations": [{"path": link}]}));
        assert!(q.ends_with("real.txt"), "{q}");
    }

    #[test]
    fn a_mode_set_during_a_turn_answers_its_next_question() {
        let (mut a, s) = agent(4);
        ready(&mut a);
        a.key(crate::Ke::new(crate::K::BackTab, crate::M::NONE));
        assert_eq!(a.mode, 0);
        perm(&mut a, "execute");
        assert!(a.ask.is_some());
        a.answer('n');
        a.setdefmode(2);
        let f = crate::modefile();
        assert!(std::path::Path::new(&f).starts_with(std::env::temp_dir()));
        assert_eq!(crate::readopt(&f).as_deref(), Some("plan"));
        perm(&mut a, "edit");
        assert!(a.ask.is_none());
        assert_eq!(answered(&s)["optionId"], "no");
    }

    #[test]
    fn resuming_during_a_turn_ends_it() {
        let (mut a, _s) = agent(0);
        ready(&mut a);
        a.carry = Some("other chat".into());
        a.cmd("resume abc");
        assert!(!a.busy);
        assert!(a.bs.is_empty() && a.carry.is_none());
        assert_eq!(a.resume_args(), "-r acp:opencode:abc");
    }

    #[test]
    fn a_question_closes_when_the_agent_exits() {
        let (mut a, _s) = agent(0);
        ready(&mut a);
        a.feed(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": {
            "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "ls", "kind": "execute", "status": "pending",
        }}}));
        perm(&mut a, "execute");
        a.feed(json!({"_eof": true}));
        assert!(!a.busy && a.ask.is_none());
        a.answer('y');
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Ask(q) if q.ans == Some('w')))
        );
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Tl(t) if t.st == St::Err))
        );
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
        // an id goes to the terminal as it is, so only plain ones do
        let mut e = Acp::new("gemini", vec![]);
        e.sid = Some("a\u{1b}[1mb".into());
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

    #[test]
    fn an_agent_without_images_says_that_one_was_left_out() {
        let s = Sink::default();
        let mut e = Acp::new("opencode", vec![]);
        e.out = Some(Box::new(s.clone()));
        e.call(Want::Init, "initialize", json!({}));
        e.ingest(json!({"id": 1, "result": {"agentCapabilities": {}}}));
        e.ingest(json!({"id": 2, "result": {"sessionId": "s"}}));
        let imgs = [("image/png", vec![1u8, 2, 3])];
        let p = Prompt {
            text: "look",
            imgs: &imgs,
            mode: 0,
            t: 0,
            effort: "",
        };
        e.send(&p).unwrap();
        let said = e.poll();
        let prompt = s.sent().pop().unwrap();
        assert_eq!(prompt["params"]["prompt"].as_array().unwrap().len(), 1);
        assert!(
            said.iter()
                .any(|v| matches!(v, Ev::Sys(t) if t.contains("no images"))),
        );
    }

    /// An agent that can name and fork sessions and offers a plan mode, with a finished turn in
    /// session s1; the next request noname sends is 4.
    fn able() -> (App, Sink) {
        let (mut a, s) = agent(0);
        a.feed(json!({"id": 1, "result": {"protocolVersion": 1,
            "agentInfo": {"name": "x", "version": "1.2.3"},
            "agentCapabilities": {"sessionCapabilities": {"fork": {}, "title": {}, "close": {}}}}}));
        a.feed(
            json!({"id": 2, "result": {"sessionId": "s1", "modes": {"currentModeId": "build",
            "availableModes": [{"id": "build"}, {"id": "plan"}]}}}),
        );
        a.feed(json!({"id": 3, "result": {"stopReason": "end_turn"}}));
        (a, s)
    }

    fn requests(s: &Sink, method: &str) -> Vec<Value> {
        s.sent()
            .into_iter()
            .filter(|v| v["method"] == method)
            .collect()
    }

    fn said(a: &App) -> Vec<String> {
        a.bs.iter()
            .filter_map(|b| match b {
                B::Sys(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn listed(a: &App, name: &str) -> bool {
        a.cmds().iter().any(|c| c.0 == name)
    }

    #[test]
    fn an_agent_without_session_capabilities_has_no_session_commands() {
        let (mut a, _) = agent(0);
        assert!(listed(&a, "rename") && listed(&a, "branch") && listed(&a, "btw"));
        ready(&mut a);
        for c in ["rename", "branch", "btw", "compact", "context", "effort"] {
            assert!(!listed(&a, c), "/{c}");
        }
    }

    #[test]
    fn session_commands_wait_for_the_agent() {
        let (mut a, _) = agent(0);
        a.busy = false;
        for c in ["rename x", "branch", "btw q"] {
            a.toast = None;
            a.cmd(c);
            assert!(
                a.toast
                    .as_ref()
                    .is_some_and(|t| t.0.starts_with("send a message first")),
                "{c}"
            );
        }
    }

    #[test]
    fn rename_and_the_agents_own_titles_name_the_window() {
        let (mut a, s) = able();
        a.cmd("rename The Plan");
        let p = &requests(&s, "session/set_title")[0]["params"];
        assert_eq!(
            (&p["sessionId"], &p["title"]),
            (&json!("s1"), &json!("The Plan"))
        );
        a.feed(json!({"id": 4, "result": {}}));
        assert_eq!(a.stitle, "The Plan");
        a.feed(
            json!({"method": "session/update", "params": {"sessionId": "s1",
            "update": {"sessionUpdate": "session_info_update", "title": "Better"}}}),
        );
        assert_eq!(a.stitle, "Better");
        a.cmd("rename x");
        a.feed(json!({"id": 5, "error": {"message": "no"}}));
        assert!(
            said(&a)
                .iter()
                .any(|t| t.contains("did not name the session: no"))
        );
    }

    #[test]
    fn branch_forks_the_session_and_a_message_waits_for_it() {
        let (mut a, s) = able();
        a.cmd("branch side");
        assert_eq!(requests(&s, "session/fork")[0]["params"]["sessionId"], "s1");
        say(&mut a, "waits");
        assert_eq!(requests(&s, "session/prompt").len(), 1);
        a.feed(json!({"id": 4, "result": {"sessionId": "s2"}}));
        assert_eq!(a.psid, "s2");
        assert_eq!(
            requests(&s, "session/set_title")[0]["params"]["sessionId"],
            "s2"
        );
        assert_eq!(
            requests(&s, "session/prompt")[1]["params"]["sessionId"],
            "s2"
        );
        assert!(said(&a).iter().any(|t| t.contains("/resume s1")));
    }

    #[test]
    fn a_refused_fork_keeps_the_session() {
        let (mut a, s) = able();
        a.cmd("branch");
        a.feed(json!({"id": 4, "error": {"message": "no"}}));
        assert!(
            said(&a)
                .iter()
                .any(|t| t.contains("did not copy the session: no"))
        );
        say(&mut a, "two");
        assert_eq!(
            requests(&s, "session/prompt")[1]["params"]["sessionId"],
            "s1"
        );
    }

    fn aside(a: &mut App, update: Value) {
        a.feed(json!({"method": "session/update",
            "params": {"sessionId": "side", "update": update}}));
    }

    #[test]
    fn a_side_question_runs_read_only_on_a_fork_and_stays_out_of_the_chat() {
        let (mut a, s) = able();
        let before = a.bs.len();
        a.cmd("btw why");
        a.feed(json!({"id": 4, "result": {"sessionId": "side"}}));
        let mode = &requests(&s, "session/set_mode")[0]["params"];
        assert_eq!(
            (&mode["sessionId"], &mode["modeId"]),
            (&json!("side"), &json!("plan"))
        );
        assert_eq!(
            requests(&s, "session/prompt").len(),
            1,
            "not before it is read-only"
        );
        a.feed(json!({"id": 5, "result": {}}));
        assert_eq!(
            requests(&s, "session/prompt")[1]["params"]["sessionId"],
            "side"
        );
        aside(
            &mut a,
            json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "So."}}),
        );
        a.feed(json!({"id": 6, "result": {"stopReason": "end_turn"}}));
        let b = a.btw.as_ref().expect("the window");
        assert!(b.fin && b.full == "So.", "{:?}", b.full);
        assert_eq!(
            requests(&s, "session/close")[0]["params"]["sessionId"],
            "side"
        );
        aside(
            &mut a,
            json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "late"}}),
        );
        assert_eq!(a.bs.len(), before);
    }

    #[test]
    fn a_side_question_gets_no_permission_and_ends_when_it_writes() {
        let (mut a, s) = able();
        a.cmd("btw why");
        a.feed(json!({"id": 4, "result": {"sessionId": "side"}}));
        a.feed(json!({"id": 5, "result": {}}));
        aside(
            &mut a,
            json!({"sessionUpdate": "tool_call", "toolCallId": "r", "kind": "read"}),
        );
        aside(
            &mut a,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "r"}),
        );
        assert!(requests(&s, "session/cancel").is_empty());
        a.feed(
            json!({"id": 90, "method": "session/request_permission", "params": {
            "sessionId": "side", "toolCall": {"toolCallId": "t", "kind": "edit"},
            "options": [{"optionId": "yes", "kind": "allow_once"},
                        {"optionId": "no", "kind": "reject_once"}]}}),
        );
        assert!(a.ask.is_none());
        assert_eq!(outcome(&s, 90)["optionId"], "no");
        aside(
            &mut a,
            json!({"sessionUpdate": "tool_call", "toolCallId": "t", "kind": "execute"}),
        );
        assert_eq!(
            requests(&s, "session/cancel")[0]["params"]["sessionId"],
            "side"
        );
        let b = a.btw.as_ref().expect("the window");
        assert!(b.fin && b.full.contains("may write"), "{:?}", b.full);
    }

    #[test]
    fn a_tool_of_no_kind_ends_a_side_question_as_an_mcp_tool_may_write() {
        let (mut a, s) = able();
        a.cmd("btw why");
        a.feed(json!({"id": 4, "result": {"sessionId": "side"}}));
        a.feed(json!({"id": 5, "result": {}}));
        aside(
            &mut a,
            json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "mcp__db__drop"}),
        );
        assert_eq!(
            requests(&s, "session/cancel")[0]["params"]["sessionId"],
            "side"
        );
    }

    #[test]
    fn without_a_read_only_mode_there_is_no_side_question() {
        let (mut a, s) = agent(0);
        a.feed(json!({"id": 1, "result": {"agentCapabilities":
            {"sessionCapabilities": {"fork": {}}}}}));
        a.feed(json!({"id": 2, "result": {"sessionId": "s1"}}));
        a.cmd("btw why");
        assert!(a.btw.is_none());
        assert!(
            a.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("no read-only copy"))
        );
        assert!(requests(&s, "session/fork").is_empty());
    }

    #[test]
    fn a_mode_given_as_a_config_option_makes_the_side_question_read_only() {
        let (mut a, s) = agent(0);
        a.feed(json!({"id": 1, "result": {"agentCapabilities":
            {"sessionCapabilities": {"fork": {}}}}}));
        a.feed(
            json!({"id": 2, "result": {"sessionId": "s1", "configOptions": [
            {"id": "m", "category": "mode", "options": [{"group": "g",
                "options": [{"value": "read-only"}]}]}]}}),
        );
        a.feed(json!({"id": 3, "result": {"stopReason": "end_turn"}}));
        a.cmd("btw why");
        a.feed(json!({"id": 4, "result": {"sessionId": "side"}}));
        let p = &requests(&s, "session/set_config_option")[0]["params"];
        assert_eq!(
            (&p["configId"], &p["value"]),
            (&json!("m"), &json!("read-only"))
        );
    }
}
