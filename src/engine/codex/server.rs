//! The `codex app-server` session behind the Codex engine: one thread, one turn at a time, kept
//! running between messages. Nothing here waits; answers arrive through [`Server::poll`].

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::cli::advice;
use super::super::{Ev, Pics, Prompt, Reply, one, skill_text, skills, spawn_err, sv};
use super::ask::{self, Question, Request, Verdict};
use super::exec::cfg_model;
use super::history::list_params;
use super::items::{call, changed};
use super::rpc::{Conn, Launch, hello};
use crate::St;
use crate::rules::{self, Places, Rules, Ruling};

mod actions;

use self::actions::{Action, Side};

/// How long the handshake may take before noname gives up on an app-server.
const HANDSHAKE: Duration = Duration::from_secs(30);
/// How long a stopped turn may take to end before the app-server is started anew.
const STOPPING: Duration = Duration::from_secs(10);
/// How long codex may stay silent after it was asked to compact.
const SILENT: Duration = Duration::from_secs(60);
/// The most bytes of a running item's output kept.
const OUTPUT: usize = 8192;

/// What a request noname sent is waiting for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    Init,
    Config,
    Models,
    Last,
    Open,
    Turn,
    Compact,
    Name,
    Fork,
    SideOpen,
    SideTurn,
    Other,
}

/// The message that waits until codex took it.
pub(super) struct Queued {
    text: String,
    imgs: Pics,
    mode: usize,
    t: u64,
    effort: String,
}

impl Queued {
    fn of(p: &Prompt) -> Queued {
        Queued {
            text: p.text.to_string(),
            imgs: p.imgs.to_vec(),
            mode: p.mode,
            t: p.t,
            effort: p.effort.to_string(),
        }
    }

    /// The message as it was sent.
    pub(super) fn prompt(&self) -> Prompt<'_> {
        Prompt {
            text: &self.text,
            imgs: &self.imgs,
            mode: self.mode,
            t: self.t,
            effort: &self.effort,
        }
    }
}

/// The turn that runs.
struct Turn {
    /// The id of its `turn/start` request.
    req: u64,
    /// Its id, once codex named it.
    id: Option<String>,
    /// When the user stopped it; the rest of it is not shown.
    stopped: Option<Instant>,
    /// Since when a compaction codex was asked for has shown no sign of running.
    silent: Option<Instant>,
}

/// An item of the running turn, with what streamed in for it.
#[derive(Default)]
struct Item {
    v: Value,
    out: String,
    done: bool,
}

/// The approval policy, the sandbox as `thread/start` takes it and as `turn/start` does, for the
/// permission mode `mode`. `workspace` are codex's own workspace-write settings. Default and
/// accept edits get the read-only sandbox, so that whatever writes has to ask first.
fn policy(mode: usize, workspace: &Value) -> (&'static str, &'static str, Value) {
    let flag = |k: &str| workspace[k].as_bool().unwrap_or(false);
    match mode {
        2 => ("never", "read-only", json!({"type": "readOnly"})),
        3 => (
            "on-request",
            "workspace-write",
            json!({
                "type": "workspaceWrite",
                "writableRoots": workspace["writable_roots"].as_array().cloned().unwrap_or_default(),
                "networkAccess": flag("network_access"),
                "excludeSlashTmp": flag("exclude_slash_tmp"),
                "excludeTmpdirEnvVar": flag("exclude_tmpdir_env_var"),
            }),
        ),
        4 => (
            "never",
            "danger-full-access",
            json!({"type": "dangerFullAccess"}),
        ),
        _ => ("on-request", "read-only", json!({"type": "readOnly"})),
    }
}

/// Whether the error answer `e` says that app-server does not know the request at all.
fn unknown(e: &Value) -> bool {
    let m = sv(e, "message");
    e["code"] == -32601 || m.contains("unknown variant") || m.contains("Method not found")
}

/// The line for a turn that failed with the error `e`; `said` when part of an answer came.
fn failure(e: &Value, said: bool) -> String {
    let msg = one(&sv(e, "message"), 200);
    let why = match e["codexErrorInfo"].as_str() {
        Some("usageLimitExceeded" | "rateLimitExceeded") => {
            format!("the usage limit is reached ({msg})  ·  send the message again later")
        }
        Some("unauthorized") => {
            format!("you are not signed in ({msg})  ·  run `codex login` in a terminal")
        }
        Some("contextWindowExceeded") => {
            format!("the conversation is too long ({msg})  ·  start a new one with /clear")
        }
        _ => advice("codex", &msg),
    };
    let how = if said {
        "stopped in the middle of the answer"
    } else {
        "did not answer"
    };
    format!("codex {how}: {why}")
}

