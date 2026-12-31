//! The engines: each one implements [`Engine`] and reports what happens as [`Ev`]s, which
//! [`App::apply`] turns into chat blocks in one place. Claude ([`claude`]) speaks Claude Code's
//! control protocol; the parts of it that need the whole `App` arrive as [`Ev::Claude`].

pub(crate) mod acp;
pub(crate) mod agy;
pub(crate) mod claude;
mod cli;
pub(crate) mod codex;
pub(crate) mod models;
pub(crate) mod native;
pub(crate) mod opencode;
pub(crate) mod reg;

use std::collections::HashMap;
use std::io;

use serde_json::Value;

use crate::snap::Outgoing;
use crate::{App, B, Ln, St, Tk, Tool};

/// A change to a tool call block, applied at the given tick.
pub(crate) type Fill = Box<dyn FnOnce(&mut Tool, u64) + Send>;

/// A change to a background task, applied at the given tick.
pub(crate) type TaskFill = Box<dyn FnOnce(&mut crate::Task, u64) + Send>;

/// Pasted images as (mime type, bytes).
pub(crate) type Pics = Vec<(&'static str, Vec<u8>)>;

/// One prompt handed to an engine.
pub(crate) struct Prompt<'a> {
    /// The prompt text with `@` mentions expanded.
    pub(crate) text: &'a str,
    /// Pasted images as (mime type, bytes).
    pub(crate) imgs: &'a [(&'static str, Vec<u8>)],
    /// Permission mode, an index into `MODES`.
    pub(crate) mode: usize,
    /// Current tick, which makes temporary file names unique.
    pub(crate) t: u64,
    /// Effort chosen in noname, or "" for the engine's default.
    pub(crate) effort: &'a str,
}

/// A tool call as an engine reports it; the same `key` updates the same block.
pub(crate) struct Call {
    pub(crate) k: Tk,
    pub(crate) nm: String,
    pub(crate) a: String,
    pub(crate) st: St,
    pub(crate) sum: String,
    pub(crate) body: Vec<Ln>,
}

/// What an engine reports while it works.
pub(crate) enum Ev {
    /// The model that actually runs, once the engine names it.
    Model(String),
    /// A user message from a resumed session.
    User(String),
    /// A permission question about this action; the answer goes to [`Engine::answer`].
    Ask(String),
    /// The open permission question no longer waits for an answer.
    Withdraw,
    /// [`Ev::Ask`] that also offers to always allow this in the project, by writing these rules.
    AskRule(String, Vec<String>),
    /// Reply (`think` false) or thinking text under `key`; replaces what `key` showed before.
    Msg {
        key: String,
        think: bool,
        text: String,
    },
    /// A piece of reply text under `key`. A closing piece (`done`) that repeats the whole text
    /// replaces it instead of doubling it.
    Delta {
        key: String,
        text: String,
        done: bool,
    },
    /// A tool call under `key`, started or updated.
    Call { key: String, call: Call },
    /// The task list, as (0 open, 1 running, 2 done, text).
    Todo(Vec<(u8, String)>),
    /// A reply line that is not part of a streamed message, such as an error from the engine.
    Reply(String),
    /// A system line.
    Sys(String),
    /// What went wrong, why, and what to do: a line of its own in the chat.
    Err(String),
    /// End of turn summary: tokens used and seconds taken (`None` counts from the prompt).
    Recap { tok: u64, secs: Option<f32> },
    /// The run failed: tool calls still running end as failed instead of done.
    Failed,
    /// The turn is over.
    Done,
    /// A short note at the bottom of the screen.
    Toast(String),
    /// A suggestion for the next message, shown while the input is empty.
    Suggest(String),
    /// Usage of the 5-hour and the weekly limit in percent, where the engine reports one.
    Limits { h5: Option<f32>, d7: Option<f32> },
    /// The session's title.
    Title(String),
    /// The rows of the `/mcp` panel, after [`Engine::mcp`] or when a server changed, or why
    /// there are none to show.
    Mcp(Result<Vec<crate::mcp::Row>, String>),
    /// The engine retries a failed request: why, and in how many milliseconds.
    Retry { why: String, ms: u64 },
    /// The final text of a turn, shown when the turn showed nothing else or failed; `why` is
    /// shown instead when there is no text.
    End {
        text: String,
        error: bool,
        why: Option<String>,
    },
    /// A streamed event arrived, which ends a retry notice; `start` opens a new message.
    Stream { start: bool },
    /// Opens an empty reply (`think` false) or thinking block under `key` that pieces stream into.
    Open { key: String, think: bool },
    /// Adds a streamed piece to the block opened under `key`.
    Append { key: String, text: String },
    /// The block under `key` is complete.
    Close { key: String },
    /// Empties the reply and thinking blocks under `keys`: the engine gave them up and their
    /// replacement is here.
    Retract { keys: Vec<String> },
    /// A tool call under `key`; an update keeps the timing, and the result once it is in.
    Put { key: String, tool: Tool },
    /// Fills in the tool call under `key`, for example with its result, at the given tick.
    Fill { key: String, f: Fill },
    /// A step of the subagent run by the tool call under `key`, such as `read src/main.rs`.
    SubAct { key: String, line: String },
    /// Text the subagent under `key` wrote.
    SubText { key: String, text: String },
    /// A hook started running.
    HookStart { id: String, event: String },
    /// A hook finished.
    HookEnd { id: String },
    /// A background task started, or started again.
    TaskStart(crate::Task),
    /// Updates the background task `id` at the given tick.
    TaskEdit { id: String, f: TaskFill },
    /// A raw event from Claude, handled by Claude's own code in `App`.
    Claude(crate::engine::claude::ClaudeEv),
    /// Index of the running model in the model list.
    ModelIx(usize),
    /// The tokens the context holds now and the size of the model's window, each where known.
    Context {
        used: Option<u64>,
        window: Option<u64>,
    },
    /// A piece of the answer to the `/btw` side question.
    Side(String),
    /// The `/btw` side question is over, with why when it got no complete answer.
    SideEnd(Option<String>),
    /// The session is a copy of session `from` now.
    Branched { from: String },
    /// What a turn cost: seconds, new and cached tokens, dollars where known.
    Cost {
        secs: f32,
        tok: u64,
        cached: u64,
        usd: Option<f64>,
    },
}

/// A command of noname's own that only some engines can do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Can {
    Compact,
    Context,
    Effort,
    Btw,
    Rename,
    Branch,
}

