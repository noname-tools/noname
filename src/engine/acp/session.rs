//! noname's own session commands on an ACP agent, as far as its capabilities go: naming and
//! forking the session, and side questions on a fork in a read-only mode that is dropped after.

use serde_json::{Value, json};

use super::{Acp, Ev, Want, one, sv};

/// The mode ids under which agents offer a session that writes nothing.
const READ_ONLY: [&str; 5] = ["plan", "read-only", "readonly", "read_only", "readOnly"];

/// The kinds of tool calls that change nothing.
const READS: [&str; 4] = ["read", "search", "think", "fetch"];

/// What the agent said it can do, and how to make a session of it read-only.
#[derive(Default)]
pub(super) struct Abilities {
    /// Whether the agent answered `initialize`.
    pub(super) known: bool,
    pub(super) fork: bool,
    pub(super) title: bool,
    pub(super) close: bool,
    pub(super) version: Option<String>,
    read_only: Option<ReadOnly>,
}

#[derive(Clone, PartialEq, Debug)]
enum ReadOnly {
    Mode(String),
    Config { id: String, value: String },
}

impl Abilities {
    /// Reads the answer to `initialize`.
    pub(super) fn greeted(&mut self, r: &Value) {
        let can = |k: &str| r["agentCapabilities"]["sessionCapabilities"][k].is_object();
        *self = Abilities {
            known: true,
            fork: can("fork"),
            title: can("title"),
            close: can("close"),
            version: r["agentInfo"]["version"].as_str().map(String::from),
            read_only: None,
        };
    }

    /// Takes the modes a new or loaded session offers, when it names them.
    pub(super) fn opened(&mut self, r: &Value) {
        self.read_only = read_only(r).or_else(|| self.read_only.take());
    }
}

