//! The native engine: noname's own agent loop, talking straight to a model API (any
//! OpenAI compatible provider, local or hosted, or Anthropic). Providers are flat files
//! (`prov`), sessions are JSON lines files that can be resumed.

pub(crate) mod api;
mod ask;
pub(crate) mod compact;
mod facts;
pub(crate) mod http;
mod mcp;
mod prompt;
pub(crate) mod prov;
mod sessions;
mod side;
pub(crate) mod tools;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Call, Can, Engine, Ev, McpList, Prompt, Reply, Version, one, skills};
use crate::St;
use crate::rules::{self, Gate, Kind, Places, Rules, Ruling};
use tools::{Need, Peek};

/// Shared between the engine and the thread of one turn; every turn gets its own, so a
/// stopped turn that is still finishing a tool can never pick up a later turn's state.
struct Ctl {
    stop: AtomicBool,
    /// Permission mode, an index into `MODES`; a change counts from the next tool call on.
    mode: AtomicUsize,
    run: http::Running,
    /// Answers to permission questions.
    ans: Mutex<Option<Sender<char>>>,
    /// The history as the turn goes, so a stop keeps what already happened.
    hist: Mutex<Vec<Value>>,
}

impl Ctl {
    fn new(hist: Vec<Value>, ans: Sender<char>, mode: usize) -> Arc<Ctl> {
        Arc::new(Ctl {
            stop: AtomicBool::new(false),
            mode: AtomicUsize::new(mode),
            run: Arc::new(Mutex::new(None)),
            ans: Mutex::new(Some(ans)),
            hist: Mutex::new(hist),
        })
    }
}

/// How long a session file that is still being written is waited for.
const WRITTEN: std::time::Duration = std::time::Duration::from_secs(5);
/// How many times one turn may ask the model again after a tool call.
const STEPS: usize = 200;
const CUTS: usize = 3;

/// The native engine.
pub(crate) struct Native {
    /// `provider/model`.
    spec: String,
    hist: Vec<Value>,
    sid: String,
    rx: Option<Receiver<Ev>>,
    /// The running turn, if any.
    ctl: Option<Arc<Ctl>>,
    /// What the user allowed for the whole session, see [`always_key`].
    always: Arc<Mutex<HashSet<String>>>,
    /// Events produced outside a turn (resumed history, command output).
    pend: Arc<Mutex<Vec<Ev>>>,
    /// Folders with extra skills (`<dir>/.claude/skills/<name>/SKILL.md`), from an environment.
    skills: Vec<PathBuf>,
    /// Whether the model was given with `-m`, so a resumed session does not replace it.
    fixed: bool,
    /// The agent profile in use.
    agent: Option<Agent>,
    /// Folder with the session files.
    dir: PathBuf,
    /// Folder with the permission rules.
    cfg: PathBuf,
    /// Writes those files, one after another, without holding up the window.
    disk: crate::sys::Queue,
    /// The MCP servers, started once a turn or `/mcp` needs them.
    mcp: Arc<crate::mcp::Hub>,
    /// The changes of the servers the `/mcp` panel has seen, once it was opened.
    panel: Option<u64>,
    /// The server `/mcp` asked about.
    trusting: Option<String>,
    /// The name of the session given with `/rename`, or "".
    title: String,
    /// What the providers' model lists say about their models.
    facts: facts::Cache,
    /// How full the session's context is.
    meter: Arc<Mutex<compact::Meter>>,
    /// The `/btw` question being answered.
    side: Option<side::Side>,
}

/// Folder for native sessions: `noname\sessions` under `LOCALAPPDATA` on Windows, otherwise
/// `noname/sessions` under `XDG_DATA_HOME` or `~/.local/share`.
/// The text of a user message's `content`, a string or a list of parts with images.
fn user_text(c: &Value) -> String {
    match c {
        Value::Array(ps) => {
            let t: Vec<&str> = ps.iter().filter_map(|p| p["text"].as_str()).collect();
            if t.is_empty() {
                "[image]".into()
            } else {
                t.join(" ")
            }
        }
        _ => c.as_str().unwrap_or("").trim().to_string(),
    }
}

/// Where to cut `hist` so its last `back` user messages and everything after them go.
fn cut(hist: &[Value], back: usize) -> Result<usize, String> {
    let users: Vec<usize> = hist
        .iter()
        .enumerate()
        .filter(|(_, m)| m["role"] == "user" && !compact::is_summary(m))
        .map(|(i, _)| i)
        .collect();
    users
        .len()
        .checked_sub(back)
        .and_then(|k| users.get(k).copied())
        .ok_or_else(|| {
            if hist.iter().any(compact::is_summary) {
                return "/compact summarized that message, rewind to a later one".into();
            }
            format!(
                "the session has {} messages, the chat {back} to drop",
                users.len()
            )
        })
}