/// The 5-hour and weekly usage of a rate limit update, when it carries them.
fn limits(p: &Value) -> Vec<Ev> {
    let r = &p["rateLimits"];
    if r["limitId"].as_str().is_some_and(|x| x != "codex") {
        return vec![];
    }
    let (mut h5, mut d7) = (None, None);
    for w in [&r["primary"], &r["secondary"]] {
        let used = w["usedPercent"].as_f64().map(|x| x as f32);
        match w["windowDurationMins"].as_u64() {
            Some(300) => h5 = used,
            Some(10080) => d7 = used,
            _ => {}
        }
    }
    if h5.is_none() && d7.is_none() {
        return vec![];
    }
    vec![Ev::Limits { h5, d7 }]
}

/// The app-server session.
pub(super) struct Server {
    pub(super) launch: Launch,
    conn: Option<Conn>,
    /// When the process was started.
    since: Instant,
    /// Whether this process did the handshake.
    ready: bool,
    /// Whether any process opened a thread; before that, a failure means codex cannot do this.
    worked: bool,
    /// The thread, also before and after its process.
    pub(super) tid: Option<String>,
    /// Whether to continue the latest session of the folder (`-c`).
    pub(super) last: bool,
    /// Whether the thread is open in this process.
    loaded: bool,
    wait: HashMap<u64, Want>,
    pub(super) queued: Option<Queued>,
    turn: Option<Turn>,
    turns: u32,
    mode: usize,
    /// The model picked with `-m` or `/model`.
    pub(super) model: Option<String>,
    /// The model the open thread runs on.
    thread_model: String,
    /// The effort that goes with a message without one, to undo an effort picked before.
    effort: Option<String>,
    /// Whether the thread got an effort, which codex keeps for its next turns.
    sent_effort: bool,
    /// The model and effort last said not to fit.
    unfit: String,
    /// What waits until the thread is open.
    todo: Vec<Action>,
    /// The name the copy asked for gets.
    fork: String,
    side: Option<Side>,
    pub(super) env: Vec<PathBuf>,
    /// Whether the thread knows the environment's skills.
    primed: bool,
    /// The chat a new thread hears with its first message, kept until one gets it.
    pub(super) carry: Option<String>,
    /// Codex's own configuration, as `config/read` gives it.
    config: Value,
    models: Vec<Value>,
    cwd: String,
    items: HashMap<String, Item>,
    /// Questions waiting for an answer, oldest first and shown one at a time.
    asks: VecDeque<Question>,
    /// Whether the first of them is on screen.
    shown: bool,
    /// noname's config folder, where the permission rules are.
    pub(super) cfg: PathBuf,
    /// The broken rules file the chat was told about.
    warned: Option<String>,
    /// The items of the turn a deny rule refused, with that rule.
    denied: HashMap<String, String>,
    /// The tokens the thread used in total, as codex last counted them.
    total: u64,
    /// The tokens of the running turn.
    tok: u64,
    /// Whether the running turn showed any answer text.
    said: bool,
    notes: Vec<Ev>,
    /// Why app-server cannot be used at all, for the engine to take over.
    pub(super) fallback: Option<String>,
}

impl Server {
    /// Reads `-c`, `-r ID` and `-m` from `args`. Codex config flags go to app-server, which
    /// knows no other ones.
    pub(super) fn new(mut launch: Launch, args: &[String]) -> Server {
        let (mut tid, mut last, mut model) = (None, false, None);
        let mut left = vec![];
        let mut it = args.iter();
        while let Some(x) = it.next() {
            match x.as_str() {
                "-c" | "--continue" => last = true,
                "-r" | "--resume" => tid = it.next().cloned(),
                "-m" | "--model" => model = it.next().cloned(),
                "--config" | "--enable" | "--disable" => {
                    launch.args.push(x.clone());
                    launch.args.extend(it.next().cloned());
                }
                "--strict-config" => launch.args.push(x.clone()),
                x if x.starts_with("--config=") => launch.args.push(x.to_string()),
                _ => left.push(x.as_str()),
            }
        }
        let notes = if left.is_empty() {
            vec![]
        } else {
            vec![Ev::Sys(format!(
                "codex app-server does not take {}, so it was left out  ·  set it in codex's config",
                left.join(" ")
            ))]
        };
        Server {
            launch,
            conn: None,
            since: Instant::now(),
            ready: false,
            worked: false,
            primed: last || tid.is_some(),
            tid,
            last,
            loaded: false,
            wait: HashMap::new(),
            queued: None,
            turn: None,
            turns: 0,
            mode: 0,
            model,
            thread_model: String::new(),
            effort: None,
            sent_effort: false,
            unfit: String::new(),
            todo: vec![],
            fork: String::new(),
            side: None,
            env: vec![],
            carry: None,
            config: Value::Null,
            models: vec![],
            cwd: std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            items: HashMap::new(),
            asks: VecDeque::new(),
            shown: false,
            cfg: PathBuf::from(crate::sys::cfgdir()),
            warned: None,
            denied: HashMap::new(),
            total: 0,
            tok: 0,
            said: false,
            notes,
            fallback: None,
        }
    }

