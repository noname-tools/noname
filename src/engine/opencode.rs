//! The opencode engine. noname drives `opencode acp`, see [`Live`]. [`Opencode`], one
//! `opencode run --format json` per message, takes over when that cannot start.

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

mod live;
mod perm;

pub(crate) use live::Live;

use super::cli::{Proto, Req};
use super::{Call, Ev, Reply, base, one, sv, tail};
use crate::{Ln, St, Tk};

/// opencode as a [`Proto`].
pub(crate) struct Opencode {
    tok: u64,
    program: String,
}

impl Opencode {
    pub(crate) fn at(program: &str) -> Self {
        Opencode {
            tok: 0,
            program: program.to_string(),
        }
    }
}

impl Proto for Opencode {
    const NAME: &'static str = "opencode";

    fn cfg_model(&self) -> String {
        cfg_model()
    }

    fn build(&self, r: &Req) -> (Command, Option<String>) {
        build(&self.program, r, &own(&self.program))
    }

    fn begin(&mut self, _fresh: bool) {
        self.tok = 0;
    }

    fn parse(&mut self, e: &Value, sid: &mut Option<String>) -> Vec<Ev> {
        if let Some(id) = e["sessionID"].as_str() {
            *sid = Some(id.to_string());
        }
        let ty = sv(e, "type");
        let p = &e["part"];
        match ty.as_str() {
            "text" | "reasoning" => {
                let txt = sv(p, "text");
                if txt.trim().is_empty() {
                    return vec![];
                }
                vec![Ev::Msg {
                    key: sv(p, "id"),
                    think: ty == "reasoning",
                    text: txt.trim().to_string(),
                }]
            }
            "tool_use" => tool(p).into_iter().collect(),
            "step_finish" => {
                self.tok = self.tok.saturating_add(step_tokens(&p["tokens"]));
                vec![]
            }
            "error" => {
                let m = ["/error/data/message", "/error/message", "/error/name"]
                    .iter()
                    .find_map(|k| e.pointer(k).and_then(|x| x.as_str()))
                    .unwrap_or("error");
                vec![Ev::Reply(format!("**opencode:** {}", one(m, 200)))]
            }
            _ => vec![],
        }
    }

    fn finish(&mut self) -> Vec<Ev> {
        if self.tok > 0 {
            vec![Ev::Recap {
                tok: self.tok,
                secs: None,
            }]
        } else {
            vec![]
        }
    }

    fn pending(&mut self) -> Vec<Ev> {
        take_out()
            .into_iter()
            .map(|t| Ev::Reply(format!("```\n{t}\n```")))
            .collect()
    }

    fn rewind(sid: &str, back: usize) -> Result<Option<String>, String> {
        rewind_session("opencode", sid, back)
    }

    fn refuses(&self, s: &str) -> Option<String> {
        refusal(s, &own(&self.program))
    }

    fn command(&mut self, c: &str, arg: &str, args: &mut Vec<String>) -> Reply {
        // a model id has a slash, a provider filter has none
        if c == "models" && arg.contains('/') {
            let m = arg.to_string();
            match args.iter().position(|a| a == "-m") {
                Some(i) if i + 1 < args.len() => args[i + 1] = m.clone(),
                _ => args.extend(["-m".to_string(), m.clone()]),
            }
            return Reply::Model(m);
        }
        let own = own(&self.program);
        if let Some(v) = cli_args(c, arg, own.v2) {
            run_cli(&self.program, v, arg.to_string());
            return Reply::Toast(format!("/{c}: asking opencode..."));
        }
        // opencode knows its own commands and skills (/researcher, ...): let it run them
        let r = if arg.is_empty() {
            format!("/{c}")
        } else {
            format!("/{c} {arg}")
        };
        match split_cmd(&r) {
            // opencode 2 takes no command by name, so one without a template cannot run
            Some((n, _)) if !own.v2 || own.cmds.iter().any(|x| x.name == n) => Reply::Send(r),
            _ => Reply::Unknown,
        }
    }

    fn lists(&self) -> bool {
        true
    }

    fn sessions(cwd: &str) -> Result<Vec<super::Sess>, String> {
        list_sessions("opencode", cwd)
    }

    fn commands(&self) -> Vec<(String, String)> {
        let mut v = builtins();
        v.extend(cmds(&self.program));
        v
    }
}

/// Forks session `sid` before the oldest of its last `back` turns and returns the fork's id, or
/// `None` when no turn is left.
fn rewind_session(program: &str, sid: &str, back: usize) -> Result<Option<String>, String> {
    let r = api(
        program,
        &[
            "GET",
            &format!(
                "/api/session/{sid}/message?type=user&order=desc&limit={}",
                back + 1
            ),
        ],
    )?;
    let ids: Vec<String> = r["data"]
        .as_array()
        .map(|a| a.iter().map(|m| sv(m, "id")).collect())
        .unwrap_or_default();
    let Some(m) = cut_at(&ids, back)? else {
        return Ok(None);
    };
    let r = api(
        program,
        &[
            "POST",
            &format!("/api/session/{sid}/fork"),
            "-d",
            &serde_json::json!({ "before": m }).to_string(),
        ],
    )?;
    r["data"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(|id| Some(id.to_string()))
        .ok_or_else(|| "opencode did not name the rewound session".to_string())
}

/// The sessions of folder `cwd`, newest first.
fn list_sessions(program: &str, cwd: &str) -> Result<Vec<super::Sess>, String> {
    let mut cmd = Command::new(crate::sys::bin(program));
    cmd.args(["session", "list", "--format", "json", "-n", "1000"]);
    // the resume picker waits for it, so a hanging opencode must not keep it empty forever
    let (ok, o, e) = output(cmd, "opencode session list", Duration::from_secs(10))?;
    if !ok {
        return Err(format!("opencode session list failed: {}", one(&e, 160)));
    }
    parse_sessions(&o, cwd, super::now_secs()? * 1000)
}

/// The sessions of folder `cwd` in the JSON of `opencode session list` as (id, title, details),
/// at most 50, `now` being the time in milliseconds.
fn parse_sessions(out: &str, cwd: &str, now: u64) -> Result<Vec<super::Sess>, String> {
    let v: Value = match serde_json::from_str(out.trim()) {
        Ok(v) => v,
        Err(e) => return Err(format!("opencode session list is not JSON: {e}")),
    };
    Ok(v.as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|s| !sv(s, "id").is_empty() && sv(s, "directory") == cwd)
        .take(50)
        .map(|s| {
            let title = one(&sv(s, "title"), 100);
            let at = s["updated"].as_u64().unwrap_or(0);
            (
                sv(s, "id"),
                if title.is_empty() {
                    "untitled session".to_string()
                } else {
                    title
                },
                super::age(now.saturating_sub(at) / 1000),
            )
        })
        .collect())
}

