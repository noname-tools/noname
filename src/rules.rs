//! noname's own permission rules, for every engine that asks noname before it does something. The
//! lists and the way to write a rule are Claude Code's; Claude keeps its own rules and files.
//!
//! An engine says what it is about to do as a [`Request`] and gets a [`Decision`] from
//! [`Rules::decide`]. The native engine, which reads inside the project without asking, puts
//! [`Rules::judge`] and [`settle`] together itself. Both load the rules anew for every action, so a
//! change counts at once.

mod command;
mod paths;
mod shell;

use std::path::{Path, PathBuf};

use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::perms;
use command::{Case, Use};
use paths::{Dirs, Os, Pattern, Reach, Spot};
use shell::{Dialect, Segment, Split, Word};

/// Where the rules live and which folder they are for.
#[derive(Clone, Debug)]
pub(crate) struct Places {
    /// noname's config folder.
    pub(crate) cfg: PathBuf,
    /// The working folder.
    pub(crate) cwd: PathBuf,
}

impl Places {
    /// The config folder of this user and the folder noname runs in.
    pub(crate) fn here() -> Places {
        Places {
            cfg: PathBuf::from(crate::sys::cfgdir()),
            cwd: std::env::current_dir().unwrap_or_default(),
        }
    }

    /// The rules for all projects.
    fn global(&self) -> PathBuf {
        self.cfg.join("permissions.json")
    }

    /// The rules for the project of the working folder, named by its real path. They are in the
    /// config folder: a repository must not bring its own.
    pub(crate) fn project(&self) -> PathBuf {
        let top = project_root(&self.cwd, Path::new(&crate::sys::home()));
        let name: String = top
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(40)
            .collect();
        let hash = Sha256::digest(top.as_os_str().as_encoded_bytes());
        let hash: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
        self.cfg
            .join("permissions")
            .join(format!("{name}-{hash}.json"))
    }

    /// What the `/permissions` window shows of these rules.
    pub(crate) fn book(&self) -> perms::Book {
        let file = |path, who| perms::Source {
            path,
            who,
            fixed: false,
        };
        perms::Book {
            files: vec![
                file(self.project(), "this project"),
                file(self.global(), "all projects"),
            ],
            lists: &LISTS,
            cwd: self.cwd.clone(),
            check: Some(check),
        }
    }
}

/// The lists of the `/permissions` window for these rules, as in [`perms::LISTS`].
const LISTS: perms::Lists = [
    ("Allow", "allow", "noname allows this without asking you"),
    (
        "Ask",
        "ask",
        "noname always asks you first, even when Allow has it too",
    ),
    (
        "Deny",
        "deny",
        "noname says no to this, whatever the other lists say",
    ),
    (
        "Folders",
        "additionalDirectories",
        "the agent may also work in these folders",
    ),
];

/// The top of the checkout `cwd` is in, or `cwd` outside of a repository. The home folder as a
/// repository does not count.
fn checkout(cwd: &Path, home: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|d| d.join(".git").exists())
        .filter(|d| *d != home)
        .unwrap_or(cwd)
        .to_path_buf()
}

/// The folder that names the project: the main checkout for a worktree, by its real path.
fn project_root(cwd: &Path, home: &Path) -> PathBuf {
    let top = checkout(cwd, home);
    let top = main_checkout(&top).unwrap_or(top);
    top.canonicalize()
        .map(crate::sys::unverbatim)
        .unwrap_or(top)
}

/// The main checkout of the worktree `top`, only when that repository names `top` as its worktree:
/// a `.git` file alone could claim to belong to any project and take over its rules.
fn main_checkout(top: &Path) -> Option<PathBuf> {
    if top.join(".git").is_symlink() {
        return None;
    }
    // lint-allow(swallowed-error): a `.git` folder fails to read as a file, only a worktree has one
    let link = std::fs::read_to_string(top.join(".git")).ok()?;
    let dir = top.join(link.trim().strip_prefix("gitdir:")?.trim());
    // lint-allow(swallowed-error): without the link back it is no worktree of that repository
    let back = std::fs::read_to_string(dir.join("gitdir")).ok()?;
    let real = |p: PathBuf| p.canonicalize().ok();
    if real(dir.join(back.trim()))? != real(top.join(".git"))? {
        return None;
    }
    let dir = real(dir)?;
    let worktrees = dir.parent().filter(|p| p.ends_with("worktrees"))?;
    let git = worktrees.parent().filter(|p| p.ends_with(".git"))?;
    git.parent().map(Path::to_path_buf)
}

/// One thing an action does.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Act {
    /// Runs a command line in a shell.
    Command(String),
    /// Reads a file or searches a folder; `tool` is `Read`, `Grep` or `Glob`.
    Read { tool: &'static str, path: String },
    /// Changes a file; `tool` is `Edit` or `Write`.
    Edit { tool: &'static str, path: String },
    /// Fetches a web address.
    Fetch(String),
    /// Calls another tool, by the name rules give it, such as `mcp__server__tool`.
    Tool(String),
}

/// What an action mostly does, which decides what the permission mode says to it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Kind {
    Reads,
    Edits,
    Runs,
    Other,
}

