//! opencode over ACP: one `opencode acp` for the session, so opencode can ask for permission and
//! noname's modes and rules answer. When it cannot start, [`super::Opencode`] takes over with one
//! `opencode run` per message.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::perm;
use super::{Opencode, Own, cfg_model, cli_args, how_to_send, list_sessions, own, run_cli};
use crate::engine::acp::{Acp, Set};
use crate::engine::cli::{Cli, set_model};
use crate::engine::{Can, Cut, Engine, Ev, List, McpList, Prompt, Reply, Version};

/// How long `opencode acp` gets to answer before `opencode run` takes over.
const ACP_START: Duration = Duration::from_secs(60);

/// A message noname holds on to until `opencode acp` has started.
#[derive(Clone)]
struct Held {
    text: String,
    imgs: crate::engine::Pics,
    mode: usize,
    t: u64,
    effort: String,
}

impl Held {
    fn of(p: &Prompt) -> Self {
        Held {
            text: p.text.to_string(),
            imgs: p.imgs.to_vec(),
            mode: p.mode,
            t: p.t,
            effort: p.effort.to_string(),
        }
    }

    fn prompt<'a>(&'a self, text: &'a str) -> Prompt<'a> {
        Prompt {
            text,
            imgs: &self.imgs,
            mode: self.mode,
            t: self.t,
            effort: &self.effort,
        }
    }
}

/// Why noname cannot make opencode ask before MCP tools when the user brings their own settings.
const OWN_CONFIG: &str = "OPENCODE_CONFIG_CONTENT is set, unset it to use them";

/// What has to be found out before `opencode acp` starts.
struct Prepared {
    /// The inline configuration, `None` when the user brings their own.
    config: Result<Option<String>, String>,
    /// The session `-c` continues, or why the sessions could not be listed.
    latest: Result<Option<String>, String>,
}

/// opencode as an [`Engine`].
pub(crate) struct Live {
    id: &'static str,
    program: String,
    /// The arguments as given, for `opencode run`.
    args: Vec<String>,
    acp: Acp,
    run: Option<Cli<Opencode>>,
    agent: Option<String>,
    /// Whether the next session is the latest one of the folder.
    latest: bool,
    preparing: Option<Receiver<Prepared>>,
    prepared: Option<Prepared>,
    /// The message that waits for [`Prepared`].
    held: Option<Held>,
    /// The message given to an agent that has not answered yet.
    unanswered: Option<(Held, Instant)>,
    env: Vec<PathBuf>,
    carry: Option<String>,
    notes: Vec<Ev>,
    said_unread: bool,
}

/// The arguments of `args` that `opencode acp` has another way for, and the rest.
struct Args {
    model: Option<String>,
    session: Option<String>,
    latest: bool,
    agent: Option<String>,
    variant: Option<String>,
    rest: Vec<String>,
}

fn read_args(args: &[String]) -> Args {
    let mut a = Args {
        model: None,
        session: None,
        latest: false,
        agent: None,
        variant: None,
        rest: vec![],
    };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            "-c" | "--continue" => a.latest = true,
            "-r" | "--resume" | "-s" | "--session" => a.session = it.next().cloned(),
            "-m" | "--model" => a.model = it.next().cloned(),
            "--agent" => a.agent = it.next().cloned(),
            "--variant" => a.variant = it.next().cloned(),
            _ => a.rest.push(x.clone()),
        }
    }
    a
}

fn prepare(program: String, latest: bool) -> Receiver<Prepared> {
    crate::job(move || {
        let v2 = super::learn(&program).v2;
        let config = if std::env::var_os(perm::VAR).is_some() {
            Ok(None)
        } else {
            perm::inline(&program, v2).map(Some)
        };
        let latest = if latest {
            latest_session(&program)
        } else {
            Ok(None)
        };
        Prepared { config, latest }
    })
}

/// The newest session of the working folder.
fn latest_session(program: &str) -> Result<Option<String>, String> {
    let cwd = match std::env::current_dir() {
        Ok(d) => d.to_string_lossy().to_string(),
        Err(e) => return Err(format!("no working folder: {e}")),
    };
    Ok(list_sessions(program, &cwd)?
        .into_iter()
        .next()
        .map(|s| s.0))
}

/// What `text` goes to the agent as, with the agent and model it asks for. opencode 2 answers a
/// command before it has run it, so noname fills in the command's template itself.
fn expand(text: &str, own: &Own) -> (String, Option<String>, Option<String>) {
    if !own.v2 {
        return (text.to_string(), None, None);
    }
    let named = |v: &String| (!v.is_empty()).then(|| v.clone());
    let tpl = own.template(text);
    let agent = tpl.and_then(|t| named(&t.agent));
    let model = tpl.and_then(|t| named(&t.model));
    (how_to_send(text, own).0, agent, model)
}