/// The tokens one step used: the total opencode reports, else its parts added up.
fn step_tokens(t: &Value) -> u64 {
    let n = |k: &str| t[k].as_u64().unwrap_or(0);
    match t["total"].as_u64() {
        Some(v) => v,
        None => {
            let c = |k: &str| t["cache"][k].as_u64().unwrap_or(0);
            [
                n("input"),
                n("output"),
                n("reasoning"),
                c("read"),
                c("write"),
            ]
            .into_iter()
            .fold(0, u64::saturating_add)
        }
    }
}

/// The top level `"model"` of an opencode config file, if it names one. A file with comments
/// is no JSON, and then only its own lines are read.
fn cfg_file_model(path: &str) -> Option<String> {
    // lint-allow(swallowed-error): most folders have no opencode config, and an unreadable one
    // means the same here as a missing one: opencode's own setting is unknown
    let t = std::fs::read_to_string(path).ok()?;
    let m = match serde_json::from_str::<Value>(&t) {
        Ok(v) => sv(&v, "model"),
        Err(_) => t
            .lines()
            .filter_map(|l| l.strip_prefix("  \"model\":"))
            .map(|r| {
                r.trim()
                    .trim_end_matches(',')
                    .trim()
                    .trim_matches('"')
                    .to_string()
            })
            .find(|m| !m.is_empty())
            .unwrap_or_default(),
    };
    (!m.is_empty()).then_some(m)
}

/// The model from the opencode config (`"model": "provider/model"`), or "opencode". A config in
/// the working folder wins over the one in the config folder, as it does for opencode itself.
pub(crate) fn cfg_model() -> String {
    let h = crate::sys::xdg("XDG_CONFIG_HOME", ".config");
    let here = std::env::current_dir().unwrap_or_default();
    for d in [here.to_string_lossy().to_string(), format!("{h}/opencode")] {
        for f in ["opencode.jsonc", "opencode.json"] {
            if let Some(m) = cfg_file_model(&format!("{d}/{f}")) {
                return m;
            }
        }
    }
    "opencode".into()
}

/// How a command or skill of opencode is run.
#[derive(Clone, Debug, PartialEq)]
enum How {
    /// `opencode run --command NAME`, which only opencode 1 has.
    Flag,
    /// Its template is the prompt.
    Template(Tpl),
    /// The prompt asks the model to load the skill of this id.
    Skill(String),
}

/// A command of opencode 2 as noname runs it itself.
#[derive(Clone, Debug, Default, PartialEq)]
struct Tpl {
    text: String,
    /// The agent the command asks for, empty for none.
    agent: String,
    /// The model the command asks for, empty for none.
    model: String,
}

impl Own {
    /// The template of the command that message `x` calls.
    fn template(&self, x: &str) -> Option<&Tpl> {
        let (n, _) = split_cmd(x)?;
        match &self.cmds.iter().find(|c| c.name == n)?.how {
            How::Template(t) => Some(t),
            _ => None,
        }
    }
}

/// Why message `x` is not sent: its command's template wants the output of a shell command,
/// which opencode 2 only fills in for its own commands.
fn refusal(x: &str, own: &Own) -> Option<String> {
    let t = &own.template(x)?.text;
    let shell = t.split_once("!`").is_some_and(|(_, r)| r.contains('`'));
    shell.then(|| {
        let n = split_cmd(x).map_or(x, |c| c.0);
        format!("/{n} runs shell commands in its template (!`...`), which noname does not do  ·  run it in opencode itself")
    })
}

/// One of opencode's own commands or skills.
#[derive(Clone, Debug, PartialEq)]
struct Cmd {
    name: String,
    desc: String,
    how: How,
}

/// What `learn` found out about the installed opencode.
#[derive(Clone, Debug, Default)]
struct Own {
    /// Whether it is opencode 2 or newer.
    v2: bool,
    cmds: Vec<Cmd>,
    /// The names of its own MCP servers, `None` when it did not say.
    mcp: Option<Vec<String>>,
}

static OWN: std::sync::Mutex<BTreeMap<String, Own>> = std::sync::Mutex::new(BTreeMap::new());

/// What `learn` found out about `program`; empty before it is done or when it failed.
fn own(program: &str) -> Own {
    let learned = OWN.lock().unwrap_or_else(|e| e.into_inner());
    learned.get(program).cloned().unwrap_or_default()
}