fn sdir() -> PathBuf {
    #[cfg(windows)]
    if let Some(a) = crate::sys::envdir("LOCALAPPDATA") {
        return PathBuf::from(a).join("noname").join("sessions");
    }
    PathBuf::from(crate::sys::xdg("XDG_DATA_HOME", ".local/share"))
        .join("noname")
        .join("sessions")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `y-m-d` of a Unix time, in UTC.
fn date(t: u64) -> String {
    let z = (t / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn cwd() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The saved model, from `NONAME_MODEL` or the `native-model` file.
fn saved_model() -> Option<String> {
    first_set(
        std::env::var("NONAME_MODEL").ok(),
        // lint-allow(swallowed-error): no readable model file means no saved model, the caller picks the default
        std::fs::read_to_string(crate::sys::cfgfile("native-model")).ok(),
    )
}

fn first_set(env: Option<String>, file: Option<String>) -> Option<String> {
    let set = |s: String| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    env.and_then(set).or_else(|| file.and_then(set))
}

/// Adds a result for every tool call in `hist` that has none, so a turn stopped during a tool
/// or a permission question leaves a history that providers still accept.
fn close_calls(hist: &mut Vec<Value>) {
    let mut i = 0;
    while i < hist.len() {
        let mut open: Vec<(Value, Value)> = if hist[i]["role"] == "assistant" {
            hist[i]["tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| (c["id"].clone(), c["function"]["name"].clone()))
                .collect()
        } else {
            vec![]
        };
        i += 1;
        if open.is_empty() {
            continue;
        }
        while i < hist.len() && hist[i]["role"] == "tool" {
            let id = &hist[i]["tool_call_id"];
            open.retain(|(c, _)| c != id);
            i += 1;
        }
        for (id, name) in open {
            hist.insert(
                i,
                json!({"role": "tool", "tool_call_id": id, "name": name, "content": "error: interrupted by the user"}),
            );
            i += 1;
        }
    }
}

/// An agent profile: `<config>/agents/<name>.md` with optional `model:` and `tools:` lines
/// in a `---` front matter, and instructions in the body.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Agent {
    pub(crate) name: String,
    pub(crate) model: String,
    /// Tools the agent may use; empty means all.
    pub(crate) tools: Vec<String>,
    pub(crate) prompt: String,
}

/// Folder with the agent profiles.
pub(crate) fn agent_dir() -> String {
    crate::sys::cfgfile("agents")
}

/// Agent `name` from its file text `src`.
pub(crate) fn parse_agent(name: &str, src: &str) -> Agent {
    let mut a = Agent {
        name: name.to_string(),
        ..Agent::default()
    };
    let body = match src.strip_prefix("---") {
        Some(r) => match r.split_once("\n---") {
            Some((head, body)) => {
                let m: std::collections::BTreeMap<String, String> = head
                    .lines()
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                    .collect();
                a.model = m.get("model").cloned().unwrap_or_default();
                a.tools = m
                    .get("tools")
                    .map(|t| {
                        t.split([',', ' '])
                            .map(str::trim)
                            .filter(|x| !x.is_empty())
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                body
            }
            None => src,
        },
        None => src,
    };
    a.prompt = body.trim().to_string();
    a
}

/// Agent profile `name`.
///
/// # Errors
///
/// Returns a message for the chat when there is no such profile.
pub(crate) fn agent(name: &str) -> Result<Agent, String> {
    let f = std::path::Path::new(&agent_dir()).join(format!("{name}.md"));
    std::fs::read_to_string(&f)
        .map(|t| parse_agent(name, &t))
        // lint-allow(flattened-error): the message is shown in the chat, which takes text
        .map_err(|e| format!("agent {name}: {} ({e})", f.display()))
}

/// The names of all agent profiles, sorted.
fn agent_names() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(agent_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "md").then(|| Some(p.file_stem()?.to_str()?.to_string()))?
        })
        .collect();
    v.sort();
    v
}

/// Whether `x` from an agent's `tools:` line names native tool `n`. Case does not matter, so
/// Claude Code names like `Read` or `Bash(git:*)` select `read` and `bash`.
fn tool_is(x: &str, n: &str) -> bool {
    x.split('(').next().unwrap_or(x).eq_ignore_ascii_case(n)
}

/// The tool definitions an agent may use.
fn defs_for(a: Option<&Agent>) -> Value {
    let all = tools::defs();
    match a {
        Some(a) if !a.tools.is_empty() => Value::Array(
            all.as_array()
                .into_iter()
                .flatten()
                .filter(|t| {
                    t["function"]["name"]
                        .as_str()
                        .is_some_and(|n| a.tools.iter().any(|x| tool_is(x, n)))
                })
                .cloned()
                .collect(),
        ),
        _ => all,
    }
}

/// The system prompt: the setting, the project's rules as (file name, text) and the available
/// skills.
fn system(
    skills: &[(String, String, PathBuf)],
    agent: Option<&Agent>,
    rules: Option<&(&str, String)>,
) -> String {
    let mut s = format!(
        "You are a coding agent running in noname, a terminal UI. Working folder: {}. OS: {}. Date: {}.\n\
         Use the tools to read files, change them and run commands. Read before you edit. \
         Keep answers short; markdown is rendered.",
        cwd(),
        std::env::consts::OS,
        date(now())
    );
    if let Some((f, t)) = rules {
        s.push_str(&format!("\n\n# Project rules ({f})\n\n{t}"));
    }
    if !skills.is_empty() {
        s.push_str("\n\n");
        s.push_str(&super::skill_text(skills));
    }
    if let Some(a) = agent.filter(|a| !a.prompt.is_empty()) {
        s.push_str(&format!(
            "\n\n# You are the agent \"{}\"\n\n{}",
            a.name, a.prompt
        ));
    }
    s
}

/// Whether a tool that needs `n` may run in permission mode `mode` (an index of `MODES`):
/// `Ok(true)` runs it, `Ok(false)` asks first, `Err` refuses with a reason.
fn allowed(mode: usize, n: Need) -> Result<bool, &'static str> {
    match (mode, n) {
        (_, Need::Read) | (3 | 4, _) | (1, Need::Edit) => Ok(true),
        (2, Need::Peek) => Ok(false),
        (2, _) => Err("plan mode only reads; switch modes with shift+tab"),
        _ => Ok(false),
    }
}

/// What "always" remembers for a call: every edit in the project, every edit of this one file
/// outside of it, or this exact command.
fn always_key(name: &str, a: &Value, extra: &[PathBuf]) -> String {
    match tools::need(name, a, extra) {
        Need::Shell => format!("bash:{}", super::sv(a, "command")),
        Need::Guarded => format!("edit:{}", target(a, extra)),
        _ => "edit".into(),
    }
}

/// The file an edit with arguments `a` changes, for the question: where it really is when that
/// is not in the project.
fn target(a: &Value, extra: &[PathBuf]) -> String {
    let p = super::sv(a, "path");
    tools::guarded(&p, extra).unwrap_or(p)
}

fn folder_key(d: &Path) -> String {
    format!("read:{}", d.display())
}

/// The entries of the session's allow list that remember the answer about the rules file at `p`:
/// the one for yes and the one for no.
fn rules_keys(p: &Peek) -> [String; 2] {
    let (Peek::Secret(f) | Peek::Outside(f)) = p;
    ["rules", "no-rules"].map(|k| format!("{k}:{}", f.display()))
}

fn holds_home(d: &Path) -> bool {
    d.parent().is_none()
        || Path::new(&crate::sys::home())
            .canonicalize()
            .is_ok_and(|h| h.starts_with(d))
}

fn peek_key(p: &Peek) -> String {
    match p {
        Peek::Secret(f) => format!("env:{}", f.display()),
        Peek::Outside(f) if f.is_dir() || f.parent().is_some_and(holds_home) => folder_key(f),
        Peek::Outside(f) => folder_key(f.parent().unwrap_or(f)),
    }
}

struct Turn {
    spec: String,
    tools: Value,
    /// The system prompt, built when the turn starts.
    sys: String,
    skills: Vec<(String, String, PathBuf)>,
    agent: Option<Agent>,
    /// The effort level picked in noname, or "".
    effort: String,
    facts: facts::Cache,
    meter: Arc<Mutex<compact::Meter>>,
    free: Vec<PathBuf>,
    ctl: Arc<Ctl>,
    always: Arc<Mutex<HashSet<String>>>,
    tx: Sender<Ev>,
    ans: Receiver<char>,
    mcp: Option<Arc<crate::mcp::Hub>>,
    /// The `tools:` line of the agent, empty for all.
    only: Vec<String>,
    /// Where the permission rules are.
    rules: Places,
    /// Whether this turn already said that a rules file is broken.
    told: std::cell::Cell<bool>,
}

impl Turn {
    fn ev(&self, e: Ev) {
        let _ = self.tx.send(e);
    }

    fn stopped(&self) -> bool {
        self.ctl.stop.load(Ordering::Relaxed)
    }

    /// The permission rules as they are now.
    fn load_rules(&self) -> Rules {
        let rules = Rules::load(&self.rules);
        if let Some(m) = rules.broken()
            && !self.told.replace(true)
        {
            self.ev(Ev::Reply(format!("**permissions:** {m}")));
        }
        rules
    }

    /// Writes the rules `save` for this project, saying so when that fails.
    fn remember(&self, save: &[String]) {
        if let Err(m) = rules::remember(&self.rules, save) {
            let m = format!("**permissions:** the rule was not saved: {m}");
            self.ev(Ev::Reply(m));
        }
    }

    /// Asks the user about `what`, offering to write the allow rules `save`; `None` when the turn
    /// was stopped meanwhile.
    fn ask(&self, what: String, save: Vec<String>) -> Option<char> {
        self.ev(if save.is_empty() {
            Ev::Ask(what)
        } else {
            Ev::AskRule(what, save)
        });
        loop {
            match self.ans.recv_timeout(Duration::from_millis(100)) {
                Ok(c) => return Some(c),
                Err(RecvTimeoutError::Timeout) if !self.stopped() => {}
                Err(_) => return None,
            }
        }
    }

    fn push(&self, m: Value) {
        if let Ok(mut h) = self.ctl.hist.lock() {
            h.push(m);
        }
    }

    /// Adds the piece `t` that ends the streamed text `all` to the history, so a stop or a broken
    /// connection keeps what the chat already shows.
    fn grow(&self, t: &str, all: &str) {
        // providers refuse a blank message
        if all.trim().is_empty() {
            return;
        }
        if let Ok(mut h) = self.ctl.hist.lock() {
            if all[..all.len() - t.len()].trim().is_empty() {
                h.push(json!({"role": "assistant", "content": all}));
            } else if let Some(Value::String(s)) = h.last_mut().map(|m| &mut m["content"]) {
                s.push_str(t);
            }
        }
    }

    /// Puts the whole answer `st` in the place of what [`Turn::grow`] kept of it.
    fn finish(&self, st: &api::Step) {
        if let Ok(mut h) = self.ctl.hist.lock() {
            if !st.text.trim().is_empty() {
                h.pop();
            }
            h.push(st.message());
        }
    }

    /// Whether the project rules that lead to `p` may go into the prompt, decided like a read of
    /// that file; asks the user once per session where the permission rules leave it open.
    fn may_read_rules(&self, file: &str, p: &Peek) -> bool {
        let (Peek::Secret(f) | Peek::Outside(f)) = p;
        let rules = self.load_rules();
        let mode = rules.mode(self.ctl.mode.load(Ordering::Relaxed));
        let req = tools::request("read", &json!({"path": f}));
        let ruling = rules.judge(&req, mode);
        let [yes, no] = rules_keys(p);
        match rules::settle(
            &ruling,
            mode,
            req.kind == Kind::Reads,
            allowed(mode, Need::Peek),
        ) {
            Gate::Denied(rule) => {
                if self.keep_answer(no, &yes) {
                    let file = format!("{file} is left out, your rule {rule} denies reading it");
                    self.ev(Ev::Sys(file));
                }
                return false;
            }
            Gate::Refused(_) => return false,
            Gate::Run => {
                self.keep_answer(yes, &no);
                return true;
            }
            Gate::Ask => {}
        }
        let known = self.always.lock().ok().and_then(|s| {
            let said = s.contains(&yes);
            (said || s.contains(&no)).then_some(said)
        });
        if ruling == Ruling::Open
            && let Some(may) = known
        {
            return may;
        }
        let what = format!(
            "read {} as project rules, {file} links there",
            tools::shown(f)
        );
        let save = rules.offer(&req, mode);
        let may = match self.ask(what, save.clone()) {
            Some('p') if !save.is_empty() => {
                self.remember(&save);
                true
            }
            Some(c) => c != 'n',
            None => return false,
        };
        if may {
            self.keep_answer(yes, &no);
        } else {
            self.keep_answer(no, &yes);
        }
        may
    }

    /// Keeps the answer `key` for the session in place of its opposite `other`; says whether it
    /// is new.
    fn keep_answer(&self, key: String, other: &str) -> bool {
        self.always.lock().is_ok_and(|mut s| {
            s.remove(other);
            s.insert(key)
        })
    }

    /// The provider, the model and the key the turn talks to.
    fn reach(&self) -> Result<(prov::Prov, String, String), String> {
        let (p, model) = prov::split(&self.spec)?;
        if p.url.is_empty() {
            return Err(format!(
                "no provider `{}`  ·  built in: {}, or add one as a file in {}",
                p.name,
                prov::names().join(", "),
                crate::engine::reg::dir()
            ));
        }
        if model.is_empty() {
            return Err(format!(
                "no model is picked  ·  type /model {}/MODEL (list them with /models {})",
                p.name, p.name
            ));
        }
        p.context.clone()?;
        let key = prov::key(&p)?;
        Ok((p, model, key))
    }

    /// The effort level to send to `p`, unless its provider or the model does not take it; that is
    /// said once.
    fn effort_for(&self, p: &prov::Prov, model: &str, facts: &facts::Facts) -> Option<String> {
        if self.effort.is_empty() {
            return None;
        }
        let Ok(mut m) = self.meter.lock() else {
            return None;
        };
        if m.no_effort.contains(&self.spec) {
            return None;
        }
        if facts
            .efforts
            .as_ref()
            .is_some_and(|l| !l.contains(&self.effort))
        {
            m.no_effort.insert(self.spec.clone());
            self.ev(Ev::Reply(format!(
                "**{}:** {model} does not take effort {}, asked without it",
                p.name, self.effort
            )));
            return None;
        }
        Some(self.effort.clone())
    }

    fn read_rules(&mut self) {
        let rules = prompt::rules(|f, p| self.may_read_rules(f, p));
        self.sys = system(&self.skills, self.agent.as_ref(), rules.as_ref());
        let extra = self.load_rules();
        if !extra.extra().is_empty() {
            let v: Vec<String> = extra.extra().iter().map(|d| tools::shown(d)).collect();
            self.sys
                .push_str(&format!("\n\nYou may also work in: {}", v.join(", ")));
        }
    }

    fn run(mut self) {
        self.read_rules();
        let mut tok = 0u64;
        let mut cuts = 0;
        self.meet_servers();
        for n in 0.. {
            if self.stopped() {
                break;
            }
            if n == STEPS {
                self.ev(Ev::Reply(format!(
                    "**native:** stopped early, it reached {STEPS} steps for one turn  ·  send `continue` to go on"
                )));
                break;
            }
            let (p, model, key) = match self.reach() {
                Ok(x) => x,
                Err(m) => {
                    self.ev(Ev::Err(format!("native did not answer: {m}")));
                    break;
                }
            };
            let facts = facts::of(&self.facts, &p, &key, &model);
            let offered = self.offered();
            let compacted = self.make_room(&p, &model, &key, &facts, &offered);
            tok = tok.saturating_add(compacted.unwrap_or(0));
            if self.stopped() {
                break;
            }
            let effort = self.effort_for(&p, &model, &facts);
            let mut msgs = vec![json!({"role": "system", "content": self.sys})];
            if let Ok(h) = self.ctl.hist.lock() {
                msgs.extend(h.iter().cloned());
            }
            let body = match api::request(&p, &model, &msgs, &offered, effort.as_deref()) {
                Ok(b) => b,
                Err(m) => {
                    self.ev(Ev::Err(format!("native did not answer: {m}")));
                    break;
                }
            };
            let mut st = api::Step::default();
            let (tk, hk) = (format!("t{n}"), format!("h{n}"));
            let r = http::stream(
                &format!("{}{}", p.url, api::path(p.api)),
                &api::headers(p.api, &key),
                &body,
                &self.ctl.run,
                &self.ctl.stop,
                |l| {
                    // a line of text can carry the end of the thinking too
                    let thought = st.think.len();
                    let piece = st.line(p.api, l);
                    if st.think.len() > thought {
                        self.ev(Ev::Msg {
                            key: hk.clone(),
                            think: true,
                            text: st.think.trim().to_string(),
                        });
                    }
                    if let Some(api::Piece::Text(t)) = piece {
                        self.grow(&t, &st.text);
                        self.ev(Ev::Delta {
                            key: tk.clone(),
                            text: t,
                            done: false,
                        })
                    }
                },
            );
            if self.stopped() {
                break;
            }
            let status = match r {
                Ok(s) => s,
                Err(e) => {
                    self.ev(Ev::Err(format!("native did not answer: {}", one(&e, 300))));
                    break;
                }
            };
            st.end(status);
            if let Some(e) = &st.err {
                if let Some(l) = effort.filter(|_| ask::refuses_effort(status, e)) {
                    if let Ok(mut m) = self.meter.lock() {
                        m.no_effort.insert(self.spec.clone());
                    }
                    self.ev(Ev::Reply(format!(
                        "**{}:** does not take effort {l} ({}), asked again without it",
                        p.name,
                        one(e, 200)
                    )));
                    continue;
                }
                self.ev(Ev::Err(format!(
                    "{} did not answer: {}",
                    p.name,
                    advice(&p, status, &one(e, 300))
                )));
                break;
            }
            tok = tok.saturating_add(st.tok);
            let cut = st.drop_cut_calls();
            self.finish(&st);
            self.measure(&st, &facts, compacted.is_some());
            if st.calls.is_empty() {
                if let Some(l) = st.cut {
                    self.ev(Ev::Reply(format!(
                        "**{}:** stopped early, it reached {l}",
                        p.name
                    )));
                } else if !st.whole {
                    self.ev(Ev::Err(format!(
                        "the connection to {} ended in the middle of the answer  ·  send `continue` to go on",
                        p.name
                    )));
                }
                break;
            }
            for (i, (c, cut)) in st.calls.iter().zip(&cut).enumerate() {
                let key = format!("c{n}.{i}");
                let out = match cut {
                    Some(limit) => json!(self.refuse_cut(&p.name, c, limit)),
                    None => match self.mcp_tool(&offered, &c.name) {
                        Some(tool) => self.call_mcp(&key, &tool, &c.args),
                        None => json!(self.call(&key, c)),
                    },
                };
                self.push(
                    json!({"role": "tool", "tool_call_id": c.id, "name": c.name, "content": out}),
                );
            }
            cuts = if cut.iter().any(Option::is_some) {
                cuts + 1
            } else {
                0
            };
            if cuts == CUTS {
                self.ev(Ev::Reply(format!(
                    "**{}:** stopped early, {CUTS} steps in a row had a tool call cut short  ·  ask for smaller steps, or set a higher `max_tokens` in the engine file",
                    p.name
                )));
                break;
            }
        }
        if tok > 0 {
            self.ev(Ev::Recap { tok, secs: None });
        }
        self.ev(Ev::Done);
    }

    /// Keeps and reports how full the context is after the answer `st`.
    fn measure(&self, st: &api::Step, facts: &facts::Facts, compacted: bool) {
        let Some(used) = st.context else { return };
        let len = self.ctl.hist.lock().map_or(0, |h| h.len());
        if let Ok(mut m) = self.meter.lock() {
            m.used = Some((used, len));
        }
        self.ev(Ev::Context {
            used: Some(used),
            window: facts.window,
        });
        if compacted && facts.window.is_some_and(|w| compact::Meter::full(used, w)) {
            self.give_up();
        }
    }

    fn refuse_cut(&self, provider: &str, c: &api::Ask, limit: &str) -> String {
        self.ev(Ev::Reply(format!(
            "**{provider}:** a {} call was cut at {limit} and did not run",
            c.name
        )));
        format!(
            "error: the call was cut at {limit} before it was complete, so it did not run  ·  split it into smaller steps, for example write the start of a long file and add the rest with edit"
        )
    }

    /// Runs one tool call, shown as the chat block `key`, and returns the text for the model. The
    /// call's own id is no key, some providers use one again in the next step.
    fn call(&self, key: &str, c: &api::Ask) -> String {
        let a: Value = match serde_json::from_str(if c.args.is_empty() { "{}" } else { &c.args }) {
            Ok(a) => a,
            Err(e) => return format!("error: the arguments are not JSON: {e}"),
        };
        let (k, arg) = tools::label(&c.name, &a);
        let known_tool = self
            .tools
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["function"]["name"] == c.name.as_str());
        let show = |st: St, sum: String, body| {
            self.ev(Ev::Call {
                key: key.to_string(),
                call: Call {
                    k,
                    nm: c.name.clone(),
                    a: arg.clone(),
                    st,
                    sum,
                    body,
                },
            })
        };
        show(St::Run, String::new(), vec![]);
        if !known_tool {
            show(St::Err, "not available".into(), vec![]);
            return format!("error: no tool named {} here", c.name);
        }
        if self.stopped() {
            show(St::Err, "interrupted".into(), vec![]);
            return "error: the user stopped the turn".into();
        }
        let rules = self.load_rules();
        let extra = rules.extra();
        let mut free = self.free.clone();
        free.extend(extra.iter().filter_map(|d| tools::real(d)));
        let peek = tools::peek(&c.name, &a, &free);
        let (need, ak) = match &peek {
            Some(p) => (Need::Peek, peek_key(p)),
            None => (
                tools::need(&c.name, &a, extra),
                always_key(&c.name, &a, extra),
            ),
        };
        let known = self.always.lock().is_ok_and(|s| match &peek {
            Some(Peek::Outside(f)) => f.ancestors().any(|d| s.contains(&folder_key(d))),
            _ => s.contains(&ak),
        });
        let mode = rules.mode(self.ctl.mode.load(Ordering::Relaxed));
        let req = tools::request(&c.name, &a);
        let ruling = rules.judge(&req, mode);
        let reads = req.kind == Kind::Reads;
        match rules::settle(&ruling, mode, reads, allowed(mode, need)) {
            Gate::Denied(rule) => {
                show(St::Err, format!("denied by your rule {rule}"), vec![]);
                return format!("error: the user's permission rule {rule} denies this");
            }
            Gate::Refused(why) => {
                show(St::Err, why.into(), vec![]);
                return format!("error: not allowed: {why}");
            }
            Gate::Ask if !known || ruling != Ruling::Open => {
                let what = match &peek {
                    Some(Peek::Secret(f) | Peek::Outside(f)) => {
                        format!("{} {}", c.name, tools::shown(f))
                    }
                    None if need == Need::Shell => super::sv(&a, "command"),
                    None => format!("{} {}", c.name, target(&a, extra)),
                };
                let save = rules.offer(&req, mode);
                match self.ask(what, save.clone()) {
                    Some('a') => {
                        if let Ok(mut s) = self.always.lock() {
                            s.insert(ak);
                        }
                    }
                    Some('y') => {}
                    Some('p') if !save.is_empty() => self.remember(&save),
                    _ => {
                        show(St::Err, "denied".into(), vec![]);
                        return "error: the user denied this action".into();
                    }
                }
            }
            Gate::Ask | Gate::Run => {}
        }
        let o = tools::run(&c.name, &a, &self.ctl.stop, &|p| rules.hides(p));
        show(if o.ok { St::Ok } else { St::Err }, o.sum, o.body);
        o.text
    }
}

