//! The servers of one project: which may start, what state they are in, the tools they offer and
//! the calls to them. Nothing here waits unless it says so; servers start on their own threads.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::client::{Client, Fail, Inbox, Offer, Until, clean};
use super::config::{self, Choices, Scope, Server, Transport};

/// How long a server has to start and list its tools.
const START: Duration = Duration::from_secs(60);
/// How long a turn waits for a server, counted from when it started.
const WAIT: Duration = Duration::from_secs(10);
/// How long one tool call may take, like a shell command's default.
const CALL: Duration = Duration::from_secs(120);
/// How often a server that quit is started again.
const RESTARTS: u32 = 3;
/// The most tools a model is offered, from all servers together.
const MAX_TOOLS: usize = 100;
const NAME: usize = 64;
const DESCRIPTION: usize = 2048;
/// The largest input schema a tool may have.
const SCHEMA: usize = 32 << 10;

/// The files and folder a hub works with.
#[derive(Clone)]
pub(crate) struct Paths {
    /// The project folder, which `.mcp.json` is in.
    pub(crate) project: PathBuf,
    /// `<config>/mcp.json`.
    pub(crate) user: PathBuf,
    /// Where the answers and switches are kept.
    pub(crate) state: PathBuf,
}

impl Paths {
    /// Those of the working folder and noname's config folder.
    pub(crate) fn here() -> Paths {
        Paths {
            project: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            user: crate::sys::cfgfile("mcp.json").into(),
            state: crate::sys::cfgfile("mcp-state.json").into(),
        }
    }
}

/// A tool as a model sees it.
#[derive(Clone, Debug)]
pub(crate) struct Tool {
    /// `mcp__server__tool`, safe for every API.
    pub(crate) name: String,
    /// The server's name in the config.
    pub(crate) server: String,
    /// The tool's name at the server.
    pub(crate) tool: String,
    pub(crate) description: String,
    /// The JSON schema of the arguments, always of an object.
    pub(crate) schema: Value,
}

/// One row of the `/mcp` panel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub(crate) name: String,
    pub(crate) state: String,
    /// The last lines of the server's stderr.
    pub(crate) log: Vec<String>,
}

enum Phase {
    Idle,
    Starting(Instant),
    Ready(Arc<Client>, Arc<Vec<Offer>>),
    Failed(String),
}

struct Slot {
    server: Server,
    /// Whether it may start: always for the user's own file, else what was answered.
    allowed: Option<bool>,
    off: bool,
    phase: Phase,
    inbox: Arc<Inbox>,
    starts: u32,
    /// Since when its tools are listed again.
    relisting: Option<Instant>,
    /// Which start the phase belongs to.
    ticket: u64,
    /// Whether the chat was told that it is slow.
    told_late: bool,
    /// Ends the start that runs, once the slot or its connection is given up.
    stop: Arc<AtomicBool>,
}

impl Slot {
    fn new(server: Server) -> Slot {
        Slot {
            inbox: Inbox::new(server.secrets.clone()),
            server,
            allowed: None,
            off: false,
            phase: Phase::Idle,
            starts: 0,
            relisting: None,
            ticket: 0,
            told_late: false,
            stop: Arc::default(),
        }
    }

    fn wanted(&self) -> bool {
        self.allowed == Some(true) && !self.off
    }

    /// Ends the connection or the start that runs.
    fn drop_conn(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Arc::default();
        self.phase = Phase::Idle;
        self.relisting = None;
        self.ticket += 1;
    }

    /// Whether a turn still waits for it.
    fn pending(&self) -> bool {
        let due = |since: &Instant| since.elapsed() < WAIT;
        matches!(&self.phase, Phase::Starting(s) if due(s))
            || self.relisting.as_ref().is_some_and(due)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Inner {
    slots: BTreeMap<String, Slot>,
    /// Lines for the chat.
    notes: Vec<String>,
    /// Config problems that were already said.
    told: HashSet<String>,
    /// Counts every change the panel shows.
    version: u64,
}

impl Inner {
    fn tell_once(&mut self, line: String) {
        if self.told.insert(line.clone()) {
            self.notes.push(line);
        }
    }
}

#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    moved: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self, inner: &mut Inner) {
        inner.version += 1;
        self.moved.notify_all();
    }
}

/// The MCP servers of one project.
pub(crate) struct Hub {
    shared: Arc<Shared>,
    paths: Paths,
    var: fn(&str) -> Option<String>,
}

fn not_started(name: &str, why: &str) -> String {
    format!(
        "the MCP server {} did not start: {}  ·  see /mcp",
        config::visible(name),
        crate::engine::one(why, 200)
    )
}

