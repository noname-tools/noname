//! noname's own session commands on the app-server: compacting, naming and copying the thread,
//! and side questions on a fork that is thrown away. They wait until the thread is open.

use serde_json::{Value, json};

use super::super::ask::{self, Request};
use super::super::rpc::{Conn, hello};
use super::{Ev, Server, Turn, Want, one, spawn_err, sv};

/// What waits until the thread is open.
pub(super) enum Action {
    Compact,
    Name(String),
    Fork(String),
    Btw { q: String, effort: String },
}

/// The side question that runs on its own thread.
pub(super) struct Side {
    /// The id of the request that opens its thread.
    req: u64,
    thread: Option<String>,
    turn: Option<String>,
    q: String,
    effort: String,
    /// Whether any of the answer came.
    said: bool,
}

impl Server {
    fn act(&mut self, a: Action) -> Result<(), String> {
        if self.stuck() || self.conn.as_mut().is_some_and(Conn::exited) {
            self.drop_conn();
        }
        if self.conn.is_none() {
            let c = Conn::start(&self.launch).map_err(|e| spawn_err("codex", &e))?;
            self.conn = Some(c);
            self.since = std::time::Instant::now();
            self.ask_for(Want::Init, "initialize", hello());
        }
        self.todo.push(a);
        self.run_todo();
        Ok(())
    }

    /// Summarizes the thread, which runs like a turn.
    pub(in super::super) fn compact(&mut self, keep: &str) -> Result<(), String> {
        if !self.primed {
            return Err("nothing to compact yet".into());
        }
        if !keep.is_empty() {
            self.notes.push(Ev::Sys(
                "codex takes no note of what to keep, it summarizes on its own".into(),
            ));
        }
        self.act(Action::Compact)
    }

    pub(in super::super) fn rename(&mut self, name: &str) -> Result<(), String> {
        if self.tid.is_none() {
            return Err("nothing to name yet, send a message first".into());
        }
        self.act(Action::Name(name.to_string()))
    }

    pub(in super::super) fn branch(&mut self, name: &str) -> Result<(), String> {
        if !self.primed || self.tid.is_none() {
            return Err("nothing to branch yet".into());
        }
        self.act(Action::Fork(name.to_string()))
    }

    pub(in super::super) fn btw(&mut self, q: &str, effort: &str) -> Result<(), String> {
        self.btw_close();
        self.act(Action::Btw {
            q: q.to_string(),
            effort: effort.to_string(),
        })
    }

    /// Gives up the side question; its thread goes.
    pub(in super::super) fn btw_close(&mut self) {
        self.todo.retain(|a| !matches!(a, Action::Btw { .. }));
        let Some(s) = self.side.take() else {
            return;
        };
        if let Some(thread) = s.thread {
            if let Some(turn) = s.turn {
                self.ask_for(
                    Want::Other,
                    "turn/interrupt",
                    json!({"threadId": thread, "turnId": turn}),
                );
            }
            self.unsubscribe(&thread);
        }
    }

    fn unsubscribe(&mut self, thread: &str) {
        self.ask_for(
            Want::Other,
            "thread/unsubscribe",
            json!({"threadId": thread}),
        );
    }

    /// Whether a compaction waits for the thread to open.
    pub(in super::super) fn compacting(&self) -> bool {
        self.todo.iter().any(|a| matches!(a, Action::Compact))
    }

    /// Gives up what waits for a thread that does not open, and says so with `why`. A compaction
    /// is a turn and fails as one.
    pub(in super::super) fn drop_todo(&mut self, why: &str) -> Vec<Ev> {
        let why = if why.is_empty() {
            "codex app-server stopped"
        } else {
            why
        };
        std::mem::take(&mut self.todo)
            .into_iter()
            .filter_map(|a| match a {
                Action::Compact => None,
                Action::Name(_) => Some(Ev::Sys(format!(
                    "codex did not name the session: {why}  ·  try /rename again"
                ))),
                Action::Fork(_) => Some(Ev::Sys(format!(
                    "codex did not copy the session: {why}  ·  try /branch again"
                ))),
                Action::Btw { .. } => Some(Ev::SideEnd(Some(why.to_string()))),
            })
            .collect()
    }

