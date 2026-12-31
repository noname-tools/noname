//! The Codex engine. It drives `codex app-server`, which keeps one session running and asks before
//! actions; a codex without it runs as `codex exec` per message, which cannot ask.

mod ask;
mod exec;
mod history;
mod items;
mod rpc;
mod server;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use serde_json::Value;

use self::exec::Exec;
use self::rpc::Launch;
use self::server::Server;
use super::cli::{Cli, set_model};
use super::{Can, Cut, Engine, Ev, List, McpList, Prompt, Reply, Version};
use crate::mcp::Row;

/// The models codex offers, for the picker. It waits for codex, so it belongs on its own thread.
pub(crate) fn models() -> Result<Vec<String>, String> {
    history::models(&Launch::codex(&[]))
}

/// The engine as it runs without app-server, for tests that feed it `codex exec` events.
#[cfg(test)]
pub(crate) fn exec_engine(args: Vec<String>) -> Box<dyn Engine> {
    Box::new(Cli::new(Exec::default(), args))
}

/// Codex as an [`Engine`].
pub(crate) struct Codex {
    server: Server,
    /// Takes over for good once app-server turned out not to work here.
    exec: Option<Box<Cli<Exec>>>,
    /// The arguments noname started codex with.
    args: Vec<String>,
    /// The MCP servers `/mcp` asked codex for.
    servers: Option<Receiver<Result<Vec<Row>, String>>>,
}

impl Codex {
    /// The installed codex, started with the extra arguments `args`.
    pub(crate) fn new(args: Vec<String>) -> Codex {
        Codex::launched(Launch::codex(&[]), args)
    }

    fn launched(launch: Launch, args: Vec<String>) -> Codex {
        Codex {
            server: Server::new(launch, &args),
            exec: None,
            args,
            servers: None,
        }
    }

    /// The answer about the MCP servers, once it is there.
    fn listed(&mut self) -> Option<Ev> {
        let got = match self.servers.as_ref()?.try_recv() {
            Ok(got) => got,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("codex did not answer".into()),
        };
        self.servers = None;
        Some(Ev::Mcp(got))
    }

    /// Adds what comes of app-server not working, when the last step found that out.
    fn settled(&mut self, mut v: Vec<Ev>) -> Vec<Ev> {
        if let Some(why) = self.server.fallback.take() {
            v.extend(self.fall_back(&why));
        }
        v
    }

    /// Moves the session and a waiting message over to `codex exec`.
    fn fall_back(&mut self, why: &str) -> Vec<Ev> {
        let exec = Exec::with(self.server.launch.program.clone());
        let mut c = Cli::new(exec, self.args.clone());
        c.tid = None;
        c.last = false;
        if let Some(id) = &self.server.tid {
            c.resume(id);
        }
        c.last = self.server.last;
        if let Some(m) = &self.server.model {
            set_model(&mut c.args, m);
        }
        c.set_env(self.server.env.clone());
        if let Some(chat) = self.server.carry.take() {
            c.carry(chat);
        }
        let compacting = self.server.compacting();
        self.server.drop_conn();
        let mut v = vec![Ev::Sys(format!(
            "codex app-server does not work here ({why}), so codex cannot ask and runs with codex exec  ·  update codex"
        ))];
        v.extend(self.server.drop_todo("codex exec cannot do that"));
        if compacting {
            v.extend([
                Ev::Err("not compacted: codex exec cannot compact".into()),
                Ev::Failed,
                Ev::Done,
            ]);
        }
        if let Some(q) = self.server.queued.take()
            && let Err(m) = c.send(&q.prompt())
        {
            v.extend([
                Ev::Err(format!("the message was not sent: {m}")),
                Ev::Failed,
                Ev::Done,
            ]);
        }
        self.exec = Some(Box::new(c));
        v
    }
}

impl Engine for Codex {
    fn name(&self) -> &str {
        "codex"
    }

    fn model(&self) -> String {
        match &self.exec {
            Some(x) => x.model(),
            None => self.server.model(),
        }
    }

    fn send(&mut self, p: &Prompt) -> Result<(), String> {
        if let Some(x) = &mut self.exec {
            return x.send(p);
        }
        self.server.send(p)
    }

    fn poll(&mut self) -> Vec<Ev> {
        let listed = self.listed();
        let mut v = match &mut self.exec {
            Some(x) => x.poll(),
            None => self.server.poll(),
        };
        v.extend(listed);
        self.settled(v)
    }

    fn ingest(&mut self, e: Value) -> Vec<Ev> {
        if let Some(x) = &mut self.exec {
            return x.ingest(e);
        }
        let v = self.server.ingest(e);
        self.settled(v)
    }

    fn stop(&mut self) -> bool {
        match &mut self.exec {
            Some(x) => x.stop(),
            None => {
                self.server.stop();
                true
            }
        }
    }