/// What an engine is about to do.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub(crate) kind: Kind,
    /// What the action does; allow rules have to cover all of it.
    pub(crate) acts: Vec<Act>,
    /// What the request mentions besides, which only deny and ask rules look at.
    pub(crate) more: Vec<Act>,
    /// Whether `acts` are sure to be all the action does. Without that no allow rule counts.
    pub(crate) clear: bool,
}

impl Request {
    /// A request that does exactly `act`.
    pub(crate) fn one(kind: Kind, act: Act) -> Request {
        Request {
            kind,
            acts: vec![act],
            more: vec![],
            clear: true,
        }
    }
}

/// What the rules say about a request: deny wins over ask, ask over allow.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Ruling {
    /// The deny rule that names it.
    Deny(String),
    /// The ask rule that names it.
    Ask(String),
    Allow,
    /// No rule: the permission mode decides.
    Open,
}

/// What happens to a request, see [`settle`].
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Gate<E> {
    Run,
    Ask,
    /// Refused by this deny rule.
    Denied(String),
    /// Refused by the permission mode.
    Refused(E),
}

/// Puts the ruling over what permission mode `mode` alone would do: `Ok(true)` runs, `Ok(false)`
/// asks and `Err` refuses. In plan mode an allow rule only lets something be read, which `reads`
/// says it is.
pub(crate) fn settle<E>(
    ruling: &Ruling,
    mode: usize,
    reads: bool,
    by_mode: Result<bool, E>,
) -> Gate<E> {
    if let Ruling::Deny(rule) = ruling {
        return Gate::Denied(rule.clone());
    }
    match by_mode {
        Err(why) => Gate::Refused(why),
        Ok(_) if matches!(ruling, Ruling::Ask(_)) => Gate::Ask,
        Ok(true) => Gate::Run,
        Ok(false) if *ruling == Ruling::Allow && (mode != PLAN || reads) => Gate::Run,
        Ok(false) => Gate::Ask,
    }
}

/// The places of the permission modes in `MODES`.
const DEFAULT: usize = 0;
const EDITS: usize = 1;
const PLAN: usize = 2;
const AUTO: usize = 3;
const BYPASS: usize = 4;

/// The whole decision for a request of an engine that asks before every action.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Decision {
    /// The permission mode lets it run.
    Run,
    /// Only an allow rule lets it run: it must not count for more than this one action.
    RunByRule,
    /// Ask the user; the rules are the ones that "always in this project" would write.
    Ask(Vec<String>),
    /// Refused by this deny rule.
    Denied(String),
    /// Refused by plan mode.
    Refused,
}

#[derive(Clone, Debug)]
struct Rule {
    /// As written.
    text: String,
    tool: String,
    /// What is in the brackets.
    spec: Option<String>,
    /// The folder a pattern that starts with `/` means.
    root: PathBuf,
}

impl Rule {
    /// The rule `text`, `None` when it is not written like one.
    fn new(text: &str, root: &Path) -> Option<Rule> {
        let t = text.trim();
        let (tool, spec) = match t.split_once('(') {
            Some((tool, rest)) => (tool, Some(rest.strip_suffix(')')?)),
            None => (t, None),
        };
        let named = |c: char| c.is_ascii_alphanumeric() || "_-.*".contains(c);
        if tool.is_empty() || !tool.chars().all(named) || spec == Some("") {
            return None;
        }
        let bare = spec == Some("*") && !matches!(tool, "Read" | "Edit");
        Some(Rule {
            text: t.to_string(),
            tool: tool.to_string(),
            spec: spec.filter(|_| !bare).map(str::to_string),
            root: root.to_path_buf(),
        })
    }

    fn is(&self, tool: &str) -> bool {
        self.tool.eq_ignore_ascii_case(tool)
    }
}

/// The lists of one rules file.
#[derive(Default)]
struct Lists {
    allow: Vec<String>,
    ask: Vec<String>,
    deny: Vec<String>,
    folders: Vec<String>,
}

/// The line of `text` in which the part `part` of it starts.
fn line_of(text: &str, part: &str) -> usize {
    let at = part.as_ptr() as usize - text.as_ptr() as usize;
    text[..at].matches('\n').count() + 1
}