/// The version of an engine, for `/status`.
pub(crate) enum Version {
    Known(String),
    /// The first line that this program prints with `--version`.
    Ask(&'static str),
    Unknown,
}

/// A past session as (id, title, details) for the resume picker.
pub(crate) type Sess = (String, String, String);

/// Work that waits for the engine's CLI, so it runs on a thread: a session list.
pub(crate) type List = Box<dyn FnOnce() -> Result<Vec<Sess>, String> + Send>;

/// Lists MCP servers with their state, which may take a while.
pub(crate) type McpList = Box<dyn FnOnce() -> Result<Vec<crate::mcp::Row>, String> + Send>;

/// The same for a rewind: returns the id of the cut session, or `None` when nothing is left of it.
pub(crate) type Cut = Box<dyn FnOnce() -> Result<Option<String>, String> + Send>;

/// How long ago `secs` seconds are, such as `5m ago`.
pub(crate) fn age(secs: u64) -> String {
    match secs {
        0..60 => "just now".to_string(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

/// The current time in seconds since 1970.
pub(crate) fn now_secs() -> Result<u64, String> {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => Ok(d.as_secs()),
        Err(e) => Err(format!("the clock is before 1970: {e}")),
    }
}

/// What an engine did with a slash command.
pub(crate) enum Reply {
    /// Not one of its commands.
    Unknown,
    /// Handled; show this note.
    Toast(String),
    /// Send this text as a prompt.
    Send(String),
    /// The next message runs on this model.
    Model(String),
    /// Claude's own command code in `App` runs the whole command line.
    Claude,
}

/// An engine noname drives: Claude, the native engine, or another CLI.
pub(crate) trait Engine {
    /// Short name shown in messages, such as `codex`.
    fn name(&self) -> &str;
    /// The engine as `/model` names it: [`by_name`]'s name, `claude` for Claude.
    fn id(&self) -> String {
        self.name().to_string()
    }
    /// Whether `noname -r ID:SESSION`, with [`Engine::id`] as `ID`, resumes this engine's sessions.
    fn resumable(&self) -> bool {
        true
    }
    /// Model shown before the engine reports one.
    fn model(&self) -> String;
    /// Starts a turn.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the turn cannot start.
    fn send(&mut self, p: &Prompt) -> Result<(), String>;
    /// Everything reported since the last call.
    fn poll(&mut self) -> Vec<Ev>;
    /// Turns one raw event of the engine into `Ev`s; `poll` uses it, tests feed it directly.
    fn ingest(&mut self, e: Value) -> Vec<Ev>;
    /// Ends the running turn; returns whether it is over now, or whether the engine still
    /// reports its end.
    fn stop(&mut self) -> bool;
    /// Forgets the session, so the next message starts a new one.
    fn reset(&mut self);
    /// Makes the next message continue session `id`.
    fn resume(&mut self, id: &str);
    /// The session the next message continues, if known.
    fn session(&self) -> Option<String>;
    /// Runs an engine specific slash command `c` with argument `arg`.
    fn command(&mut self, c: &str, arg: &str) -> Reply;
    /// Whether the engine can do `c`, one of noname's own commands.
    fn can(&self, _c: Can) -> bool {
        false
    }
    /// Starts summarizing the conversation, keeping above all what `keep` asks for. It reports
    /// and ends like a turn.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when there is nothing it can start.
    fn compact(&mut self, _keep: &str) -> Result<(), String> {
        Err(format!("{} cannot compact its session", self.name()))
    }
    /// Reports what fills the context as a chat block.
    fn context(&mut self) {}
    /// The user picked another effort level.
    fn effort_changed(&mut self) {}
    /// The effort levels the running model takes, empty when it takes none.
    fn effort_levels(&self) -> Vec<String> {
        crate::EFF.iter().map(|e| e.to_string()).collect()
    }
    /// Asks the side question `q` on a copy of the session, which reports [`Ev::Side`] and
    /// [`Ev::SideEnd`] and changes nothing.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the question cannot be asked.
    fn btw(&mut self, _q: &str, _effort: &str) -> Result<(), String> {
        Err(format!("{} cannot ask on the side", self.name()))
    }
    /// The user closed the side question before its answer was complete.
    fn btw_close(&mut self) {}
    /// Names the session `title`; [`Ev::Title`] confirms it.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the session cannot be named.
    fn rename(&mut self, _title: &str) -> Result<(), String> {
        Err(format!("{} cannot name its session", self.name()))
    }
    /// Goes on in a copy of the session, named `name` unless that is empty; [`Ev::Branched`] says
    /// when it has.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the session cannot be copied.
    fn branch(&mut self, _name: &str) -> Result<(), String> {
        Err(format!("{} cannot copy its session", self.name()))
    }
    /// Lists the MCP servers of the engine's session with their state, for `/status`; `None`
    /// when the engine does not say.
    fn mcp_servers(&self) -> Option<McpList> {
        None
    }
    /// Whether noname's permission rules decide about what the engine asks to do.
    fn follows_rules(&self) -> bool {
        false
    }
    /// The engine's version.
    fn version(&self) -> Version {
        Version::Unknown
    }
    /// The engine's own slash commands as (name, description), for the command menu.
    fn commands(&self) -> Vec<(String, String)>;
    /// Whether the engine reports context and limit numbers for the usage bars.
    fn limits(&self) -> bool;
    /// Whether `/resume` can offer past sessions: the engine lists them with [`Engine::sessions`], or,
    /// for Claude, noname reads its transcripts.
    fn lists_sessions(&self) -> bool {
        false
    }
    /// The work that lists the past sessions of the working folder, newest first, without the
    /// current one.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the engine cannot list its sessions.
    fn sessions(&self) -> Result<List, String> {
        Err(format!("{} cannot list its sessions", self.name()))
    }
    /// Takes over the chat `c` of the engine used before, to send it ahead of the next message
    /// until a session has it. An engine that has a session as soon as it takes a message hands
    /// it back, then the caller puts it in front of the message.
    fn carry(&mut self, c: String) -> Option<String> {
        Some(c)
    }
    /// Whether `/mcp` can show this engine's MCP servers.
    fn lists_mcp(&self) -> bool {
        false
    }
    /// The `/mcp` panel: without `act` it opens, else it acts on a server, turning it on or off
    /// when the flag is set and connecting it anew when not. The rows arrive as [`Ev::Mcp`];
    /// returns a short note to show.
    fn mcp(&mut self, _act: Option<(&str, bool)>) -> Option<String> {
        None
    }
    /// The answer to the last [`Ev::Ask`]: `y` yes, `n` no, `a` yes and always, `p` yes and write
    /// the rules of [`Ev::AskRule`]; returns events to show right away, such as questions that
    /// waited for this one.
    fn answer(&mut self, _c: char) -> Vec<Ev> {
        vec![]
    }
    /// The permission mode changed to `m`, an index into `MODES`; a turn that runs uses it from now
    /// on. Engines that read it with each prompt only have nothing to do.
    fn set_mode(&mut self, _m: usize) {}
    /// Whether the engine takes a new prompt while a turn runs; such an engine may still fill
    /// blocks of earlier prompts, so their keys stay.
    fn queues(&self) -> bool {
        false
    }
    /// Whether the engine can take a prompt now; `false` means it has to be restarted first.
    fn alive(&mut self) -> bool {
        true
    }
    /// Hands typed text to a question the engine waits on in its own interface instead of
    /// starting a turn; returns the line to show, or `None` when nothing waits.
    fn reply(&mut self, _s: &str) -> Option<String> {
        None
    }
    /// Environment folders whose `.claude/skills` this session may use.
    fn set_env(&mut self, dirs: Vec<std::path::PathBuf>);
    /// The Claude state, when this engine is Claude.
    fn claude(&mut self) -> Option<&mut crate::engine::claude::Lv> {
        None
    }
    /// The Claude state, when this engine is Claude.
    fn claude_ref(&self) -> Option<&crate::engine::claude::Lv> {
        None
    }
    /// Makes the session forget its last `back` user messages and everything after them, so
    /// the next message continues from there. Files stay as they are. `kept` is the chat that
    /// stays, as text, for an engine that cannot cut its session and starts a new one with it.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when the engine cannot rewind its session.
    ///
    /// `None` when that is done, else the work left; its result goes to [`Engine::rewound`].
    fn rewind(&mut self, _back: usize, _kept: &str) -> Result<Option<Cut>, String> {
        Err(format!("{} cannot rewind its session", self.name()))
    }
    /// Whether its session has no messages, so what is left of the chat has to go along again.
    fn blank(&self) -> bool {
        false
    }
    /// Continues with session `sid`, which the work of [`Engine::rewind`] cut.
    fn rewound(&mut self, _sid: Option<String>) {}
}

/// Arguments for a `claude` that takes over the chat: the picked model, the environment folders and the
/// permission mode on screen, which counts more than the saved default.
fn claude_args(model: &str, env: &[std::path::PathBuf], mode: usize) -> Vec<String> {
    let mut a: Vec<String> = vec!["--permission-mode".into(), claude::PM[mode].into()];
    if !model.is_empty() {
        a.extend(["--model".into(), model.into()]);
    }
    a.extend(env.iter().map(|d| format!("--add-dir={}", d.display())));
    a
}

/// The chat a rewind kept, as the start of a new session's first message, or `None` when
/// nothing was kept.
pub(crate) fn carry_text(kept: &str) -> Option<String> {
    (!kept.trim().is_empty()).then(|| {
        format!("This conversation continues an earlier one. What was said so far:\n\n{kept}")
    })
}

/// Skills under the environment folders `dirs` as (name, description, path of SKILL.md).
pub(crate) fn skills(dirs: &[std::path::PathBuf]) -> Vec<(String, String, std::path::PathBuf)> {
    let mut v = vec![];
    for d in dirs {
        skills_in(&d.join(".claude").join("skills"), &mut v);
    }
    v.sort();
    v
}

/// Adds the skills of the skills folder `folder` to `v`, one folder with a `SKILL.md` each.
pub(crate) fn skills_in(
    folder: &std::path::Path,
    v: &mut Vec<(String, String, std::path::PathBuf)>,
) {
    // lint-allow(swallowed-error): a folder that is not there simply has no skills
    let Ok(rd) = std::fs::read_dir(folder) else {
        return;
    };
    for e in rd.flatten() {
        let f = e.path().join("SKILL.md");
        // lint-allow(swallowed-error): a folder without a SKILL.md is not a skill
        let Ok(t) = std::fs::read_to_string(&f) else {
            continue;
        };
        let field = |k: &str| {
            t.lines()
                .find_map(|l| l.strip_prefix(k))
                .map(|x| x.trim().trim_matches('"').to_string())
        };
        let name = field("name:").unwrap_or_else(|| e.file_name().to_string_lossy().into());
        v.push((
            name,
            one(&field("description:").unwrap_or_default(), 200),
            f,
        ));
    }
}

/// The skills as text for a model: when to use them and where each `SKILL.md` is.
pub(crate) fn skill_text(s: &[(String, String, std::path::PathBuf)]) -> String {
    let mut t = String::from(
        "# Skills\n\nWhen a task fits a skill, read its SKILL.md first and follow it.\n",
    );
    for (n, d, p) in s {
        t.push_str(&format!("- {n}: {d} ({})\n", p.display()));
    }
    t
}

/// Picks an engine by name: `native`, one of the CLIs noname drives, `acp:AGENT`, or an engine
/// the user added as a file.
pub(crate) fn by_name(n: &str, args: Vec<String>) -> Option<Box<dyn Engine>> {
    let cli_args = |args| reg::with_model(reg::file_text(n).as_deref(), args);
    Some(match n {
        "native" => Box::new(native::Native::new(args)),
        "codex" => Box::new(codex::Codex::new(cli_args(args))),
        "opencode" => Box::new(opencode::Live::new("opencode", "opencode", cli_args(args))),
        // the same program as above, under the name its ACP tab of `/model` carries
        "acp:opencode" if reg::acp_cmd("opencode").as_deref() == Some("opencode acp") => Box::new(
            opencode::Live::new("acp:opencode", "opencode", cli_args(args)),
        ),
        "agy" | "antigravity" => Box::new(cli::Cli::new(agy::Agy::default(), cli_args(args))),
        _ if n.starts_with("acp:") => Box::new(acp::Acp::new(&n[4..], args)),
        _ => match reg::get(n)?.kind {
            reg::Kind::Cli(c) if c != n => return by_name(&c, cli_args(args)),
            reg::Kind::Acp(_) => Box::new(acp::Acp::new(n, args)),
            reg::Kind::Api(_) => Box::new(native::Native::new(args)),
            reg::Kind::Broken(_) => {
                let named = args.into_iter().chain(["-m".into(), n.into()]);
                Box::new(native::Native::new(named.collect()))
            }
            reg::Kind::Cli(_) => return None,
        },
    })
}

/// Writes `v` as one line to a child's stdin and lets go of it when that fails; a dead child is
/// noticed through its closed output, not here.
pub(crate) fn send_line(out: &mut Option<Box<dyn io::Write + Send>>, v: &Value) {
    if let Some(o) = out
        && o.write_all(format!("{v}\n").as_bytes()).is_err()
    {
        *out = None;
    }
}

/// [`by_name`], on the model `model` unless that is empty or `args` name one. An ACP agent is told
/// in its session, the others on their command line.
pub(crate) fn with_model(n: &str, mut args: Vec<String>, model: &str) -> Option<Box<dyn Engine>> {
    let wanted = !model.is_empty() && crate::proc::fval(&args, &["-m", "--model"]).is_none();
    let acp = n.starts_with("acp:");
    if wanted && !acp {
        args.extend(["-m".into(), model.to_string()]);
    }
    let mut e = by_name(n, args)?;
    if wanted && acp {
        // an agent that was just made knows nothing against it; a model it rejects fails the turn
        e.command("model", model);
    }
    Some(e)
}

/// The value of string key `k` in `v`, or "".
pub(crate) fn sv(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// The first line of `s`, cut to `n` characters with an ellipsis.
pub(crate) fn one(s: &str, n: usize) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    if l.chars().count() > n {
        l.chars().take(n).collect::<String>() + "…"
    } else {
        l.to_string()
    }
}

/// The file name of path `p`.
pub(crate) fn base(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

/// The last 12 non-empty lines of `ls` as tool output.
pub(crate) fn tail(ls: &[&str]) -> Vec<Ln> {
    ls.iter()
        .rev()
        .take(12)
        .rev()
        .map(|l| Ln::P(one(l, 200)))
        .collect()
}

/// Says why engine `nm` did not start.
pub(crate) fn spawn_err(nm: &str, e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        format!("{nm} not found  ·  install it, or pick another model with /model")
    } else {
        format!(
            "{nm} failed to start: {}  ·  check that `{nm}` runs in a terminal",
            crate::sys::why(e)
        )
    }
}

/// `1234` -> `1.2k`.
fn tokens(tok: u64) -> String {
    if tok >= 1000 {
        format!("{:.1}k", tok as f64 / 1000.0)
    } else {
        tok.to_string()
    }
}

/// The block an engine `key` points to, by index into `App::bs`.
pub(crate) type Keys = HashMap<String, usize>;

impl App {
    /// Builds an `App` driven by engine `e` instead of Claude.
    ///
    /// # Errors
    ///
    /// Returns an error when the current folder cannot be read.
    pub(crate) fn with_engine(e: Box<dyn Engine>) -> io::Result<App> {
        let mut a = App::new();
        a.bs.clear();
        a.todo.clear();
        a.ctx = -1.0;
        a.h5 = -1.0;
        a.d7 = -1.0;
        a.cwd = {
            let c = std::env::current_dir()?.to_string_lossy().to_string();
            let h = crate::sys::home();
            crate::sys::tilde(&c, &h).unwrap_or(c)
        };
        a.brq = Some(crate::job(crate::sys::branch));
        a.mname = e.model();
        a.effs = String::new();
        a.bgw = std::fs::read_to_string(crate::bgfile())
            // lint-allow(swallowed-error): no readable background file just means no background is set
            .ok()
            .and_then(|x| crate::bg::canon(&x))
            .filter(|k| crate::bg::exists(k));
        a.mode = crate::defmode().unwrap_or(0);
        let resumed = e.session();
        a.en = Some(e);
        if let Some(id) = resumed {
            a.proj_of(&id);
        }
        Ok(a)
    }

    /// Whether an engine other than Claude drives this session.
    pub fn is_engine(&self) -> bool {
        self.en.as_ref().is_some_and(|e| e.claude_ref().is_none())
    }

    /// Whether Claude drives this session.
    pub(crate) fn claude(&self) -> bool {
        crate::engine::claude::clr(&self.en).is_some()
    }

    /// Name of the engine driving this session ("claude" when it is Claude).
    pub(crate) fn eng(&self) -> &str {
        self.en.as_ref().map_or("claude", |e| e.name())
    }

    /// The `noname` arguments that resume this session, such as `-r ID` or `-r codex:ID`;
    /// empty while there is no session yet.
    pub(crate) fn resume_args(&self) -> String {
        let (eng, sid) = match &self.en {
            Some(e) if !e.resumable() => return String::new(),
            Some(e) if !self.claude() => (format!("{}:", e.id()), e.session().unwrap_or_default()),
            _ => (String::new(), self.session_id()),
        };
        // the engine picked the id and it goes to the terminal as it is; one with other characters
        // could not be typed back either
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if sid.is_empty() || !sid.chars().all(plain) {
            String::new()
        } else {
            format!("-r {eng}{sid}")
        }
    }

    /// Whether the usage bars have numbers to show.
    pub fn limits(&self) -> bool {
        self.en.as_ref().is_none_or(|e| e.limits())
    }

    /// A turn started; when nothing ran it is one the engine began by itself.
    pub(crate) fn begin(&mut self) {
        if !self.busy {
            self.busy = true;
            self.t0 = self.t;
            self.tb = self.bs.len();
            self.w0 = self.d7;
            self.tq = None;
        }
    }

    /// The images that the tokens in `s` stand for.
    pub(crate) fn pics(&self, s: &str) -> Pics {
        self.content(s)
            .unwrap_or_default()
            .into_iter()
            .map(|(m, b)| (m, b.to_vec()))
            .collect()
    }

    pub(crate) fn esubmit(&mut self, s: String) {
        let Some(e) = &mut self.en else { return };
        if let Some(m) = e.reply(&s) {
            self.bs.push(B::Sys(m));
            return;
        }
        let queues = e.queues();
        if (self.busy || self.snaps.held()) && !queues {
            self.toast(format!("{} is busy", self.eng()));
            return;
        }
        if !self.revive() {
            return;
        }
        let was = self.busy;
        if !was {
            self.t0 = self.t;
        }
        self.bs.push(B::U(s.clone(), self.clock()));
        let at = self.bs.len() - 1;
        if was {
            // the running turn still reports its end, measured from its own start
            self.tq = Some((self.bs.len(), self.d7));
        } else {
            self.tb = self.bs.len();
            self.w0 = self.d7;
            self.tq = None;
        }
        self.busy = true;
        self.sb = None;
        self.retry = None;
        let imgs = self.pics(&s);
        let mut text = self.expand(&s);
        let carry = if s.starts_with('/') {
            None
        } else {
            self.carry.take()
        };
        let carry = match (&mut self.en, carry) {
            (Some(e), Some(c)) => e.carry(c),
            (_, c) => c,
        };
        if let Some(c) = &carry {
            text = format!("{c}\n\n---\n\n{text}");
        }
        self.dispatch(Outgoing {
            at,
            typed: s,
            text,
            imgs,
            carry,
            was,
        });
    }

    /// Hands a prompt to the engine; returns whether it took it.
    pub(crate) fn deliver(&mut self, o: Outgoing) -> bool {
        let effort = self.effs.clone();
        let p = Prompt {
            text: &o.text,
            imgs: &o.imgs,
            mode: self.mode,
            t: self.t,
            effort: &effort,
        };
        let Some(e) = &mut self.en else {
            self.carry = o.carry;
            return false;
        };
        if !e.queues() {
            self.keys.clear();
        }
        if let Err(m) = e.send(&p) {
            // the chat that goes along was not delivered, so the next message takes it
            self.carry = o.carry;
            self.busy = o.was;
            self.fail(format!("the message was not sent: {m}"));
            return false;
        }
        if let Some(l) = claude::cl(&mut self.en) {
            l.sent(o.at, &o.text);
        }
        true
    }

    /// Opens the model picker with a tab per engine or provider, on the one that runs now.
    pub(crate) fn allmodels(&mut self) {
        let groups = self.mgroups();
        let cur = self.en.as_ref().map(|e| e.id()).unwrap_or_default();
        let name = self.mname.clone();
        let tab = groups
            .iter()
            .position(|g| {
                g.1.first()
                    .is_some_and(|r| r.2.split('\t').next() == Some(cur.as_str()))
                    && (cur != "native" || name.starts_with(&format!("{}/", g.0)))
            })
            .unwrap_or(0);
        let items = groups.get(tab).map(|g| g.1.clone()).unwrap_or_default();
        let sel = self.mrow(&items);
        self.mver = models::version();
        self.pk = Some(crate::Pk {
            kind: 7,
            title: "model".into(),
            items,
            sel,
            tab,
            groups,
            ..Default::default()
        });
    }

    /// The row of `items` with the model that runs now, or the first one.
    pub(crate) fn mrow(&self, items: &[(String, String, String)]) -> usize {
        let name = &self.mname;
        // Claude shows a name, its rows carry ids
        let id = self.claude().then(|| self.pickmodel(name)).flatten();
        items
            .iter()
            .position(|r| {
                let m = r.2.split('\t').nth(1).unwrap_or("");
                match &id {
                    Some(id) => m == id,
                    None => !m.is_empty() && (name.ends_with(m) || m.ends_with(name)),
                }
            })
            .unwrap_or(0)
    }

    fn mgroups(&self) -> Vec<models::Tab> {
        let cm: Vec<(String, String)> = self
            .models
            .iter()
            .map(|(id, d, _, _)| (id.clone(), d.clone()))
            .collect();
        models::tabs(&cm)
    }

    /// Shows model lists that came in while the picker is open.
    pub(crate) fn mrefresh(&mut self) {
        if self.pk.as_ref().is_none_or(|p| p.kind != 7) || self.mver == models::version() {
            return;
        }
        self.mver = models::version();
        let groups = self.mgroups();
        if let Some(p) = &mut self.pk {
            let title = p.groups.get(p.tab).map(|g| g.0.clone());
            p.tab = groups
                .iter()
                .position(|g| Some(&g.0) == title.as_ref())
                .unwrap_or(0);
            p.items = groups.get(p.tab).map(|g| g.1.clone()).unwrap_or_default();
            p.sel = p.sel.min(p.items.len().saturating_sub(1));
            p.groups = groups;
        }
    }

    /// Switches to the picked `ENGINE\tMODEL`: the same engine changes its model, another engine
    /// takes over the chat, which goes along with its first message.
    pub(crate) fn switch(&mut self, key: &str) {
        let (eng, model) = key.split_once('\t').unwrap_or((key, ""));
        let eng = reg::canon(eng);
        let eng = eng.as_str();
        if self.busy {
            self.toast("wait until the turn is done, then switch");
            return;
        }
        let cur = self.en.as_ref().map(|e| e.id()).unwrap_or_default();
        if eng == cur {
            match eng {
                "claude" => self.setmodel(model),
                "native" => self.ecmd(&format!("model {model}")),
                "opencode" if !model.is_empty() => self.ecmd(&format!("models {model}")),
                "codex" => self.ecmd(&format!("model {model}")),
                _ if eng.starts_with("acp:") && !model.is_empty() => {
                    self.ecmd(&format!("model {model}"))
                }
                _ => self.toast(format!("already on {eng}")),
            }
            return;
        }
        let back = self.unheld();
        let note = if back {
            "the message that waited is back in the input"
        } else {
            "the chat so far goes along with the next message"
        };
        let kept = crate::kept_text(&self.bs);
        let env: Vec<std::path::PathBuf> = crate::env_dir().into_iter().collect();
        if eng == "claude" {
            match App::live(claude_args(model, &env, self.mode)) {
                Ok(mut n) => {
                    n.mode = self.mode;
                    n.tc = self.tc;
                    n.bs = std::mem::take(&mut self.bs);
                    n.todo = std::mem::take(&mut self.todo);
                    n.proj = std::mem::take(&mut self.proj);
                    n.noproj = self.noproj;
                    n.carry = carry_text(&kept);
                    self.adopt(n);
                    if !model.is_empty() {
                        self.setmodel(model);
                    }
                    self.toast(format!("now on claude  ·  {note}"));
                }
                Err(e) => self.fail(format!(
                    "claude did not start: {}  ·  check that `claude` runs in a terminal",
                    crate::sys::why(&e)
                )),
            }
            return;
        }
        let Some(mut e) = with_model(eng, vec![], model) else {
            self.toast(format!("unknown engine {eng}"));
            return;
        };
        e.set_env(env);
        self.mname = if model.is_empty() {
            e.model()
        } else {
            model.to_string()
        };
        if !e.limits() {
            self.ctx = -1.0;
            self.h5 = -1.0;
            self.d7 = -1.0;
        }
        self.fresh_counts();
        self.lgone("stopped: switched to another engine");
        self.effs = String::new();
        self.en = Some(e);
        self.keys.clear();
        self.ask = None;
        self.qa = None;
        self.sb = None;
        self.carry = carry_text(&kept);
        self.toast(format!("now on {}  ·  {note}", self.eng()));
    }

    pub(crate) fn epump(&mut self) {
        let evs = match &mut self.en {
            Some(e) => e.poll(),
            None => return,
        };
        for ev in evs {
            self.apply(ev);
        }
        self.keep_proj();
    }

    /// Feeds one raw engine event through the engine and into the chat.
    #[cfg(test)]
    pub(crate) fn feed(&mut self, e: Value) {
        let evs = self.en.as_mut().map(|x| x.ingest(e)).unwrap_or_default();
        for ev in evs {
            self.apply(ev);
        }
        self.keep_proj();
    }

    pub(crate) fn estop(&mut self) {
        if self.unhold() {
            return;
        }
        let over = self.en.as_mut().is_none_or(|e| e.stop());
        if let Some(i) = self.ask.take()
            && let Some(B::Ask(a)) = self.bs.get_mut(i)
        {
            a.ans = Some('n');
        }
        if self.qa.is_some() {
            self.qdone(/* ok = */ false);
        }
        for b in self.bs.iter_mut() {
            if let B::Tl(t) = b
                && t.st == St::Run
            {
                t.st = St::Err;
                t.t1 = self.t;
                t.sum = "interrupted".into();
            }
        }
        if over {
            self.busy = false;
        } else if self.busy
            && let Some(l) = claude::cl(&mut self.en)
        {
            l.cutting();
        }
        self.sb = None;
        self.bs.push(B::Sys("interrupted".into()));
        self.waits();
    }

    /// Says that a message still waits, if there is one.
    pub(crate) fn waits(&mut self) {
        let Some(l) = claude::clr(&self.en) else {
            return;
        };
        let note = if l.goes_next() {
            "the waiting message goes next"
        } else if l.holds() {
            "the message that waited goes along with your next one"
        } else {
            return;
        };
        self.bs.push(B::Sys(note.into()));
    }

    pub(crate) fn ecmd(&mut self, r: &str) {
        let (c, arg) = r.split_once(' ').unwrap_or((r, ""));
        let rep = match &mut self.en {
            Some(e) => e.command(c, arg.trim()),
            None => Reply::Unknown,
        };
        match (c, rep) {
            (_, Reply::Claude) => self.lcmd(r),
            ("quit" | "exit", _) => self.leave(),
            (_, Reply::Toast(t)) => self.toast(t),
            (_, Reply::Send(s)) => self.esubmit(s),
            (_, Reply::Model(m)) => {
                self.toast(format!("next message runs on {m}"));
                self.mname = m;
            }
            (_, Reply::Unknown) => self.unavailable(c),
        }
    }

    /// `/clear` of an engine other than Claude: forgets its session and empties the chat.
    pub(crate) fn eanew(&mut self) {
        if let Some(e) = &mut self.en {
            e.stop();
            e.reset();
        }
        self.eclear();
    }

    /// Empties the chat for another session, which ends the turn that ran in the old one.
    fn eclear(&mut self) {
        self.ask = None;
        self.keys.clear();
        self.busy = false;
        self.sb = None;
        self.bs.clear();
        self.todo.clear();
        self.carry = None;
        self.snaps.clear();
        self.fresh_counts();
        self.noproj = false;
        self.tc = self.t;
    }

    /// `/resume` of an engine other than Claude: goes to the session `id`, or without one opens the
    /// picker with the engine's past sessions.
    pub(crate) fn eresume(&mut self, id: &str) {
        let id = id.trim();
        let Some(e) = &mut self.en else { return };
        if !id.is_empty() {
            e.resume(id);
            // an engine that finds no such session says so and stays in its own
            if e.session().as_deref() == Some(id) {
                self.mname = e.model();
                self.eclear();
                self.proj_of(id);
                self.toast("next message resumes that session");
            }
            return;
        }
        if !e.lists_sessions() {
            self.unavailable("resume");
            return;
        }
        match e.sessions() {
            Ok(list) => self.rsopen(list),
            Err(m) => self.toast(m),
        }
    }

    /// Shows the question about `cmd`; `save` are the rules "always in this project" would write.
    fn asked(&mut self, cmd: String, save: Vec<String>) {
        if !self.claude() {
            self.pk.take_if(|p| p.kind == 2);
        }
        self.bs.push(B::Ask(crate::Ask {
            cmd,
            save,
            ..Default::default()
        }));
        self.ask = Some(self.bs.len() - 1);
    }

    /// Answers the engine's open permission question.
    pub(crate) fn eanswer(&mut self, c: char) {
        let Some(i) = self.ask.take() else { return };
        if let Some(B::Ask(a)) = self.bs.get_mut(i) {
            a.ans = Some(c);
        }
        if c == 'a'
            && let Some(m) = claude::cl(&mut self.en).and_then(|l| l.granted())
        {
            self.mode = m;
        }
        let evs = self.en.as_mut().map(|e| e.answer(c)).unwrap_or_default();
        for ev in evs {
            self.apply(ev);
        }
    }

    fn subtxt(&mut self, p: &str, s: &str) {
        let Some(&i) = self.keys.get(p) else {
            return;
        };
        if let Some(B::Tl(t)) = self.bs.get_mut(i) {
            for l in s.lines().filter(|l| !l.trim().is_empty()) {
                t.body.push(Ln::C(0, one(l, 200)));
            }
            if t.body.len() > 600 {
                t.body.drain(..t.body.len() - 600);
            }
        }
    }

    fn subact(&mut self, p: &str, line: String) {
        if let Some(&i) = self.keys.get(p)
            && let Some(B::Tl(t)) = self.bs.get_mut(i)
        {
            t.body.push(Ln::P(one(&line, 200)));
            if t.body.len() > 600 {
                t.body.remove(0);
            }
        }
        if let Some(t) = self.tasks.iter_mut().find(|t| t.tool == p) {
            t.acts.push(one(&line, 200));
            if t.acts.len() > 50 {
                t.acts.remove(0);
            }
            t.last = one(&line, 200);
        }
    }

    /// Puts one engine event into the chat.
    pub(crate) fn apply(&mut self, ev: Ev) {
        let now = self.t.max(1);
        match ev {
            Ev::Model(m) => self.mname = m,
            Ev::User(t) => self.bs.push(B::U(t, String::new())),
            Ev::Mcp(rows) => self.mcprows(rows),
            Ev::Ask(cmd) => self.asked(cmd, vec![]),
            Ev::AskRule(cmd, save) => self.asked(cmd, save),
            Ev::Withdraw => {
                if let Some(B::Ask(a)) = self.ask.take().and_then(|i| self.bs.get_mut(i)) {
                    a.ans = Some('w');
                }
            }
            Ev::Msg { key, think, text } => {
                let b = if think { B::Th(text) } else { B::T(text) };
                match self.keys.get(&key).and_then(|&i| self.bs.get_mut(i)) {
                    Some(s) => *s = b,
                    None => self.keyed(key, b),
                }
            }
            Ev::Delta { key, text, done } => {
                match self.keys.get(&key).and_then(|&i| self.bs.get_mut(i)) {
                    Some(B::T(t)) => {
                        // the block was stored with leading whitespace trimmed, so compare the same way
                        let full = text.trim_start();
                        if done && full.len() >= t.len() && full.starts_with(t.as_str()) {
                            *t = full.to_string();
                        } else {
                            t.push_str(&text);
                        }
                    }
                    Some(_) => {}
                    None if !text.trim().is_empty() => {
                        self.keyed(key, B::T(text.trim_start().to_string()))
                    }
                    None => {}
                }
            }
            Ev::Call { key, call } => match self.keys.get(&key).and_then(|&i| self.bs.get_mut(i)) {
                Some(B::Tl(t)) => {
                    // an agent may name the call and its argument only after it started
                    if !call.nm.is_empty() {
                        t.nm = call.nm;
                    }
                    if !call.a.is_empty() {
                        t.a = call.a;
                    }
                    t.st = call.st;
                    t.sum = call.sum;
                    t.body = call.body;
                    if call.st != St::Run {
                        t.t1 = now;
                    }
                }
                Some(_) => {}
                None => {
                    let st = call.st;
                    self.keyed(
                        key,
                        B::Tl(Tool {
                            k: call.k,
                            nm: call.nm,
                            a: call.a,
                            sum: call.sum,
                            body: call.body,
                            st,
                            t0: now,
                            t1: if st == St::Run { 0 } else { now },
                        }),
                    );
                }
            },
            Ev::Todo(t) => self.todo = t,
            Ev::Reply(t) => self.bs.push(B::T(t)),
            Ev::Sys(t) => self.bs.push(B::Sys(t)),
            Ev::Err(t) => self.fail(t),
            Ev::Recap { tok, secs } => {
                self.stok = self.stok.saturating_add(tok);
                let secs = secs.unwrap_or((self.t - self.t0) as f32 * 0.033);
                self.bs
                    .push(B::Rc(format!("{secs:.1}s  ·  {} tok", tokens(tok)), now));
            }
            Ev::Toast(t) => self.toast(t),
            Ev::Suggest(x) => {
                if self.inp.is_empty() {
                    self.sug = Some(x);
                }
            }
            Ev::Limits { h5, d7 } => {
                if let Some(u) = h5 {
                    self.h5 = u;
                }
                if let Some(u) = d7 {
                    self.d7 = u;
                }
            }
            Ev::Title(t) => self.stitle = t,
            Ev::Context { used, window } => self.set_context(used, window),
            Ev::Side(t) => self.side_piece(&t),
            Ev::SideEnd(why) => self.side_end(why),
            Ev::Branched { from } => self.branched(&from),
            Ev::Retract { keys } => {
                for k in keys {
                    if let Some(B::T(t) | B::Th(t)) =
                        self.keys.get(&k).and_then(|&i| self.bs.get_mut(i))
                    {
                        t.clear();
                    }
                }
            }
            Ev::Stream { start } => {
                self.retry = None;
                if start {
                    self.begin();
                }
            }
            Ev::Open { key, think } => {
                self.keyed(
                    key,
                    if think {
                        B::Th(String::new())
                    } else {
                        B::T(String::new())
                    },
                );
                self.sb = Some(self.bs.len() - 1);
            }
            Ev::Append { key, text } => {
                if let Some(B::T(s) | B::Th(s)) =
                    self.keys.get(&key).and_then(|&i| self.bs.get_mut(i))
                {
                    s.push_str(&text);
                }
            }
            Ev::Close { key } => {
                if self.keys.get(&key).is_some_and(|&i| self.sb == Some(i)) {
                    self.sb = None;
                }
            }
            Ev::Put { key, mut tool } => {
                match self.keys.get(&key).and_then(|&i| self.bs.get_mut(i)) {
                    Some(B::Tl(o)) => {
                        tool.t0 = o.t0;
                        tool.st = o.st;
                        tool.t1 = o.t1;
                        if o.st != St::Run {
                            tool.sum = o.sum.clone();
                            if tool.k != Tk::Edit {
                                tool.body = o.body.clone();
                            }
                        }
                        *o = tool;
                    }
                    Some(_) => {}
                    None => {
                        tool.t0 = now;
                        self.keyed(key, B::Tl(tool));
                    }
                }
            }
            Ev::Fill { key, f } => {
                if let Some(B::Tl(t)) = self.keys.get(&key).and_then(|&i| self.bs.get_mut(i)) {
                    f(t, now);
                }
            }
            Ev::ModelIx(i) => self.model = i,
            Ev::Claude(x) => self.claude_ev(x),
            Ev::HookStart { id, event } => {
                self.hooks.retain(|h| h.0 != id);
                self.hooks.push((id, event, self.t));
            }
            Ev::HookEnd { id } => self.hooks.retain(|h| h.0 != id),
            Ev::TaskStart(mut task) => match self.tasks.iter_mut().find(|t| t.id == task.id) {
                Some(t) => {
                    // a restart runs again: fresh start time, no old end time
                    t.desc = task.desc;
                    t.st = 0;
                    t.t0 = now;
                    t.t1 = 0;
                }
                None => {
                    task.t0 = now;
                    self.tasks.push(task);
                }
            },
            Ev::TaskEdit { id, f } => {
                if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
                    f(t, now);
                }
            }
            Ev::SubAct { key, line } => self.subact(&key, line),
            Ev::SubText { key, text } => self.subtxt(&key, &text),
            Ev::End { text, error, why } => {
                let quiet = !self
                    .bs
                    .iter()
                    .skip(self.tb)
                    .any(|b| matches!(b, B::T(_) | B::Tl(_)));
                let asked = self.tb.checked_sub(1).and_then(|i| self.bs.get(i));
                let lacks = matches!(asked, Some(B::Sys(x)) if x.strip_prefix('/').is_some_and(
                    |r| claude::needs_tty(r.split(' ').next().unwrap_or(""))
                ));
                if lacks {
                    // the "isn't available" notice: noname asked whether to open Claude Code instead
                } else if (quiet || error) && !text.trim().is_empty() {
                    self.bs.push(B::T(text));
                } else if text.trim().is_empty()
                    && let Some(x) = why
                {
                    self.fail(x);
                }
            }
            Ev::Cost {
                secs,
                tok,
                cached,
                usd,
            } => {
                if tok.saturating_add(cached) > 0 {
                    let dw = if self.w0 >= 0.0 {
                        self.d7 - self.w0
                    } else {
                        0.0
                    };
                    let mut r = crate::rcfmt(secs, tok, cached, usd.unwrap_or(-1.0), dw);
                    let ne = self.tedits();
                    if ne > 0 {
                        r += &format!("  ·  {ne} edit{}", if ne == 1 { "" } else { "s" });
                    }
                    self.bs.push(B::Rc(r, now));
                }
            }
            Ev::Retry { why, ms } => {
                self.retry = Some((why, self.t.saturating_add(ms.saturating_mul(30) / 1000)))
            }
            Ev::Failed => {
                for b in self.bs.iter_mut() {
                    if let B::Tl(t) = b
                        && t.st == St::Run
                    {
                        t.st = St::Err;
                        t.t1 = self.t;
                        t.sum = "failed".into();
                    }
                }
                // nobody is left to take the answer to an open question
                if let Some(B::Ask(a)) = self.ask.take().and_then(|i| self.bs.get_mut(i)) {
                    a.ans = Some('w');
                }
            }
            Ev::Done => {
                self.busy = false;
                self.sb = None;
                self.retry = None;
                if let Some((tb, w0)) = self.tq.take() {
                    self.tb = tb;
                    self.w0 = w0;
                }
                for b in self.bs.iter_mut() {
                    if let B::Tl(t) = b
                        && t.st == St::Run
                    {
                        t.st = St::Ok;
                        t.t1 = self.t;
                    }
                }
            }
        }
    }

    fn keyed(&mut self, key: String, b: B) {
        self.bs.push(b);
        self.keys.insert(key, self.bs.len() - 1);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_engine_with_an_unreadable_file_keeps_its_name_to_say_why() {
        let f = std::path::Path::new(&reg::dir()).join(".broken-alias");
        std::fs::create_dir_all(&f).unwrap();
        let e = by_name(".broken-alias", vec![]);
        std::fs::remove_dir(&f).unwrap();
        assert_eq!(e.map(|e| e.model()).as_deref(), Some(".broken-alias"));
    }

    #[test]
    fn spawn_errors_say_what_happened() {
        let e = io::Error::from(io::ErrorKind::NotFound);
        assert!(spawn_err("codex", &e).starts_with("codex not found  ·  "));
        let e = io::Error::other("batch file arguments are invalid");
        assert!(spawn_err("codex", &e).contains("batch file arguments are invalid"));
    }

    #[test]
    fn clear_forgets_block_keys() {
        let msg = |id: &str, t: &str| json!({"id": id, "type": "agent_message", "text": t});
        let mut a = App::with_engine(codex::exec_engine(vec![])).unwrap();
        a.feed(json!({"type": "item.started", "item": msg("i1", "a")}));
        a.feed(json!({"type": "item.started", "item": msg("i2", "b")}));
        a.cmd("clear");
        assert!(a.bs.is_empty() && a.keys.is_empty());
        a.feed(json!({"type": "item.updated", "item": msg("i2", "c")}));
        assert_eq!(a.bs.len(), 1);
        a.keys.insert("i9".into(), 99);
        a.feed(json!({"type": "item.updated", "item": msg("i9", "d")}));
    }

    #[test]
    fn menu_lists_only_commands_the_engine_supports() {
        let names = |a: &App| a.cmds().into_iter().map(|c| c.0).collect::<Vec<_>>();
        let a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        let v = names(&a);
        assert!(v.contains(&"model".to_string()) && v.contains(&"resume".to_string()));
        assert!(v.contains(&"effort".to_string()) && !v.contains(&"tasks".to_string()));
        let a = App::with_engine(by_name("agy", vec![]).unwrap()).unwrap();
        assert!(!names(&a).contains(&"resume".to_string()));
    }

    #[test]
    fn claude_takes_over_with_the_mode_on_screen() {
        let a = claude_args("opus", &["/env".into()], 2);
        assert_eq!(
            a,
            [
                "--permission-mode",
                "plan",
                "--model",
                "opus",
                "--add-dir=/env"
            ]
        );
        assert_eq!(claude_args("", &[], 0), ["--permission-mode", "default"]);
    }

    #[test]
    fn model_with_a_name_switches_codex() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.ecmd("model gpt-x");
        assert_eq!(a.mname, "gpt-x");
        assert_eq!(a.en.as_ref().unwrap().model(), "gpt-x");
        a.ecmd("model gpt-y");
        assert_eq!(a.en.as_ref().unwrap().model(), "gpt-y");
    }

    #[test]
    fn resume_args_name_the_engine() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        assert_eq!(a.resume_args(), "");
        a.cmd("resume abc");
        assert_eq!(a.resume_args(), "-r codex:abc");
    }

    #[test]
    fn resuming_another_session_leaves_the_old_chat_behind() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.apply(Ev::User("hi".into()));
        a.carry = Some("User: hi".into());
        a.cmd("resume abc");
        assert!(a.bs.is_empty() && a.carry.is_none());
        // the native engine has no session of that name, so everything stays
        let mut a = App::with_engine(by_name("native", vec![]).unwrap()).unwrap();
        a.apply(Ev::User("hi".into()));
        a.cmd("resume no-such-session");
        a.epump();
        assert!(matches!(&a.bs[..], [B::U(..), B::Sys(m)] if m.contains("no-such-session")));
    }