    fn reset(&mut self) {
        match &mut self.exec {
            Some(x) => x.reset(),
            None => self.server.reset(),
        }
    }

    fn resume(&mut self, id: &str) {
        match &mut self.exec {
            Some(x) => x.resume(id),
            None => self.server.resume(id),
        }
    }

    fn session(&self) -> Option<String> {
        match &self.exec {
            Some(x) => x.session(),
            None => self.server.tid.clone(),
        }
    }

    fn command(&mut self, c: &str, arg: &str) -> Reply {
        let Some(x) = &mut self.exec else {
            return self.server.command(c, arg);
        };
        if c == "model" && matches!(arg, "" | "default") {
            if let Some(at) = x.args.iter().position(|a| a == "-m") {
                x.args.drain(at..(at + 2).min(x.args.len()));
            }
            return Reply::Model(x.model());
        }
        x.command(c, arg)
    }

    fn commands(&self) -> Vec<(String, String)> {
        self.exec.as_ref().map_or_else(Vec::new, |x| x.commands())
    }

    fn can(&self, c: Can) -> bool {
        self.exec.is_none() && c != Can::Context
    }

    fn compact(&mut self, keep: &str) -> Result<(), String> {
        self.server.compact(keep)
    }

    fn effort_levels(&self) -> Vec<String> {
        self.server.effort_levels()
    }

    fn effort_changed(&mut self) {
        self.server.effort_changed();
    }

    fn btw(&mut self, q: &str, effort: &str) -> Result<(), String> {
        self.server.btw(q, effort)
    }

    fn btw_close(&mut self) {
        self.server.btw_close();
    }

    fn rename(&mut self, title: &str) -> Result<(), String> {
        self.server.rename(title)
    }

    fn branch(&mut self, name: &str) -> Result<(), String> {
        self.server.branch(name)
    }

    fn version(&self) -> Version {
        Version::Ask("codex")
    }

    fn limits(&self) -> bool {
        false
    }

    fn lists_sessions(&self) -> bool {
        true
    }

    fn sessions(&self) -> Result<List, String> {
        if let Some(x) = &self.exec {
            return x.sessions();
        }
        let cwd = match std::env::current_dir() {
            Ok(d) => d.to_string_lossy().to_string(),
            Err(e) => return Err(format!("no working folder: {e}")),
        };
        let (launch, tid) = (self.server.launch.clone(), self.server.tid.clone());
        Ok(Box::new(move || {
            let mut v = history::sessions(&launch, &cwd)?;
            v.retain(|s| Some(&s.0) != tid.as_ref());
            Ok(v)
        }))
    }

    fn carry(&mut self, c: String) -> Option<String> {
        if let Some(x) = &mut self.exec {
            return x.carry(c);
        }
        self.server.carry.get_or_insert(c);
        None
    }

    fn mcp_servers(&self) -> Option<McpList> {
        self.exec.is_none().then(|| {
            let launch = self.server.launch.clone();
            Box::new(move || history::mcp_servers(&launch)) as McpList
        })
    }

    fn follows_rules(&self) -> bool {
        self.exec.is_none()
    }

    fn lists_mcp(&self) -> bool {
        self.exec.is_none()
    }

    fn mcp(&mut self, act: Option<(&str, bool)>) -> Option<String> {
        if act.is_some() {
            return Some("read only here  ·  change them with codex mcp".into());
        }
        let launch = self.server.launch.clone();
        self.servers = Some(crate::job(move || history::mcp_servers(&launch)));
        None
    }

    fn answer(&mut self, c: char) -> Vec<Ev> {
        self.server.answer(c)
    }

    fn set_mode(&mut self, m: usize) {
        self.server.set_mode(m);
    }

    fn set_env(&mut self, dirs: Vec<PathBuf>) {
        if let Some(x) = &mut self.exec {
            x.set_env(dirs.clone());
        }
        self.server.env = dirs;
    }

    fn rewind(&mut self, back: usize, kept: &str) -> Result<Option<Cut>, String> {
        if let Some(x) = &mut self.exec {
            return x.rewind(back, kept);
        }
        self.server.stop();
        self.server.drop_conn();
        if back == 0 {
            return Ok(None);
        }
        let Some(sid) = self.server.tid.clone() else {
            return Err("codex has not named its session yet".into());
        };
        let launch = self.server.launch.clone();
        Ok(Some(Box::new(move || history::rewind(&launch, &sid, back))))
    }

    fn blank(&self) -> bool {
        match &self.exec {
            Some(x) => x.blank(),
            None => self.server.tid.is_none(),
        }
    }

    fn rewound(&mut self, sid: Option<String>) {
        match &mut self.exec {
            Some(x) => x.rewound(sid),
            None => self.server.rewound(sid),
        }
    }
}

#[cfg(test)]
mod tests;