/// Reads the version of the opencode at `program` and its own commands and skills, about a
/// second, so the / menu can list them once they are in.
fn learn(program: &str) -> Own {
    let run = |a: &[&str]| {
        let mut c = Command::new(crate::sys::bin(program));
        c.args(a);
        // lint-allow(result-to-default): without an answer the menu has no commands of opencode's own
        output(c, "opencode", Duration::from_secs(20)).map_or(String::new(), |(_, o, _)| o)
    };
    let v2 = major(&run(&["--version"])).is_some_and(|m| m >= 2);
    let config = run(&["debug", "config"]);
    let (cmds, mcp) = if v2 {
        let here = std::env::current_dir().unwrap_or_default();
        let at = |what: &str| {
            let here = escape(&here.to_string_lossy());
            format!("/api/{what}?location%5Bdirectory%5D={here}")
        };
        // lint-allow(result-to-default): without the skill list the menu still has the commands
        let skills = api(program, &["GET", &at("skill")]).unwrap_or_default();
        // lint-allow(swallowed-error): unknown servers leave every MCP tool name unclear, which is safe
        let servers = api(program, &["GET", &at("mcp")]).ok();
        (cmds2(&config, &skills), servers.and_then(mcp2))
    } else {
        (
            parse_cmds(&config, &run(&["debug", "skill"])),
            mcp1(&config),
        )
    };
    let own = Own { v2, cmds, mcp };
    let mut learned = OWN.lock().unwrap_or_else(|e| e.into_inner());
    learned.insert(program.to_string(), own.clone());
    own
}

/// The names of the MCP servers in the answer of `/api/mcp`, which includes those of plugins.
fn mcp2(answer: Value) -> Option<Vec<String>> {
    let servers = answer["data"].as_array()?;
    Some(servers.iter().map(|s| sv(s, "name")).collect())
}

/// The names of the MCP servers in the `opencode debug config` of opencode 1.
fn mcp1(config: &str) -> Option<Vec<String>> {
    let config = json_at(config, '{')?;
    let servers = config["mcp"].as_object().into_iter().flatten();
    Some(servers.map(|(name, _)| name.clone()).collect())
}

/// The major version in the output of `opencode --version`, `1.2.3` or `opencode v2.4.2`.
fn major(t: &str) -> Option<u32> {
    let v = t.split_whitespace().last()?;
    v.trim_start_matches('v').split('.').next()?.parse().ok()
}

/// `s` escaped for the query of a URL.
fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The commands and skills found, as (name, description) for the menu.
pub(crate) fn cmds(program: &str) -> Vec<(String, String)> {
    own(program)
        .cmds
        .into_iter()
        .map(|c| (c.name, c.desc))
        .collect()
}

/// The first JSON value in `t` that starts with `open`; text before it is skipped.
fn json_at(t: &str, open: char) -> Option<Value> {
    let i = t.find(open)?;
    serde_json::Deserializer::from_str(&t[i..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// The commands and skills of opencode 2: `config` is the list `opencode debug config` prints,
/// files and folders in the order they apply, and `skills` the answer of `/api/skill`. The
/// commands built into opencode have no template and are left out.
fn cmds2(config: &str, skills: &Value) -> Vec<Cmd> {
    let mut m = std::collections::BTreeMap::new();
    let mut add = |name: String, desc: &str, t: Tpl| {
        let how = How::Template(t);
        let desc = one(desc, 80);
        m.insert(name.clone(), Cmd { name, desc, how });
    };
    let docs = json_at(config, '[');
    for d in docs
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for (n, c) in d["info"]["commands"].as_object().into_iter().flatten() {
            let t = Tpl {
                text: sv(c, "template"),
                agent: sv(c, "agent"),
                model: sv(c, "model"),
            };
            add(n.clone(), &sv(c, "description"), t);
        }
        if d["type"] != "directory" {
            continue;
        }
        for sub in ["command", "commands"] {
            let dir = std::path::Path::new(&sv(d, "path")).join(sub);
            for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = f.path();
                if p.extension().is_some_and(|x| x == "md")
                    && let Some(n) = p.file_stem().and_then(|x| x.to_str())
                    && let Ok(src) = std::fs::read_to_string(&p)
                {
                    let (desc, t) = front(&src);
                    add(n.to_string(), &desc, t);
                }
            }
        }
    }
    let mut v: Vec<Cmd> = m.into_values().collect();
    for s in skills["data"].as_array().into_iter().flatten() {
        let (id, desc) = (sv(s, "id"), one(&sv(s, "description"), 80));
        if !id.is_empty() && !v.iter().any(|x| x.name == id) {
            v.push(Cmd {
                name: id.clone(),
                desc,
                how: How::Skill(id),
            });
        }
    }
    v
}

/// The description and the template of a command file, a markdown file with front matter.
fn front(src: &str) -> (String, Tpl) {
    let src = src.replace("\r\n", "\n");
    let Some((head, body)) = src
        .strip_prefix("---\n")
        .and_then(|r| r.split_once("\n---"))
    else {
        let text = src.trim().to_string();
        return (
            String::new(),
            Tpl {
                text,
                ..Tpl::default()
            },
        );
    };
    let get = |k: &str| {
        head.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix(':'))
            .map(|d| d.trim().trim_matches(['"', '\'']).to_string())
            .unwrap_or_default()
    };
    // these two go to the command line, so a YAML comment behind them is cut off
    let word = |k: &str| {
        let v = head
            .lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix(':'))
            .unwrap_or_default();
        let v = v.split(" #").next().unwrap_or_default().trim();
        v.trim_matches(['"', '\'']).to_string()
    };
    let t = Tpl {
        text: body.trim().to_string(),
        agent: word("agent"),
        model: word("model"),
    };
    (get("description"), t)
}

/// Template `t` with the arguments `a` filled in like opencode does: `$ARGUMENTS` is all of
/// them, `$1` to `$9` one word each, the highest one also taking the rest. A template without
/// any of these gets the arguments below it.
fn expand(t: &str, a: &str) -> String {
    let words: Vec<&str> = a.split_whitespace().collect();
    let last = (1..=9).rev().find(|n| t.contains(&format!("${n}")));
    if last.is_none() && !t.contains("$ARGUMENTS") {
        return format!("{t}\n\n{a}").trim().to_string();
    }
    let mut out = String::new();
    let mut rest = t;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix("ARGUMENTS") {
            out.push_str(a);
            rest = r;
        } else if let Some(n) = rest.chars().next().and_then(|c| c.to_digit(10))
            && n > 0
        {
            let n = n as usize;
            let end = if last == Some(n) { words.len() } else { n };
            out.push_str(&words.get(n - 1..end).unwrap_or_default().join(" "));
            rest = &rest[1..];
        } else {
            out.push('$');
        }
    }
    out.push_str(rest);
    out
}