    pub(super) fn send(&mut self, p: &Prompt) -> Result<(), String> {
        self.mode = p.mode;
        if self.stuck() || self.conn.as_mut().is_some_and(Conn::exited) {
            self.drop_conn();
        }
        self.queued = Some(Queued::of(p));
        if self.conn.is_some() {
            self.flush();
            return Ok(());
        }
        match Conn::start(&self.launch) {
            Ok(c) => {
                self.conn = Some(c);
                self.since = Instant::now();
                self.ask_for(Want::Init, "initialize", hello());
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound || self.worked => {
                self.queued = None;
                Err(spawn_err("codex", &e))
            }
            Err(e) => {
                self.fallback = Some(crate::sys::why(&e));
                Ok(())
            }
        }
    }

    /// Whether a stopped turn does not end.
    fn stuck(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|t| t.stopped.is_some_and(|s| s.elapsed() > STOPPING))
    }

    pub(super) fn poll(&mut self) -> Vec<Ev> {
        let raw = self.conn.as_mut().map(Conn::received).unwrap_or_default();
        let mut v = std::mem::take(&mut self.notes);
        for e in raw {
            v.extend(self.ingest(e));
            v.append(&mut self.notes);
        }
        if self.conn.is_some() && !self.ready && self.since.elapsed() > HANDSHAKE {
            v.extend(self.ended("it did not answer".into()));
        }
        if self
            .turn
            .as_ref()
            .is_some_and(|t| t.silent.is_some_and(|s| s.elapsed() > SILENT))
        {
            v.extend(self.give_up_compaction());
        }
        v
    }

    /// Ends a compaction that codex never ran.
    fn give_up_compaction(&mut self) -> Vec<Ev> {
        if self.turn.as_ref().is_some_and(|t| t.stopped.is_some()) {
            self.turn = None;
            self.flush();
            return vec![];
        }
        let limit = SILENT.as_secs();
        self.fail(format!(
            "codex did not start compacting within {limit} s  ·  try /compact again"
        ))
    }

    pub(super) fn ingest(&mut self, e: Value) -> Vec<Ev> {
        if e["_eof"] == true {
            let why = self.conn.as_ref().map(Conn::last_error).unwrap_or_default();
            return self.ended(why);
        }
        if let Some(n) = e["_note"].as_str() {
            return vec![Ev::Sys(n.to_string())];
        }
        let method = sv(&e, "method");
        match (e.get("id").cloned(), method.is_empty()) {
            (Some(id), true) => match id.as_u64() {
                Some(n) => self.response(n, &e),
                None => vec![],
            },
            (Some(id), false) => self.request(id, &method, &e["params"]),
            (None, false) => self.notify(&method, &e["params"]),
            (None, true) => vec![],
        }
    }

    /// The process is gone or unusable, with `why`.
    fn ended(&mut self, why: String) -> Vec<Ev> {
        let busy = self.busy();
        self.drop_conn();
        if !self.worked {
            self.fallback = Some(if why.is_empty() {
                "it ended right away".to_string()
            } else {
                why
            });
            return vec![];
        }
        let mut v = self.drop_todo(&why);
        if !busy {
            return v;
        }
        let why = if why.is_empty() {
            why
        } else {
            format!(" ({why})")
        };
        v.extend(self.fail(format!(
            "codex app-server stopped{why}  ·  send the message again"
        )));
        v
    }

    /// Whether the user waits for something.
    fn busy(&self) -> bool {
        self.queued.is_some()
            || self.compacting()
            || self.turn.as_ref().is_some_and(|t| t.stopped.is_none())
    }

    /// Ends the message the user waits for with the line `m`.
    fn fail(&mut self, m: String) -> Vec<Ev> {
        self.queued = None;
        self.todo.clear();
        self.turn = None;
        self.asks.clear();
        self.shown = false;
        vec![Ev::Err(m), Ev::Failed, Ev::Done]
    }

    /// Ends the process; the thread and a waiting message stay.
    pub(super) fn drop_conn(&mut self) {
        self.conn = None;
        self.ready = false;
        self.loaded = false;
        self.wait.clear();
        self.turn = None;
        self.items.clear();
        self.denied.clear();
        self.warned = None;
        self.asks.clear();
        self.shown = false;
        self.total = 0;
        if self.side.take().is_some() {
            self.notes
                .push(Ev::SideEnd(Some("codex was restarted".into())));
        }
    }

    fn ask_for(&mut self, w: Want, method: &str, params: Value) -> u64 {
        let Some(c) = &mut self.conn else {
            return 0;
        };
        let id = c.request(method, params);
        self.wait.insert(id, w);
        id
    }