fn failed(m: &str) -> [Ev; 3] {
    [
        Ev::Reply(format!("**opencode:** {m}")),
        Ev::Failed,
        Ev::Done,
    ]
}

impl Live {
    /// opencode at `program`, which `/model` names `id`, started with `args`.
    pub(crate) fn new(id: &'static str, program: &str, args: Vec<String>) -> Self {
        let a = read_args(&args);
        let mut acp = Acp::with_command("opencode", vec![program.to_string(), "acp".into()]);
        if let Some(m) = &a.model {
            acp.choices.choose(Set::Model, m);
        }
        if let Some(v) = &a.variant {
            acp.choices.choose(Set::Effort, v);
        }
        acp.choices.unplanned = Some("build");
        acp.remember_always_here();
        if let Some(s) = &a.session {
            acp.resume(s);
        }
        if std::env::var_os(perm::VAR).is_some() {
            acp.withhold_mcp(Some(OWN_CONFIG.into()));
        }
        let latest = a.latest && a.session.is_none();
        let mut notes = vec![];
        if !a.rest.is_empty() {
            notes.push(Ev::Sys(format!(
                "opencode acp does not take {}, so it is left out",
                a.rest.join(" ")
            )));
        }
        Live {
            id,
            program: program.to_string(),
            args,
            acp,
            run: None,
            agent: a.agent,
            latest,
            preparing: Some(prepare(program.to_string(), latest)),
            prepared: None,
            held: None,
            unanswered: None,
            env: vec![],
            carry: None,
            notes,
            said_unread: false,
        }
    }

    /// Gives `held` to the agent, starting it when it does not run.
    fn give(&mut self, held: Held) -> Result<(), String> {
        let (text, agent, model) = expand(&held.text, &own(&self.program));
        let agent = if crate::MODES.get(held.mode) == Some(&"plan") {
            Some("plan".to_string())
        } else {
            agent.or_else(|| self.agent.clone())
        };
        self.acp.choices.once(Set::Mode, agent.as_deref());
        self.acp.choices.once(Set::Model, model.as_deref());
        if !self.acp.initialized() || !self.acp.running() {
            let since = self.unanswered.as_ref().map_or_else(Instant::now, |u| u.1);
            self.unanswered = Some((held.clone(), since));
        }
        self.acp.send(&held.prompt(&text))
    }

    /// Takes over what [`prepare`] found out and sends the message that waited for it.
    fn start_held(&mut self, out: &mut Vec<Ev>) {
        if let Some(r) = &self.preparing {
            let got = match r.try_recv() {
                Ok(p) => Some(p),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Prepared {
                    config: Err("reading its settings failed".into()),
                    latest: Ok(None),
                }),
            };
            if got.is_some() {
                self.preparing = None;
                self.prepared = got;
            }
        }
        if self.held.is_none() || self.prepared.is_none() {
            return;
        }
        let (Some(p), Some(held)) = (self.prepared.take(), self.held.take()) else {
            return;
        };
        self.acp.vars.clear();
        let withheld = match p.config {
            Ok(Some(c)) => {
                self.acp.vars.push((perm::VAR, c));
                None
            }
            Ok(None) => Some(OWN_CONFIG),
            Err(why) => {
                if !std::mem::replace(&mut self.said_unread, true) {
                    out.push(Ev::Sys(format!(
                        "opencode asks only where its own settings say so, they could not be read: {why}"
                    )));
                }
                Some("its settings could not be read")
            }
        };
        self.acp.withhold_mcp(withheld.map(String::from));
        self.acp.names_mcp_by_server(own(&self.program).mcp);
        if std::mem::take(&mut self.latest) {
            match p.latest {
                Ok(Some(s)) => self.acp.resume(&s),
                Ok(None) => {}
                Err(why) => out.push(Ev::Sys(format!(
                    "the last session was not found, this is a new one: {why}"
                ))),
            }
        }
        if let Err(m) = self.give(held) {
            self.unanswered = None;
            out.extend(failed(&m));
        }
    }

    /// Goes on with `opencode run`, because `opencode acp` did not start for the reason `why`.
    fn fall_back(&mut self, why: &str) -> Vec<Ev> {
        let session = self.acp.session();
        let model = self.acp.choices.chosen(Set::Model).map(String::from);
        self.acp.reset();
        let mut args = self.args.clone();
        if let Some(m) = model {
            set_model(&mut args, &m);
        }
        let mut run = Cli::new(Opencode::at(&self.program), args);
        run.set_env(self.env.clone());
        if let Some(s) = session {
            run.resume(&s);
        }
        // the engine keeps the chat for itself and hands nothing back
        if let Some(c) = self.carry.take() {
            run.carry(c);
        }
        let mut out = vec![Ev::Sys(format!(
            "opencode cannot ask for permission here: `opencode acp` did not start ({why})  ·  one `opencode run` per message takes over"
        ))];
        if let Some((held, _)) = self.unanswered.take()
            && let Err(m) = run.send(&held.prompt(&held.text))
        {
            out.extend(failed(&m));
        }
        self.run = Some(run);
        out
    }

    /// Falls back when `events` end a turn of an agent that never answered.
    fn started(&mut self, events: Vec<Ev>) -> Vec<Ev> {
        if self.acp.initialized() {
            self.unanswered = None;
            self.carry = None;
        }
        if self.unanswered.is_none() || !events.iter().any(|e| matches!(e, Ev::Failed)) {
            return events;
        }
        let why = events
            .iter()
            .find_map(|e| match e {
                Ev::Reply(t) => Some(t.trim_start_matches("**opencode:** ").to_string()),
                _ => None,
            })
            .unwrap_or_default();
        self.fall_back(&why)
    }
}