/// The strings of the lists called `key` in `text`, which is no JSON, as far as they can be read.
fn salvage(text: &str, key: &str) -> Vec<String> {
    let name = format!("\"{key}\"");
    let mut out = vec![];
    for (at, _) in text.match_indices(&name) {
        let Some(mut rest) = text[at + name.len()..]
            .trim_start()
            .strip_prefix(':')
            .and_then(|r| r.trim_start().strip_prefix('['))
        else {
            continue;
        };
        loop {
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n', ',']);
            if !rest.starts_with('"') {
                break;
            }
            let mut strings = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            let Some(Ok(s)) = strings.next() else { break };
            out.push(s);
            rest = &rest[strings.byte_offset()..];
        }
    }
    out
}

/// What can be read of the rules file with the content `text`, and the first line that is broken.
fn parse(text: &str) -> (Lists, Option<usize>) {
    type Object<'a> = std::collections::BTreeMap<String, &'a RawValue>;
    let mut lists = Lists::default();
    if text.trim().is_empty() {
        return (lists, None);
    }
    let top: Object = match serde_json::from_str(text) {
        Ok(top) => top,
        Err(e) => {
            lists.ask = salvage(text, "ask");
            lists.deny = salvage(text, "deny");
            return (lists, Some(e.line().max(1)));
        }
    };
    let Some(perms) = top.get("permissions").map(|p| p.get()) else {
        return (lists, None);
    };
    let Ok(perms_map) = serde_json::from_str::<Option<Object>>(perms) else {
        return (lists, Some(line_of(text, perms)));
    };
    let perms_map = perms_map.unwrap_or_default();
    let mut bad = None;
    let Lists {
        allow,
        ask,
        deny,
        folders,
    } = &mut lists;
    for (key, into, checked) in [
        ("allow", allow, false),
        ("ask", ask, true),
        ("deny", deny, true),
        ("additionalDirectories", folders, false),
    ] {
        let Some(list) = perms_map.get(key).map(|l| l.get()) else {
            continue;
        };
        let Ok(entries) = serde_json::from_str::<Option<Vec<&RawValue>>>(list) else {
            bad = bad.or(Some(line_of(text, list)));
            continue;
        };
        for entry in entries.unwrap_or_default() {
            match serde_json::from_str::<String>(entry.get()) {
                Ok(s) if !checked || Rule::new(&s, Path::new("")).is_some() => into.push(s),
                _ => bad = bad.or(Some(line_of(text, entry.get()))),
            }
        }
    }
    (lists, bad)
}

fn broken(f: &Path, line: usize) -> String {
    format!(
        "{} is broken in line {line}, so no allow rule counts. Repair it first",
        perms::short(f)
    )
}

/// What is wrong with the rules file `f` with the content `text`, if anything.
fn check(f: &Path, text: &str) -> Option<String> {
    parse(text).1.map(|line| broken(f, line))
}

/// The host of `url`, only when there is no doubt which it is.
fn host(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    if lower.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split_once(']')?.0,
        None => match host.split_once(':') {
            Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
            Some(_) => return None,
            None => host,
        },
    };
    let v6 = authority.contains('[');
    let fine = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c) || (v6 && c == ':');
    let host = host.trim_end_matches('.');
    (!host.is_empty() && host.chars().all(fine)).then(|| host.to_string())
}

/// Everything in `url` that a browser or fetcher might take for its host.
fn hosts(url: &str) -> Vec<String> {
    let url = url.trim().to_lowercase();
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    let mut v: Vec<String> = host(&url).into_iter().collect();
    for ends in [&['/', '?', '#'][..], &['/', '?', '#', '\\'][..]] {
        let authority = rest.split(ends).next().unwrap_or("");
        for part in authority.split('@') {
            let h = part.split(':').next().unwrap_or("").trim_end_matches('.');
            v.push(h.to_string());
        }
    }
    v
}

/// Whether the host matches the pattern of `WebFetch(domain:…)`.
fn domain(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if p == "*" {
        return !h.is_empty();
    }
    let (deeper, p) = match p.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, p.as_str()),
    };
    let p: Vec<&str> = p.split('.').collect();
    let h: Vec<&str> = h.split('.').collect();
    let fits = if deeper {
        h.len() > p.len()
    } else {
        h.len() == p.len()
    };
    fits && p
        .iter()
        .rev()
        .zip(h.iter().rev())
        .all(|(p, h)| command::matches(p, h, Case::Exact))
}

fn glob(pattern: &str, name: &str) -> bool {
    command::matches(pattern, name, Case::Exact)
}

/// A tool name as rules write it: other characters than these become `_`.
fn tool_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Whether a deny or ask rule `rule` names the tool `name`: itself or its whole MCP server.
fn tool_hit(rule: &str, name: &str) -> bool {
    let name = tool_name(name);
    rule.eq_ignore_ascii_case(&name)
        || (rule.contains('*') && glob(rule, &name))
        || (rule.starts_with("mcp__") && name.starts_with(&format!("{rule}__")))
}