    fn reply(&mut self, id: &Value, result: Value) {
        if let Some(c) = &mut self.conn {
            c.reply(id, result);
        }
    }

    /// Starts, resumes or looks for the thread once the handshake is done.
    fn open(&mut self) {
        let (approval, sandbox, _) = policy(self.mode, &Value::Null);
        let mut p = json!({
            "cwd": self.cwd,
            "approvalPolicy": approval,
            "approvalsReviewer": "user",
            "sandbox": sandbox,
        });
        if let Some(m) = &self.model {
            p["model"] = json!(m);
        }
        match &self.tid {
            Some(id) => {
                p["threadId"] = json!(id);
                p["excludeTurns"] = json!(true);
                self.ask_for(Want::Open, "thread/resume", p);
            }
            None => {
                self.ask_for(Want::Open, "thread/start", p);
            }
        }
    }

    /// What `q` sends to codex: the text, with the skills and the kept chat for a new thread,
    /// and the images.
    fn input(&self, q: &Queued) -> Vec<Value> {
        let mut pre = vec![];
        if !q.text.starts_with('/') {
            let sk = skills(&self.env);
            if !self.primed && !sk.is_empty() {
                pre.push(skill_text(&sk));
            }
            pre.extend(self.carry.clone());
        }
        pre.push(q.text.clone());
        let mut v = vec![json!({"type": "text", "text": pre.join("\n\n---\n\n")})];
        v.extend(q.imgs.iter().map(|(mime, b)| {
            json!({"type": "image", "url": format!("data:{mime};base64,{}", crate::img::b64(b))})
        }));
        v
    }

    /// Starts the turn of the waiting message once the thread is open and no turn runs.
    fn flush(&mut self) {
        self.run_todo();
        let settling = self
            .wait
            .values()
            .any(|w| matches!(w, Want::Config | Want::Open | Want::Fork));
        if !self.loaded || settling || self.turn.is_some() {
            return;
        }
        let (Some(tid), Some(q)) = (&self.tid, &self.queued) else {
            return;
        };
        let (approval, _, sandbox) = policy(self.mode, &self.config["sandbox_workspace_write"]);
        let mut p = json!({
            "threadId": tid,
            "input": self.input(q),
            "approvalPolicy": approval,
            "approvalsReviewer": "user",
            "sandboxPolicy": sandbox,
        });
        if let Some(m) = &self.model {
            p["model"] = json!(m);
        }
        let effort = Some(q.effort.clone())
            .filter(|e| !e.is_empty())
            .or_else(|| self.effort.clone());
        if let Some(e) = effort {
            if self.takes(&e) {
                p["effort"] = json!(e);
                self.sent_effort = true;
            } else {
                let said = format!("{} does not take effort {e}", self.model());
                if self.unfit != said {
                    self.notes
                        .push(Ev::Sys(format!("codex: {said}, asked without it")));
                    self.unfit = said;
                }
            }
        }
        self.turns += 1;
        self.tok = 0;
        self.said = false;
        self.items.clear();
        self.denied.clear();
        let req = self.ask_for(Want::Turn, "turn/start", p);
        self.turn = Some(Turn {
            req,
            id: None,
            stopped: None,
            silent: None,
        });
    }