/// How the session of the answer `r` goes read-only.
fn read_only(r: &Value) -> Option<ReadOnly> {
    let listed = |id: &str| READ_ONLY.contains(&id);
    let mode = r["modes"]["availableModes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str())
        .find(|id| listed(id));
    if let Some(m) = mode {
        return Some(ReadOnly::Mode(m.to_string()));
    }
    let option = r["configOptions"]
        .as_array()?
        .iter()
        .find(|o| o["category"] == "mode")?;
    let value = option["options"]
        .as_array()?
        .iter()
        .flat_map(|o| match o["options"].as_array() {
            Some(group) => group.iter().collect(),
            None => vec![o],
        })
        .filter_map(|o| o["value"].as_str())
        .find(|v| listed(v))?;
    Some(ReadOnly::Config {
        id: option["id"].as_str()?.to_string(),
        value: value.to_string(),
    })
}

/// The side question that runs on a fork of the session.
pub(super) struct Side {
    /// The id of the request noname waits for.
    req: u64,
    sid: Option<String>,
    q: String,
    /// Whether any of the answer came.
    said: bool,
}

impl Acp {
    /// The session, once the agent runs and has one.
    fn live(&self, then: &str) -> Result<String, String> {
        match &self.sid {
            Some(s) if self.able.known && self.out.is_some() => Ok(s.clone()),
            _ => Err(format!("send a message first, then {then}")),
        }
    }

    pub(super) fn name_session(&mut self, title: &str) -> Result<(), String> {
        let sid = self.live("/rename")?;
        if !self.able.title {
            return Err(format!("{} cannot name its sessions", self.name));
        }
        self.title = title.to_string();
        self.call(
            Want::Title,
            "session/set_title",
            json!({"sessionId": sid, "title": title}),
        );
        Ok(())
    }

    pub(super) fn fork_session(&mut self, name: &str) -> Result<(), String> {
        let sid = self.live("/branch")?;
        if !self.able.fork {
            return Err(format!("{} cannot copy its sessions", self.name));
        }
        self.fork_name = name.to_string();
        self.call(
            Want::Fork,
            "session/fork",
            json!({"sessionId": sid, "cwd": Self::cwd(), "mcpServers": self.servers.list()}),
        );
        Ok(())
    }

    pub(super) fn ask_aside(&mut self, q: &str) -> Result<(), String> {
        let sid = self.live("/btw")?;
        if !self.able.fork || self.able.read_only.is_none() {
            return Err(format!(
                "{} has no read-only copy of a session for a side question",
                self.name
            ));
        }
        self.drop_side();
        let req = self.call(
            Want::SideFork,
            "session/fork",
            json!({"sessionId": sid, "cwd": Self::cwd(), "mcpServers": []}),
        );
        self.side = Some(Side {
            req,
            sid: None,
            q: q.to_string(),
            said: false,
        });
        Ok(())
    }

    /// Gives up the side question and its session.
    pub(super) fn drop_side(&mut self) {
        let Some(s) = self.side.take() else {
            return;
        };
        if let Some(sid) = s.sid {
            self.write(&json!({"jsonrpc": "2.0", "method": "session/cancel",
                "params": {"sessionId": sid}}));
            self.close(&sid);
        }
    }

    fn close(&mut self, sid: &str) {
        if self.able.close {
            self.call(Want::Other, "session/close", json!({"sessionId": sid}));
        }
    }

    fn end_side(&mut self, why: Option<String>) -> Vec<Ev> {
        let Some(s) = self.side.take() else {
            return vec![];
        };
        if let Some(sid) = s.sid {
            self.close(&sid);
        }
        vec![Ev::SideEnd(why)]
    }

    /// The answer to a request of this module.
    pub(super) fn session_response(&mut self, w: Want, id: u64, v: &Value) -> Vec<Ev> {
        let error = v.get("error").map(|e| one(&sv(e, "message"), 160));
        let r = &v["result"];
        match (w, error) {
            (Want::Title, Some(m)) => vec![Ev::Sys(format!(
                "{} did not name the session: {m}  ·  try /rename again",
                self.name
            ))],
            (Want::Title, None) => {
                let t = sv(r, "title");
                vec![Ev::Title(if t.is_empty() {
                    std::mem::take(&mut self.title)
                } else {
                    t
                })]
            }
            (Want::Fork, error) => self.forked(r, error),
            (w, error) => self.side_response(w, id, r, error),
        }
    }

    fn forked(&mut self, r: &Value, error: Option<String>) -> Vec<Ev> {
        let name = std::mem::take(&mut self.fork_name);
        let new = r["sessionId"].as_str().map(String::from);
        let (Some(new), Some(from)) = (new, self.sid.clone()) else {
            let why = error.unwrap_or_else(|| "it named no new one".into());
            self.flush();
            return vec![Ev::Sys(format!(
                "{} did not copy the session: {why}  ·  try /branch again",
                self.name
            ))];
        };
        self.able.opened(r);
        self.sid = Some(new);
        let mut v = vec![Ev::Branched { from }];
        if !name.is_empty()
            && let Err(m) = self.name_session(&name)
        {
            v.push(Ev::Sys(m));
        }
        self.flush();
        v
    }

    fn side_response(&mut self, w: Want, id: u64, r: &Value, error: Option<String>) -> Vec<Ev> {
        if self.side.as_ref().is_none_or(|s| s.req != id) {
            // the question was given up meanwhile
            if w == Want::SideFork
                && let Some(sid) = r["sessionId"].as_str()
            {
                self.side_ids.push(sid.to_string());
                self.close(sid);
            }
            return vec![];
        }
        if let Some(m) = error {
            return self.end_side(Some(m));
        }
        match w {
            Want::SideFork => {
                let Some(sid) = r["sessionId"].as_str().map(String::from) else {
                    return self.end_side(Some("it opened no session for it".into()));
                };
                self.side_ids.push(sid.clone());
                let how = read_only(r).or_else(|| self.able.read_only.clone());
                if let Some(s) = &mut self.side {
                    s.sid = Some(sid.clone());
                }
                let req = match how {
                    Some(ReadOnly::Mode(m)) => self.call(
                        Want::SideMode,
                        "session/set_mode",
                        json!({"sessionId": sid, "modeId": m}),
                    ),
                    Some(ReadOnly::Config { id, value }) => self.call(
                        Want::SideMode,
                        "session/set_config_option",
                        json!({"sessionId": sid, "configId": id, "value": value}),
                    ),
                    None => {
                        return self.end_side(Some("it has no read-only mode".into()));
                    }
                };
                if let Some(s) = &mut self.side {
                    s.req = req;
                }
                vec![]
            }
            Want::SideMode => {
                let Some((Some(sid), q)) = self.side.as_ref().map(|s| (s.sid.clone(), s.q.clone()))
                else {
                    return vec![];
                };
                let text =
                    format!("Side question, answer briefly in 1-3 sentences without tools: {q}");
                let req = self.call(
                    Want::SidePrompt,
                    "session/prompt",
                    json!({"sessionId": sid, "prompt": [{"type": "text", "text": text}]}),
                );
                if let Some(s) = &mut self.side {
                    s.req = req;
                }
                vec![]
            }
            _ => {
                let why = (sv(r, "stopReason") == "refusal").then(|| "refused".to_string());
                self.end_side(why)
            }
        }
    }

    /// Whether `p` is about the session of a side question, also a finished one.
    pub(super) fn of_side(&self, p: &Value) -> bool {
        p["sessionId"]
            .as_str()
            .is_some_and(|s| self.side_ids.iter().any(|x| x == s))
    }

    /// A `session/update` of a side question.
    pub(super) fn side_update(&mut self, p: &Value) -> Vec<Ev> {
        let Some(s) = self
            .side
            .as_mut()
            .filter(|s| s.sid.as_deref() == p["sessionId"].as_str())
        else {
            return vec![];
        };
        let u = &p["update"];
        let update = sv(u, "sessionUpdate");
        // a tool call without a kind is of the kind "other", as MCP tools are
        let kind = u["kind"]
            .as_str()
            .or((update == "tool_call").then_some("other"));
        match update.as_str() {
            "agent_message_chunk" => {
                s.said = true;
                vec![Ev::Side(sv(&u["content"], "text"))]
            }
            // in case the read-only mode of the agent does not hold
            "tool_call" | "tool_call_update" if kind.is_some_and(|k| !READS.contains(&k)) => {
                self.drop_side();
                vec![Ev::SideEnd(Some(format!(
                    "{} used a tool that may write, which a side question may not",
                    self.name
                )))]
            }
            _ => vec![],
        }
    }
}