impl Native {
    /// Builds the engine from the command line: `-m provider/model`, `-c`, `-r ID`.
    pub(crate) fn new(args: Vec<String>) -> Native {
        let mut spec = None;
        let mut sid = None;
        let mut last = false;
        let mut agent_name = None;
        let mut it = args.into_iter();
        while let Some(x) = it.next() {
            match x.as_str() {
                "-m" | "--model" => spec = it.next(),
                "-r" | "--resume" => sid = it.next(),
                "-c" | "--continue" => last = true,
                "--agent" => agent_name = it.next(),
                _ => {}
            }
        }
        let fixed = spec.is_some();
        let mut n = Native {
            fixed,
            agent: None,
            spec: spec.or_else(saved_model).unwrap_or_else(|| "ollama".into()),
            hist: vec![],
            sid: String::new(),
            rx: None,
            ctl: None,
            always: Arc::new(Mutex::new(HashSet::new())),
            pend: Arc::new(Mutex::new(vec![])),
            skills: vec![],
            dir: sdir(),
            cfg: PathBuf::from(crate::sys::cfgdir()),
            disk: crate::sys::Queue::new(),
            mcp: Arc::new(crate::mcp::Hub::new(crate::mcp::Paths::here())),
            panel: None,
            trusting: None,
            title: String::new(),
            facts: facts::Cache::default(),
            meter: Arc::default(),
            side: None,
        };
        if let Some(a) = agent_name {
            n.use_agent(&a);
        }
        if let Some(id) = sid.or_else(|| last.then(|| sessions::latest(&sdir(), &cwd())).flatten())
        {
            n.resume(&id);
        }
        n
    }

    /// Switches to agent profile `name`; its model applies unless one was given with `-m`.
    fn use_agent(&mut self, name: &str) -> Option<String> {
        match agent(name) {
            Ok(a) => {
                if !self.fixed && !a.model.is_empty() {
                    self.spec = a.model.clone();
                }
                self.agent = Some(a);
                Some(self.spec.clone())
            }
            Err(m) => {
                self.note(Ev::Sys(m));
                None
            }
        }
    }

    /// Copies the running turn's history into the session.
    fn take_hist(&mut self) {
        if let Some(mut h) = self
            .ctl
            .as_ref()
            .and_then(|c| c.hist.lock().ok().map(|h| h.clone()))
        {
            close_calls(&mut h);
            self.hist = h;
        }
    }

    /// Stops the running turn and keeps what it did so far in the session, so the model
    /// knows about files it already changed. Its events still arrive, up to its `Done`.
    fn halt(&mut self) {
        if let Some(c) = &self.ctl {
            c.stop.store(true, Ordering::Relaxed);
            if let Some(mut ch) = c.run.lock().ok().and_then(|mut r| r.take()) {
                crate::proc::bury(&mut ch, || ());
            }
        }
        self.take_hist();
        self.ctl = None;
        self.save();
    }

    /// Makes the saved session `s` with id `id` the current one.
    fn open(&mut self, id: &str, s: sessions::Saved) {
        let sessions::Saved {
            model,
            title,
            context,
            mut msgs,
            ..
        } = s;
        // a turn still running belongs to the old session; neither its history nor its events
        // must end up in this one
        if self.ctl.is_some() {
            self.stop();
        }
        self.always = Arc::default();
        self.meter = Arc::default();
        self.side = None;
        if !self.fixed && !model.is_empty() {
            self.spec = model;
        }
        for m in &msgs {
            let t = m["content"].as_str().unwrap_or("").trim();
            match m["role"].as_str() {
                Some("user") if compact::is_summary(m) => self.note(Ev::Sys(
                    "earlier messages were summarized by /compact".into(),
                )),
                // every user message gets a chat block, so a rewind counts the same messages
                Some("user") => self.note(Ev::User(user_text(&m["content"]))),
                Some("assistant") if !t.is_empty() => self.note(Ev::Reply(t.to_string())),
                _ => {}
            }
        }
        // sessions saved before stopped turns were closed can still end in an open tool call
        close_calls(&mut msgs);
        if let Some(used) = context {
            if let Ok(mut m) = self.meter.lock() {
                m.used = Some((used, msgs.len()));
            }
            self.note(Ev::Context {
                used: Some(used),
                window: self.facts_now().window,
            });
        }
        self.note(Ev::Title(title.clone()));
        self.title = title;
        self.hist = msgs;
        self.sid = id.to_string();
    }

    /// What is known about the model that runs, without asking for it.
    fn facts_now(&self) -> facts::Facts {
        match prov::split(&self.spec) {
            Ok((p, model)) => facts::known(&self.facts, &p, &model),
            Err(m) => {
                crate::report(m);
                facts::Facts::default()
            }
        }
    }

    /// The history as it is now, also in the middle of a turn.
    fn history(&self) -> Vec<Value> {
        let mut h = self
            .ctl
            .as_ref()
            .and_then(|c| c.hist.lock().ok().map(|h| h.clone()))
            .unwrap_or_else(|| self.hist.clone());
        close_calls(&mut h);
        h
    }

    /// The project rules as far as they go without a new question to the user.
    fn rules_now(&self) -> Option<(&'static str, String)> {
        let denied = Rules::load(&self.places());
        prompt::rules(|_, p| {
            let (Peek::Secret(f) | Peek::Outside(f)) = p;
            !denied.hides(f)
                && self
                    .always
                    .lock()
                    .is_ok_and(|s| s.contains(&rules_keys(p)[0]))
        })
    }

    /// Where the permission rules of this session are.
    fn places(&self) -> Places {
        Places {
            cfg: self.cfg.clone(),
            ..Places::here()
        }
    }

    fn note(&self, e: Ev) {
        if let Ok(mut p) = self.pend.lock() {
            p.push(e);
        }
    }

    fn save(&self) {
        if self.sid.is_empty() {
            return;
        }
        let d = &self.dir;
        if let Err(e) = std::fs::create_dir_all(d) {
            self.note(unsaved("this session was not saved", &e, d));
            return;
        }
        let mut meta = json!({"cwd": cwd(), "model": self.spec, "t": now()});
        if !self.title.is_empty() {
            meta["title"] = json!(self.title);
        }
        if let Some((used, _)) = self.meter.lock().ok().and_then(|m| m.used) {
            meta["ctx"] = json!(used);
        }
        let mut s = meta.to_string();
        for m in &self.hist {
            s.push('\n');
            s.push_str(&m.to_string());
        }
        s.push('\n');
        // transcripts hold whatever the tools read, so only the user may read them
        let f = d.join(format!("{}.jsonl", self.sid));
        let (pend, d) = (self.pend.clone(), d.clone());
        self.disk.run(move || {
            // replaced in one step, so a full disk or a kill leaves the old transcript whole
            if let Err(e) = crate::sys::save(&f, s)
                && let Ok(mut p) = pend.lock()
            {
                p.push(unsaved("this session was not saved", &e, &d));
            }
        });
    }

    /// A turn of the current session.
    fn turn(&self, ctl: Arc<Ctl>, tx: Sender<Ev>, ans: Receiver<char>, effort: &str) -> Turn {
        let listed = skills(&self.skills);
        Turn {
            spec: self.spec.clone(),
            tools: defs_for(self.agent.as_ref()),
            sys: String::new(),
            free: tools::free_roots(&self.skills, &listed),
            skills: listed,
            agent: self.agent.clone(),
            effort: effort.to_string(),
            facts: self.facts.clone(),
            meter: self.meter.clone(),
            ctl,
            always: self.always.clone(),
            tx,
            ans,
            mcp: mcp::for_agent(&self.mcp, self.agent.as_ref()),
            only: self
                .agent
                .as_ref()
                .map_or_else(Vec::new, |a| a.tools.clone()),
            rules: self.places(),
            told: std::cell::Cell::new(false),
        }
    }

    /// Lists the models of `p` in the background.
    fn models(&self, name: &str) {
        let asked = if name.is_empty() { &self.spec } else { name };
        let p = match prov::split(asked) {
            Ok((p, _)) => p,
            Err(m) => {
                self.note(Ev::Reply(format!("**native:** {m}")));
                return;
            }
        };
        let pend = self.pend.clone();
        std::thread::spawn(move || {
            let r = prov::key(&p)
                .and_then(|k| http::get(&format!("{}/models", p.url), &api::headers(p.api, &k)));
            let t = match r.map(|b| serde_json::from_str::<Value>(&b)) {
                Ok(Ok(v)) => {
                    let mut ids: Vec<String> = v["data"]
                        .as_array()
                        .or(v["models"].as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|m| m["id"].as_str().or(m["name"].as_str()))
                        .map(|id| format!("{}/{id}", p.name))
                        .collect();
                    ids.sort();
                    if ids.is_empty() {
                        format!("{}: no models listed", p.name)
                    } else {
                        format!("```\n{}\n```", ids.join("\n"))
                    }
                }
                Ok(Err(e)) => format!("**{}:** unreadable model list: {e}", p.name),
                Err(e) => format!("**{}:** {}", p.name, one(&e, 200)),
            };
            if let Ok(mut q) = pend.lock() {
                q.push(Ev::Reply(t));
            }
        });
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        if self.ctl.is_some() {
            self.halt();
        }
        self.disk.wait(WRITTEN);
    }
}