/// Starts the server of `slot` on its own thread.
fn launch(shared: &Arc<Shared>, name: &str, slot: &mut Slot) {
    let transport = match &slot.server.transport {
        Ok(t) => t.clone(),
        Err(why) => {
            slot.phase = Phase::Failed(why.clone());
            return;
        }
    };
    slot.drop_conn();
    slot.phase = Phase::Starting(Instant::now());
    slot.starts += 1;
    slot.inbox = Inbox::new(slot.server.secrets.clone());
    let (ticket, stop, inbox) = (slot.ticket, slot.stop.clone(), slot.inbox.clone());
    let (shared, name) = (shared.clone(), name.to_string());
    thread::spawn(move || {
        let until = Until::after(START, &stop);
        let log = inbox.clone();
        let got = Client::connect(&transport, inbox, until).and_then(|c| {
            let tools = c.tools(until)?;
            c.listen();
            Ok((c, tools))
        });
        let mut inner = shared.lock();
        let Some(slot) = inner.slots.get_mut(&name).filter(|s| s.ticket == ticket) else {
            return;
        };
        match got {
            Ok((client, tools)) => slot.phase = Phase::Ready(Arc::new(client), Arc::new(tools)),
            Err(f) => {
                let why = log.redact(&f.why());
                slot.phase = Phase::Failed(why.clone());
                inner.notes.push(not_started(&name, &why));
            }
        }
        shared.changed(&mut inner);
    });
}

/// Lists the tools of the ready server `name` again.
fn relist(shared: &Arc<Shared>, name: &str, slot: &mut Slot) {
    let Phase::Ready(client, _) = &slot.phase else {
        return;
    };
    let client = client.clone();
    slot.relisting = Some(Instant::now());
    let (ticket, stop) = (slot.ticket, slot.stop.clone());
    let (shared, name) = (shared.clone(), name.to_string());
    thread::spawn(move || {
        let got = client.tools(Until::after(START, &stop));
        let mut inner = shared.lock();
        let Some(slot) = inner.slots.get_mut(&name).filter(|s| s.ticket == ticket) else {
            return;
        };
        slot.relisting = None;
        match got {
            Ok(tools) => slot.phase = Phase::Ready(client, Arc::new(tools)),
            Err(f) if client.lost_session(&f) => launch(&shared, &name, slot),
            Err(f) => slot
                .inbox
                .note(&format!("tools not listed again: {}", f.why())),
        }
        shared.changed(&mut inner);
    });
}