    #[test]
    fn huge_numbers_from_codex_and_opencode_do_not_crash() {
        let max = u64::MAX;
        let mut a = App::with_engine(codex::exec_engine(vec![])).unwrap();
        a.t = 10;
        a.feed(
            json!({"type": "turn.completed", "usage": {"input_tokens": max, "output_tokens": 2}}),
        );
        a.apply(Ev::Retry {
            why: "busy".into(),
            ms: max,
        });
        a.apply(Ev::Cost {
            secs: 1.0,
            tok: max,
            cached: max,
            usd: None,
        });
        let run = cli::Cli::new(opencode::Opencode::at("opencode"), vec![]);
        let mut a = App::with_engine(Box::new(run)).unwrap();
        for tokens in [json!({"input": max, "output": 2}), json!({"total": max})] {
            a.feed(json!({"type": "step_finish", "part": {"tokens": tokens}}));
        }
    }

    #[test]
    fn the_project_is_saved_and_restored_on_an_engine() {
        let mut a = App::with_engine(codex::exec_engine(vec![])).unwrap();
        a.setproj("orchard");
        a.feed(json!({"type": "thread.started", "thread_id": "proj-thread-1"}));
        assert_eq!(
            crate::proj::of_session("proj-thread-1").as_deref(),
            Some("orchard")
        );
        let args = vec!["-r".to_string(), "proj-thread-1".to_string()];
        let a = App::with_engine(by_name("codex", args).unwrap()).unwrap();
        assert_eq!(a.proj, "orchard");
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.cmd("resume proj-thread-1");
        assert_eq!(a.proj, "orchard");
        a.cmd("resume proj-thread-none");
        assert_eq!(a.proj, "");
    }