impl Engine for Live {
    fn name(&self) -> &str {
        "opencode"
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn model(&self) -> String {
        if let Some(r) = &self.run {
            return r.model();
        }
        let c = &self.acp.choices;
        c.chosen(Set::Model)
            .or_else(|| c.current(Set::Model))
            .map_or_else(cfg_model, String::from)
    }

    fn send(&mut self, p: &Prompt) -> Result<(), String> {
        if let Some(r) = &mut self.run {
            return r.send(p);
        }
        self.acp.set_mode(p.mode);
        if self.acp.running() {
            return self.give(Held::of(p));
        }
        self.held = Some(Held::of(p));
        if self.preparing.is_none() && self.prepared.is_none() {
            self.preparing = Some(prepare(self.program.clone(), self.latest));
        }
        Ok(())
    }

    fn poll(&mut self) -> Vec<Ev> {
        let mut out = std::mem::take(&mut self.notes);
        if let Some(r) = &mut self.run {
            out.extend(r.poll());
            return out;
        }
        out.extend(
            super::take_out()
                .into_iter()
                .map(|t| Ev::Reply(format!("```\n{t}\n```"))),
        );
        self.start_held(&mut out);
        let early = self.acp.notes();
        out.extend(self.started(early));
        for e in self.acp.drain() {
            out.extend(self.ingest(e));
            out.extend(self.acp.notes());
        }
        if self.run.is_none()
            && !self.acp.initialized()
            && self
                .unanswered
                .as_ref()
                .is_some_and(|u| u.1.elapsed() > ACP_START)
        {
            out.extend(self.fall_back("it did not answer"));
        }
        out
    }

    fn ingest(&mut self, e: Value) -> Vec<Ev> {
        if let Some(r) = &mut self.run {
            return r.ingest(e);
        }
        let compacted = self.acp.prompting()
            && e["params"]["update"]["_meta"]["opencode/compaction"]["status"] == "completed";
        let mut out = self.acp.ingest(e);
        if compacted {
            out.push(Ev::Sys("conversation compacted".into()));
        }
        self.started(out)
    }

    fn stop(&mut self) -> bool {
        self.held = None;
        self.unanswered = None;
        match &mut self.run {
            Some(r) => r.stop(),
            None => self.acp.stop(),
        }
    }

    fn reset(&mut self) {
        self.held = None;
        self.unanswered = None;
        self.carry = None;
        self.latest = false;
        match &mut self.run {
            Some(r) => r.reset(),
            None => self.acp.reset(),
        }
    }

    fn resume(&mut self, id: &str) {
        self.held = None;
        self.unanswered = None;
        self.carry = None;
        self.latest = false;
        match &mut self.run {
            Some(r) => r.resume(id),
            None => self.acp.resume(id),
        }
    }

    fn session(&self) -> Option<String> {
        match &self.run {
            Some(r) => r.session(),
            None => self.acp.session(),
        }
    }

    fn command(&mut self, c: &str, arg: &str) -> Reply {
        if let Some(r) = &mut self.run {
            return r.command(c, arg);
        }
        // a model id has a slash, a provider filter has none
        if (c == "models" && arg.contains('/')) || (c == "model" && !arg.is_empty()) {
            self.acp.choices.choose(Set::Model, arg);
            return Reply::Model(arg.to_string());
        }
        let own = own(&self.program);
        if let Some(v) = cli_args(c, arg, own.v2) {
            run_cli(&self.program, v, arg.to_string());
            return Reply::Toast(format!("/{c}: asking opencode..."));
        }
        let listed = !own.v2 || own.cmds.iter().any(|x| x.name == c) || c == "compact";
        match listed {
            true if arg.is_empty() => Reply::Send(format!("/{c}")),
            true => Reply::Send(format!("/{c} {arg}")),
            false => Reply::Unknown,
        }
    }

    fn commands(&self) -> Vec<(String, String)> {
        if let Some(r) = &self.run {
            return r.commands();
        }
        let own = own(&self.program);
        let mut v = super::builtins();
        v.extend(super::cmds(&self.program));
        // of opencode 2's own commands only this one is done when opencode says so
        let more = if own.v2 {
            vec![("compact".to_string(), "Compact the session".to_string())]
        } else {
            self.acp.commands()
        };
        for c in more {
            if !v.iter().any(|x| x.0 == c.0) {
                v.push(c);
            }
        }
        v
    }

    fn limits(&self) -> bool {
        false
    }

    fn lists_sessions(&self) -> bool {
        true
    }

    fn sessions(&self) -> Result<List, String> {
        if let Some(r) = &self.run {
            return r.sessions();
        }
        let cwd = match std::env::current_dir() {
            Ok(d) => d.to_string_lossy().to_string(),
            Err(e) => return Err(format!("no working folder: {e}")),
        };
        let (program, current) = (self.program.clone(), self.acp.session());
        Ok(Box::new(move || {
            let mut v = list_sessions(&program, &cwd)?;
            v.retain(|s| Some(&s.0) != current.as_ref());
            Ok(v)
        }))
    }

    fn carry(&mut self, c: String) -> Option<String> {
        match &mut self.run {
            Some(r) => r.carry(c),
            None => {
                self.carry.get_or_insert_with(|| c.clone());
                self.acp.carry(c)
            }
        }
    }

    fn can(&self, c: Can) -> bool {
        self.run.is_none() && self.acp.can(c)
    }

    fn rename(&mut self, title: &str) -> Result<(), String> {
        self.acp.rename(title)
    }

    fn branch(&mut self, name: &str) -> Result<(), String> {
        self.acp.branch(name)
    }

    fn btw(&mut self, q: &str, effort: &str) -> Result<(), String> {
        self.acp.btw(q, effort)
    }

    fn btw_close(&mut self) {
        self.acp.btw_close();
    }

    fn mcp_servers(&self) -> Option<McpList> {
        match &self.run {
            Some(_) => None,
            None => self.acp.mcp_servers(),
        }
    }

    fn follows_rules(&self) -> bool {
        self.run.is_none()
    }

    fn version(&self) -> Version {
        match self.acp.version() {
            Version::Unknown => Version::Ask("opencode"),
            v => v,
        }
    }

    fn lists_mcp(&self) -> bool {
        self.run.is_none() && self.acp.lists_mcp()
    }

    fn mcp(&mut self, act: Option<(&str, bool)>) -> Option<String> {
        match &self.run {
            Some(_) => None,
            None => self.acp.mcp(act),
        }
    }

    fn answer(&mut self, c: char) -> Vec<Ev> {
        self.acp.answer(c)
    }

    fn set_mode(&mut self, m: usize) {
        self.acp.set_mode(m);
    }

    fn reply(&mut self, s: &str) -> Option<String> {
        match &mut self.run {
            Some(r) => r.reply(s),
            None => super::refusal(s, &own(&self.program)),
        }
    }

    fn set_env(&mut self, dirs: Vec<PathBuf>) {
        self.env = dirs.clone();
        match &mut self.run {
            Some(r) => r.set_env(dirs),
            None => self.acp.set_env(dirs),
        }
    }

    fn rewind(&mut self, back: usize, kept: &str) -> Result<Option<Cut>, String> {
        if let Some(r) = &mut self.run {
            return r.rewind(back, kept);
        }
        if back == 0 {
            return Ok(None);
        }
        let Some(sid) = self.acp.session() else {
            return Err("opencode has not named its session yet".into());
        };
        let program = self.program.clone();
        Ok(Some(Box::new(move || {
            super::rewind_session(&program, &sid, back)
        })))
    }

    fn blank(&self) -> bool {
        self.session().is_none()
    }

    fn rewound(&mut self, sid: Option<String>) {
        match (&mut self.run, sid) {
            (Some(r), sid) => r.rewound(sid),
            (None, Some(s)) => self.acp.resume(&s),
            (None, None) => self.acp.reset(),
        }
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