impl Engine for Native {
    fn name(&self) -> &str {
        "native"
    }

    fn model(&self) -> String {
        self.spec.clone()
    }

    fn send(&mut self, p: &Prompt) -> Result<(), String> {
        if self.sid.is_empty() {
            self.sid = sessions::new_id(&self.dir, now(), "");
        }
        let content = if p.imgs.is_empty() {
            json!(p.text)
        } else {
            let mut parts = vec![json!({"type": "text", "text": p.text})];
            for (m, b) in p.imgs {
                parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:{m};base64,{}", crate::img::b64(b))}}));
            }
            Value::Array(parts)
        };
        self.hist.push(json!({"role": "user", "content": content}));
        // the resume hint names this session from now on, so it has to exist
        self.save();
        if self.trusting.take().is_some() {
            self.note(Ev::Withdraw);
        }
        let (tx, rx) = channel();
        let (atx, arx) = channel();
        let ctl = Ctl::new(self.hist.clone(), atx, p.mode);
        self.ctl = Some(ctl.clone());
        let t = self.turn(ctl, tx, arx, p.effort);
        std::thread::spawn(move || t.run());
        self.rx = Some(rx);
        Ok(())
    }

    fn poll(&mut self) -> Vec<Ev> {
        let mut out = self
            .pend
            .lock()
            .map(|mut p| std::mem::take(&mut *p))
            .unwrap_or_default();
        out.extend(self.hear_servers());
        if let Some(side) = &self.side {
            let (v, over) = side.poll();
            out.extend(v);
            if over {
                self.side = None;
            }
        }
        let evs: Vec<Ev> = match &self.rx {
            Some(r) => r.try_iter().collect(),
            None => return out,
        };
        for e in evs {
            if matches!(e, Ev::Done) {
                self.rx = None;
                // no turn left means it was stopped and its history is already saved
                if self.ctl.is_some() {
                    self.take_hist();
                    self.ctl = None;
                    self.save();
                }
            }
            out.push(e);
        }
        out
    }

    fn ingest(&mut self, _e: Value) -> Vec<Ev> {
        vec![]
    }

    fn stop(&mut self) -> bool {
        self.trusting = None;
        self.halt();
        self.rx = None;
        true
    }

    fn reset(&mut self) {
        self.stop();
        self.hist.clear();
        self.sid.clear();
        self.title.clear();
        self.always = Arc::default();
        self.meter = Arc::default();
        self.side = None;
    }

    fn resume(&mut self, id: &str) {
        // its last lines may still be on their way
        self.disk.wait(WRITTEN);
        let f = self.dir.join(format!("{id}.jsonl"));
        let mut got = sessions::load(&f);
        if self.ctl.is_some() && (self.sid == id || got.is_some()) {
            // the end of the running turn belongs to its session
            self.stop();
            self.disk.wait(WRITTEN);
            got = sessions::load(&f);
        }
        match got {
            Some(s) => self.open(id, s),
            None => self.note(Ev::Sys(format!("no native session {id}"))),
        }
    }

    fn session(&self) -> Option<String> {
        (!self.sid.is_empty()).then(|| self.sid.clone())
    }

    fn blank(&self) -> bool {
        self.hist.is_empty()
    }

    fn rewind(&mut self, back: usize, _kept: &str) -> Result<Option<crate::engine::Cut>, String> {
        self.stop();
        if back == 0 {
            return Ok(None);
        }
        let cut = cut(&self.hist, back)?;
        self.hist.truncate(cut);
        if let Ok(mut m) = self.meter.lock() {
            m.used = None;
            m.stuck = false;
        }
        self.note(Ev::Context {
            used: None,
            window: None,
        });
        self.save();
        Ok(None)
    }

    fn set_mode(&mut self, m: usize) {
        if let Some(c) = &self.ctl {
            c.mode.store(m, Ordering::Relaxed);
        }
    }