    fn response(&mut self, id: u64, v: &Value) -> Vec<Ev> {
        let Some(w) = self.wait.remove(&id) else {
            return vec![];
        };
        if matches!(
            w,
            Want::Compact | Want::Name | Want::Fork | Want::SideOpen | Want::SideTurn
        ) {
            return self.done(w, id, v);
        }
        if let Some(e) = v.get("error") {
            let m = one(&sv(e, "message"), 200);
            return match w {
                Want::Init | Want::Open if !self.worked && (w == Want::Init || unknown(e)) => {
                    self.drop_conn();
                    self.fallback = Some(m);
                    vec![]
                }
                Want::Init => self.ended(m),
                Want::Open => {
                    let what = match &self.tid {
                        Some(t) => format!(
                            "codex cannot resume session {t}: {m}  ·  /clear starts a new one"
                        ),
                        None => format!("codex did not start a session: {m}  ·  send it again"),
                    };
                    let busy = self.busy();
                    self.drop_conn();
                    let mut v = self.drop_todo(&m);
                    if busy {
                        v.extend(self.fail(what));
                    }
                    v
                }
                Want::Turn if self.turn.as_ref().is_some_and(|t| t.req == id) => {
                    let stopped = self.turn.take().is_some_and(|t| t.stopped.is_some());
                    if stopped {
                        self.flush();
                        return vec![];
                    }
                    self.fail(format!(
                        "the message was not sent: codex: {m}  ·  send it again"
                    ))
                }
                Want::Config => {
                    self.flush();
                    vec![]
                }
                Want::Last => {
                    self.open();
                    vec![]
                }
                _ => vec![],
            };
        }
        let r = &v["result"];
        match w {
            Want::Init => {
                self.ready = true;
                if let Some(c) = &mut self.conn {
                    c.initialized();
                }
                let cwd = self.cwd.clone();
                self.ask_for(Want::Config, "config/read", json!({"cwd": cwd}));
                self.ask_for(Want::Models, "model/list", json!({}));
                if self.last && self.tid.is_none() {
                    self.ask_for(Want::Last, "thread/list", list_params(&cwd, 1));
                } else {
                    self.open();
                }
                vec![]
            }
            Want::Config => {
                self.config = r["config"].clone();
                self.flush();
                vec![]
            }
            Want::Models => {
                self.models = r["data"].as_array().cloned().unwrap_or_default();
                vec![]
            }
            Want::Last => {
                if let Some(id) = r["data"][0]["id"].as_str() {
                    self.tid = Some(id.to_string());
                    self.primed = true;
                }
                self.open();
                vec![]
            }
            Want::Open => self.opened(r),
            Want::Turn => {
                let Some(t) = self.turn.as_mut().filter(|t| t.req == id) else {
                    return vec![];
                };
                t.id = r["turn"]["id"].as_str().map(String::from);
                let stopped = t.stopped.is_some();
                self.carry = None;
                self.primed = true;
                if stopped {
                    self.interrupt();
                } else {
                    self.queued = None;
                }
                vec![]
            }
            _ => vec![],
        }
    }

    fn opened(&mut self, r: &Value) -> Vec<Ev> {
        let Some(id) = r["thread"]["id"].as_str() else {
            return self.ended("it did not name the session".into());
        };
        self.tid = Some(id.to_string());
        self.last = false;
        self.loaded = true;
        self.worked = true;
        self.thread_model = sv(r, "model");
        let mut v = vec![];
        if self.model.is_none() && !self.thread_model.is_empty() {
            v.push(Ev::Model(self.thread_model.clone()));
        }
        let name = sv(&r["thread"], "name");
        if !name.is_empty() {
            v.push(Ev::Title(name));
        }
        self.flush();
        v
    }

    fn interrupt(&mut self) {
        let turn = self.turn.as_ref().and_then(|t| t.id.clone());
        if let (Some(thread), Some(turn)) = (self.tid.clone(), turn) {
            self.ask_for(
                Want::Other,
                "turn/interrupt",
                json!({"threadId": thread, "turnId": turn}),
            );
        }
    }

    /// Whether `p` belongs to the running turn, which the user still wants to see.
    fn current(&self, p: &Value) -> bool {
        self.turn.as_ref().is_some_and(|t| {
            t.stopped.is_none() && t.id.as_deref().is_none_or(|id| p["turnId"] == id)
        })
    }

    fn key(&self, item: &str) -> String {
        format!("cx{}.{item}", self.turns)
    }

