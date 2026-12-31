//! The MCP servers an ACP agent gets passed on: the questions before a session opens, the
//! `mcpServers` it opens with and the `/mcp` panel.

use std::collections::VecDeque;

use serde_json::{Value, json};

use super::{Acp, Ev};
use crate::mcp::{Hub, Paths, visible};

/// What an ACP engine knows about MCP servers.
pub(super) struct Servers {
    pub(super) hub: Hub,
    /// Whether the agent takes HTTP servers, once it has said.
    pub(super) http: Option<bool>,
    /// The project servers of the open question and of the ones after it.
    asking: VecDeque<String>,
    /// Whether the session waits for those answers before it opens.
    holding: bool,
}

impl Servers {
    pub(super) fn new() -> Servers {
        Servers {
            hub: Hub::new(Paths::here()),
            http: None,
            asking: VecDeque::new(),
            holding: false,
        }
    }

    pub(super) fn holding(&self) -> bool {
        self.holding
    }

    /// Forgets the open questions without taking them as answered.
    pub(super) fn clear(&mut self) {
        self.asking.clear();
        self.holding = false;
    }

    /// The next question that still needs an answer.
    fn question(&mut self) -> Option<String> {
        while let Some(name) = self.asking.front() {
            if let Some(q) = self.hub.question(name) {
                return Some(q);
            }
            self.asking.pop_front();
        }
        None
    }

    fn lines(&self) -> impl Iterator<Item = Ev> {
        self.hub.notes().into_iter().map(Ev::Err)
    }

    /// The `mcpServers` of a session.
    pub(super) fn list(&self) -> Value {
        json!(self.hub.passed_on(self.http).0)
    }
}

impl Acp {
    /// Reads the config again before a session opens; the question that has to be answered
    /// first, with what came up while reading, or `None` when the session can open.
    pub(super) fn ask_servers(&mut self) -> Option<Vec<Ev>> {
        self.servers.hub.reload();
        self.servers.asking = self.servers.hub.unasked().into();
        let mut out: Vec<Ev> = self.servers.lines().collect();
        let question = self.servers.question();
        self.servers.holding = question.is_some();
        match question {
            Some(q) => {
                out.push(Ev::Ask(q));
                Some(out)
            }
            None => {
                self.notes.extend(out);
                None
            }
        }
    }

    /// Takes the answer to a question about a server, `None` when none waits for one.
    pub(super) fn answered_server(&mut self, c: char) -> Option<Vec<Ev>> {
        let name = self.servers.asking.pop_front()?;
        let mut out = vec![];
        if let Err(e) = self.servers.hub.decide(&name, matches!(c, 'y' | 'a')) {
            out.push(Ev::Err(e));
        }
        if let Some(q) = self.servers.question() {
            out.push(Ev::Ask(q));
        } else if std::mem::take(&mut self.servers.holding) {
            out.extend(self.session());
        }
        Some(out)
    }

    /// Takes back a question `/mcp` asked that nobody answered before the next message.
    pub(super) fn withdraw_server(&mut self) {
        if !self.servers.holding && !self.servers.asking.is_empty() {
            self.servers.clear();
            self.notes.push(Ev::Withdraw);
        }
    }

    /// The `/mcp` panel, see [`crate::engine::Engine::mcp`].
    pub(super) fn mcp_panel(&mut self, act: Option<(&str, bool)>) -> Option<String> {
        let note = match act {
            None => {
                self.servers.hub.reload();
                None
            }
            Some((name, true)) => match self.servers.hub.toggle(name) {
                Ok(on) => on.map(|on| {
                    let what = if on { "enabled" } else { "disabled" };
                    format!("{what}  {}  ·  from the next session", visible(name))
                }),
                Err(e) => {
                    self.notes.push(Ev::Err(e));
                    None
                }
            },
            Some((name, false)) => match self.servers.hub.question(name) {
                Some(_) if self.prompt.is_some() || self.servers.holding => {
                    Some("answer it after this turn".into())
                }
                Some(q) => {
                    self.servers.asking = [name.to_string()].into();
                    self.notes.push(Ev::Ask(q));
                    None
                }
                None => Some(format!(
                    "{} connects when the agent opens a session",
                    visible(name)
                )),
            },
        };
        let lines: Vec<Ev> = self.servers.lines().collect();
        self.notes.extend(lines);
        let rows = self.servers.hub.passed_on(self.servers.http).1;
        self.notes.push(Ev::Mcp(Ok(rows)));
        note
    }
}

#[cfg(test)]
mod tests;