/// The prompt to send for message `x` and the command for `--command`, if it runs with one.
fn how_to_send<'a>(x: &'a str, own: &Own) -> (String, Option<&'a str>) {
    let Some((n, a)) = split_cmd(x) else {
        return (x.to_string(), None);
    };
    match own.cmds.iter().find(|c| c.name == n).map(|c| &c.how) {
        Some(How::Template(t)) => (expand(&t.text, a), None),
        Some(How::Skill(id)) => {
            let t = format!("Load the skill \"{id}\" and follow it.\n\n{a}");
            (t.trim().to_string(), None)
        }
        None if own.v2 => (x.to_string(), None),
        Some(How::Flag) | None => (a.to_string(), Some(n)),
    }
}

/// The commands and skills of opencode 1, from the `command` map of the resolved config and the skill list;
/// a command wins over a skill of the same name. Text before the JSON is skipped.
fn parse_cmds(config: &str, skills: &str) -> Vec<Cmd> {
    let cmd = |name: String, v: &Value| Cmd {
        name,
        desc: one(&sv(v, "description"), 80),
        how: How::Flag,
    };
    let mut v: Vec<Cmd> = json_at(config, '{')
        .and_then(|c| c.get("command")?.as_object().cloned())
        .into_iter()
        .flatten()
        .map(|(n, c)| cmd(n, &c))
        .collect();
    for s in json_at(skills, '[')
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let n = sv(s, "name");
        if !n.is_empty() && !v.iter().any(|x| x.name == n) {
            v.push(cmd(n, s));
        }
    }
    v
}