    #[test]
    fn switching_engines_drops_the_effort_of_the_old_one() {
        let mut a = App::with_engine(by_name("agy", vec![]).unwrap()).unwrap();
        a.effs = "max".into();
        a.switch("codex\t");
        assert_eq!(a.effs, "");
    }

    #[test]
    fn a_resume_value_can_name_its_engine() {
        let f = |v: &str| crate::resumed_engine(v);
        assert_eq!(f("abc"), None);
        assert_eq!(f("codex:abc"), Some(("codex".into(), "abc".into())));
        assert_eq!(
            f("acp:gemini:abc"),
            Some(("acp:gemini".into(), "abc".into()))
        );
        assert_eq!(f("nosuch:abc"), None);
        assert_eq!(f("codex:"), None);
    }

    #[test]
    fn a_resume_value_hands_its_engine_to_the_run() {
        let mut a: Vec<String> = ["-r", "codex:abc"].iter().map(|x| x.to_string()).collect();
        assert_eq!(crate::engine_pick(&mut a).0.as_deref(), Some("codex"));
        assert_eq!(a, ["-r", "abc"]);
    }

    #[test]
    fn switching_to_codex_empties_the_usage_bars() {
        let mut a = App::with_engine(by_name("agy", vec![]).unwrap()).unwrap();
        a.ctx = 20.0;
        a.h5 = 40.0;
        a.d7 = 10.0;
        a.switch("codex\t");
        assert_eq!((a.ctx, a.h5, a.d7), (-1.0, -1.0, -1.0));
        assert!(!a.limits());
    }