/// `s` as part of a tool name.
fn safe(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn digest(s: &str) -> String {
    Sha256::digest(s)
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The server part of the tool names of `server`: without `__`, which ends it.
pub(crate) fn server_part(server: &str) -> String {
    let mut s = safe(server);
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    s.truncate(32);
    s.trim_end_matches('_').to_string()
}

/// A name for the tool that every API takes and no other one has.
pub(crate) fn tool_name(
    server: &str,
    raw_server: &str,
    tool: &str,
    taken: &HashSet<String>,
) -> String {
    let name = format!("mcp__{server}__{}", safe(tool));
    if name.len() <= NAME && !taken.contains(&name) {
        return name;
    }
    let tail = digest(&format!("{raw_server}\0{tool}"));
    let keep = name.len().min(NAME - tail.len() - 1);
    format!("{}_{tail}", &name[..keep])
}

/// The schema of a tool as the APIs take it: of an object, with properties.
fn schema(s: &Value) -> Value {
    let mut s = match s {
        Value::Object(m) if s.to_string().len() <= SCHEMA => Value::Object(m.clone()),
        _ => json!({}),
    };
    if let Some(m) = s.as_object_mut() {
        m.remove("$schema");
        m.insert("type".into(), json!("object"));
        m.entry("properties").or_insert_with(|| json!({}));
    }
    s
}

/// The tools on offer, and for each server how many did not fit.
fn offered(inner: &Inner) -> (Vec<Tool>, BTreeMap<String, usize>) {
    let mut out: Vec<Tool> = vec![];
    let mut left = BTreeMap::new();
    let mut names = HashSet::new();
    let mut parts = HashSet::new();
    for (server, slot) in &inner.slots {
        let mut part = server_part(server);
        if !parts.insert(part.clone()) {
            part = format!("{part}_{}", digest(server));
        }
        let Phase::Ready(_, tools) = &slot.phase else {
            continue;
        };
        for t in tools.iter() {
            if out.len() == MAX_TOOLS {
                *left.entry(server.clone()).or_default() += 1;
                continue;
            }
            let name = tool_name(&part, server, &t.name, &names);
            if !names.insert(name.clone()) {
                continue;
            }
            out.push(Tool {
                name,
                server: server.clone(),
                tool: t.name.clone(),
                description: t.description.chars().take(DESCRIPTION).collect(),
                schema: schema(&t.schema),
            });
        }
    }
    (out, left)
}

impl Hub {
    pub(crate) fn new(paths: Paths) -> Hub {
        Hub::with_env(paths, |k| std::env::var(k).ok())
    }

    pub(super) fn with_env(paths: Paths, var: fn(&str) -> Option<String>) -> Hub {
        Hub {
            shared: Arc::default(),
            paths,
            var,
        }
    }

    fn choices(&self) -> Choices {
        Choices::new(self.paths.state.clone(), &self.paths.project)
    }

    /// Reads the config files again. A server whose entry is as before stays as it is.
    pub(crate) fn reload(&self) {
        let mut found: BTreeMap<String, Server> = BTreeMap::new();
        let mut problems = vec![];
        let project = self.paths.project.join(".mcp.json");
        for (file, scope) in [(&self.paths.user, Scope::User), (&project, Scope::Project)] {
            match config::servers(file, scope, &self.var) {
                Ok(all) => found.extend(all.into_iter().map(|s| (s.name.clone(), s))),
                Err(why) => problems.push(format!(
                    "{} cannot be read: {why}  ·  fix the file",
                    crate::shown_path(&file.to_string_lossy())
                )),
            }
        }
        let choices = self.choices();
        let mut inner = self.shared.lock();
        for p in problems {
            inner.tell_once(p);
        }
        inner.slots.retain(|name, slot| {
            found.get(name).is_some_and(|s| {
                s.hash == slot.server.hash
                    && s.scope == slot.server.scope
                    && s.transport == slot.server.transport
            })
        });
        for (name, server) in found {
            let choice = match choices.of(&name, &server.hash) {
                Ok(c) => Some(c),
                Err(why) => {
                    inner.tell_once(why);
                    None
                }
            };
            let slot = inner.slots.entry(name).or_insert_with(|| Slot::new(server));
            slot.allowed = match slot.server.scope {
                Scope::User => Some(true),
                Scope::Project => choice.as_ref().and_then(|c| c.allowed).or(slot.allowed),
            };
            slot.off = choice.map_or(slot.off, |c| c.off);
            if !slot.wanted() && !matches!(slot.phase, Phase::Idle) {
                slot.drop_conn();
            }
        }
        self.shared.changed(&mut inner);
    }

    /// The question before the project server `name` starts, when it still needs an answer.
    pub(crate) fn question(&self, name: &str) -> Option<String> {
        let inner = self.shared.lock();
        let s = inner.slots.get(name)?;
        (s.server.scope == Scope::Project && s.allowed != Some(true) && s.server.transport.is_ok())
            .then(|| {
                format!(
                    "start the MCP server {} of .mcp.json: {}",
                    config::visible(name),
                    s.server.written
                )
            })
    }

    /// The project servers that were never asked about.
    pub(crate) fn unasked(&self) -> Vec<String> {
        self.shared
            .lock()
            .slots
            .iter()
            .filter(|(_, s)| {
                s.server.scope == Scope::Project
                    && s.allowed.is_none()
                    && !s.off
                    && s.server.transport.is_ok()
            })
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// Takes the answer whether the project server `name` may start, and keeps it.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the answer cannot be saved; it still counts while
    /// noname runs.
    pub(crate) fn decide(&self, name: &str, allow: bool) -> Result<(), String> {
        let mut inner = self.shared.lock();
        let Some(slot) = inner.slots.get_mut(name) else {
            return Ok(());
        };
        slot.allowed = Some(allow);
        let hash = slot.server.hash.clone();
        self.shared.changed(&mut inner);
        self.choices().answer(name, &hash, allow)
    }

    /// Starts every server that may run and does not yet, and lists changed tools again.
    pub(crate) fn start(&self) {
        let mut inner = self.shared.lock();
        let mut failed = vec![];
        for (name, slot) in &mut inner.slots {
            if !slot.wanted() {
                continue;
            }
            match &slot.phase {
                Phase::Idle => {
                    launch(&self.shared, name, slot);
                    if let Phase::Failed(why) = &slot.phase {
                        failed.push(not_started(name, why));
                    }
                }
                Phase::Ready(c, _) if !c.alive() => {
                    if slot.starts <= RESTARTS {
                        launch(&self.shared, name, slot);
                    } else {
                        let why = format!("it quit {} times", slot.starts);
                        failed.push(not_started(name, &why));
                        slot.drop_conn();
                        slot.phase = Phase::Failed(why);
                    }
                }
                Phase::Ready(..)
                    if slot.relisting.is_none()
                        && slot.inbox.changed.swap(false, Ordering::Relaxed) =>
                {
                    relist(&self.shared, name, slot);
                }
                _ => {}
            }
        }
        inner.notes.extend(failed);
        self.shared.changed(&mut inner);
    }

    /// Lists the tools of servers that said they changed, without starting anything.
    pub(crate) fn tick(&self) {
        let mut inner = self.shared.lock();
        let mut any = false;
        for (name, slot) in &mut inner.slots {
            if slot.relisting.is_none()
                && matches!(slot.phase, Phase::Ready(..))
                && slot.inbox.changed.swap(false, Ordering::Relaxed)
            {
                relist(&self.shared, name, slot);
                any = true;
            }
        }
        if any {
            self.shared.changed(&mut inner);
        }
    }

    /// Waits until no server is starting that a turn should wait for, or until `stop` is set,
    /// and says once which ones it goes on without.
    pub(crate) fn settle(&self, stop: &AtomicBool) {
        let mut inner = self.shared.lock();
        while !stop.load(Ordering::Relaxed) && inner.slots.values().any(Slot::pending) {
            inner = self
                .shared
                .moved
                .wait_timeout(inner, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let mut late = vec![];
        for (name, slot) in &mut inner.slots {
            if matches!(slot.phase, Phase::Starting(_)) && !slot.told_late {
                slot.told_late = true;
                late.push(format!(
                    "the MCP server {} did not answer within {} s, going on without it  ·  see /mcp",
                    config::visible(name),
                    WAIT.as_secs()
                ));
            }
        }
        inner.notes.extend(late);
    }

    /// The lines for the chat that came up since the last call.
    pub(crate) fn notes(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.lock().notes)
    }

    /// Counts the changes [`Hub::rows`] shows.
    pub(crate) fn version(&self) -> u64 {
        self.shared.lock().version
    }

    /// The tools a model can call now.
    pub(crate) fn tools(&self) -> Vec<Tool> {
        offered(&self.shared.lock()).0
    }

    /// The connection for the tool `tool` of `server`, started again when the server quit.
    fn client_for(&self, server: &str, stop: &AtomicBool) -> Result<Arc<Client>, String> {
        let gone = || {
            format!(
                "the MCP server {} is not running  ·  reconnect it in /mcp",
                config::visible(server)
            )
        };
        let ready = |inner: &Inner| match inner.slots.get(server).map(|s| &s.phase) {
            Some(Phase::Ready(c, _)) if c.alive() => Some(c.clone()),
            _ => None,
        };
        if let Some(c) = ready(&self.shared.lock()) {
            return Ok(c);
        }
        {
            let mut inner = self.shared.lock();
            let slot = inner.slots.get_mut(server).ok_or_else(gone)?;
            let quit = matches!(&slot.phase, Phase::Ready(c, _) if !c.alive());
            if quit && slot.wanted() && slot.starts <= RESTARTS {
                launch(&self.shared, server, slot);
                self.shared.changed(&mut inner);
            }
        }
        self.settle(stop);
        ready(&self.shared.lock()).ok_or_else(gone)
    }

    /// Calls the tool a model named `name`, and waits for the result of `tools/call`.
    ///
    /// # Errors
    ///
    /// Returns why there is no result.
    pub(crate) fn call(
        &self,
        name: &str,
        args: &Value,
        stop: &AtomicBool,
    ) -> Result<Value, String> {
        let tool = self
            .tools()
            .into_iter()
            .find(|t| t.name == name)
            .ok_or_else(|| format!("no tool named {name} here"))?;
        let mut again = true;
        loop {
            let client = self.client_for(&tool.server, stop)?;
            let offer = {
                let inner = self.shared.lock();
                match inner.slots.get(&tool.server).map(|s| &s.phase) {
                    Some(Phase::Ready(_, all)) => all.iter().find(|o| o.name == tool.tool).cloned(),
                    _ => None,
                }
            };
            let offer = offer.ok_or_else(|| format!("the tool {name} is gone"))?;
            let server = config::visible(&tool.server);
            let failed = match client.call(&offer, args, Until::after(CALL, stop)) {
                Ok(r) => return Ok(r),
                Err(f) => f,
            };
            if again && client.lost_session(&failed) {
                again = false;
                let mut inner = self.shared.lock();
                if let Some(slot) = inner.slots.get_mut(&tool.server) {
                    launch(&self.shared, &tool.server, slot);
                }
                drop(inner);
                self.settle(stop);
                continue;
            }
            let why = self.redact(&tool.server, &failed.why());
            return Err(match failed {
                Fail::Stopped => "the user stopped the turn".into(),
                Fail::TimedOut => format!(
                    "the MCP server {server} did not answer within {} s",
                    CALL.as_secs()
                ),
                _ => format!("the MCP server {server} failed: {why}"),
            });
        }
    }

    /// `text` of the server `name` with its env and header values blanked out.
    pub(crate) fn redact(&self, name: &str, text: &str) -> String {
        match self.shared.lock().slots.get(name) {
            Some(s) => s.inbox.redact(text),
            None => text.to_string(),
        }
    }

    /// Turns the server `name` on or off, and keeps that.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when it cannot be saved.
    pub(crate) fn toggle(&self, name: &str) -> Result<Option<bool>, String> {
        let mut inner = self.shared.lock();
        let Some(slot) = inner.slots.get_mut(name) else {
            return Ok(None);
        };
        slot.off = !slot.off;
        let off = slot.off;
        if off {
            slot.drop_conn();
        }
        slot.starts = 0;
        slot.told_late = false;
        self.shared.changed(&mut inner);
        self.choices().turn_off(name, off)?;
        Ok(Some(!off))
    }

    /// Ends the connection to `name`; [`Hub::start`] opens a new one.
    pub(crate) fn disconnect(&self, name: &str) {
        let mut inner = self.shared.lock();
        if let Some(slot) = inner.slots.get_mut(name) {
            slot.drop_conn();
            slot.starts = 0;
            slot.told_late = false;
            self.shared.changed(&mut inner);
        }
    }

    /// The servers for the panel of an engine that runs them itself.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let inner = self.shared.lock();
        let (tools, left) = offered(&inner);
        inner
            .slots
            .iter()
            .map(|(name, s)| {
                let state = match (&s.server.transport, &s.phase) {
                    _ if s.off => "disabled".into(),
                    (Err(why), _) => format!("failed  {why}"),
                    _ if s.allowed == Some(false) => "not allowed".into(),
                    _ if s.allowed.is_none() => "not allowed yet".into(),
                    (_, Phase::Idle) => "not started".into(),
                    (_, Phase::Starting(_)) => "starting".into(),
                    (_, Phase::Ready(c, _)) if !c.alive() => "failed  it quit".into(),
                    (_, Phase::Ready(..)) => {
                        let n = tools.iter().filter(|t| t.server == *name).count();
                        match left.get(name) {
                            Some(m) => format!("{n} tools  connected  ·  {m} left out"),
                            None => format!("{n} tools  connected"),
                        }
                    }
                    (_, Phase::Failed(why)) => format!("failed  {}", clean(why)),
                };
                Row {
                    name: name.clone(),
                    state,
                    log: s.inbox.lines(),
                }
            })
            .collect()
    }

    /// The servers as `mcpServers` of ACP's `session/new` and `session/load`, and the panel rows
    /// that say which those are. `http` is whether the agent takes HTTP servers, `None` while it
    /// has not said.
    pub(crate) fn passed_on(&self, http: Option<bool>) -> (Vec<Value>, Vec<Row>) {
        let inner = self.shared.lock();
        let pairs = |v: &[(String, String)]| -> Vec<Value> {
            v.iter()
                .map(|(k, v)| json!({"name": k, "value": v}))
                .collect()
        };
        let mut list = vec![];
        let mut rows = vec![];
        for (name, s) in &inner.slots {
            let state = match &s.server.transport {
                _ if s.off => "disabled".to_string(),
                Err(why) => format!("failed  {why}"),
                _ if s.allowed == Some(false) => "not allowed".into(),
                _ if s.allowed.is_none() => "not allowed yet".into(),
                Ok(Transport::Stdio { command, args, env }) => {
                    let command = crate::sys::bin(command).to_string_lossy().into_owned();
                    list.push(
                        json!({"name": name, "command": command, "args": args, "env": pairs(env)}),
                    );
                    "passed on".into()
                }
                Ok(Transport::Http { url, headers }) => match http {
                    Some(true) => {
                        list.push(json!({"type": "http", "name": name, "url": url, "headers": pairs(headers)}));
                        "passed on".into()
                    }
                    Some(false) => "not passed on  ·  the agent takes no http".into(),
                    None => "passed on if the agent takes http".into(),
                },
            };
            rows.push(Row {
                name: name.clone(),
                state,
                log: vec![],
            });
        }
        (list, rows)
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.shared.lock().slots.clear();
    }
}

#[cfg(test)]
mod tests;