/// opencode's own TUI commands that have a CLI twin; only the opencode engine lists them.
pub(crate) fn builtins() -> Vec<(String, String)> {
    [
        (
            "models",
            "list models; /models PROVIDER filters, /models PROVIDER/MODEL switches",
        ),
        (
            "sessions",
            "list opencode sessions (go back with /resume ID)",
        ),
        ("agents", "list opencode agents"),
        ("mcps", "list MCP servers and their state"),
        ("stats", "token usage and cost"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect()
}

static OC_OUT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);

/// The `opencode` CLI arguments for one of `builtins` with its argument, or None. opencode 2
/// (`v2`) lists agents elsewhere and has no filter for models.
fn cli_args(c: &str, arg: &str, v2: bool) -> Option<Vec<String>> {
    let v: &[&str] = match c {
        "models" => &["models"],
        "sessions" => &["session", "list"],
        "agents" if v2 => &["debug", "agents"],
        "agents" => &["agent", "list"],
        "mcps" => &["mcp", "list"],
        "stats" => &["stats"],
        _ => return None,
    };
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    if c == "models" && !arg.is_empty() && !v2 {
        v.push(arg.to_string());
    }
    Some(v)
}

/// Runs `opencode ARGS` in the background (these take one or two seconds); `take_out` hands
/// the output, cleaned and filtered by `arg`, over once it is in.
fn run_cli(program: &str, args: Vec<String>, arg: String) {
    let program = program.to_string();
    std::thread::spawn(move || {
        let o = Command::new(crate::sys::bin(&program))
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output();
        let t = match o {
            Ok(o) => {
                let mut t = String::from_utf8_lossy(&o.stdout).into_owned();
                t.push_str(&String::from_utf8_lossy(&o.stderr));
                t
            }
            Err(e) => format!("opencode {}: {e}", args.join(" ")),
        };
        let t = clean(&args, &arg, &crate::text::strip(&t));
        OC_OUT.lock().unwrap_or_else(|e| e.into_inner()).push(t);
    });
}

/// Output of finished `run_cli` calls, oldest first.
pub(crate) fn take_out() -> Vec<String> {
    std::mem::take(&mut *OC_OUT.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Trims the output. `agent list` prints every permission rule as JSON, so only the unindented
/// name lines are kept, and `debug agents` is JSON altogether. `models` keeps the models of
/// provider `arg`.
fn clean(args: &[String], arg: &str, t: &str) -> String {
    let t = t.trim();
    let keep = |f: &dyn Fn(&&str) -> bool| t.lines().filter(f).collect::<Vec<_>>().join("\n");
    match args.first().map(String::as_str) {
        Some("agent") => keep(&|l| !l.starts_with([' ', '\t', '[', ']', '{', '}'])),
        Some("debug") => match json_at(t, '[').as_ref().and_then(Value::as_array) {
            Some(a) => a
                .iter()
                .filter(|x| x["hidden"] != true)
                .map(|x| {
                    let d = one(&sv(x, "description"), 80);
                    format!("{} ({})  {d}", sv(x, "id"), sv(x, "mode"))
                        .trim_end()
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n"),
            None => t.to_string(),
        },
        Some("models") if !arg.is_empty() => {
            let p = format!("{arg}/");
            let v = keep(&|l| l.starts_with(&p));
            if v.is_empty() { t.to_string() } else { v }
        }
        _ => t.to_string(),
    }
}

/// The user message to fork before when the last `back` turns go, given the newest user
/// message ids first (`back + 1` of them at most), or `None` when no turn is left.
fn cut_at(ids: &[String], back: usize) -> Result<Option<&str>, String> {
    if back == 0 || ids.len() < back {
        return Err(format!(
            "the session has {} turns, the chat {back} to drop",
            ids.len()
        ));
    }
    Ok(ids.get(back).map(|_| ids[back - 1].as_str()))
}

/// Runs `cmd` (called `what` in messages) and returns whether it ended well, its stdout and
/// its stderr. Both are read at once, so a full stderr pipe cannot block the command; one that
/// runs longer than `wait` is stopped.
pub(crate) fn output(
    mut cmd: Command,
    what: &str,
    wait: Duration,
) -> Result<(bool, String, String), String> {
    use std::io::Read;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::proc::guard(&mut cmd);
    let program = what.split(' ').next().unwrap_or(what);
    let mut ch = cmd.spawn().map_err(|e| super::spawn_err(program, &e))?;
    crate::proc::track_child(&ch);
    let (Some(mut out), Some(mut err)) = (ch.stdout.take(), ch.stderr.take()) else {
        crate::proc::reap(&mut ch);
        return Err(format!("{what} has no pipes"));
    };
    let eh = std::thread::spawn(move || {
        let mut e = String::new();
        err.read_to_string(&mut e).map(|_| e)
    });
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut o = String::new();
        let r = out.read_to_string(&mut o).map(|_| o);
        let e = eh
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the stderr reader panicked")));
        // the receiver is gone only after it gave up waiting
        let _ = tx.send(r.and_then(|o| e.map(|e| (o, e))));
    });
    let got = rx.recv_timeout(wait);
    // both pipes are closed, so the command has ended or is about to
    let mut status = None;
    if matches!(got, Ok(Ok(_))) {
        let t0 = Instant::now();
        while status.is_none() && t0.elapsed() < Duration::from_secs(1) {
            match ch.try_wait() {
                Ok(Some(s)) => status = Some(s),
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    crate::proc::reap(&mut ch);
                    return Err(format!("{what}: {e}"));
                }
            }
        }
    }
    match status {
        Some(_) => crate::proc::untrack_pid(ch.id() as i32),
        None => crate::proc::reap(&mut ch),
    }
    match got {
        Ok(Ok((o, e))) => Ok((status.is_some_and(|s| s.success()), o, e)),
        Ok(Err(e)) => Err(format!("{what}: {e}")),
        Err(_) => Err(format!("{what} did not answer in {}s", wait.as_secs())),
    }
}

/// Runs `opencode api ARGS` against opencode's background server and returns its JSON answer.
fn api(program: &str, args: &[&str]) -> Result<Value, String> {
    let mut cmd = Command::new(crate::sys::bin(program));
    cmd.arg("api").args(args);
    let (_, o, e) = output(cmd, "opencode api", Duration::from_secs(20))?;
    serde_json::from_str(&o).map_err(|_| {
        let m = if e.trim().is_empty() {
            o.trim()
        } else {
            e.trim()
        };
        format!("opencode: {}", one(m, 200))
    })
}

/// `/name args` -> (`name`, `args`), for running an opencode command or skill.
pub(crate) fn split_cmd(x: &str) -> Option<(&str, &str)> {
    let r = x.strip_prefix('/')?;
    let (n, a) = r.split_once(char::is_whitespace).unwrap_or((r, ""));
    let ok = !n.is_empty()
        && n.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'));
    ok.then(|| (n, a.trim()))
}

/// One `opencode run` per message, like the Codex engine runs one `codex exec`.
fn build(program: &str, r: &Req, own: &Own) -> (Command, Option<String>) {
    let x = r.p.text;
    let mut cmd = Command::new(crate::sys::bin(program));
    cmd.args(["run", "--format", "json", "--thinking"]);
    let tpl = own.template(r.p.text);
    // plan mode keeps its read-only agent whatever the command asks for
    if r.p.mode != 2
        && let Some(a) = tpl.map(|t| &t.agent).filter(|a| !a.is_empty())
    {
        cmd.args(["--agent", a]);
    }
    match r.p.mode {
        2 => {
            cmd.args(["--agent", "plan"]);
        }
        // opencode run cannot ask: without --auto every permission request is rejected
        1 => {
            cmd.args(["--auto", "--standalone"]);
            if std::env::var_os("OPENCODE_CONFIG_CONTENT").is_none() {
                cmd.env(
                    "OPENCODE_CONFIG_CONTENT",
                    r#"{"permission":{"bash":"deny"}}"#,
                );
            }
        }
        3 | 4 => {
            cmd.arg("--auto");
        }
        _ => {}
    }
    if let Some(id) = r.tid {
        cmd.args(["-s", id]);
    } else if r.last {
        cmd.arg("-c");
    }
    match tpl.map(|t| &t.model).filter(|m| !m.is_empty()) {
        // the command's model stands in for the chosen one, for this message
        Some(m) => {
            let mut args = r.args.to_vec();
            super::cli::set_model(&mut args, m);
            cmd.args(args);
        }
        None => {
            cmd.args(r.args);
        }
    }
    let (x, name) = how_to_send(x, own);
    if let Some(n) = name {
        cmd.args(["--command", n]);
    }
    for f in r.imgs {
        cmd.arg("-f").arg(f);
    }
    (cmd, Some(x))
}

fn tool(p: &Value) -> Option<Ev> {
    let nm = sv(p, "tool");
    let s = &p["state"];
    let inp = &s["input"];
    if nm == "todowrite" {
        return inp["todos"].as_array().map(|a| {
            Ev::Todo(
                a.iter()
                    .map(|x| {
                        (
                            match sv(x, "status").as_str() {
                                "completed" => 2,
                                "in_progress" => 1,
                                _ => 0,
                            },
                            sv(x, "content"),
                        )
                    })
                    .collect(),
            )
        });
    }
    let path = {
        let f = sv(inp, "filePath");
        if f.is_empty() { sv(inp, "path") } else { f }
    };
    let (k, a) = match nm.as_str() {
        "bash" | "shell" => (Tk::Bash, one(&sv(inp, "command"), 140)),
        "edit" | "write" | "patch" | "multiedit" | "apply_patch" => (Tk::Edit, base(&path)),
        "read" | "list" => (Tk::Read, base(&path)),
        "grep" | "glob" => (Tk::Grep, sv(inp, "pattern")),
        "webfetch" | "websearch" | "codesearch" => (Tk::Web, {
            let u = sv(inp, "url");
            if u.is_empty() { sv(inp, "query") } else { u }
        }),
        "task" => (Tk::Task, one(&sv(inp, "description"), 120)),
        _ => (Tk::Oth, one(&inp.to_string(), 80)),
    };
    let st = match sv(s, "status").as_str() {
        "error" => St::Err,
        "completed" => St::Ok,
        _ => St::Run,
    };
    let out = crate::text::strip(&if st == St::Err {
        sv(s, "error")
    } else {
        sv(s, "output")
    });
    let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    // opencode 2 keeps the tool's own metadata one level deeper
    let exit = ["/metadata/exit", "/metadata/metadata/exit"]
        .iter()
        .find_map(|k| s.pointer(k)?.as_i64())
        .unwrap_or(0);
    let sum = match (k, st) {
        (_, St::Run) => String::new(),
        (Tk::Bash, _) if exit != 0 => format!("exit {exit}"),
        (_, St::Err) if out.contains("rejected permission") => {
            "not allowed here, use auto or bypass mode".into()
        }
        (_, St::Err) => ls
            .first()
            .map(|l| one(l, 48))
            .unwrap_or_else(|| "failed".into()),
        (Tk::Bash, _) => ls.last().map(|l| one(l, 48)).unwrap_or_else(|| "ok".into()),
        _ => "done".into(),
    };
    let st = if k == Tk::Bash && exit != 0 {
        St::Err
    } else {
        st
    };
    let body: Vec<Ln> = if k == Tk::Bash { tail(&ls) } else { vec![] };
    let id = {
        let c = sv(p, "callID");
        if c.is_empty() { sv(p, "id") } else { c }
    };
    Some(Ev::Call {
        key: id,
        call: Call {
            k,
            nm,
            a,
            st,
            sum,
            body,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::Prompt;
    use super::super::cli::Cli;
    use super::*;

    /// This test binary with `args`, a command that runs anywhere the tests do.
    fn me(args: &[&str]) -> Command {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(args);
        c
    }

    #[test]
    fn output_reads_both_pipes_and_the_exit_status() {
        let long = Duration::from_secs(30);
        let (ok, o, _) = output(me(&["--exact", "noname-no-such-test"]), "me", long).unwrap();
        assert!(ok && o.contains("0 tests"));
        let (ok, _, e) = output(me(&["--noname-no-such-flag"]), "me", long).unwrap();
        assert!(!ok && e.contains("noname-no-such-flag"));
        // one that is still running for sure when the time is up, however late the look at it
        let (cmd, args) = if cfg!(windows) {
            ("ping", ["-n", "100", "127.0.0.1"].as_slice())
        } else {
            ("sleep", ["100"].as_slice())
        };
        let mut slow = Command::new(cmd);
        slow.args(args);
        let late = output(slow, "me", Duration::ZERO);
        assert_eq!(late.unwrap_err(), "me did not answer in 0s");
    }

    #[test]
    fn session_list_json_becomes_picker_rows() {
        let out = r#"[{"id":"ses_a","title":"Fix bug","updated":1797800438697,"created":1,"projectId":"global","directory":"/x"},{"id":"ses_c","title":"Elsewhere","updated":1797800438000,"directory":"/y"},{"id":"ses_b","updated":1797800393287,"directory":"/x"}]"#;
        let v = parse_sessions(out, "/x", 1797800438697 + 7_200_000).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0], ("ses_a".into(), "Fix bug".into(), "2h ago".into()));
        assert_eq!(v[1].1, "untitled session");
        assert!(parse_sessions("[]", "/x", 0).unwrap().is_empty());
        assert!(parse_sessions("nope", "/x", 0).is_err());
    }

    #[test]
    fn rewinding_forks_before_the_oldest_dropped_user_message() {
        let ids: Vec<String> = ["m3", "m2", "m1"].iter().map(|s| s.to_string()).collect();
        assert_eq!(cut_at(&ids, 1), Ok(Some("m3")));
        assert_eq!(cut_at(&ids, 2), Ok(Some("m2")));
        assert_eq!(cut_at(&ids[..2], 2), Ok(None));
        assert!(cut_at(&ids[..1], 2).is_err());
        assert!(cut_at(&ids, 0).is_err());
    }

    #[test]
    fn reads_commands_and_skills() {
        let cfg = r#"note
{"model":"x","command":{"nemotron":{"description":"Run on Nemotron","template":"$ARGUMENTS"},"dots":{}}}"#;
        let sk = r#"[{"name":"deep-research","description":"Deep research.\nmore"},{"name":"nemotron","description":"dup"}]"#;
        let cmd = |n: &str, d: &str| Cmd {
            name: n.into(),
            desc: d.into(),
            how: How::Flag,
        };
        assert_eq!(
            parse_cmds(cfg, sk),
            [
                cmd("dots", ""),
                cmd("nemotron", "Run on Nemotron"),
                cmd("deep-research", "Deep research."),
            ]
        );
        assert!(parse_cmds("", "error").is_empty());
    }

    #[test]
    fn opencode_2_commands_come_with_their_template() {
        let d = crate::scratch::Scratch::new("occmds");
        let dir = d.join("command");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("fruit.md"),
            "---\ndescription: \"Say a word\"\n---\nSay kiwi: $ARGUMENTS\n",
        )
        .unwrap();
        let cfg = serde_json::json!([
            {"type": "document", "info": {"commands": {
                "cfg": {"template": "Do $1", "description": "from config"},
                "fruit": {"template": "overridden"}
            }}},
            {"type": "directory", "path": d.path().to_string_lossy()}
        ]);
        let sk = serde_json::json!({"data": [{"id": "deep", "name": "Deep", "description": "Dig."}, {"id": "cfg"}]});
        let own = Own {
            v2: true,
            cmds: cmds2(&format!("{cfg:#}"), &sk),
            mcp: None,
        };
        let menu: Vec<_> = own.cmds.iter().map(|c| (&*c.name, &*c.desc)).collect();
        assert_eq!(
            menu,
            [
                ("cfg", "from config"),
                ("fruit", "Say a word"),
                ("deep", "Dig.")
            ]
        );
        assert_eq!(
            how_to_send("/fruit now", &own),
            ("Say kiwi: now".into(), None)
        );
        let (p, flag) = how_to_send("/deep rust", &own);
        assert!(p.contains("skill \"deep\"") && p.ends_with("rust") && flag.is_none());
        assert_eq!(how_to_send("/init", &own), ("/init".into(), None));
        assert_eq!(
            how_to_send("/init x", &Own::default()),
            ("x".into(), Some("init"))
        );
    }

    #[test]
    fn the_names_of_mcp_servers_are_read_for_both_versions() {
        let answer = serde_json::json!({"data": [{"name": "a"}, {"name": "b.c"}]});
        assert_eq!(mcp2(answer), Some(vec!["a".into(), "b.c".into()]));
        assert_eq!(mcp2(serde_json::json!({"error": "no"})), None);
        let config = "x\n{\"mcp\": {\"a\": {}, \"b\": {}}}";
        assert_eq!(mcp1(config), Some(vec!["a".into(), "b".into()]));
        assert_eq!(mcp1("{}"), Some(vec![]));
        assert_eq!(mcp1("no config"), None);
    }

    #[test]
    fn a_command_runs_with_its_agent_and_model_and_not_with_raw_shell_output() {
        let cfg = serde_json::json!([{"type": "document", "info": {"commands": {
            "look": {"template": "Look at $1", "agent": "reader", "model": "a/b"},
            "diff": {"template": "Review !`git diff`"}
        }}}]);
        let own = Own {
            v2: true,
            cmds: cmds2(&cfg.to_string(), &Value::Null),
            mcp: None,
        };
        let c = Cli::new(Opencode::at("opencode"), vec!["-m".into(), "x/y".into()]);
        let args = |mode| {
            let p = Prompt {
                text: "/look src",
                imgs: &[],
                mode,
                t: 0,
                effort: "",
            };
            let r = super::super::cli::Req {
                tid: None,
                last: false,
                args: &c.args,
                p: &p,
                imgs: &[],
            };
            let (cmd, _) = build("opencode", &r, &own);
            cmd.get_args()
                .map(|s| s.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let v = args(0);
        assert!(v.ends_with("--agent reader -m a/b"), "{v}");
        let v = args(2);
        assert!(v.contains("--agent plan") && !v.contains("reader"), "{v}");
        assert!(refusal("/diff", &own).is_some_and(|m| m.starts_with("/diff runs shell")));
        assert_eq!(refusal("/look src", &own), None);
        assert_eq!(refusal("see !`this`", &own), None);
        let (_, t) = front("---\nagent: reader\nmodel: \"a/b\"\n---\nGo");
        assert_eq!((t.agent.as_str(), t.model.as_str()), ("reader", "a/b"));
    }

    #[test]
    fn a_comment_in_the_front_matter_is_not_part_of_the_model() {
        let (_, t) = front("---\nagent: reader # reads only\nmodel: \"a/b\"  # fast\n---\nGo");
        assert_eq!((t.agent.as_str(), t.model.as_str()), ("reader", "a/b"));
        let (_, t) = front("---\nmodel: # the chosen one\n---\nGo");
        assert_eq!(t.model, "");
    }

    #[test]
    fn templates_take_their_arguments() {
        assert_eq!(expand("a $ARGUMENTS b", "x y"), "a x y b");
        assert_eq!(expand("$1 then $2", "x y z"), "x then y z");
        assert_eq!(expand("$2|$1", "x"), "|x");
        assert_eq!(
            expand("costs $ and $HOME: $1", "$1"),
            "costs $ and $HOME: $1"
        );
        assert_eq!(expand("plain", "x"), "plain\n\nx");
        assert_eq!(expand("plain", ""), "plain");
    }

    #[test]
    fn versions_and_paths_are_read() {
        assert_eq!(major("opencode v2.4.2\n"), Some(2));
        assert_eq!(major("1.2.27\n"), Some(1));
        assert_eq!(major(""), None);
        assert_eq!(escape("/a b/ü"), "%2Fa%20b%2F%C3%BC");
    }

    #[test]
    fn opencode_2_shell_calls_show_as_commands() {
        let p = serde_json::json!({"tool": "shell", "id": "c1", "state": {"status": "completed", "input": {"command": "exit 3"}, "output": "", "metadata": {"metadata": {"exit": 3}}}});
        let Some(Ev::Call { call, .. }) = tool(&p) else {
            panic!("a shell call is a tool call");
        };
        assert!(call.k == Tk::Bash && call.st == St::Err && call.sum == "exit 3");
    }

    #[test]
    fn builtins_map_to_cli() {
        assert_eq!(
            cli_args("sessions", "", false),
            Some(vec!["session".into(), "list".into()])
        );
        assert_eq!(
            cli_args("models", "opencode", false),
            Some(vec!["models".into(), "opencode".into()])
        );
        assert_eq!(cli_args("stats", "x", false), Some(vec!["stats".into()]));
        assert_eq!(cli_args("researcher", "", false), None);
        let all = |v2| {
            builtins()
                .iter()
                .all(|(n, _)| cli_args(n, "", v2).is_some())
        };
        assert!(all(false) && all(true));
        let a = ["agent".to_string(), "list".into()];
        assert_eq!(
            clean(
                &a,
                "",
                "build (primary)\n  [\n  {\n  }\n]\nplan (primary)\n"
            ),
            "build (primary)\nplan (primary)"
        );
    }

    #[test]
    fn opencode_2_output_is_filtered_here() {
        assert_eq!(
            cli_args("models", "a", true),
            Some(vec!["models".to_string()])
        );
        let m = ["models".to_string()];
        assert_eq!(clean(&m, "a", "a/x\nb/y\na/z\n"), "a/x\na/z");
        assert_eq!(clean(&m, "", "a/x\nb/y\n"), "a/x\nb/y");
        let a = cli_args("agents", "", true).unwrap();
        assert_eq!(a, ["debug", "agents"]);
        let t = r#"[{"id": "build", "mode": "primary", "description": "Works."}, {"id": "x", "mode": "all", "hidden": true}]"#;
        assert_eq!(clean(&a, "", t), "build (primary)  Works.");
    }

    #[test]
    fn splits_slash_commands() {
        assert_eq!(split_cmd("/researcher rust"), Some(("researcher", "rust")));
        assert_eq!(
            split_cmd("/deep-research   best way to X?  "),
            Some(("deep-research", "best way to X?"))
        );
        assert_eq!(split_cmd("/researcher"), Some(("researcher", "")));
        assert_eq!(split_cmd("/ps:run\nmore"), Some(("ps:run", "more")));
        assert_eq!(split_cmd("/etc/hosts"), None);
        assert_eq!(split_cmd("/"), None);
        assert_eq!(split_cmd("hello /x"), None);
    }

    #[test]
    fn command_runs_with_dash_dash_command() {
        let c = Cli::new(Opencode::at("opencode"), vec![]);
        let a = |x: &str| {
            let p = Prompt {
                text: x,
                imgs: &[],
                mode: 0,
                t: 0,
                effort: "",
            };
            let (c, i) = c.build(&p, &[]);
            let v = c
                .get_args()
                .map(|s| s.to_string_lossy().to_string())
                .collect::<Vec<_>>();
            (v, i.unwrap_or_default())
        };
        let (v, i) = a("/researcher rust");
        assert!(v.windows(2).any(|w| w == ["--command", "researcher"]));
        assert!(!v.contains(&"rust".to_string()));
        assert_eq!(i, "rust");
        let (v, i) = a("/researcher");
        assert!(v.contains(&"--command".to_string()) && i.is_empty());
        let (v, i) = a("plain words");
        assert!(!v.contains(&"--command".to_string()));
        assert_eq!(v.last().map(String::as_str), Some("--thinking"));
        assert_eq!(i, "plain words");
        let (v, i) = a("-x\nline two");
        assert!(v.iter().all(|s| !s.contains("line two")));
        assert_eq!(i, "-x\nline two");
    }

    #[test]
    fn accept_edits_denies_commands_while_auto_and_bypass_allow_them() {
        let c = Cli::new(Opencode::at("opencode"), vec![]);
        let run = |mode| {
            let p = Prompt {
                text: "x",
                imgs: &[],
                mode,
                t: 0,
                effort: "",
            };
            let (cmd, _) = c.build(&p, &[]);
            let auto = cmd.get_args().any(|a| a == "--auto");
            let own_server = cmd.get_args().any(|a| a == "--standalone");
            let denied = cmd.get_envs().any(|(k, v)| {
                k == "OPENCODE_CONFIG_CONTENT"
                    && v.is_some_and(|v| v.to_string_lossy().contains("bash"))
            });
            (auto, denied && own_server)
        };
        assert_eq!(run(1), (true, true));
        assert_eq!(run(3), (true, false));
        assert_eq!(run(4), (true, false));
        assert_eq!(run(0), (false, false));
    }

    #[test]
    fn a_config_names_the_model_pretty_printed_or_not() {
        let d = crate::scratch::Scratch::new("ocmodel");
        let f = d.join("opencode.json");
        let fs = f.to_string_lossy().to_string();
        std::fs::write(&f, r#"{"model":"a/b"}"#).expect("write");
        assert_eq!(cfg_file_model(&fs).as_deref(), Some("a/b"));
        std::fs::write(
            &f,
            "{\n  \"model\": \"c/d\",\n  \"x\": {\n    \"model\": \"no\"\n  }\n}\n",
        )
        .expect("write");
        assert_eq!(cfg_file_model(&fs).as_deref(), Some("c/d"));
        std::fs::write(&f, "// a comment\n{\n  \"model\": \"e/f\"\n}\n").expect("write");
        assert_eq!(cfg_file_model(&fs).as_deref(), Some("e/f"));
        std::fs::write(&f, "{}").expect("write");
        assert_eq!(cfg_file_model(&fs), None);
    }

    #[test]
    fn token_parts_add_up_when_there_is_no_total() {
        let t = serde_json::json!({"input": 101, "output": 14, "reasoning": 0, "cache": {"read": 13824, "write": 0}});
        assert_eq!(step_tokens(&t), 13939);
        assert_eq!(step_tokens(&serde_json::json!({"total": 7})), 7);
    }

    #[test]
    fn tokens_add_up_to_one_recap() {
        let mut o = Opencode::at("opencode");
        let mut sid = None;
        for n in [100, 1100] {
            o.parse(
                &serde_json::json!({"type": "step_finish", "sessionID": "s1", "part": {"tokens": {"total": n}}}),
                &mut sid,
            );
        }
        assert_eq!(sid.as_deref(), Some("s1"));
        assert!(matches!(o.finish()[..], [Ev::Recap { tok: 1200, .. }]));
        o.begin(true);
        assert!(o.finish().is_empty());
    }

    #[test]
    fn models_with_a_slash_switches_the_model() {
        let mut o = Opencode::at("opencode");
        let mut args = vec!["-m".to_string(), "a/b".into()];
        assert!(matches!(o.command("models", "x/y", &mut args), Reply::Model(m) if m == "x/y"));
        assert_eq!(args, ["-m", "x/y"]);
        assert!(
            matches!(o.command("researcher", "rust", &mut args), Reply::Send(s) if s == "/researcher rust")
        );
    }
}