    fn mcp_servers(&self) -> Option<McpList> {
        let hub = self.mcp.clone();
        Some(Box::new(move || {
            hub.reload();
            Ok(hub.rows())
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

    fn answer(&mut self, c: char) -> Vec<Ev> {
        if self.answered_server(c) {
            return vec![];
        }
        let tx = self
            .ctl
            .as_ref()
            .and_then(|c| c.ans.lock().ok().and_then(|a| a.clone()));
        if let Some(tx) = tx {
            let _ = tx.send(c);
        }
        vec![]
    }

    fn command(&mut self, c: &str, arg: &str) -> Reply {
        match c {
            "model" if arg.is_empty() => Reply::Toast(format!(
                "model {}  ·  /model PROVIDER/MODEL switches, /models lists",
                self.spec
            )),
            "model" => {
                self.spec = arg.to_string();
                self.fixed = true;
                if let Err(e) = std::fs::create_dir_all(crate::sys::cfgdir())
                    .and_then(|()| std::fs::write(crate::sys::cfgfile("native-model"), arg))
                {
                    self.note(unsaved(
                        "the model choice was not saved",
                        &e,
                        std::path::Path::new(&crate::sys::cfgdir()),
                    ));
                }
                Reply::Model(arg.to_string())
            }
            "models" => {
                self.models(arg);
                Reply::Toast("asking for the model list...".into())
            }
            "providers" => {
                // a key command may take long or ask for a password
                let pend = self.pend.clone();
                std::thread::spawn(move || {
                    let t = providers_text();
                    if let Ok(mut q) = pend.lock() {
                        q.push(Ev::Reply(t));
                    }
                });
                Reply::Toast("checking the provider keys...".into())
            }
            "agent" if arg.is_empty() => Reply::Toast(match &self.agent {
                Some(a) => format!("agent {}  ·  /agent NAME switches, /agents lists", a.name),
                None => "no agent  ·  /agent NAME switches, /agents lists".into(),
            }),
            "agent" => match self.use_agent(arg) {
                Some(m) => Reply::Model(m),
                None => Reply::Toast(format!("no agent {arg}")),
            },
            "agents" => {
                let v = agent_names();
                self.note(Ev::Reply(if v.is_empty() {
                    format!(
                        "no agent profiles yet: add `NAME.md` to `{}` (front matter `model:` and `tools:`, body = instructions)",
                        agent_dir()
                    )
                } else {
                    v.iter()
                        .map(|n| format!("- {n}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                }));
                Reply::Toast("agents".into())
            }
            _ => Reply::Unknown,
        }
    }

    fn commands(&self) -> Vec<(String, String)> {
        [
            ("model", "show or switch: /model PROVIDER/MODEL"),
            ("models", "list models: /models [PROVIDER]"),
            ("providers", "configured providers and their keys"),
            ("agent", "show or switch the agent profile: /agent NAME"),
            ("agents", "list agent profiles"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
    }

    fn limits(&self) -> bool {
        false
    }

    fn set_env(&mut self, dirs: Vec<PathBuf>) {
        self.skills = dirs;
    }

    fn can(&self, _c: Can) -> bool {
        true
    }

    fn compact(&mut self, keep: &str) -> Result<(), String> {
        if self.hist.is_empty() {
            return Err("nothing to compact yet".into());
        }
        let (tx, rx) = channel();
        let (atx, arx) = channel();
        let ctl = Ctl::new(self.hist.clone(), atx, 0);
        self.ctl = Some(ctl.clone());
        let mut t = self.turn(ctl, tx, arx, "");
        let rules = self.rules_now();
        t.sys = system(&t.skills, t.agent.as_ref(), rules.as_ref());
        let keep = keep.to_string();
        std::thread::spawn(move || t.compact_now(&keep));
        self.rx = Some(rx);
        Ok(())
    }

    fn context(&mut self) {
        let skills = skills(&self.skills);
        let (agent, rules) = (self.agent.clone(), self.rules_now());
        let (spec, hist, pend) = (self.spec.clone(), self.history(), self.pend.clone());
        let (cache, used) = (
            self.facts.clone(),
            self.meter.lock().ok().and_then(|m| m.size(&hist)),
        );
        let hub = mcp::for_agent(&self.mcp, self.agent.as_ref());
        // the window may have to be asked for
        std::thread::spawn(move || {
            let window = match prov::split(&spec) {
                Ok((p, model)) if !p.url.is_empty() => match prov::key(&p) {
                    Ok(key) => facts::of(&cache, &p, &key, &model).window,
                    Err(_) => facts::known(&cache, &p, &model).window,
                },
                _ => None,
            };
            let tools = defs_for(agent.as_ref());
            let only = agent.as_ref().map_or(&[][..], |a| &a.tools[..]);
            let servers = hub.map_or_else(Vec::new, |h| mcp::definitions(&h, only));
            let parts = prompt::Parts {
                skills: &skills,
                agent: agent.as_ref(),
                rules,
                tools: &tools,
                mcp: &servers,
                hist: &hist,
            };
            if let Ok(mut q) = pend.lock() {
                q.push(Ev::Reply(prompt::report(&parts, window, used)));
            }
        });
    }

    fn effort_levels(&self) -> Vec<String> {
        self.facts_now()
            .efforts
            .unwrap_or_else(|| crate::EFF.iter().map(|e| e.to_string()).collect())
    }

    fn effort_changed(&mut self) {
        if let Ok(mut m) = self.meter.lock() {
            m.no_effort.clear();
        }
    }

    fn btw(&mut self, q: &str, effort: &str) -> Result<(), String> {
        let skills = skills(&self.skills);
        let rules = self.rules_now();
        self.side = Some(side::Side::start(side::Question {
            spec: self.spec.clone(),
            sys: system(&skills, self.agent.as_ref(), rules.as_ref()),
            hist: self.history(),
            text: q.to_string(),
            effort: effort.to_string(),
            meter: self.meter.clone(),
        }));
        Ok(())
    }

    fn btw_close(&mut self) {
        self.side = None;
    }

    fn rename(&mut self, title: &str) -> Result<(), String> {
        if self.sid.is_empty() {
            return Err("nothing to name yet, send a message first".into());
        }
        self.title = title.to_string();
        self.save();
        self.note(Ev::Title(title.to_string()));
        Ok(())
    }

    fn branch(&mut self, name: &str) -> Result<(), String> {
        if self.sid.is_empty() || self.hist.is_empty() {
            return Err("nothing to branch yet".into());
        }
        // the old session is saved once more, as its last save may still have failed
        self.save();
        let from = self.sid.clone();
        self.sid = sessions::new_id(&self.dir, now(), &from);
        if !name.is_empty() {
            self.title = name.to_string();
        }
        self.save();
        self.note(Ev::Title(self.title.clone()));
        self.note(Ev::Branched { from });
        Ok(())
    }

    fn lists_sessions(&self) -> bool {
        true
    }

    fn sessions(&self) -> Result<super::List, String> {
        let (dir, here, current) = (self.dir.clone(), cwd(), self.sid.clone());
        Ok(Box::new(move || Ok(sessions::list(&dir, &here, &current))))
    }

    fn version(&self) -> Version {
        Version::Known(concat!("noname ", env!("CARGO_PKG_VERSION")).into())
    }
}

/// The providers with their addresses and whether each has its key.
fn providers_text() -> String {
    let v: Vec<String> = prov::names()
        .iter()
        .filter_map(|n| provider_line(n, prov::get(n)))
        .collect();
    format!(
        "```\n{}\n```\n{}",
        v.join("\n"),
        providers_hint(&crate::engine::reg::dir())
    )
}

fn provider_line(name: &str, got: Result<Option<prov::Prov>, String>) -> Option<String> {
    let p = match got {
        Ok(p) => p?,
        Err(e) => return Some(format!("{name:<11} {e}")),
    };
    let k = if p.key.is_empty() {
        "no key needed"
    } else if prov::key(&p).is_ok() {
        "key set"
    } else {
        "no key"
    };
    Some(format!("{:<11} {:<52} {k}", p.name, p.url))
}

/// How to add or change a provider: a file in the engines folder `dir`.
fn providers_hint(dir: &str) -> String {
    format!(
        "add or change one: a file in `{dir}` with `url =`, `key = env:VAR`, `api = openai|anthropic`, `model =`"
    )
}

fn unsaved(what: &str, e: &std::io::Error, d: &std::path::Path) -> Ev {
    Ev::Err(format!(
        "{what}: {}  ·  check that you may write in {}",
        crate::sys::why(e),
        crate::shown_path(&d.to_string_lossy())
    ))
}

/// The server's error `e` with HTTP status `status`, with what the user can do about it.
fn advice(p: &prov::Prov, status: u16, e: &str) -> String {
    let l = e.to_lowercase();
    let long = [
        "prompt is too long",
        "context length",
        "context_length",
        "context window",
    ];
    if status == 413 || (status == 400 && long.iter().any(|w| l.contains(w))) {
        return format!(
            "the chat is too long for this model ({e})  ·  /compact shortens it, /clear starts a new one, /model picks one with more room"
        );
    }
    match status {
        401 | 403 => {
            let k = p.key.trim();
            let at = if let Some(v) = k.strip_prefix("env:") {
                format!("check the variable {v}")
            } else if let Some(f) = k.strip_prefix("file:") {
                format!("check the key in {f}")
            } else {
                format!("check the key of the provider {}", p.name)
            };
            format!("the API key was refused ({e})  ·  {at}")
        }
        429 => format!("the limit is reached ({e})  ·  wait a moment and send the message again"),
        500.. => format!("the server has a problem ({e})  ·  send the message again later"),
        // the same message would only fail the same way
        404 => format!("{e}  ·  pick another model with /model"),
        400 | 422 => format!("{e}  ·  /clear starts a new chat, /model picks another model"),
        _ => format!("{e}  ·  send the message again"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod commands;

    #[test]
    fn an_empty_model_variable_falls_back_to_the_saved_model() {
        let f = Some("gpt-x\n".to_string());
        assert_eq!(
            first_set(Some(String::new()), f.clone()),
            Some("gpt-x".into())
        );
        assert_eq!(first_set(Some(" m ".into()), f), Some("m".into()));
        assert_eq!(first_set(None, Some("  ".into())), None);
    }

    #[test]
    fn the_providers_hint_names_the_engines_folder() {
        let h = providers_hint(&crate::engine::reg::dir());
        assert!(h.contains("engines") && !h.contains("providers/"));
    }

    #[test]
    fn the_provider_list_keeps_the_others_next_to_an_unreadable_file() {
        let why = "engines/anthropic cannot be read: no permission";
        let lines: Vec<String> = [
            ("anthropic", Err(why.to_string())),
            ("ollama", Ok(prov::builtin("ollama"))),
            ("gone", Ok(None)),
        ]
        .into_iter()
        .filter_map(|(n, got)| provider_line(n, got))
        .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], format!("anthropic   {why}"));
        assert!(lines[1].starts_with("ollama ") && lines[1].ends_with("no key needed"));
    }

    #[test]
    fn a_rewind_cuts_before_the_first_dropped_user_message() {
        let h = vec![
            json!({"role": "user", "content": "one"}),
            json!({"role": "assistant", "content": "", "tool_calls": []}),
            json!({"role": "tool", "content": "out"}),
            json!({"role": "assistant", "content": "done"}),
            json!({"role": "user", "content": [{"type": "text", "text": "two"}]}),
            json!({"role": "assistant", "content": "ok"}),
        ];
        assert_eq!(cut(&h, 1), Ok(4));
        assert_eq!(cut(&h, 2), Ok(0));
        assert!(cut(&h, 3).is_err());
        assert_eq!(user_text(&h[4]["content"]), "two");
    }

    #[test]
    fn dates_are_civil() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_797_711_657), "2026-12-19");
        assert_eq!(date(951_782_400), "2000-02-29");
    }

    #[test]
    fn modes_decide_what_runs() {
        assert_eq!(allowed(0, Need::Read), Ok(true));
        assert_eq!(allowed(0, Need::Edit), Ok(false));
        assert_eq!(allowed(1, Need::Edit), Ok(true));
        assert_eq!(allowed(1, Need::Shell), Ok(false));
        assert_eq!(allowed(0, Need::Guarded), Ok(false));
        assert_eq!(allowed(1, Need::Guarded), Ok(false));
        assert_eq!(allowed(3, Need::Guarded), Ok(true));
        assert!(allowed(2, Need::Edit).is_err());
        assert_eq!(allowed(2, Need::Read), Ok(true));
        for mode in [0, 1, 2] {
            assert_eq!(allowed(mode, Need::Peek), Ok(false));
        }
        assert_eq!(allowed(3, Need::Peek), Ok(true));
        assert_eq!(allowed(4, Need::Peek), Ok(true));
        assert_eq!(allowed(3, Need::Shell), Ok(true));
        assert_eq!(allowed(4, Need::Shell), Ok(true));
    }

    #[test]
    fn skills_come_from_skill_files() {
        let tmp = crate::scratch::Scratch::new("skills");
        let d = tmp.path().to_path_buf();
        let s = d.join(".claude").join("skills").join("deep");
        std::fs::create_dir_all(&s).unwrap();
        std::fs::write(
            s.join("SKILL.md"),
            "---\nname: deep-research\ndescription: \"Dig deep.\"\n---\nbody",
        )
        .unwrap();
        let v = skills(std::slice::from_ref(&d));
        assert_eq!(v.len(), 1);
        assert_eq!(
            (v[0].0.as_str(), v[0].1.as_str()),
            ("deep-research", "Dig deep.")
        );
        assert!(system(&v, None, None).contains("- deep-research: Dig deep."));
    }

    #[test]
    fn agent_profiles_read_front_matter_and_body() {
        let a = parse_agent(
            "reviewer",
            "---\nmodel: ollama/qwen3:8b\ntools: read, grep glob\n---\nReview only.\n",
        );
        assert_eq!(a.model, "ollama/qwen3:8b");
        assert_eq!(a.tools, ["read", "grep", "glob"]);
        assert_eq!(a.prompt, "Review only.");
        let t = defs_for(Some(&a));
        assert_eq!(t.as_array().unwrap().len(), 3);
        assert!(
            system(&[], Some(&a), None)
                .ends_with("# You are the agent \"reviewer\"\n\nReview only.")
        );
        let c = parse_agent("claude", "---\ntools: Read, Grep, Bash(git:*)\n---\n");
        let defs = defs_for(Some(&c));
        let names: Vec<&str> = defs
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        assert_eq!(names, ["read", "bash", "grep"]);
        let b = parse_agent("plain", "Just do it.");
        assert_eq!((b.prompt.as_str(), b.tools.len()), ("Just do it.", 0));
        assert_eq!(defs_for(Some(&b)), tools::defs());
    }

    #[test]
    fn session_files_load_back() {
        let d = crate::scratch::Scratch::new("sess");
        let f = d.join("s.jsonl");
        std::fs::write(
            &f,
            "{\"cwd\":\"/w\",\"model\":\"ollama/q\",\"t\":1}\n{\"role\":\"user\",\"content\":\"hi\"}\nnot json\n",
        )
        .unwrap();
        let s = sessions::load(&f).unwrap();
        assert_eq!(
            (s.cwd.as_str(), s.model.as_str(), s.msgs.len()),
            ("/w", "ollama/q", 1)
        );
        assert!(sessions::load(&d.join("missing.jsonl")).is_none());
    }

    #[test]
    fn a_stopped_turn_leaves_no_tool_call_without_a_result() {
        let call = |id: &str| json!({"id": id, "type": "function", "function": {"name": "bash", "arguments": "{}"}});
        let mut h = vec![
            json!({"role": "user", "content": "go"}),
            json!({"role": "assistant", "content": "", "tool_calls": [call("a"), call("b")]}),
            json!({"role": "tool", "tool_call_id": "a", "name": "bash", "content": "ok"}),
            json!({"role": "user", "content": "next"}),
            json!({"role": "assistant", "content": "", "tool_calls": [call("c")]}),
        ];
        close_calls(&mut h);
        let tools: Vec<(&str, &str)> = h
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| {
                (
                    m["tool_call_id"].as_str().unwrap(),
                    m["content"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            tools,
            [
                ("a", "ok"),
                ("b", "error: interrupted by the user"),
                ("c", "error: interrupted by the user")
            ]
        );
        assert_eq!(h[3]["tool_call_id"], "b");
        assert_eq!(h[3]["name"], "bash");
        assert_eq!(h.len(), 7);
        let before = h.clone();
        close_calls(&mut h);
        assert_eq!(h, before);
    }

    pub(super) fn engine() -> Native {
        Native {
            spec: "ollama/m".into(),
            hist: vec![],
            sid: String::new(),
            rx: None,
            ctl: None,
            always: Arc::new(Mutex::new(HashSet::new())),
            pend: Arc::new(Mutex::new(vec![])),
            skills: vec![],
            fixed: true,
            agent: None,
            dir: PathBuf::new(),
            cfg: PathBuf::from("/nonexistent/noname-rules"),
            disk: crate::sys::Queue::new(),
            mcp: Arc::new(crate::mcp::Hub::new(crate::mcp::Paths::here())),
            panel: None,
            trusting: None,
            title: String::new(),
            facts: facts::Cache::default(),
            meter: Arc::default(),
            side: None,
        }
    }

    #[test]
    fn a_session_is_replaced_and_not_written_over() {
        let d = crate::scratch::Scratch::new("replace");
        let (f, before) = (d.join("s.jsonl"), d.join("before"));
        std::fs::write(&f, "old\n").unwrap();
        // a second name for the old file shows whether it was emptied and written again
        std::fs::hard_link(&f, &before).unwrap();
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.sid = "s".into();
        n.save();
        n.disk.wait(WRITTEN);
        assert_eq!(std::fs::read_to_string(&before).unwrap(), "old\n");
        assert!(sessions::load(&f).is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn a_leftover_of_a_cut_short_save_is_no_session() {
        let d = crate::scratch::Scratch::new("leftover");
        let s = json!({"cwd": cwd()}).to_string();
        std::fs::write(d.join("s.jsonl"), &s).unwrap();
        // newer than the session, or as new, where it sorts last by name
        std::fs::write(d.join("s.jsonl.1.tmp"), &s).unwrap();
        assert_eq!(sessions::latest(d.path(), &cwd()).as_deref(), Some("s"));
    }

    #[test]
    fn an_answer_whose_stream_ends_early_says_so() {
        let half = "data: {\"choices\":[{\"delta\":{\"content\":\"half of the\"}}]}\n\n";
        let whole = format!(
            "{half}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n"
        );
        let done = format!("{half}data: [DONE]\n\n");
        for (text, want) in [(half.to_string(), true), (whole, false), (done, false)] {
            let (port, _bodies) = http::serve(vec![(text.clone(), false)]);
            let d = crate::scratch::Scratch::new("early");
            let mut n = engine();
            n.dir = d.path().to_path_buf();
            n.spec = format!("test-port-{port}/m");
            let p = Prompt {
                text: "go",
                imgs: &[],
                mode: 0,
                t: 0,
                effort: "",
            };
            n.send(&p).unwrap();
            let (mut err, t0) = (String::new(), std::time::Instant::now());
            'turn: while t0.elapsed().as_secs() < 30 {
                for e in n.poll() {
                    match e {
                        Ev::Err(t) => err.push_str(&t),
                        Ev::Done => break 'turn,
                        _ => {}
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(
                err.contains("middle of the answer"),
                want,
                "{text:?} gave {err:?}"
            );
        }
    }

    #[test]
    fn a_provider_file_that_cannot_be_read_stops_with_its_path_and_the_reason() {
        let f = Path::new(&crate::engine::reg::dir()).join(".unreadable");
        std::fs::create_dir_all(&f).unwrap();
        let d = crate::scratch::Scratch::new("unreadable");
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.spec = ".unreadable/m".into();
        n.send(&Prompt {
            text: "go",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        })
        .unwrap();
        let turn = until(&mut n, |e| matches!(e, Ev::Done));
        n.command("models", ".unreadable");
        let models = until(&mut n, |e| matches!(e, Ev::Reply(_) | Ev::Err(_)));
        std::fs::remove_dir(&f).unwrap();
        for said in [turn, models] {
            let t: String = said
                .iter()
                .filter_map(|e| match e {
                    Ev::Reply(t) | Ev::Err(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                t.contains(".unreadable cannot be read: ") && !t.contains("no provider"),
                "{t}"
            );
        }
    }

    #[test]
    fn a_turn_that_reaches_the_step_limit_says_so() {
        let call = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"glob\",\"arguments\":\"{\\\"pattern\\\":\\\"zz\\\"}\"}}]}}]}\n\ndata: [DONE]\n";
        let (port, _bodies) = http::serve(vec![(call.to_string(), false); STEPS]);
        let d = crate::scratch::Scratch::new("steps");
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.spec = format!("test-port-{port}/m");
        let p = Prompt {
            text: "go",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        n.send(&p).unwrap();
        let (mut said, t0) = (String::new(), std::time::Instant::now());
        'turn: while t0.elapsed().as_secs() < 60 {
            for e in n.poll() {
                match e {
                    Ev::Reply(t) | Ev::Err(t) => said.push_str(&t),
                    Ev::Done => break 'turn,
                    _ => {}
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(said.contains("200 steps"), "{said:?}");
    }

    #[test]
    fn saving_a_session_does_not_wait_for_the_disk() {
        let d = crate::scratch::Scratch::new("slowsave");
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.sid = "s".into();
        let (go, gate) = channel::<()>();
        // a disk that takes until it is told to
        n.disk.run(move || gate.recv().unwrap());
        n.save();
        assert!(!d.join("s.jsonl").exists());
        go.send(()).unwrap();
        n.disk.wait(Duration::from_secs(60));
        assert!(d.join("s.jsonl").exists());
    }

    #[test]
    fn a_session_can_be_resumed_when_noname_quits_during_its_first_turn() {
        let d = crate::scratch::Scratch::new("quitturn");
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.spec = "no-such-provider/m".into();
        let p = Prompt {
            text: "hi",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        n.send(&p).unwrap();
        n.disk.wait(WRITTEN);
        let f = d.join(format!("{}.jsonl", n.session().unwrap()));
        assert_eq!(sessions::load(&f).unwrap().msgs.len(), 1);
        if let Some(c) = &n.ctl
            && let Ok(mut h) = c.hist.lock()
        {
            h.push(json!({"role": "assistant", "content": "half"}));
        }
        drop(n);
        assert_eq!(sessions::load(&f).unwrap().msgs.len(), 2);
    }

    #[test]
    fn a_stop_during_a_tool_keeps_a_closed_history() {
        let mut n = engine();
        let (atx, _arx) = channel();
        let ctl = Ctl::new(
            vec![
                json!({"role": "user", "content": "go"}),
                json!({"role": "assistant", "content": "", "tool_calls": [{"id": "a", "type": "function", "function": {"name": "bash", "arguments": "{}"}}]}),
            ],
            atx,
            0,
        );
        n.ctl = Some(ctl);
        assert!(n.stop());
        assert_eq!(n.hist.len(), 3);
        assert_eq!(n.hist[2]["tool_call_id"], "a");
    }

    #[test]
    fn resuming_during_a_turn_keeps_its_history_out_of_the_new_session() {
        let mut n = engine();
        let (tx, rx) = channel();
        let (atx, _arx) = channel();
        let ctl = Ctl::new(vec![json!({"role": "user", "content": "from a"})], atx, 0);
        n.ctl = Some(ctl.clone());
        n.rx = Some(rx);
        let b = vec![json!({"role": "user", "content": "from b"})];
        n.open(
            "b",
            sessions::Saved {
                cwd: String::new(),
                model: String::new(),
                title: String::new(),
                context: None,
                msgs: b.clone(),
            },
        );
        assert!(ctl.stop.load(Ordering::Relaxed));
        // the old turn finishes after the switch
        if let Ok(mut h) = ctl.hist.lock() {
            h.push(json!({"role": "assistant", "content": "late"}));
        }
        assert!(tx.send(Ev::Reply("late".into())).is_err());
        assert!(matches!(&n.poll()[..], [Ev::User(t), Ev::Title(_)] if t == "from b"));
        assert_eq!(n.hist, b);
        assert_eq!(n.sid, "b");
    }

    /// A turn of `n` in permission mode `mode` that does not talk to a model, with what it reports
    /// and where it takes answers from.
    fn turn(n: &mut Native, mode: usize) -> (Turn, Receiver<Ev>, Sender<char>) {
        let (tx, rx) = channel();
        let (atx, ans) = channel();
        let ctl = Ctl::new(vec![], atx.clone(), mode);
        n.ctl = Some(ctl.clone());
        let t = Turn {
            spec: n.spec.clone(),
            tools: tools::defs(),
            sys: String::new(),
            skills: vec![],
            agent: None,
            effort: String::new(),
            facts: n.facts.clone(),
            meter: n.meter.clone(),
            free: vec![],
            ctl,
            always: n.always.clone(),
            tx,
            ans,
            mcp: None,
            only: vec![],
            rules: Places {
                cfg: n.cfg.clone(),
                ..Places::here()
            },
            told: std::cell::Cell::new(false),
        };
        (t, rx, atx)
    }

    fn write_call(p: &std::path::Path) -> api::Ask {
        api::Ask {
            id: "c".into(),
            name: "write".into(),
            args: json!({"path": p, "content": "x"}).to_string(),
            extra: Value::Null,
        }
    }

    fn asked(rx: &Receiver<Ev>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|e| match e {
                Ev::Ask(t) | Ev::AskRule(t, _) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_mode_set_during_a_turn_counts_for_its_next_action() {
        let d = crate::scratch::Scratch::new("midmode");
        let f = d.join("x");
        let mut n = engine();
        let (t, _rx, _atx) = turn(&mut n, 4);
        n.set_mode(2);
        assert!(t.call("a", &write_call(&f)).contains("not allowed"));
        assert!(!f.exists());
        n.set_mode(4);
        t.call("b", &write_call(&f));
        assert!(f.exists());
    }

    #[test]
    fn shift_tab_reaches_a_running_turn() {
        let mut n = engine();
        let (t, _rx, _atx) = turn(&mut n, 4);
        let mut a = crate::App::with_engine(Box::new(n)).unwrap();
        a.mode = 4;
        a.key(crate::Ke::new(crate::K::BackTab, crate::M::NONE));
        assert_eq!((a.mode, t.ctl.mode.load(Ordering::Relaxed)), (0, 0));
    }

    #[test]
    fn accept_edits_asks_for_files_outside_the_project() {
        let d = crate::scratch::Scratch::new("outside");
        let (f, g) = (d.join("x"), d.join("y"));
        let mut n = engine();
        let (t, rx, atx) = turn(&mut n, 1);
        atx.send('n').unwrap();
        assert!(t.call("a", &write_call(&f)).contains("denied"));
        assert!(!f.exists());
        let q = asked(&rx);
        assert!(q.len() == 1 && q[0].starts_with("write ") && q[0].ends_with('x'));
        // "always" is for this one file
        atx.send('a').unwrap();
        t.call("b", &write_call(&f));
        t.call("c", &write_call(&f));
        assert_eq!(asked(&rx).len(), 1);
        atx.send('n').unwrap();
        t.call("d", &write_call(&g));
        assert!(f.exists() && !g.exists());
    }

    fn tool_call(name: &str, args: Value) -> api::Ask {
        api::Ask {
            id: "c".into(),
            name: name.into(),
            args: args.to_string(),
            extra: Value::Null,
        }
    }

    fn answered(
        (t, rx, atx): &(Turn, Receiver<Ev>, Sender<char>),
        reply: char,
        call: &api::Ask,
    ) -> (Vec<String>, String) {
        atx.send(reply).unwrap();
        let out = t.call("k", call);
        while t.ans.try_recv().is_ok() {}
        (asked(rx), out)
    }

    fn real_name(p: &std::path::Path) -> String {
        crate::sys::unverbatim(p.canonicalize().unwrap())
            .to_string_lossy()
            .into_owned()
    }

    fn filled(d: &crate::scratch::Scratch, files: &[&str]) {
        for f in files {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "word = hunter2\n").unwrap();
        }
    }

    #[test]
    fn reading_outside_the_project_asks_first() {
        let d = crate::scratch::Scratch::new("peek");
        filled(&d, &["notes.txt"]);
        let f = d.join("notes.txt");
        let calls = [
            (tool_call("read", json!({"path": f})), real_name(&f)),
            (
                tool_call("grep", json!({"pattern": "hunter", "path": d.path()})),
                real_name(d.path()),
            ),
        ];
        for (call, at) in &calls {
            for mode in [0, 1, 2] {
                let mut n = engine();
                let t = turn(&mut n, mode);
                let (q, out) = answered(&t, 'n', call);
                assert_eq!(q, [format!("{} {at}", call.name)], "mode {mode}");
                assert!(out.contains("denied") && !out.contains("hunter2"), "{out}");
                let (q, out) = answered(&t, 'y', call);
                assert!(
                    q.len() == 1 && out.contains("hunter2"),
                    "mode {mode}: {out}"
                );
            }
            for mode in [3, 4] {
                let mut n = engine();
                let t = turn(&mut n, mode);
                let (q, out) = answered(&t, 'n', call);
                assert!(
                    q.is_empty() && out.contains("hunter2"),
                    "mode {mode}: {out}"
                );
            }
        }
    }

    #[test]
    fn the_chat_line_of_a_read_outside_names_the_real_path() {
        let d = crate::scratch::Scratch::new("peeklabel");
        filled(&d, &["notes.txt"]);
        let f = d.join("notes.txt");
        let shown = |call: api::Ask| {
            let mut n = engine();
            let (t, rx, _atx) = turn(&mut n, 4);
            t.call("k", &call);
            rx.try_iter()
                .find_map(|e| match e {
                    Ev::Call { call, .. } => Some(call.a),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(shown(tool_call("read", json!({"path": f}))), real_name(&f));
        assert_eq!(
            shown(tool_call("grep", json!({"pattern": "h", "path": f}))),
            format!("h in {}", real_name(&f))
        );
        assert_eq!(
            shown(tool_call("read", json!({"path": "src/lib.rs"}))),
            "lib.rs"
        );
        assert_eq!(
            shown(tool_call("grep", json!({"pattern": "h", "path": "src"}))),
            "h"
        );
    }

    #[test]
    fn an_env_file_in_the_project_asks_and_its_templates_do_not() {
        let d = crate::scratch::Scratch::under(Path::new("."), "envfile");
        let secret = [".env", ".env.local", ".ENV.production", "sub/.env"];
        let free = [
            ".env.example",
            ".env.sample",
            ".env.template",
            "a.env",
            ".envrc",
            ".env.d/notes.txt",
        ];
        filled(&d, &secret);
        filled(&d, &free);
        let read = |f: &str| tool_call("read", json!({"path": d.join(f)}));
        for mode in [0, 1, 2] {
            let mut n = engine();
            let t = turn(&mut n, mode);
            for f in secret {
                let (q, out) = answered(&t, 'n', &read(f));
                assert_eq!(q, [format!("read {}", real_name(&d.join(f)))], "{f}");
                assert!(!out.contains("hunter2"), "{f}: {out}");
                let grep = tool_call("grep", json!({"pattern": "h", "path": d.join(f)}));
                assert_eq!(answered(&t, 'n', &grep).0.len(), 1, "grep {f}");
            }
            for f in free {
                let (q, out) = answered(&t, 'n', &read(f));
                assert!(q.is_empty() && out.contains("hunter2"), "{f}: {out}");
            }
        }
        let mut n = engine();
        let t = turn(&mut n, 3);
        assert!(answered(&t, 'n', &read(".env")).0.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_judged_by_where_it_leads() {
        use std::os::unix::fs::symlink;
        let (inside, outside) = (
            crate::scratch::Scratch::under(&std::env::current_dir().unwrap(), "linkin"),
            crate::scratch::Scratch::new("linkout"),
        );
        filled(&inside, &["near.txt", ".env"]);
        filled(&outside, &["far.txt"]);
        symlink(outside.join("far.txt"), inside.join("far")).unwrap();
        symlink(outside.path(), inside.join("dir")).unwrap();
        symlink(inside.join(".env"), inside.join("config")).unwrap();
        symlink(inside.join("near.txt"), outside.join("back")).unwrap();
        let mut n = engine();
        let t = turn(&mut n, 0);
        let read = |p: std::path::PathBuf| tool_call("read", json!({"path": p}));
        for (p, to) in [
            (inside.join("far"), outside.join("far.txt")),
            (inside.join("dir/far.txt"), outside.join("far.txt")),
            (inside.join("config"), inside.join(".env")),
        ] {
            let (q, out) = answered(&t, 'n', &read(p.clone()));
            assert_eq!(q, [format!("read {}", real_name(&to))], "{p:?}");
            assert!(!out.contains("hunter2"), "{out}");
        }
        let (q, out) = answered(&t, 'n', &read(outside.join("back")));
        assert!(q.is_empty() && out.contains("hunter2"), "{out}");
        let up = tool_call("grep", json!({"pattern": "h", "path": "src/../.."}));
        assert_eq!(answered(&t, 'n', &up).0.len(), 1);
    }

    #[test]
    fn always_for_a_read_outside_covers_its_folder_and_below_but_no_env_file() {
        let d = crate::scratch::Scratch::new("peekalways");
        filled(
            &d,
            &[
                "a/one",
                "a/two",
                "a/sub/three",
                "a/.env",
                "a/.env.local",
                "b/four",
            ],
        );
        let read = |f: &str| tool_call("read", json!({"path": d.join(f)}));
        let grep = |f: &str| tool_call("grep", json!({"pattern": "h", "path": d.join(f)}));
        let mut n = engine();
        let t = turn(&mut n, 0);
        assert_eq!(answered(&t, 'a', &read("a/one")).0.len(), 1);
        for call in [read("a/two"), read("a/sub/three"), grep("a"), grep("a/sub")] {
            let (q, out) = answered(&t, 'n', &call);
            assert!(q.is_empty() && out.contains("hunter2"), "{out}");
        }
        for call in [read("b/four"), grep(""), read("a/.env"), grep("a/.env")] {
            assert_eq!(answered(&t, 'n', &call).0.len(), 1, "{}", call.args);
        }
        assert_eq!(answered(&t, 'a', &read("a/.env")).0.len(), 1);
        assert!(answered(&t, 'n', &read("a/.env")).0.is_empty());
        assert_eq!(answered(&t, 'n', &read("a/.env.local")).0.len(), 1);
        assert_eq!(answered(&t, 'a', &grep("b")).0.len(), 1);
        assert!(answered(&t, 'n', &read("b/four")).0.is_empty());
        n.reset();
        let t = turn(&mut n, 0);
        assert_eq!(answered(&t, 'n', &read("a/one")).0.len(), 1);
    }

    #[test]
    fn always_for_a_file_in_the_home_folder_covers_only_that_file() {
        let home = crate::sys::home();
        std::fs::create_dir_all(&home).unwrap();
        let d = crate::scratch::Scratch::under(Path::new(&home), "homealways");
        filled(&d, &["key"]);
        let f = Path::new(&home).join(format!("nn-home-{}.txt", std::process::id()));
        std::fs::write(&f, "word = hunter2\n").unwrap();
        let mut n = engine();
        let t = turn(&mut n, 0);
        let read = |p: &Path| tool_call("read", json!({"path": p}));
        let first = answered(&t, 'a', &read(&f)).0.len();
        let again = answered(&t, 'n', &read(&f)).0.len();
        let below = answered(&t, 'n', &read(&d.join("key"))).0.len();
        std::fs::remove_file(&f).unwrap();
        assert_eq!((first, again, below), (1, 0, 1));
    }

    #[test]
    fn a_skill_noname_lists_is_read_without_a_question() {
        let env = crate::scratch::Scratch::new("skillenv");
        let elsewhere = crate::scratch::Scratch::new("skillshared");
        filled(
            &env,
            &[
                ".claude/skills/own/SKILL.md",
                ".claude/skills/own/ref.md",
                ".claude/skills/own/.env",
                ".claude/agents/helper.md",
            ],
        );
        filled(
            &elsewhere,
            &["linked/SKILL.md", "linked/ref.md", "other.md"],
        );
        let own = [
            env.join(".claude/skills/own/SKILL.md"),
            env.join(".claude/skills/own/ref.md"),
            env.join(".claude/agents/helper.md"),
        ];
        #[cfg(unix)]
        let linked = {
            let link = env.join(".claude/skills/linked");
            std::os::unix::fs::symlink(elsewhere.join("linked"), &link).unwrap();
            vec![link.join("SKILL.md"), link.join("ref.md")]
        };
        #[cfg(not(unix))]
        let linked: Vec<PathBuf> = vec![];
        let d = crate::scratch::Scratch::new("skillrun");
        let asks = |p: &std::path::Path| {
            let c = json!({"index": 0, "id": "c", "function": {"name": "read",
                "arguments": json!({"path": p}).to_string()}});
            let (port, _got) = http::serve(vec![
                (data(json!({"tool_calls": [c]}), "tool_calls"), false),
                (data(json!({"content": "done"}), "stop"), false),
            ]);
            let mut n = engine();
            n.dir = d.path().to_path_buf();
            n.spec = format!("test-port-{port}/m");
            n.set_env(vec![env.path().to_path_buf()]);
            n.send(&Prompt {
                text: "go",
                imgs: &[],
                mode: 0,
                t: 0,
                effort: "",
            })
            .unwrap();
            let asks = |e: &Ev| matches!(e, Ev::Ask(_) | Ev::AskRule(..));
            let v = until(&mut n, |e| matches!(e, Ev::Done) || asks(e));
            v.iter().any(asks)
        };
        for f in own.iter().chain(&linked) {
            assert!(!asks(f), "{f:?}");
        }
        assert!(asks(&env.join(".claude/skills/own/.env")));
        assert!(asks(&elsewhere.join("other.md")));
    }

    #[test]
    fn always_ends_with_the_session() {
        let mut n = engine();
        let allow = |n: &Native| n.always.lock().unwrap().insert("edit".into());
        assert!(allow(&n));
        n.reset();
        assert!(allow(&n), "still allowed after /clear");
        n.open("b", sessions::Saved::default());
        assert!(allow(&n), "still allowed after /resume");
    }

    /// The data line of a streamed answer with `delta` and finish reason `fin`.
    fn data(delta: Value, fin: &str) -> String {
        let v = json!({"choices": [{"delta": delta, "finish_reason": fin}]});
        format!("data: {v}\n\n")
    }

    /// An engine that talks to a test server with these `answers`, already sent a message.
    fn talk(
        d: &crate::scratch::Scratch,
        answers: Vec<(String, bool)>,
    ) -> (Native, Receiver<String>) {
        let (port, got) = http::serve(answers);
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.spec = format!("test-port-{port}/m");
        n.send(&Prompt {
            text: "go",
            imgs: &[],
            mode: 4,
            t: 0,
            effort: "",
        })
        .unwrap();
        (n, got)
    }

    /// Everything `n` reports until an event `last` picks.
    fn until(n: &mut Native, last: impl Fn(&Ev) -> bool) -> Vec<Ev> {
        let t0 = std::time::Instant::now();
        let mut v = vec![];
        while !v.iter().any(&last) {
            assert!(t0.elapsed().as_secs() < 30, "the turn hangs");
            v.extend(n.poll());
            std::thread::sleep(Duration::from_millis(5));
        }
        v
    }

    #[test]
    fn a_stop_keeps_the_answer_as_far_as_it_came() {
        let d = crate::scratch::Scratch::new("partial");
        let text = data(json!({"content": "\n"}), "")
            + &data(json!({"content": "Step 1,"}), "")
            + &data(json!({"content": " step 2"}), "");
        let (mut n, _got) = talk(&d, vec![(text, true)]);
        until(
            &mut n,
            |e| matches!(e, Ev::Delta { text, .. } if text == " step 2"),
        );
        n.stop();
        n.disk.wait(WRITTEN);
        let f = d.join(format!("{}.jsonl", n.session().unwrap()));
        let last = sessions::load(&f).unwrap().msgs.pop().unwrap();
        assert_eq!(
            last,
            json!({"role": "assistant", "content": "\nStep 1, step 2"})
        );
    }

    #[test]
    fn a_refused_key_and_a_reached_limit_say_what_to_do() {
        let p = prov::Prov {
            name: "x".into(),
            url: "http://localhost".into(),
            key: "env:X_API_KEY".into(),
            api: prov::Api::Openai,
            model: String::new(),
            max_tokens: Ok(None),
            context: Ok(None),
        };
        let m = advice(&p, 401, "HTTP 401 without a message");
        assert!(m.ends_with("check the variable X_API_KEY"), "{m}");
        assert!(advice(&p, 429, "slow down").starts_with("the limit is reached (slow down)"));
        for s in [400, 404, 413] {
            let m = advice(&p, s, "no such model");
            assert!(m.contains("/model") && !m.contains("again"), "{m}");
        }
        let long = "prompt is too long: 210000 tokens > 200000 maximum";
        assert!(advice(&p, 400, long).starts_with("the chat is too long"));
    }

    #[test]
    fn an_answer_cut_at_the_token_limit_says_so_and_stays_once() {
        let d = crate::scratch::Scratch::new("cut");
        let text = data(json!({"content": "The first"}), "") + &data(json!({}), "length");
        let (mut n, _got) = talk(&d, vec![(text, false)]);
        let v = until(&mut n, |e| matches!(e, Ev::Done));
        assert!(
            v.iter()
                .any(|e| matches!(e, Ev::Reply(t) if t.contains("token limit")))
        );
        assert_eq!(n.hist.len(), 2);
        assert_eq!(n.hist[1]["content"], "The first");
    }

    fn calling(calls: &[(&str, &str)], fin: &str) -> (String, bool) {
        let c: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, (name, args))| {
                json!({"index": i, "id": format!("c{i}"), "function": {"name": name, "arguments": args}})
            })
            .collect();
        (data(json!({"tool_calls": c}), fin), false)
    }

    fn done() -> (String, bool) {
        (data(json!({"content": "done"}), "stop"), false)
    }

    fn lines(v: &[Ev]) -> String {
        v.iter()
            .filter_map(|e| match e {
                Ev::Reply(t) | Ev::Err(t) => Some(format!("{t}\n")),
                _ => None,
            })
            .collect()
    }

    fn half_write(p: &Path) -> String {
        format!("{{\"path\":{},\"content\":\"half", json!(p))
    }

    #[test]
    fn a_call_cut_at_the_token_limit_does_not_run_and_the_model_hears_why() {
        let d = crate::scratch::Scratch::new("cutcall");
        let (a, b) = (d.join("a"), d.join("b"));
        let whole = json!({"path": a, "content": "x"}).to_string();
        let cut = calling(&[("write", &whole), ("write", &half_write(&b))], "length");
        let (mut n, got) = talk(&d, vec![cut, done()]);
        let v = until(&mut n, |e| matches!(e, Ev::Done));
        assert!(a.exists() && !b.exists());
        let said = lines(&v);
        assert!(
            said.contains("a write call was cut at the token limit and did not run"),
            "{said}"
        );
        let second: Value = serde_json::from_str(&got.iter().nth(1).unwrap()).unwrap();
        let msgs = second["messages"].as_array().unwrap();
        let result = msgs.iter().find(|m| m["tool_call_id"] == "c1").unwrap();
        let result = result["content"].as_str().unwrap();
        assert!(
            result.contains("cut at the token limit") && result.contains("smaller steps"),
            "{result}"
        );
        let sent = msgs.iter().find(|m| m["role"] == "assistant").unwrap();
        assert_eq!(sent["tool_calls"][0]["function"]["arguments"], whole);
        assert_eq!(sent["tool_calls"][1]["function"]["arguments"], "{}");
    }

    #[test]
    fn calls_cut_again_and_again_end_the_turn() {
        let d = crate::scratch::Scratch::new("cutloop");
        let cut = || calling(&[("write", &half_write(&d.join("b")))], "length");
        let (mut n, got) = talk(&d, std::iter::repeat_with(cut).take(8).collect());
        let said = lines(&until(&mut n, |e| matches!(e, Ev::Done)));
        assert_eq!(got.try_iter().count(), 3, "{said}");
        assert!(said.contains("3 steps in a row"), "{said}");
    }

    #[test]
    fn a_step_without_a_cut_call_starts_the_count_again() {
        let d = crate::scratch::Scratch::new("cutagain");
        let cut = || calling(&[("write", &half_write(&d.join("b")))], "length");
        let fine = calling(&[("glob", "{\"pattern\":\"zz\"}")], "tool_calls");
        let (mut n, got) = talk(&d, vec![cut(), cut(), fine, cut(), cut(), done()]);
        let said = lines(&until(&mut n, |e| matches!(e, Ev::Done)));
        assert_eq!(got.try_iter().count(), 6, "{said}");
        assert!(!said.contains("in a row"), "{said}");
    }

    fn with_engine_file(
        name: &str,
        keys: &str,
        answers: Vec<(String, bool)>,
    ) -> (Vec<String>, String) {
        let (port, got) = http::serve(answers);
        let dir = crate::engine::reg::dir();
        std::fs::create_dir_all(&dir).unwrap();
        let f = Path::new(&dir).join(name);
        std::fs::write(&f, format!("url = http://127.0.0.1:{port}/v1\n{keys}")).unwrap();
        let d = crate::scratch::Scratch::new("enginefile");
        let mut n = engine();
        n.dir = d.path().to_path_buf();
        n.spec = format!("{name}/m");
        n.send(&Prompt {
            text: "go",
            imgs: &[],
            mode: 4,
            t: 0,
            effort: "",
        })
        .unwrap();
        let v = until(&mut n, |e| matches!(e, Ev::Done));
        std::fs::remove_file(f).unwrap();
        (got.try_iter().collect(), lines(&v))
    }

    #[test]
    fn an_anthropic_call_cut_before_its_arguments_does_not_run() {
        let start = json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "tool_use", "id": "t1", "name": "bash"}});
        let cut = json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}});
        let text = json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "ok"}});
        let end = json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}});
        let (sent, said) = with_engine_file(
            ".cut-anthropic",
            "api = anthropic",
            vec![
                (format!("data: {start}\n\ndata: {cut}\n\n"), false),
                (format!("data: {text}\n\ndata: {end}\n\n"), false),
            ],
        );
        assert!(said.contains("a bash call was cut"), "{said}");
        assert!(sent[1].contains("smaller steps"), "{}", sent[1]);
    }

    #[test]
    fn an_engine_file_sets_the_token_limit() {
        let (sent, said) = with_engine_file(".limit", "max_tokens = 1234 # mine", vec![done()]);
        let body: Value = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(body["max_tokens"], 1234, "{said}");
        for bad in ["lots", "0", "-5", "1.5", "16k", ""] {
            let (sent, said) =
                with_engine_file(".badlimit", &format!("max_tokens = {bad}"), vec![done()]);
            assert!(sent.is_empty(), "{bad}: {sent:?}");
            assert!(
                said.contains(".badlimit: max_tokens must be a positive whole number"),
                "{bad}: {said}"
            );
        }
    }

    #[test]
    fn thinking_that_ends_in_the_line_of_the_answer_shows_both() {
        let d = crate::scratch::Scratch::new("thinktext");
        let text = data(json!({"reasoning_content": "hm"}), "")
            + &data(json!({"reasoning_content": " ok", "content": "Hi"}), "stop");
        let (mut n, _got) = talk(&d, vec![(text, false)]);
        let v = until(&mut n, |e| matches!(e, Ev::Done));
        assert!(
            v.iter()
                .any(|e| matches!(e, Ev::Msg { think: true, text, .. } if text == "hm ok"))
        );
        assert!(
            v.iter()
                .any(|e| matches!(e, Ev::Delta { text, .. } if text == "Hi"))
        );
        assert_eq!(n.hist[1]["content"], "Hi");
    }

    #[test]
    fn a_call_id_used_twice_makes_two_blocks() {
        let d = crate::scratch::Scratch::new("twice");
        let glob = |p: &str| {
            let a = json!({"pattern": p}).to_string();
            let c =
                json!({"index": 0, "id": "call_0", "function": {"name": "glob", "arguments": a}});
            (data(json!({"tool_calls": [c]}), "tool_calls"), false)
        };
        let end = (data(json!({"content": "done"}), "stop"), false);
        let (mut n, _got) = talk(&d, vec![glob("a.none"), glob("b.none"), end]);
        let keys: HashSet<String> = until(&mut n, |e| matches!(e, Ev::Done))
            .into_iter()
            .filter_map(|e| match e {
                Ev::Call { key, .. } => Some(key),
                _ => None,
            })
            .collect();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn always_remembers_edits_and_exact_commands() {
        assert_eq!(always_key("edit", &json!({"path": "a"}), &[]), "edit");
        assert_eq!(always_key("write", &json!({"path": "b"}), &[]), "edit");
        let k = always_key("write", &json!({"path": "../b"}), &[]);
        assert!(k.starts_with("edit:") && !k.contains(".."), "{k}");
        assert_eq!(
            always_key("bash", &json!({"command": "ls -l"}), &[]),
            "bash:ls -l"
        );
    }

    /// An engine whose permission rules are those of the lists, in a folder of their own.
    /// The absolute path `real`, written with `/`, as a rule names it.
    fn absolute(real: &str) -> String {
        if cfg!(windows) {
            real.into()
        } else {
            format!("/{real}")
        }
    }

    fn ruled(tag: &str, rules: Value) -> (Native, crate::scratch::Scratch) {
        let d = crate::scratch::Scratch::new(tag);
        let text = json!({ "permissions": rules }).to_string();
        std::fs::write(d.join("permissions.json"), text).unwrap();
        let mut n = engine();
        n.cfg = d.path().to_path_buf();
        (n, d)
    }

    /// The questions with their offered rules, and the lines of the finished calls, in `rx`.
    type Said = (Vec<(String, Vec<String>)>, Vec<String>);

    fn said(rx: &Receiver<Ev>) -> Said {
        let mut asked = vec![];
        let mut lines = vec![];
        for e in rx.try_iter() {
            match e {
                Ev::Ask(t) => asked.push((t, vec![])),
                Ev::AskRule(t, save) => asked.push((t, save)),
                Ev::Call { call, .. } if call.st != St::Run => lines.push(call.sum),
                Ev::Reply(t) => lines.push(t),
                _ => {}
            }
        }
        (asked, lines)
    }

    fn sh(command: &str) -> api::Ask {
        tool_call("bash", json!({ "command": command }))
    }

    #[test]
    fn a_deny_rule_holds_in_every_mode_and_tells_the_model_why() {
        let (mut n, _d) = ruled("deny", json!({"deny": ["Bash(echo no *)"]}));
        for mode in [0, 1, 2, 3, 4] {
            let (t, rx, _atx) = turn(&mut n, mode);
            let out = t.call("k", &sh("echo no thanks"));
            let (asked, lines) = said(&rx);
            assert!(asked.is_empty(), "{mode}");
            assert_eq!(lines, ["denied by your rule Bash(echo no *)"], "{mode}");
            assert!(out.contains("permission rule Bash(echo no *)"), "{out}");
        }
    }

    #[test]
    fn a_change_of_the_rules_counts_within_the_turn() {
        let (mut n, d) = ruled("live", json!({}));
        let (t, rx, atx) = turn(&mut n, 0);
        atx.send('n').unwrap();
        t.call("k", &sh("echo hi"));
        assert_eq!(said(&rx).0.len(), 1);
        let text = json!({"permissions": {"allow": ["Bash(echo *)"]}}).to_string();
        std::fs::write(d.join("permissions.json"), text).unwrap();
        let out = t.call("k", &sh("echo hi"));
        assert!(said(&rx).0.is_empty() && out.contains("hi"), "{out}");
    }

    #[test]
    fn an_ask_rule_asks_in_auto_and_after_always() {
        let (mut n, _d) = ruled("ask", json!({"ask": ["Bash(echo *)"]}));
        for mode in [0, 3, 4] {
            let (t, rx, atx) = turn(&mut n, mode);
            for _ in 0..2 {
                atx.send('a').unwrap();
                t.call("k", &sh("echo hi"));
                let (asked, _) = said(&rx);
                assert_eq!(asked, [("echo hi".to_string(), vec![])], "{mode}");
            }
        }
    }

    #[test]
    fn p_writes_the_offered_rule_for_the_project() {
        let (mut n, d) = ruled("save", json!({}));
        let (t, rx, atx) = turn(&mut n, 0);
        atx.send('p').unwrap();
        let out = t.call("k", &sh("echo saved"));
        let (asked, _) = said(&rx);
        assert_eq!(asked[0].1, ["Bash(echo saved)"]);
        assert!(out.contains("saved"), "{out}");
        let file = Places {
            cfg: d.path().to_path_buf(),
            ..Places::here()
        }
        .project();
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains("Bash(echo saved)"), "{text}");
        t.call("k", &sh("echo saved"));
        assert!(said(&rx).0.is_empty());
    }

    #[test]
    fn a_broken_rules_file_is_said_once_and_asks_even_in_bypass() {
        let (mut n, d) = ruled("junk", json!({}));
        std::fs::write(d.join("permissions.json"), "{\noops").unwrap();
        let (t, rx, atx) = turn(&mut n, 4);
        for round in 0..2 {
            atx.send('n').unwrap();
            t.call("k", &sh("echo hi"));
            let (asked, lines) = said(&rx);
            assert_eq!(asked, [("echo hi".to_string(), vec![])]);
            let told = lines.iter().filter(|l| l.contains("line 2")).count();
            assert_eq!(told, usize::from(round == 0), "{lines:?}");
        }
    }

    #[test]
    fn a_read_rule_and_an_extra_folder_read_without_a_question_but_no_env_file() {
        let d = crate::scratch::Scratch::new("outside");
        filled(&d, &["extra/a.txt", "extra/.env", "ruled/b.txt"]);
        let real = real_name(d.path());
        let rules = json!({
            "additionalDirectories": [format!("{real}/extra")],
            "allow": [format!("Read({}/ruled/**)", absolute(&real))],
        });
        let (mut n, _cfg) = ruled("reads", rules);
        let (t, rx, atx) = turn(&mut n, 0);
        for f in ["extra/a.txt", "ruled/b.txt"] {
            let out = t.call(
                "k",
                &tool_call("read", json!({"path": format!("{real}/{f}")})),
            );
            assert!(said(&rx).0.is_empty() && out.contains("hunter2"), "{out}");
        }
        atx.send('n').unwrap();
        let env = tool_call("read", json!({"path": format!("{real}/extra/.env")}));
        let out = t.call("k", &env);
        assert!(said(&rx).0.len() == 1 && !out.contains("hunter2"), "{out}");
    }

    #[test]
    fn accept_edits_edits_in_an_extra_folder() {
        let d = crate::scratch::Scratch::new("writable");
        let rules = json!({"additionalDirectories": [real_name(d.path())]});
        let (mut n, _cfg) = ruled("edits", rules);
        let (t, rx, atx) = turn(&mut n, 1);
        t.call("k", &write_call(&d.join("new.txt")));
        assert!(said(&rx).0.is_empty() && d.join("new.txt").exists());
        atx.send('n').unwrap();
        t.call("k", &write_call(&d.join(".git/config")));
        assert_eq!(said(&rx).0.len(), 1);
    }

    #[test]
    fn a_search_leaves_out_what_a_deny_rule_names() {
        let d = crate::scratch::Scratch::new("search");
        filled(&d, &["open.txt", "shut/key.txt"]);
        let real = real_name(d.path());
        let rules = json!({
            "additionalDirectories": [real.clone()],
            "deny": [format!("Read({}/shut/**)", absolute(&real))],
        });
        let (mut n, _cfg) = ruled("grep", rules);
        let (t, rx, _atx) = turn(&mut n, 0);
        let grep = |p: &Path| tool_call("grep", json!({"pattern": "hunter", "path": p}));
        let out = t.call("k", &grep(d.path()));
        assert!(
            out.contains("open.txt") && !out.contains("key.txt"),
            "{out}"
        );
        let out = t.call("k", &grep(&d.join("shut")));
        assert!(out.contains("permission rule"), "{out}");
        assert!(said(&rx).0.is_empty());
    }

    fn ok() -> (String, bool) {
        (
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n"
                .into(),
            false,
        )
    }

    fn wait(a: &mut crate::App) {
        let t0 = std::time::Instant::now();
        while a.busy {
            a.epump();
            std::thread::sleep(Duration::from_millis(5));
            assert!(t0.elapsed().as_secs() < 20);
        }
    }

    #[test]
    fn a_rewind_to_the_start_after_a_switch_keeps_the_old_chat() {
        let d = crate::scratch::Scratch::new("hf2");
        let (port, got) = http::serve(vec![ok(), ok()]);
        let mut n = Native::new(vec![]);
        n.dir = d.path().to_path_buf();
        n.spec = format!("test-port-{port}/m");
        let mut a = crate::App::with_engine(Box::new(n)).unwrap();
        a.bs.push(crate::B::U("A-old-question".into(), String::new()));
        a.bs.push(crate::B::T("A-old-answer".into()));
        a.carry = Some("User: A-old-question".into());
        a.mode = 4;
        a.inp = "first".into();
        a.submit();
        wait(&mut a);
        let one = got.recv().unwrap();
        let i =
            a.bs.iter()
                .rposition(|b| matches!(b, crate::B::U(..)))
                .unwrap();
        a.rewind(i, 1);
        a.inp = "again".into();
        a.submit();
        wait(&mut a);
        let two = got.recv().unwrap();
        assert!(one.contains("A-old-question"));
        assert!(two.contains("A-old-question"), "{two}");
    }

    #[test]
    fn resuming_the_running_session_keeps_its_turn() {
        let d = crate::scratch::Scratch::new("hf2r");
        let text = "data: {\"choices\":[{\"delta\":{\"content\":\"Step 1\"}}]}\n\n".to_string();
        let (port, _got) = http::serve(vec![(text, true)]);
        let mut n = Native::new(vec![]);
        n.dir = d.path().to_path_buf();
        n.spec = format!("test-port-{port}/m");
        n.send(&Prompt {
            text: "go",
            imgs: &[],
            mode: 4,
            t: 0,
            effort: "",
        })
        .unwrap();
        let t0 = std::time::Instant::now();
        while !n.poll().iter().any(|e| matches!(e, Ev::Delta { .. })) {
            std::thread::sleep(Duration::from_millis(5));
            assert!(t0.elapsed().as_secs() < 20);
        }
        let id = n.session().unwrap();
        n.resume(&id);
        assert_eq!(n.hist.len(), 2, "history after resume: {:?}", n.hist);

        n.send(&Prompt {
            text: "go",
            imgs: &[],
            mode: 4,
            t: 0,
            effort: "",
        })
        .unwrap();
        n.resume("no-such-session");
        assert!(n.ctl.is_some(), "the turn goes on");
        n.stop();
    }
}