    /// Runs what waited for the thread.
    pub(super) fn run_todo(&mut self) {
        let settling = self
            .wait
            .values()
            .any(|w| matches!(w, Want::Config | Want::Open | Want::Fork));
        if !self.loaded || settling {
            return;
        }
        let Some(tid) = self.tid.clone() else {
            return;
        };
        for a in std::mem::take(&mut self.todo) {
            match a {
                // a stopped turn has to end first, or its end would be taken for this one
                Action::Compact if self.turn.is_some() => self.todo.push(Action::Compact),
                Action::Compact => {
                    self.turns += 1;
                    self.tok = 0;
                    self.said = false;
                    self.items.clear();
                    let req = self.ask_for(
                        Want::Compact,
                        "thread/compact/start",
                        json!({"threadId": tid}),
                    );
                    self.turn = Some(Turn {
                        req,
                        id: None,
                        stopped: None,
                        silent: Some(std::time::Instant::now()),
                    });
                }
                Action::Name(name) => {
                    self.ask_for(
                        Want::Name,
                        "thread/name/set",
                        json!({"threadId": tid, "name": name}),
                    );
                }
                Action::Fork(name) => {
                    let (approval, sandbox, _) = super::policy(self.mode, &Value::Null);
                    let mut p = json!({
                        "threadId": tid,
                        "cwd": self.cwd,
                        "approvalPolicy": approval,
                        "approvalsReviewer": "user",
                        "sandbox": sandbox,
                        "excludeTurns": true,
                    });
                    if let Some(m) = &self.model {
                        p["model"] = json!(m);
                    }
                    self.fork = name;
                    self.ask_for(Want::Fork, "thread/fork", p);
                }
                Action::Btw { q, effort } => self.open_side(&tid, q, effort),
            }
        }
    }

    /// Opens the thread of a side question: a fork of the session that can neither write nor ask.
    fn open_side(&mut self, tid: &str, q: String, effort: String) {
        let mut p = json!({
            "cwd": self.cwd,
            "approvalPolicy": "never",
            "sandbox": "read-only",
            "ephemeral": true,
        });
        if let Some(m) = &self.model {
            p["model"] = json!(m);
        }
        // a thread without a turn has nothing on disk to fork
        let method = if self.primed {
            p["threadId"] = json!(tid);
            p["excludeTurns"] = json!(true);
            "thread/fork"
        } else {
            "thread/start"
        };
        let req = self.ask_for(Want::SideOpen, method, p);
        self.side = Some(Side {
            req,
            thread: None,
            turn: None,
            q,
            effort,
            said: false,
        });
    }

    /// Ends the side question, with why it has no full answer.
    pub(super) fn end_side(&mut self, why: Option<String>) -> Vec<Ev> {
        let Some(s) = self.side.take() else {
            return vec![];
        };
        if let Some(thread) = s.thread {
            self.unsubscribe(&thread);
        }
        vec![Ev::SideEnd(why)]
    }

    /// The answer to a request of this module.
    pub(super) fn done(&mut self, w: Want, id: u64, v: &Value) -> Vec<Ev> {
        let error = v.get("error").map(|e| one(&sv(e, "message"), 200));
        let r = &v["result"];
        match (w, error) {
            (Want::Compact, Some(m)) if self.turn.as_ref().is_some_and(|t| t.req == id) => {
                self.fail(format!("codex did not compact: {m}  ·  try /compact again"))
            }
            (Want::Compact, None) => {
                let turn = self.turn.as_mut().filter(|t| t.req == id);
                if let Some(t) = turn.filter(|t| t.silent.is_some()) {
                    t.silent = Some(std::time::Instant::now());
                }
                vec![]
            }
            (Want::Name, Some(m)) => vec![Ev::Sys(format!(
                "codex did not name the session: {m}  ·  try /rename again"
            ))],
            (Want::Fork, Some(m)) => {
                self.flush();
                vec![Ev::Sys(format!(
                    "codex did not copy the session: {m}  ·  try /branch again"
                ))]
            }
            (Want::Fork, None) => self.forked(r),
            (Want::SideOpen, error) => self.side_opened(id, r, error),
            (Want::SideTurn, Some(m)) => self.end_side(Some(m)),
            (Want::SideTurn, None) => {
                if let Some(s) = &mut self.side {
                    s.turn = s
                        .turn
                        .take()
                        .or_else(|| r["turn"]["id"].as_str().map(String::from));
                }
                vec![]
            }
            _ => vec![],
        }
    }