    #[test]
    fn switching_engines_keeps_the_chat_and_hands_it_to_the_next_message() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.apply(Ev::User("hi".into()));
        a.apply(Ev::Msg {
            key: "m".into(),
            think: false,
            text: "hello".into(),
        });
        a.switch("agy\t");
        assert_eq!(a.en.as_ref().map(|e| e.id()).as_deref(), Some("agy"));
        assert_eq!(a.users().len(), 1);
        let c = a.carry.clone().unwrap_or_default();
        assert!(c.contains("User: hi") && c.contains("Assistant: hello"));
        let seen = std::rc::Rc::default();
        let fake = Fake {
            runs: true,
            seen: std::rc::Rc::clone(&seen),
        };
        a.en = Some(Box::new(cli::Cli::new(fake, vec![])));
        a.inp = "next".into();
        a.submit();
        assert!(a.carry.is_none());
        assert!(seen.borrow()[0].contains("User: hi") && seen.borrow()[0].ends_with("next"));
        a.estop();
        assert!(
            matches!(a.bs.iter().rfind(|b| matches!(b, B::U(..))), Some(B::U(t, _)) if t == "next")
        );
    }

    /// A CLI engine that runs this test binary without tests (`runs`) or a program that is
    /// never installed; it remembers the prompts it was asked to send.
    struct Fake {
        runs: bool,
        seen: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl cli::Proto for Fake {
        const NAME: &'static str = "fake";

        fn cfg_model(&self) -> String {
            "fake".into()
        }

        fn build(&self, r: &cli::Req) -> (std::process::Command, Option<String>) {
            self.seen.borrow_mut().push(r.p.text.to_string());
            if !self.runs {
                return (
                    std::process::Command::new("noname-test-no-such-program"),
                    None,
                );
            }
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "noname-no-such-test"]);
            (c, None)
        }

        fn parse(&mut self, _e: &Value, _sid: &mut Option<String>) -> Vec<Ev> {
            vec![]
        }
    }

    #[test]
    fn a_message_that_fails_to_start_keeps_the_chat_for_the_next() {
        let seen = std::rc::Rc::default();
        let fake = Fake {
            runs: false,
            seen: std::rc::Rc::clone(&seen),
        };
        let mut a = App::with_engine(Box::new(cli::Cli::new(fake, vec![]))).unwrap();
        a.carry = Some("User: hi".into());
        a.inp = "next".into();
        a.submit();
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Err(m) if m.contains("not found")))
        );
        a.inp = "again".into();
        a.submit();
        assert!(seen.borrow()[1].starts_with("User: hi") && seen.borrow()[1].ends_with("again"));
    }

    #[test]
    fn clear_drops_the_chat_kept_from_an_engine_switch() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.carry = Some("User: hi".into());
        a.cmd("clear");
        assert!(a.carry.is_none());
    }

    #[test]
    fn the_model_picker_moves_between_provider_tabs() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        let row = |k: &str| (k.to_string(), String::new(), k.to_string());
        a.pk = Some(crate::Pk {
            kind: 7,
            groups: vec![
                ("one".into(), vec![row("codex\t")]),
                ("two".into(), vec![row("native\tx/a"), row("native\tx/b")]),
            ],
            items: vec![row("codex\t")],
            ..Default::default()
        });
        let key = |a: &mut App, c: crate::K| a.key(crate::Ke::new(c, crate::M::NONE));
        key(&mut a, crate::K::Right);
        key(&mut a, crate::K::Down);
        let p = a.pk.as_ref().unwrap();
        assert_eq!((p.tab, p.sel, p.items.len()), (1, 1, 2));
        key(&mut a, crate::K::Left);
        let p = a.pk.as_ref().unwrap();
        assert_eq!((p.tab, p.sel, p.items.len()), (0, 0, 1));
        key(&mut a, crate::K::Esc);
        assert!(a.pk.is_none());
    }

    #[test]
    fn clear_drops_an_open_permission_question() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.apply(Ev::Ask("rm -rf x".into()));
        assert!(a.ask.is_some());
        a.cmd("clear");
        assert!(a.ask.is_none() && a.bs.is_empty());
        a.answer('y');
        assert!(a.bs.is_empty());
    }

    #[test]
    fn p_answers_only_a_question_that_offers_a_rule() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        let press = |a: &mut App| {
            a.dlgsync();
            a.t += crate::QGRACE;
            a.key(crate::Ke::new(crate::K::Char('p'), crate::M::NONE));
        };
        a.apply(Ev::Ask("ls".into()));
        press(&mut a);
        assert!(a.ask.is_some());
        assert_eq!(a.inp, "p");
        a.inp.clear();
        a.apply(Ev::AskRule("ls".into(), vec!["Bash(ls)".into()]));
        press(&mut a);
        assert!(a.ask.is_none());
        assert!(matches!(a.bs.last(), Some(B::Ask(k)) if k.ans == Some('p')));
    }

    #[test]
    fn recap_counts_from_the_prompt() {
        let mut a = App::with_engine(by_name("codex", vec![]).unwrap()).unwrap();
        a.t0 = 10;
        a.t = 40;
        a.apply(Ev::Recap {
            tok: 1234,
            secs: None,
        });
        assert!(matches!(a.bs.last(), Some(B::Rc(s, _)) if s == "1.0s  ·  1.2k tok"));
    }

    #[test]
    fn done_finishes_running_tools() {
        let mut a = App::with_engine(by_name("agy", vec![]).unwrap()).unwrap();
        a.busy = true;
        a.apply(Ev::Call {
            key: "k".into(),
            call: Call {
                k: Tk::Bash,
                nm: "bash".into(),
                a: "ls".into(),
                st: St::Run,
                sum: String::new(),
                body: vec![],
            },
        });
        a.apply(Ev::Done);
        assert!(!a.busy);
        assert!(matches!(&a.bs[0], B::Tl(t) if t.st == St::Ok));
    }

    #[test]
    fn retry_notice_ends_with_the_turn() {
        let mut a = App::with_engine(by_name("agy", vec![]).unwrap()).unwrap();
        a.busy = true;
        a.apply(Ev::Retry {
            why: "overloaded  ·  attempt 10/10".into(),
            ms: 0,
        });
        assert!(a.retry.is_some());
        a.apply(Ev::Done);
        assert!(a.retry.is_none());
    }

    #[test]
    fn a_failed_run_fails_its_running_tools() {
        let mut a = App::with_engine(by_name("agy", vec![]).unwrap()).unwrap();
        a.busy = true;
        a.apply(Ev::Call {
            key: "k".into(),
            call: Call {
                k: Tk::Bash,
                nm: "bash".into(),
                a: "ls".into(),
                st: St::Run,
                sum: String::new(),
                body: vec![],
            },
        });
        a.apply(Ev::Failed);
        a.apply(Ev::Done);
        assert!(!a.busy);
        assert!(matches!(&a.bs[0], B::Tl(t) if t.st == St::Err && t.sum == "failed"));
    }

    #[test]
    fn messages_rewound_right_after_a_switch_do_not_go_along() {
        for name in ["agy", "acp:gemini"] {
            let mut a = App::with_engine(by_name(name, vec![]).unwrap()).unwrap();
            a.bs.push(B::U("KEPT".into(), String::new()));
            a.bs.push(B::T("answer".into()));
            a.bs.push(B::U("REMOVED".into(), String::new()));
            a.carry = carry_text(&crate::kept_text(&a.bs));
            a.rewind(2, 1);
            let c = a.carry.clone().unwrap_or_default();
            assert!(c.contains("KEPT") && !c.contains("REMOVED"), "{name}: {c}");
            a.rewind(0, 1);
            assert!(
                a.bs.is_empty() && a.carry.is_none(),
                "{name}: {:?}",
                a.carry
            );
        }
    }
}