    fn notify(&mut self, method: &str, p: &Value) -> Vec<Ev> {
        if self.of_side(p) {
            return self.side_event(method, p);
        }
        let thread = p["threadId"].as_str();
        let of_a_subagent = thread.is_some_and(|t| Some(t) != self.tid.as_deref());
        if of_a_subagent {
            return vec![];
        }
        if (method == "turn/started" || method.starts_with("item/"))
            && let Some(t) = &mut self.turn
        {
            t.silent = None;
        }
        match method {
            "account/rateLimits/updated" => limits(p),
            "thread/name/updated" => p["threadName"]
                .as_str()
                .map(|n| Ev::Title(n.to_string()))
                .into_iter()
                .collect(),
            "serverRequest/resolved" => self.resolved(&p["requestId"]),
            "warning" | "guardianWarning" => {
                vec![Ev::Sys(format!("codex: {}", one(&sv(p, "message"), 200)))]
            }
            "configWarning" => {
                vec![Ev::Sys(format!("codex: {}", one(&sv(p, "summary"), 200)))]
            }
            "model/rerouted" => vec![Ev::Model(sv(p, "toModel"))],
            "thread/tokenUsage/updated" => self.count(&p["tokenUsage"]),
            "turn/started" => {
                let id = p["turn"]["id"].as_str().map(String::from);
                if let Some(t) = self.turn.as_mut().filter(|t| t.id.is_none()) {
                    t.id = id;
                    if t.stopped.is_some() {
                        self.interrupt();
                    }
                }
                vec![]
            }
            "turn/completed" => self.completed(&p["turn"]),
            _ if !self.current(p) => vec![],
            "error" if p["willRetry"] == true => vec![Ev::Retry {
                why: one(&sv(&p["error"], "message"), 120),
                ms: 0,
            }],
            "turn/plan/updated" => vec![Ev::Todo(
                p["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|s| {
                        let st = match sv(s, "status").as_str() {
                            "completed" => 2,
                            "inProgress" => 1,
                            _ => 0,
                        };
                        (st, sv(s, "step"))
                    })
                    .collect(),
            )],
            "item/started" | "item/completed" => self.item(&p["item"], method == "item/completed"),
            "item/agentMessage/delta" | "item/plan/delta" => {
                self.said = true;
                vec![
                    Ev::Stream { start: false },
                    Ev::Delta {
                        key: self.key(&sv(p, "itemId")),
                        text: sv(p, "delta"),
                        done: false,
                    },
                ]
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                self.thought(&sv(p, "itemId"), &sv(p, "delta"))
            }
            "item/reasoning/summaryPartAdded" => self.thought(&sv(p, "itemId"), "\n\n"),
            "item/commandExecution/outputDelta" => self.output(&sv(p, "itemId"), &sv(p, "delta")),
            "item/fileChange/patchUpdated" => {
                let id = sv(p, "itemId");
                let it = self.items.entry(id.clone()).or_default();
                it.v["changes"] = p["changes"].clone();
                self.tool(&id)
            }
            _ => vec![],
        }
    }

    /// Adds `delta` to the thinking of item `id` and shows it.
    fn thought(&mut self, id: &str, delta: &str) -> Vec<Ev> {
        let it = self.items.entry(id.to_string()).or_default();
        it.out.push_str(delta);
        let text = it.out.trim().replace("**", "");
        if text.is_empty() {
            return vec![];
        }
        vec![
            Ev::Stream { start: false },
            Ev::Msg {
                key: self.key(id),
                think: true,
                text,
            },
        ]
    }

    /// Adds the output `delta` of a running command and shows its end.
    fn output(&mut self, id: &str, delta: &str) -> Vec<Ev> {
        let it = self.items.entry(id.to_string()).or_default();
        it.out.push_str(delta);
        if it.out.len() > 2 * OUTPUT {
            let mut cut = it.out.len() - OUTPUT;
            while !it.out.is_char_boundary(cut) {
                cut += 1;
            }
            it.out.drain(..cut);
        }
        self.tool(id)
    }

    /// The tool block of item `id`.
    fn tool(&self, id: &str) -> Vec<Ev> {
        let Some(it) = self.items.get(id) else {
            return vec![];
        };
        match call(&it.v, it.done, &it.out, &self.cwd) {
            Some(mut call) => {
                if let Some(rule) = self.denied.get(id) {
                    call.st = St::Err;
                    call.sum = format!("denied by your rule {rule}");
                }
                vec![Ev::Call {
                    key: self.key(id),
                    call,
                }]
            }
            None => vec![],
        }
    }

    fn item(&mut self, it: &Value, done: bool) -> Vec<Ev> {
        let id = sv(it, "id");
        let mut v = vec![Ev::Stream { start: false }];
        match sv(it, "type").as_str() {
            "agentMessage" | "plan" if done => {
                let text = sv(it, "text");
                if !text.trim().is_empty() {
                    self.said = true;
                    v.push(Ev::Msg {
                        key: self.key(&id),
                        think: false,
                        text,
                    });
                }
            }
            "reasoning" if done => {
                let parts = ["summary", "content"]
                    .iter()
                    .filter_map(|k| it[*k].as_array())
                    .find(|a| !a.is_empty());
                let text = parts
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n\n")
                    .replace("**", "");
                if !text.trim().is_empty() {
                    v.push(Ev::Msg {
                        key: self.key(&id),
                        think: true,
                        text: text.trim().to_string(),
                    });
                }
            }
            "contextCompaction" if done => {
                v.push(Ev::Sys("codex compacted the conversation".into()));
            }
            "agentMessage" | "plan" | "reasoning" | "userMessage" => {}
            _ => {
                let kept = self.items.entry(id.clone()).or_default();
                kept.v = it.clone();
                kept.done = done;
                v.extend(self.tool(&id));
            }
        }
        v
    }

    /// Counts the tokens of the turn and reports how full the context is.
    fn count(&mut self, usage: &Value) -> Vec<Ev> {
        let total = usage["total"]["totalTokens"].as_u64().unwrap_or(0);
        let last = usage["last"]["totalTokens"].as_u64();
        if total > self.total && self.turn.is_some() {
            self.tok = self.tok.saturating_add(last.unwrap_or(0));
        }
        self.total = total;
        last.map(|used| Ev::Context {
            used: Some(used),
            window: usage["modelContextWindow"].as_u64(),
        })
        .into_iter()
        .collect()
    }

    fn completed(&mut self, turn: &Value) -> Vec<Ev> {
        let ours = self
            .turn
            .as_ref()
            .is_some_and(|t| t.id.as_deref().is_none_or(|id| turn["id"] == id));
        if !ours {
            return vec![];
        }
        let stopped = self.turn.take().is_some_and(|t| t.stopped.is_some());
        let mut v = vec![];
        if std::mem::take(&mut self.shown) {
            v.push(Ev::Withdraw);
        }
        self.asks.clear();
        if stopped {
            self.flush();
            return v;
        }
        let failed = turn["status"] == "failed";
        if failed {
            v.push(Ev::Err(failure(&turn["error"], self.said)));
        }
        if self.tok > 0 {
            v.push(Ev::Recap {
                tok: self.tok,
                secs: None,
            });
        }
        if failed {
            v.push(Ev::Failed);
        }
        v.push(Ev::Done);
        v
    }

    fn request(&mut self, id: Value, method: &str, p: &Value) -> Vec<Ev> {
        if self.of_side(p) {
            self.refuse_side(id, method, p);
            return vec![];
        }
        let files = self
            .items
            .get(&sv(p, "itemId"))
            .map(|i| changed(&i.v))
            .unwrap_or_default();
        match ask::read(id.clone(), method, p, &files, &self.cwd) {
            Request::Question(q) => {
                if !self.turn.as_ref().is_some_and(|t| t.stopped.is_none()) {
                    self.reply(&q.id, q.cancel());
                    return vec![];
                }
                self.asks.push_back(q);
                if self.shown { vec![] } else { self.present() }
            }
            Request::Refuse { reply, what } => {
                match reply {
                    Ok(r) => self.reply(&id, r),
                    Err(why) => {
                        if let Some(c) = &mut self.conn {
                            c.refuse(&id, &why);
                        }
                    }
                }
                vec![Ev::Sys(format!(
                    "{what}, which noname cannot show, so it was refused"
                ))]
            }
        }
    }

    fn places(&self) -> Places {
        Places {
            cfg: self.cfg.clone(),
            cwd: PathBuf::from(&self.cwd),
        }
    }

    /// The chat line or block that says that `rule` denied the question about the item `item`.
    fn refused(&mut self, item: &str, text: &str, rule: &str) -> Vec<Ev> {
        self.denied.insert(item.to_string(), rule.to_string());
        let block = self.tool(item);
        if block.is_empty() {
            vec![Ev::Sys(format!(
                "denied by your rule {rule}: {}",
                one(text, 120)
            ))]
        } else {
            block
        }
    }

    /// Puts the next question that needs the user on screen; the ones the gate decides are
    /// answered on the way.
    fn present(&mut self) -> Vec<Ev> {
        let mut out = vec![];
        while let Some(mut q) = self.asks.pop_front() {
            let mut rules = Rules::load(&self.places());
            if q.sh {
                rules = rules.in_sh();
            }
            if let Some(m) = rules.broken()
                && self.warned.as_deref() != Some(m)
            {
                self.warned = Some(m.to_string());
                out.push(Ev::Reply(format!("**permissions:** {m}")));
            }
            let answer = match ask::gate(self.mode, &q.about, &q.wants, &rules) {
                Verdict::Allow => 'y',
                Verdict::Deny => 'n',
                Verdict::Denied(rule) => {
                    out.extend(self.refused(&q.item, &q.text, &rule));
                    'n'
                }
                Verdict::Ask => {
                    let mode = rules.mode(self.mode);
                    q.save = rules.offer(&q.wants, mode);
                    q.insisted = matches!(rules.judge(&q.wants, mode), Ruling::Ask(_));
                    out.push(if q.save.is_empty() {
                        Ev::Ask(q.text.clone())
                    } else {
                        Ev::AskRule(q.text.clone(), q.save.clone())
                    });
                    self.shown = true;
                    self.asks.push_front(q);
                    break;
                }
            };
            self.reply(&q.id, q.reply(answer));
        }
        out
    }

    pub(super) fn answer(&mut self, mut c: char) -> Vec<Ev> {
        if !std::mem::take(&mut self.shown) {
            return vec![];
        }
        let mut out = vec![];
        if let Some(q) = self.asks.pop_front() {
            if c == 'p' && !q.save.is_empty() {
                if let Err(m) = rules::remember(&self.places(), &q.save) {
                    let m = format!("**permissions:** the rule was not saved: {m}");
                    out.push(Ev::Reply(m));
                }
                c = 'y';
            }
            // codex would not ask again, past what the ask rule says
            if c == 'a' && q.insisted {
                c = 'y';
            }
            self.reply(&q.id, q.reply(c));
        }
        out.extend(self.present());
        out
    }

    /// Codex settled the request `id` itself.
    fn resolved(&mut self, id: &Value) -> Vec<Ev> {
        let Some(at) = self.asks.iter().position(|q| &q.id == id) else {
            return vec![];
        };
        self.asks.remove(at);
        if at > 0 || !std::mem::take(&mut self.shown) {
            return vec![];
        }
        let mut v = vec![Ev::Withdraw];
        v.extend(self.present());
        v
    }

    pub(super) fn set_mode(&mut self, m: usize) {
        self.mode = m;
    }

    /// Ends the running turn; what still comes of it is not shown.
    pub(super) fn stop(&mut self) {
        self.queued = None;
        self.todo.retain(|a| !matches!(a, Action::Compact));
        while let Some(q) = self.asks.pop_front() {
            self.reply(&q.id, q.cancel());
        }
        self.shown = false;
        if let Some(t) = self.turn.as_mut().filter(|t| t.stopped.is_none()) {
            t.stopped = Some(Instant::now());
            self.interrupt();
        }
    }

    /// Forgets the thread and its process.
    pub(super) fn reset(&mut self) {
        self.drop_conn();
        self.tid = None;
        self.last = false;
        self.primed = false;
        self.carry = None;
        self.queued = None;
        self.todo.clear();
        self.sent_effort = false;
        self.effort = None;
    }

    /// Continues with thread `id`.
    pub(super) fn resume(&mut self, id: &str) {
        self.reset();
        self.tid = Some(id.to_string());
        self.primed = true;
    }

    /// Continues with `tid`, the thread a rewind cut.
    pub(super) fn rewound(&mut self, tid: Option<String>) {
        self.drop_conn();
        self.primed = tid.is_some();
        self.tid = tid;
        self.last = false;
        self.todo.clear();
    }

    pub(super) fn model(&self) -> String {
        match &self.model {
            Some(m) => m.clone(),
            None if !self.thread_model.is_empty() => self.thread_model.clone(),
            None => cfg_model(),
        }
    }

    /// The entry of the model the next message runs on in codex's model list.
    fn listed(&self) -> Option<&Value> {
        let now = self.model();
        self.models.iter().find(|m| m["model"] == now.as_str())
    }

    /// The model codex would use without a pick in noname.
    fn default_model(&self) -> Option<String> {
        Some(cfg_model()).filter(|m| m != "codex").or_else(|| {
            let d = self.models.iter().find(|m| m["isDefault"] == true)?;
            d["model"].as_str().map(String::from)
        })
    }

    /// The efforts the model list names for the running model, `None` when it does not list it.
    fn efforts(&self) -> Option<Vec<String>> {
        let l = self.listed()?["supportedReasoningEfforts"].as_array()?;
        Some(
            l.iter()
                .filter_map(|e| e["reasoningEffort"].as_str().map(String::from))
                .collect(),
        )
    }

    /// Whether the running model takes the effort `e`, as far as codex says.
    fn takes(&self, e: &str) -> bool {
        self.efforts().is_none_or(|l| l.iter().any(|x| x == e))
    }

    /// The levels to pick from; codex's usual ones until it listed its models.
    pub(super) fn effort_levels(&self) -> Vec<String> {
        self.efforts()
            .unwrap_or_else(|| ["low", "medium", "high"].map(String::from).to_vec())
    }

    /// Codex keeps the last effort of a thread, so a message without one goes with the default
    /// again.
    pub(super) fn effort_changed(&mut self) {
        self.effort = if std::mem::take(&mut self.sent_effort) {
            self.config["model_reasoning_effort"]
                .as_str()
                .or_else(|| self.listed()?["defaultReasoningEffort"].as_str())
                .map(String::from)
        } else {
            None
        };
    }

    pub(super) fn command(&mut self, c: &str, arg: &str) -> Reply {
        match c {
            "model" => {
                let pick = match arg {
                    "" | "default" => self.default_model(),
                    m => Some(m.to_string()),
                };
                self.model = pick.clone();
                Reply::Model(pick.unwrap_or_else(|| self.model()))
            }
            _ => Reply::Unknown,
        }
    }

    /// Makes the handshake look overdue.
    #[cfg(test)]
    pub(super) fn expire(&mut self) {
        self.since = Instant::now()
            .checked_sub(HANDSHAKE * 2)
            .expect("the machine runs for a minute");
    }

    /// Makes a silent compaction look overdue.
    #[cfg(test)]
    pub(super) fn expire_compaction(&mut self) {
        if let Some(t) = self.turn.as_mut().filter(|t| t.silent.is_some()) {
            t.silent = Instant::now().checked_sub(SILENT * 2);
        }
    }

    /// The output of a test connection and the folder of its thread.
    #[cfg(test)]
    pub(super) fn connect(&mut self, out: impl std::io::Write + Send + 'static, cwd: &str) {
        self.conn = Some(Conn::to(out));
        self.cwd = cwd.to_string();
        self.ask_for(Want::Init, "initialize", hello());
    }
}