    fn forked(&mut self, r: &Value) -> Vec<Ev> {
        let name = std::mem::take(&mut self.fork);
        let (Some(new), Some(from)) = (r["thread"]["id"].as_str(), self.tid.clone()) else {
            self.flush();
            return vec![Ev::Sys(
                "codex did not copy the session: it named no new one  ·  try /branch again".into(),
            )];
        };
        self.tid = Some(new.to_string());
        self.total = 0;
        self.unsubscribe(&from);
        let mut v = vec![];
        if name.is_empty() {
            let kept = sv(&r["thread"], "name");
            if !kept.is_empty() {
                v.push(Ev::Title(kept));
            }
        } else {
            self.todo.push(Action::Name(name));
        }
        v.push(Ev::Branched { from });
        self.flush();
        v
    }

    fn side_opened(&mut self, id: u64, r: &Value, error: Option<String>) -> Vec<Ev> {
        let thread = r["thread"]["id"].as_str().map(String::from);
        if self.side.as_ref().is_none_or(|s| s.req != id) {
            // the question was given up meanwhile
            if let Some(t) = thread {
                self.unsubscribe(&t);
            }
            return vec![];
        }
        let Some(thread) = thread else {
            let why = error.unwrap_or_else(|| "codex opened no thread for it".into());
            return self.end_side(Some(why));
        };
        let Some(s) = &mut self.side else {
            return vec![];
        };
        s.thread = Some(thread.clone());
        let mut p = json!({
            "threadId": thread,
            "input": [{"type": "text", "text": format!(
                "Side question, answer briefly in 1-3 sentences without tools: {}",
                s.q
            )}],
            "approvalPolicy": "never",
            "sandboxPolicy": {"type": "readOnly"},
        });
        let effort = Some(s.effort.clone()).filter(|e| !e.is_empty());
        if let Some(e) = effort.filter(|e| self.takes(e)) {
            p["effort"] = json!(e);
        }
        self.ask_for(Want::SideTurn, "turn/start", p);
        vec![]
    }

    /// Whether `p` is about the thread of the side question.
    pub(super) fn of_side(&self, p: &Value) -> bool {
        self.side
            .as_ref()
            .is_some_and(|s| s.thread.is_some() && s.thread.as_deref() == p["threadId"].as_str())
    }

    /// A notification about the thread of the side question.
    pub(super) fn side_event(&mut self, method: &str, p: &Value) -> Vec<Ev> {
        let Some(s) = &mut self.side else {
            return vec![];
        };
        match method {
            "turn/started" => {
                s.turn = p["turn"]["id"].as_str().map(String::from);
                vec![]
            }
            "item/agentMessage/delta" => {
                s.said = true;
                vec![Ev::Side(sv(p, "delta"))]
            }
            "item/completed" if p["item"]["type"] == "agentMessage" && !s.said => {
                s.said = true;
                vec![Ev::Side(sv(&p["item"], "text"))]
            }
            // MCP servers run outside the sandbox, so the question ends before one can write
            "item/started"
                if matches!(
                    p["item"]["type"].as_str(),
                    Some("mcpToolCall" | "dynamicToolCall" | "collabAgentToolCall")
                ) =>
            {
                let why = "codex tried to use a tool, which a side question may not".to_string();
                self.btw_close();
                vec![Ev::SideEnd(Some(why))]
            }
            "turn/completed" => {
                let why = (p["turn"]["status"] == "failed")
                    .then(|| one(&sv(&p["turn"]["error"], "message"), 200));
                self.end_side(why)
            }
            _ => vec![],
        }
    }

    /// Turns down whatever the side question asks for.
    pub(super) fn refuse_side(&mut self, id: Value, method: &str, p: &Value) {
        match ask::read(id.clone(), method, p, &[], &self.cwd) {
            Request::Question(q) => self.reply(&q.id, q.cancel()),
            Request::Refuse { reply: Ok(r), .. } => self.reply(&id, r),
            Request::Refuse {
                reply: Err(why), ..
            } => {
                if let Some(c) = &mut self.conn {
                    c.refuse(&id, &why);
                }
            }
        }
    }
}