/// Whether an allow rule `rule` covers the tool `name`.
fn tool_covered(rule: &str, name: &str) -> bool {
    let name = tool_name(name);
    if rule == name {
        return true;
    }
    if let Some((start, _)) = rule.split_once('*') {
        let server = start.strip_prefix("mcp__");
        return server.is_some_and(|s| s.contains("__")) && glob(rule, &name);
    }
    name.strip_prefix("mcp__")
        .and_then(|r| r.split_once("__"))
        .is_some_and(|(server, tool)| {
            !server.ends_with('_')
                && !tool.contains("__")
                && rule.strip_prefix("mcp__") == Some(server)
        })
}

/// A command line with everything rules look at.
struct Line {
    text: String,
    split: Split,
    /// The ways to read its commands, for deny and ask.
    forms: Vec<String>,
    /// The files it names, for deny and ask.
    files: Vec<(Use, Spot)>,
    /// The working folder and every folder it changes to.
    folders: Vec<PathBuf>,
}

/// An act, looked at once for all rules.
enum Seen {
    Command(Box<Line>),
    Read { tool: &'static str, spot: Spot },
    Edit { tool: &'static str, spot: Spot },
    Fetch(String),
    Tool(String),
}

#[derive(Clone, Copy, PartialEq)]
enum List {
    Ask,
    Deny,
}

/// The variable for the home folder in front of a path as the `~` patterns understand it.
fn expand(p: &str) -> String {
    let profile = "%USERPROFILE%";
    let cmd = p
        .get(..profile.len())
        .filter(|v| v.eq_ignore_ascii_case(profile))
        .map(|v| &p[v.len()..]);
    ["${HOME}", "$HOME"]
        .iter()
        .find_map(|v| p.strip_prefix(v))
        .or(cmd)
        .filter(|r| r.is_empty() || r.starts_with(['/', '\\']))
        .map_or_else(|| p.to_string(), |r| format!("~{r}"))
}

/// Whether the last part of the path pattern `spec` names `.env` in so many words, which a rule
/// needs to allow anything with such a file.
fn names_env(spec: &str) -> bool {
    spec.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .is_some_and(|last| last.to_ascii_lowercase().starts_with(".env"))
}

/// The rules in effect for one working folder.
#[derive(Clone, Debug)]
pub(crate) struct Rules {
    dirs: Dirs,
    /// The folder a `/` at the start of a pattern means in the rules of this project.
    top: PathBuf,
    os: Os,
    dialect: Dialect,
    allow: Vec<Rule>,
    ask: Vec<Rule>,
    deny: Vec<Rule>,
    broken: Option<String>,
}

impl Rules {
    /// Reads both rules files. A broken one is named by [`Rules::broken`]; then no allow rule and no
    /// extra folder counts, while every deny rule that can be read still does.
    pub(crate) fn load(places: &Places) -> Rules {
        let home = PathBuf::from(crate::sys::home());
        let top = checkout(&places.cwd, &home);
        let mut r = Rules {
            top: top.clone(),
            dirs: Dirs {
                cwd: places.cwd.clone(),
                home,
                cfg: places.cfg.clone(),
                extra: vec![],
            },
            os: Os::here(),
            dialect: if cfg!(windows) {
                Dialect::Cmd
            } else {
                Dialect::Sh
            },
            allow: vec![],
            ask: vec![],
            deny: vec![],
            broken: None,
        };
        for (f, root) in [(places.project(), &top), (places.global(), &places.cfg)] {
            let text = match perms::read(&f) {
                Ok(text) => text,
                Err(m) => {
                    r.broken
                        .get_or_insert(format!("{m}, so no allow rule counts"));
                    continue;
                }
            };
            let (lists, bad) = parse(&text);
            if let Some(line) = bad {
                r.broken.get_or_insert(broken(&f, line));
            }
            let rules = |v: &[String]| v.iter().filter_map(|s| Rule::new(s, root)).collect();
            let mut add: [Vec<Rule>; 3] =
                [rules(&lists.allow), rules(&lists.ask), rules(&lists.deny)];
            r.allow.append(&mut add[0]);
            r.ask.append(&mut add[1]);
            r.deny.append(&mut add[2]);
            for d in &lists.folders {
                let d = expand(d.trim());
                let d = match d.strip_prefix("~/") {
                    Some(rest) => r.dirs.home.join(rest),
                    None if d == "~" => r.dirs.home.clone(),
                    None => places.cwd.join(d),
                };
                r.dirs.extra.push(d);
            }
        }
        if r.broken.is_some() {
            r.allow.clear();
            r.dirs.extra.clear();
        }
        r
    }

    /// What is wrong with a rules file, if one cannot be read in full.
    pub(crate) fn broken(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    /// The same rules for a command line that `sh` reads, whatever this system's shell is.
    pub(crate) fn in_sh(mut self) -> Rules {
        self.dialect = Dialect::Sh;
        self
    }

    /// The extra folders that count as part of the project.
    pub(crate) fn extra(&self) -> &[PathBuf] {
        &self.dirs.extra
    }

    /// The permission mode that counts: with a broken rules file, everything that changes or runs
    /// something asks.
    pub(crate) fn mode(&self, mode: usize) -> usize {
        match mode {
            EDITS | AUTO | BYPASS if self.broken.is_some() => DEFAULT,
            m => m,
        }
    }

    /// Whether a deny rule keeps the file `path` from being read, for searches that pass over it.
    pub(crate) fn hides(&self, path: &Path) -> bool {
        let mut rules = self.deny.iter().filter(|r| r.is("Read")).peekable();
        if rules.peek().is_none() {
            return false;
        }
        let spot = self.spot(&path.to_string_lossy());
        rules.any(|r| match &r.spec {
            Some(p) => self.pattern(r, p, Reach::Wide).hits(&spot, self.os),
            None => true,
        })
    }

    fn spot(&self, path: &str) -> Spot {
        Spot::new(&self.dirs.cwd, &self.dirs.home, path)
    }

    fn pattern(&self, rule: &Rule, spec: &str, reach: Reach) -> Pattern {
        Pattern::new(spec, &rule.root, &self.dirs, self.os, reach)
    }

    fn line(&self, text: &str) -> Line {
        let split = shell::split(text, self.dialect);
        let mut all = split.segments.clone();
        if !split.safe {
            all.extend(shell::pieces(text));
        }
        if self.dialect == Dialect::Cmd {
            let unglued: Vec<Segment> = all.iter().filter_map(command::unglued).collect();
            all.extend(unglued);
            all.extend(shell::split(text, Dialect::Sh).segments);
        }
        let mut forms = vec![text.trim().to_string()];
        let mut files = vec![];
        let mut folders = vec![self.dirs.cwd.clone()];
        for seg in &all {
            command::forms(seg, self.dialect, 0, &mut forms);
            if let Some(to) = command::cd(seg)
                && folders.len() < 8
            {
                let at = folders.last().unwrap_or(&self.dirs.cwd);
                let next = match to {
                    None => self.dirs.home.clone(),
                    Some(w) => {
                        let to = expand(&w.val);
                        match to.strip_prefix("~/") {
                            Some(rest) => self.dirs.home.join(rest),
                            None if to == "~" => self.dirs.home.clone(),
                            None => at.join(to),
                        }
                    }
                };
                folders.push(next);
            }
            let redirects = seg.redirects.iter().map(|r| {
                let how = if r.write { Use::Changes } else { Use::Reads };
                (how, r.to.clone())
            });
            for (how, word) in command::files(seg).into_iter().chain(redirects) {
                for base in &folders {
                    if files.len() < 256 {
                        let spot = Spot::new(base, &self.dirs.home, &expand(&word.val));
                        files.push((how, spot));
                    }
                }
            }
        }
        Line {
            text: text.to_string(),
            split,
            forms,
            files,
            folders,
        }
    }

    fn look(&self, act: &Act) -> Seen {
        match act {
            Act::Command(c) => Seen::Command(Box::new(self.line(c))),
            Act::Read { tool, path } => Seen::Read {
                tool,
                spot: self.spot(path),
            },
            Act::Edit { tool, path } => Seen::Edit {
                tool,
                spot: self.spot(path),
            },
            Act::Fetch(url) => Seen::Fetch(url.clone()),
            Act::Tool(name) => Seen::Tool(name.clone()),
        }
    }

    /// Whether the deny or ask rule `rule` names `act`.
    fn names(&self, rule: &Rule, act: &Seen, list: List) -> bool {
        let name = match act {
            Seen::Command(_) => "Bash",
            Seen::Read { tool, .. } | Seen::Edit { tool, .. } => tool,
            Seen::Fetch(_) => "WebFetch",
            Seen::Tool(name) => name,
        };
        if rule.tool.contains('*') && rule.spec.is_none() {
            return glob(&rule.tool, &tool_name(name));
        }
        let path = |spot: &Spot| {
            rule.spec
                .as_ref()
                .is_some_and(|p| self.pattern(rule, p, Reach::Wide).hits(spot, self.os))
        };
        let whole = rule.spec.is_none();
        match act {
            Seen::Command(line) if rule.is("Bash") => rule.spec.as_ref().is_none_or(|p| {
                let case = if self.os.fold {
                    Case::Ignored
                } else {
                    Case::Exact
                };
                line.forms.iter().any(|f| command::matches(p, f, case))
            }),
            Seen::Command(line) if rule.is("Read") || rule.is("Edit") => line
                .files
                .iter()
                .any(|(how, spot)| (rule.is("Read") || *how == Use::Changes) && path(spot)),
            Seen::Command(_) => false,
            Seen::Read { tool, spot } => {
                (whole && (rule.is(tool) || rule.is("Read"))) || (rule.is("Read") && path(spot))
            }
            Seen::Edit { tool, spot } => {
                (whole && (rule.is(tool) || rule.is("Edit")))
                    || (rule.is("Edit") && path(spot))
                    || (list == List::Deny && rule.is("Read") && path(spot))
            }
            Seen::Fetch(url) => {
                rule.is("WebFetch")
                    && rule.spec.as_ref().is_none_or(|s| {
                        s.strip_prefix("domain:")
                            .is_some_and(|p| hosts(url).iter().any(|h| domain(p, h)))
                    })
            }
            Seen::Tool(name) => tool_hit(&rule.tool, name),
        }
    }

    /// Whether an allow rule covers reading `spot` with `tool`. An `.env` file needs a rule that
    /// names it.
    fn may_read(&self, tool: &str, spot: &Spot) -> bool {
        let secret = spot.secret();
        self.allow
            .iter()
            .filter(|r| r.tool == tool || r.tool == "Read")
            .any(|r| match &r.spec {
                None => !secret,
                Some(p) => {
                    r.tool == "Read"
                        && (!secret || names_env(p))
                        && self.pattern(r, p, Reach::Narrow).covers(spot, self.os)
                }
            })
    }

    /// Whether an allow rule covers changing `spot` with `tool`. `.git`, noname's config folder and
    /// `.env` files need a rule that was written for them.
    fn may_edit(&self, tool: &str, spot: &Spot) -> bool {
        let guarded = spot.guarded(&self.dirs, self.os);
        let secret = spot.secret();
        self.allow
            .iter()
            .filter(|r| r.tool == tool || r.tool == "Edit")
            .any(|r| match &r.spec {
                None => !guarded && !secret,
                Some(p) if r.tool == "Edit" => {
                    let pattern = self.pattern(r, p, Reach::Narrow);
                    let git = !spot.in_git(self.os)
                        || p.split('/').any(|x| x.eq_ignore_ascii_case(".git"));
                    let cfg = !spot.in_cfg(&self.dirs, self.os)
                        || pattern.aims_at(&self.dirs.cfg, self.os);
                    pattern.covers(spot, self.os) && git && cfg && (!secret || names_env(p))
                }
                Some(_) => false,
            })
    }

    /// Whether the word of a command leads into `.git` or noname's config folder without an edit rule
    /// for that place.
    fn reaches_guarded(&self, word: &Word, folders: &[PathBuf]) -> bool {
        let val = expand(&word.val);
        let option = val.starts_with('-');
        let values = [
            (!option).then_some(val.as_str()),
            val.split_once('=').map(|(_, v)| v),
            val.get(2..).filter(|_| option),
        ];
        values.into_iter().flatten().any(|v| {
            let hidden = word.glob
                && v.split('/')
                    .any(|p| p.starts_with('.') && p.contains(['*', '?', '[', '{']));
            hidden
                || folders.iter().any(|base| {
                    let spot = Spot::new(base, &self.dirs.home, v);
                    spot.guarded(&self.dirs, self.os) && !self.may_edit("Edit", &spot)
                })
        })
    }

    /// Whether a redirection of an allowed command is covered too: a rule for a command is none for
    /// the files it writes.
    fn redirect_covered(&self, how: Use, to: &Word, mode: usize, moved: bool) -> bool {
        let v = to.val.as_str();
        let nothing = match self.dialect {
            Dialect::Sh => v == "/dev/null",
            Dialect::Cmd => v.eq_ignore_ascii_case("nul"),
        };
        if nothing {
            return true;
        }
        let unknown = to.dynamic || to.glob || v.starts_with('~');
        if unknown || (moved && !Path::new(v).is_absolute()) {
            return false;
        }
        let spot = self.spot(v);
        let inside = spot.inside(&self.dirs);
        if how == Use::Changes {
            (mode == EDITS && inside && !spot.guarded(&self.dirs, self.os))
                || self.may_edit("Edit", &spot)
        } else {
            (inside && !spot.secret()) || self.may_read("Read", &spot)
        }
    }

    /// Whether allow rules cover every command of `line` and every file it writes.
    fn may_run(&self, line: &Line, mode: usize) -> bool {
        if !line.split.safe {
            return false;
        }
        let specs: Vec<Option<&str>> = self
            .allow
            .iter()
            .filter(|r| r.tool == "Bash")
            .map(|r| r.spec.as_deref())
            .collect();
        let text = line.text.trim();
        let all = specs
            .iter()
            .any(|s| s.is_none_or(|p| !p.contains('*') && p.trim() == text));
        let mut named = false;
        let commands: &[Segment] = &line.split.segments;
        for seg in commands.iter().filter(|s| !s.words.is_empty()) {
            if all || specs.iter().flatten().any(|p| command::allows(p, seg)) {
                named = true;
            } else if !command::only_sets(seg) {
                return false;
            }
        }
        let elsewhere = commands
            .iter()
            .filter_map(command::cd)
            .any(|to| to.is_none_or(|w| w.val != "."));
        let git = commands.iter().any(|s| command::program(s) == Some("git"));
        if !named || (elsewhere && git) {
            return false;
        }
        let mut moved = false;
        for seg in commands {
            for r in &seg.redirects {
                let how = if r.write { Use::Changes } else { Use::Reads };
                if !self.redirect_covered(how, &r.to, mode, moved) {
                    return false;
                }
            }
            let tee = command::program(seg) == Some("tee");
            let written = seg
                .words
                .iter()
                .skip(1)
                .filter(|w| tee && !w.val.starts_with('-') && w.val != "tee");
            for w in written {
                if !self.redirect_covered(Use::Changes, w, mode, moved) {
                    return false;
                }
            }
            if seg
                .words
                .iter()
                .any(|w| self.reaches_guarded(w, &line.folders))
            {
                return false;
            }
            moved |= command::cd(seg).is_some();
        }
        true
    }

    /// Whether allow rules cover `act`.
    fn covers(&self, act: &Seen, mode: usize) -> bool {
        match act {
            Seen::Command(line) => self.may_run(line, mode),
            Seen::Read { tool, spot } => self.may_read(tool, spot),
            Seen::Edit { tool, spot } => self.may_edit(tool, spot),
            Seen::Fetch(url) => {
                let host = host(url);
                self.allow
                    .iter()
                    .filter(|r| r.tool == "WebFetch")
                    .any(|r| match &r.spec {
                        None => true,
                        Some(s) => s
                            .strip_prefix("domain:")
                            .zip(host.as_deref())
                            .is_some_and(|(p, h)| domain(p, h)),
                    })
            }
            Seen::Tool(name) => self
                .allow
                .iter()
                .any(|r| r.spec.is_none() && tool_covered(&r.tool, name)),
        }
    }

    /// Adds allow rules that count for this set of rules only and are written nowhere. With a
    /// broken rules file they do not count either.
    pub(crate) fn also_allow(&mut self, rules: &[String]) {
        if self.broken.is_none() {
            let rules = rules.iter().filter_map(|s| Rule::new(s, &self.top));
            self.allow.extend(rules);
        }
    }

    /// What the rules say about `req` in permission mode `mode`.
    pub(crate) fn judge(&self, req: &Request, mode: usize) -> Ruling {
        let acts: Vec<Seen> = req.acts.iter().map(|a| self.look(a)).collect();
        let more: Vec<Seen> = req.more.iter().map(|a| self.look(a)).collect();
        let first = |rules: &[Rule], list| {
            rules
                .iter()
                .find(|r| acts.iter().chain(&more).any(|a| self.names(r, a, list)))
                .map(|r| r.text.clone())
        };
        if let Some(rule) = first(&self.deny, List::Deny) {
            Ruling::Deny(rule)
        } else if let Some(rule) = first(&self.ask, List::Ask) {
            Ruling::Ask(rule)
        } else if req.clear && !acts.is_empty() && acts.iter().all(|a| self.covers(a, mode)) {
            Ruling::Allow
        } else {
            Ruling::Open
        }
    }

    /// The decision about `req` in permission mode `mode`, for an engine that asks before every
    /// action: auto and bypass run, accept edits runs edits inside the project, plan neither
    /// changes nor runs anything.
    pub(crate) fn decide(&self, req: &Request, mode: usize) -> Decision {
        let mode = self.mode(mode);
        let ruling = self.judge(req, mode);
        let plain_edits = || {
            let mut edits = req.acts.iter().map(|a| match a {
                Act::Edit { path, .. } => {
                    let spot = self.spot(path);
                    spot.inside(&self.dirs) && !spot.guarded(&self.dirs, self.os)
                }
                _ => false,
            });
            !req.acts.is_empty() && edits.all(|plain| plain)
        };
        let by_mode = match mode {
            AUTO | BYPASS => Ok(true),
            EDITS if req.kind == Kind::Edits && plain_edits() => Ok(true),
            PLAN if matches!(req.kind, Kind::Edits | Kind::Runs) => Err(()),
            _ => Ok(false),
        };
        let free = by_mode == Ok(true);
        match settle(&ruling, mode, req.kind == Kind::Reads, by_mode) {
            Gate::Run if free => Decision::Run,
            Gate::Run => Decision::RunByRule,
            Gate::Ask => Decision::Ask(self.offer(req, mode)),
            Gate::Denied(rule) => Decision::Denied(rule),
            Gate::Refused(()) => Decision::Refused,
        }
    }

    /// A path as a rule writes it, `None` when it cannot be written so that it means only itself.
    fn written(&self, p: &Path) -> Option<String> {
        let keep = Os {
            fold: false,
            ..self.os
        };
        let p = paths::posix(p, keep);
        if p.contains(['*', '?', '[']) {
            return None;
        }
        let home = paths::posix(&self.dirs.home, keep);
        Some(match p.strip_prefix(&format!("{home}/")) {
            Some(rest) => format!("~/{rest}"),
            None => format!("/{p}"),
        })
    }

    /// The pattern for everything in the working folder, as the rules of this project write it, when
    /// `spot` is in there.
    fn all_of_cwd(&self, spot: &Spot) -> Option<String> {
        if !spot.inside(&self.dirs) || !spot.place().starts_with(&self.dirs.cwd) {
            return None;
        }
        let below = self.dirs.cwd.strip_prefix(&self.top).ok()?;
        let keep = Os {
            fold: false,
            ..self.os
        };
        let below = paths::posix(below, keep);
        if below.contains(['*', '?', '[']) {
            return None;
        }
        Some(match below.as_str() {
            "" => "/**".into(),
            below => format!("/{below}/**"),
        })
    }

    /// The rules that would cover `act` again.
    fn rules_for(&self, act: &Seen) -> Option<Vec<String>> {
        Some(match act {
            Seen::Command(line) => {
                let mut v = vec![];
                for seg in line.split.segments.iter().filter(|s| !s.words.is_empty()) {
                    let covered = command::only_sets(seg)
                        || self.allow.iter().any(|r| {
                            r.tool == "Bash"
                                && r.spec.as_ref().is_none_or(|p| command::allows(p, seg))
                        });
                    if !covered {
                        v.push(format!("Bash({})", command::suggestion(seg)?));
                    }
                }
                v
            }
            Seen::Read { spot, .. } => {
                let place = spot.place();
                let folder = place.parent().filter(|p| !self.dirs.home.starts_with(p));
                let rule = if spot.secret() {
                    self.written(place)?
                } else if let Some(all) = self.all_of_cwd(spot) {
                    all
                } else if spot.is_dir() {
                    format!("{}/**", self.written(place)?)
                } else {
                    match folder {
                        Some(f) => format!("{}/**", self.written(f)?),
                        None => self.written(place)?,
                    }
                };
                vec![format!("Read({rule})")]
            }
            Seen::Edit { spot, .. } => {
                let all = self
                    .all_of_cwd(spot)
                    .filter(|_| !spot.guarded(&self.dirs, self.os) && !spot.secret());
                let rule = match all {
                    Some(all) => all,
                    None => self.written(spot.place())?,
                };
                vec![format!("Edit({rule})")]
            }
            Seen::Fetch(url) => vec![format!("WebFetch(domain:{})", host(url)?)],
            Seen::Tool(name) if name.starts_with("mcp__") => vec![tool_name(name)],
            Seen::Tool(_) => return None,
        })
    }

    /// Whether `req` would be allowed with the rules `add` written for this project.
    fn enough(&self, add: &[String], req: &Request, mode: usize) -> bool {
        let fine = |s: &String| !s.contains(|c: char| c.is_control());
        let new: Option<Vec<Rule>> = add.iter().map(|s| Rule::new(s, &self.top)).collect();
        let Some(mut new) = new.filter(|_| !add.is_empty() && add.iter().all(fine)) else {
            return false;
        };
        let mut with = self.clone();
        with.allow.append(&mut new);
        with.judge(req, mode) == Ruling::Allow
    }

    /// The rules "always in this project" would write for `req`, empty when no rule would do.
    pub(crate) fn offer(&self, req: &Request, mode: usize) -> Vec<String> {
        if self.broken.is_some() || !req.clear || self.judge(req, mode) != Ruling::Open {
            return vec![];
        }
        let mut add: Vec<String> = vec![];
        for act in &req.acts {
            let seen = self.look(act);
            if self.covers(&seen, mode) {
                continue;
            }
            for rule in self.rules_for(&seen).unwrap_or_default() {
                if !add.contains(&rule) {
                    add.push(rule);
                }
            }
        }
        if add.len() <= 5 && self.enough(&add, req, mode) {
            return add;
        }
        if let [Act::Command(c)] = req.acts.as_slice()
            && !c.contains('*')
        {
            let exact = vec![format!("Bash({})", c.trim())];
            if self.enough(&exact, req, mode) {
                return exact;
            }
        }
        vec![]
    }
}

/// Writes the allow rules `add` into the file of this project.
///
/// # Errors
///
/// Returns a message for the chat when the file cannot be read or written.
pub(crate) fn remember(places: &Places, add: &[String]) -> Result<(), String> {
    let f = places.project();
    let mut text = perms::read(&f)?;
    let known = parse(&text).0.allow;
    for rule in add.iter().filter(|r| !known.contains(r)) {
        text = perms::change(&text, "allow", rule, /* add = */ true)
            .map_err(|line| broken(&f, line))?;
    }
    perms::put(&f, &text)
        .map_err(|e| format!("cannot write {}: {}", perms::short(&f), crate::sys::why(&e)))
}

#[cfg(test)]
mod tests;
