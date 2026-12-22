//! Commands Claude Code only has in its own screen. Most of them work in noname itself; for the others it
//! asks before Claude Code takes the terminal.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};

use serde_json::Value;

use crate::engine::claude;
use crate::{App, B, Pk, St, sys};

/// The commands noname has itself on Claude, as (name, description).
pub(crate) const OWN: [(&str, &str); 10] = [
    (
        "permissions",
        "what Claude may do without asking, and what never",
    ),
    ("add-dir", "let Claude work in another folder too"),
    ("branch", "go on in a copy of this session"),
    ("hooks", "the hooks in your settings files"),
    ("keybindings", "edit the keys of Claude Code's own screen"),
    ("logout", "sign out from your Anthropic account"),
    ("memory", "edit CLAUDE.md and what else Claude remembers"),
    ("plugin", "turn plugins on or off, install them"),
    ("release-notes", "what is new in Claude Code"),
    ("skills", "your skills and commands"),
];

/// Commands that change nothing in noname, with what helps instead.
const NOTES: [(&str, &str); 4] = [
    (
        "ide",
        "noname does not connect to an editor  ·  ctrl+e opens its own one, and `claude` in the terminal of your editor connects to it",
    ),
    (
        "statusline",
        "noname has its own status line  ·  the one of Claude Code is changed with `claude` in a terminal",
    ),
    (
        "terminal-setup",
        "noname needs no setup of the terminal  ·  shift+enter, alt+enter or ctrl+j start a new line",
    ),
    (
        "tui",
        "/tui changes Claude Code's own screen  ·  /noname has the settings of this one",
    ),
];

/// A row of a picker: label, note, and what picking it does (see `App::ownpick`).
type Row = (String, String, String);

/// What a command that ran in the background brings back.
pub(crate) enum Did {
    /// The rows of the list that waits for them.
    Rows(Vec<Row>),
    /// A note for the chat, one line or more.
    Say(String),
    /// The user is signed out.
    Out,
    /// A copy was made of session `from`: its id, and the name it gets.
    Branch {
        from: String,
        id: String,
        name: String,
    },
}

/// The result of such a command, or a message that says why it did not work.
pub(crate) type Later = Receiver<Result<Did, String>>;

impl App {
    /// Whether the engine itself has the command `c`: the user's own command or skill of that name, or one
    /// a newer version added.
    pub(crate) fn listed(&self, c: &str) -> bool {
        claude::clr(&self.en).is_some_and(|l| l.cmds.iter().any(|x| x.0 == c))
            || self
                .en
                .as_ref()
                .is_some_and(|e| e.commands().iter().any(|x| x.0 == c))
    }

    /// Runs `/c arg` when noname has that command itself on Claude; `false` when it does not.
    pub(crate) fn owncmd(&mut self, c: &str, arg: &str) -> bool {
        let arg = arg.trim();
        if let Some(n) = NOTES.iter().find(|n| n.0 == c) {
            self.bs.push(B::Sys(n.1.into()));
            return true;
        }
        match c {
            "branch" => self.branch(arg, /* sure = */ false),
            "hooks" => self.hooks(),
            "keybindings" => {
                let f = Path::new(&claude::claude_dir()).join("keybindings.json");
                if self.openfile(&f, KEYS)
                    && let Some(c) = &mut self.code
                {
                    c.say("these keys are for Claude Code's own screen, not for noname");
                }
            }
            "logout" => {
                let note = self.stopping().unwrap_or_default();
                self.ownlist(
                    "sign out from your Anthropic account?",
                    vec![
                        row("sign out", &note, "logout"),
                        row("stay signed in", "", "stay"),
                    ],
                );
            }
            "memory" => {
                let cwd = std::env::current_dir().unwrap_or_default();
                let own = PathBuf::from(claude::claude_dir());
                // the notes belong to the repository, all its folders and worktrees share them
                let main = crate::perms::main(&cwd).unwrap_or_else(|| cwd.clone());
                let auto = claude::pdir_pub(&main.to_string_lossy());
                self.ownlist(
                    "memory  ·  enter opens it in the editor",
                    memories(&cwd, &own, Path::new(&auto)),
                );
            }
            "plugin" | "plugins" => self.plugin(arg),
            "release-notes" => {
                let f = Path::new(&claude::claude_dir()).join("cache/changelog.md");
                self.own.push(crate::job(move || {
                    let t = std::fs::read_to_string(&f).map_err(|e| {
                        format!(
                            "the release notes are not on this computer: {}  ·  they are at https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md",
                            sys::why(&e)
                        )
                    })?;
                    Ok(Did::Say(news(&t)))
                }));
            }
            "skills" => self.skills(),
            _ => return false,
        }
        true
    }

    /// Asks before Claude Code takes the terminal to run `/r`.
    pub(crate) fn leaveask(&mut self, r: String) {
        let c = r.split(' ').next().unwrap_or("").to_string();
        let mut note = if cfg!(windows) {
            "leave it with /exit to come back".to_string()
        } else {
            "noname comes back when you are done".to_string()
        };
        if let Some(n) = self.stopping() {
            // first, as a narrow window cuts the end off
            note = format!("{n}  ·  {note}");
        }
        self.ownlist(
            &format!("/{c} only works in Claude Code's own screen"),
            vec![
                row("open Claude Code", &note, &format!("go\t{r}")),
                row("stay here", "", "stay"),
            ],
        );
    }

    /// How many background tasks would end with this claude, in words.
    fn running(&self) -> Option<String> {
        match self.tasks.iter().filter(|t| t.st == 0).count() {
            0 => None,
            1 => Some("1 background task".into()),
            n => Some(format!("{n} background tasks")),
        }
    }

    fn stopping(&self) -> Option<String> {
        self.running()
            .map(|n| format!("{n} stop{}", if n.starts_with("1 ") { "s" } else { "" }))
    }

    fn ownlist(&mut self, title: &str, items: Vec<Row>) {
        self.pk = Some(Pk {
            kind: 9,
            title: title.into(),
            items,
            ..Default::default()
        });
    }

    /// Does what the picked row says: a verb, and after a tab what it is about.
    pub(crate) fn ownpick(&mut self, key: &str) {
        self.pk = None;
        let (verb, x) = key.split_once('\t').unwrap_or((key, ""));
        match verb {
            "go" if self.busy => self.toast("try again when the turn is done"),
            "go" => self.ext = Some(x.to_string()),
            "open" => {
                self.openfile(Path::new(x), &seed(Path::new(x)));
            }
            "type" => self.setinp(x.to_string()),
            "copy" => {
                let t = self.chatmd();
                let sys = crate::copy(&t);
                self.copied(t, sys);
            }
            "save" => self.savechat(PathBuf::from(x)),
            "branch" => self.branch(x, /* sure = */ true),
            "logout" if self.busy => self.toast("try again when the turn is done"),
            "logout" => self.claudecli(&["auth", "logout"], |_| Did::Out),
            "plugin" => {
                let v: Vec<String> = x.split('\t').map(str::to_string).collect();
                let [id, on, scope] = &v[..] else { return };
                let (id, word) = (id.clone(), if on == "enable" { "on" } else { "off" });
                self.toast(format!("turning {id} {word}…"));
                let mut args = vec!["plugin", on.as_str(), x.split('\t').next().unwrap_or(x)];
                // claude finds the place of a plugin itself, and only takes the names of these three
                if ["user", "project", "local"].contains(&scope.as_str()) {
                    args.extend(["--scope", scope]);
                }
                self.claudecli(&args, move |_| {
                    Did::Say(format!(
                        "plugin {id} is {word}  ·  /reload-plugins applies it to this session"
                    ))
                });
            }
            _ => {}
        }
    }

    /// Takes in what the commands in the background brought back.
    pub(crate) fn ownpoll(&mut self) {
        for r in std::mem::take(&mut self.own) {
            let d = match r.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.own.push(r);
                    continue;
                }
                Err(TryRecvError::Disconnected) => {
                    Err("the command ended without a result  ·  try it again".into())
                }
                Ok(d) => d,
            };
            let waits = self
                .pk
                .as_ref()
                .is_some_and(|p| p.kind == 9 && p.items.is_empty());
            match d {
                Ok(Did::Rows(v)) => {
                    if waits && let Some(p) = &mut self.pk {
                        p.items = v;
                    }
                }
                Ok(Did::Say(m)) => self.bs.push(B::Sys(m)),
                Ok(Did::Out) => {
                    if self.claude() {
                        // the running claude still has the old account
                        self.anew();
                    }
                    self.bs
                        .push(B::Sys("signed out  ·  /login signs you in again".into()));
                }
                Ok(Did::Branch { from, id, name }) => {
                    if self.busy || self.session_id() != from {
                        self.bs.push(B::Sys(format!(
                            "the copy of the session is ready  ·  /resume {id} opens it"
                        )));
                        continue;
                    }
                    crate::proj::save_session(&id, &self.proj);
                    if !self.lresume(&id) {
                        self.bs.push(B::Sys(format!(
                            "you are still in the old session  ·  /resume {id} opens the copy"
                        )));
                        continue;
                    }
                    if !name.is_empty() {
                        self.lcmd(&format!("rename {name}"));
                    }
                    self.bs.push(B::Sys(format!(
                        "you are in a copy of the session now  ·  /resume {from} goes back to the old one"
                    )));
                }
                Err(m) => {
                    if waits {
                        self.pk = None;
                    }
                    self.fail(m);
                }
            }
        }
    }

    /// Opens `f` in the code view; a file that is not there yet is made with the content `new`.
    fn openfile(&mut self, f: &Path, new: &str) -> bool {
        if let Err(e) = make(f, new)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            self.fail(format!(
                "the file was not made: {}  ·  check {}",
                sys::why(&e),
                crate::shown_path(&f.to_string_lossy())
            ));
            return false;
        }
        self.code_open();
        if let Some(c) = &mut self.code {
            c.open(f);
        }
        true
    }

    /// Opens the list of messages to go back to.
    pub(crate) fn rwopen(&mut self) {
        let n = self.users().len();
        if self.busy {
            self.toast("rewind when the turn is done, esc stops it");
        } else if n == 0 {
            self.toast("nothing to rewind yet");
        } else {
            self.rw = Some((n - 1, None));
        }
    }

    /// `/export`: saves the chat to the file `arg`, or asks where it should go.
    pub(crate) fn export(&mut self, arg: &str) {
        if self.loading().is_some() {
            self.toast("still reading the older messages, one moment");
            return;
        }
        if self.chatmd().is_empty() {
            self.toast("nothing to export yet");
            return;
        }
        let cwd = std::env::current_dir().unwrap_or_default();
        if !arg.is_empty() {
            let home = arg
                .strip_prefix("~/")
                .or_else(|| arg.strip_prefix("~\\").filter(|_| cfg!(windows)));
            let f = match home {
                Some(r) => Path::new(&sys::home()).join(r),
                None => cwd.join(arg),
            };
            self.savechat(f);
            return;
        }
        let sid = self.session_id();
        let id = sid.get(..8).unwrap_or("noname");
        let name = (1..)
            .map(|i| match i {
                1 => format!("chat-{id}.md"),
                _ => format!("chat-{id}-{i}.md"),
            })
            .find(|n| !cwd.join(n).exists())
            .unwrap_or_default();
        let f = cwd.join(&name);
        self.ownlist(
            "export the chat",
            vec![
                row("copy it", "to the clipboard", "copy"),
                row(
                    "save it",
                    &format!("as {name} in this folder"),
                    &format!("save\t{}", f.display()),
                ),
            ],
        );
    }

    /// The chat as Markdown, with pasted text in full.
    fn chatmd(&self) -> String {
        markdown(&self.bs, |t| self.expand(t))
    }

    fn savechat(&mut self, f: PathBuf) {
        let t = self.chatmd();
        self.own.push(crate::job(move || {
            let at = crate::shown_path(&f.to_string_lossy());
            match make(&f, &t) {
                Ok(()) => Ok(Did::Say(format!("chat saved  {at}"))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                    "the chat was not saved: {at} is already there  ·  give another name"
                )),
                Err(e) => Err(format!(
                    "the chat was not saved: {}  ·  check {at}",
                    sys::why(&e)
                )),
            }
        }));
    }

    /// Copies this session and goes on in the copy, named `name`. Without `sure` it asks first when
    /// background tasks would end.
    fn branch(&mut self, name: &str, sure: bool) {
        let sid = self.session_id();
        if self.busy {
            self.toast("branch when the turn is done, esc stops it");
            return;
        }
        if sid.is_empty() || self.users().is_empty() {
            self.toast("nothing to branch yet");
            return;
        }
        if !sure && let Some(n) = self.running() {
            self.ownlist(
                &format!("a branch is a new claude, {n} would stop"),
                vec![
                    row("branch anyway", "", &format!("branch\t{name}")),
                    row("stay here", "", "stay"),
                ],
            );
            return;
        }
        self.toast("copying the session…");
        let name = name.to_string();
        self.own.push(crate::job(move || match claude::twin(&sid) {
            Ok(id) => Ok(Did::Branch {
                from: sid,
                id,
                name,
            }),
            Err(e) => Err(format!(
                "/branch did not work: {}  ·  you are still in the old session",
                sys::why(&e)
            )),
        }));
    }

    fn hooks(&mut self) {
        let cwd = std::env::current_dir().unwrap_or_default();
        let (v, bad) = hookrows(&crate::perms::files(&cwd, Path::new(&claude::claude_dir())));
        for m in bad {
            self.fail(m);
        }
        if v.is_empty() {
            self.toast("no hooks in your settings files");
        } else {
            self.ownlist("hooks  ·  enter opens the settings file", v);
        }
    }

    fn skills(&mut self) {
        let Some(cs) = self.cinfo["commands"].as_array() else {
            self.toast("claude is still starting, one moment");
            return;
        };
        let v: Vec<Row> = cs
            .iter()
            .filter(|c| c["builtin"] != true)
            .filter_map(|c| {
                let n = c["name"].as_str()?;
                let d = c["description"].as_str().unwrap_or("");
                Some(row(n, d, &format!("type\t/{n} ")))
            })
            .collect();
        if v.is_empty() {
            self.toast("no skills of your own yet, ask Claude to write one");
        } else {
            self.ownlist("skills  ·  enter puts one into the input", v);
        }
    }

    /// `/plugin`: the list to turn plugins on and off, or what `claude plugin arg` does.
    fn plugin(&mut self, arg: &str) {
        if arg.is_empty() {
            self.ownlist(
                "plugins  ·  enter turns one on or off  ·  /plugin install NAME",
                vec![],
            );
            self.claudecli(&["plugin", "list", "--json"], |o| {
                let v = pluginrows(&o);
                if v.is_empty() {
                    Did::Rows(vec![row(
                        "no plugins yet",
                        "/plugin install NAME gets one",
                        "stay",
                    )])
                } else {
                    Did::Rows(v)
                }
            });
            return;
        }
        let v: Vec<&str> = std::iter::once("plugin")
            .chain(arg.split_whitespace())
            .collect();
        self.toast("asking claude…");
        self.claudecli(&v, |o| {
            Did::Say(format!(
                "{}\n/reload-plugins applies a change to this session",
                o.trim()
            ))
        });
    }

    /// Runs `claude args` in the background; `f` makes something of what it printed.
    fn claudecli(&mut self, args: &[&str], f: impl FnOnce(String) -> Did + Send + 'static) {
        let mut c = Command::new(sys::bin("claude"));
        claude::tokenv_pub(&mut c);
        c.args(args).stdin(Stdio::null());
        let what = format!("claude {}", args.join(" "));
        self.own.push(crate::job(move || {
            let o = sys::guard(&mut c).output().map_err(|e| {
                format!(
                    "claude did not start: {}  ·  check that `claude` runs in a terminal",
                    sys::why(&e)
                )
            })?;
            if o.status.success() {
                return Ok(f(String::from_utf8_lossy(&o.stdout).into_owned()));
            }
            let mut t = String::from_utf8_lossy(&o.stderr).into_owned();
            if t.trim().is_empty() {
                t = String::from_utf8_lossy(&o.stdout).into_owned();
            }
            Err(format!("`{what}` did not work: {}", t.trim()))
        }));
    }
}

/// What a new key file of Claude Code starts with.
const KEYS: &str = r#"{
  "$schema": "https://www.schemastore.org/claude-code-keybindings.json",
  "$docs": "https://code.claude.com/docs/en/keybindings",
  "bindings": []
}
"#;

fn row(l: &str, note: &str, key: &str) -> Row {
    (l.into(), note.into(), key.into())
}

/// Makes the new file `f` with the content `t`; one that is already there stays as it is.
fn make(f: &Path, t: &str) -> std::io::Result<()> {
    if !f.exists()
        && let Some(d) = f.parent()
    {
        std::fs::create_dir_all(d)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(f)?
        .write_all(t.as_bytes())
}

/// The chat as Markdown: the messages, the answers and one line for each tool call.
fn markdown(bs: &[B], full: impl Fn(&str) -> String) -> String {
    let mut o = String::new();
    let mut tool = false;
    for b in bs {
        let now = matches!(b, B::Tl(_));
        if tool && !now {
            o.push('\n');
        }
        match b {
            B::U(t, _) => {
                for l in full(t).lines() {
                    o.push_str(format!("> {l}").trim_end());
                    o.push('\n');
                }
                o.push('\n');
            }
            B::T(t) if !t.trim().is_empty() => {
                o.push_str(t.trim());
                o.push_str("\n\n");
            }
            B::Tl(t) => {
                let bad = if t.st == St::Err { " (failed)" } else { "" };
                let a = t.a.lines().next().unwrap_or("");
                o.push_str(format!("- {}{bad} {a}", t.nm).trim_end());
                o.push('\n');
            }
            B::Qa(q, a) => o.push_str(&format!("{q}\n\n> {a}\n\n")),
            _ => {}
        }
        tool = now;
    }
    o.trim().to_string()
}

/// What the new file `f` starts with: Claude Code reads an AGENTS.md by itself only while no CLAUDE.md is there.
fn seed(f: &Path) -> String {
    let new = |n: &str| f.file_name().is_some_and(|x| x == n);
    if !(new("CLAUDE.md") || new("CLAUDE.local.md")) || f.starts_with(claude::claude_dir()) {
        return String::new();
    }
    for (n, d) in f.ancestors().skip(1).enumerate() {
        if ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"]
            .iter()
            .any(|x| d.join(x).exists())
        {
            break;
        }
        if d.join("AGENTS.md").exists() {
            return format!("@{}AGENTS.md\n", "../".repeat(n));
        }
    }
    String::new()
}

/// The memory files for a claude in `cwd`: `user` is its config folder, `auto` the one of this project.
fn memories(cwd: &Path, user: &Path, auto: &Path) -> Vec<Row> {
    let (shared, hidden) = (cwd.join("CLAUDE.md"), cwd.join(".claude/CLAUDE.md"));
    let mut v = vec![];
    if shared.exists() || !hidden.exists() {
        v.push((shared, "this project, shared"));
    }
    if hidden.exists() {
        v.push((hidden, "this project, shared"));
    }
    if cwd.join("AGENTS.md").exists() {
        v.push((cwd.join("AGENTS.md"), "this project, for every agent"));
    }
    v.push((cwd.join("CLAUDE.local.md"), "this project, only you"));
    v.push((user.join("CLAUDE.md"), "all projects"));
    for d in cwd.ancestors().skip(1) {
        v.extend(
            [
                "CLAUDE.md",
                ".claude/CLAUDE.md",
                "CLAUDE.local.md",
                "AGENTS.md",
            ]
            .map(|n| d.join(n))
            .into_iter()
            .filter(|f| f.exists())
            .map(|f| (f, "from a folder above")),
        );
    }
    for (d, who) in [
        (cwd.join(".claude"), "rule of this project"),
        (user.to_path_buf(), "rule for all projects"),
    ] {
        // most projects have no folder for rules
        let mut r: Vec<PathBuf> = std::fs::read_dir(d.join("rules"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        r.sort();
        v.extend(r.into_iter().map(|f| (f, who)));
    }
    let notes = auto.join("memory/MEMORY.md");
    if notes.exists() {
        v.push((notes, "what Claude noted itself"));
    }
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| seen.insert(x.0.clone()));
    v.into_iter()
        .map(|(f, who)| {
            let who = if f.exists() {
                who.to_string()
            } else {
                format!("{who}, not there yet")
            };
            let l = match f.strip_prefix(cwd) {
                Ok(r) => r.to_string_lossy().into_owned(),
                Err(_) => crate::shown_path(&f.to_string_lossy()),
            };
            // the end of a long path tells more than its start
            let l = match l.chars().count().checked_sub(45) {
                Some(n) if n > 0 => format!("…{}", l.chars().skip(n).collect::<String>()),
                _ => l,
            };
            row(&l, &who, &format!("open\t{}", f.display()))
        })
        .collect()
}

/// The hooks in the settings files `fs`, and what is wrong with files that cannot be read.
fn hookrows(fs: &[crate::perms::Source]) -> (Vec<Row>, Vec<String>) {
    let (mut v, mut bad) = (vec![], vec![]);
    for f in fs {
        let t = match crate::perms::read(&f.path) {
            Ok(t) if t.trim().is_empty() => continue,
            Ok(t) => t,
            Err(e) => {
                bad.push(e);
                continue;
            }
        };
        let s: Value = match serde_json::from_str(&t) {
            Ok(s) => s,
            Err(e) => {
                bad.push(crate::perms::broken(&f.path, e.line()));
                continue;
            }
        };
        for (ev, ms) in s["hooks"].as_object().into_iter().flatten() {
            for m in ms.as_array().into_iter().flatten() {
                for h in m["hooks"].as_array().into_iter().flatten() {
                    let what = ["command", "prompt", "url"]
                        .iter()
                        .find_map(|k| h[*k].as_str())
                        .or_else(|| h["type"].as_str())
                        .unwrap_or("");
                    let on = m["matcher"].as_str().unwrap_or("");
                    v.push(row(
                        format!("{ev}  {on}").trim_end(),
                        &format!("{}  ·  {}", what.lines().next().unwrap_or(""), f.who),
                        &format!("open\t{}", f.path.display()),
                    ));
                }
            }
        }
    }
    (v, bad)
}

/// The rows for the answer `o` of `claude plugin list --json`.
fn pluginrows(o: &str) -> Vec<Row> {
    let Ok(v) = serde_json::from_str::<Vec<Value>>(o) else {
        return vec![row(
            "the list could not be read",
            "/plugin list shows what claude says",
            "stay",
        )];
    };
    v.iter()
        .filter_map(|p| {
            let id = p["id"].as_str()?;
            if id.ends_with("@builtin") {
                // a part of Claude Code itself
                return None;
            }
            let on = p["enabled"] == true;
            let scope = p["scope"].as_str().unwrap_or("user");
            let note = format!(
                "{}  ·  {}  ·  {scope}",
                if on { "on" } else { "off" },
                p["version"].as_str().unwrap_or("?")
            );
            let to = if on { "disable" } else { "enable" };
            Some(row(id, &note, &format!("plugin\t{id}\t{to}\t{scope}")))
        })
        .collect()
}

/// The newest three versions of the changelog `t`.
fn news(t: &str) -> String {
    let mut n = 0;
    let v: Vec<&str> = t
        .lines()
        .skip_while(|l| !l.starts_with("## "))
        .take_while(|l| {
            n += usize::from(l.starts_with("## "));
            n <= 3
        })
        .collect();
    v.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    fn keys(a: &App) -> Vec<&str> {
        let p = a.pk.as_ref().expect("a list is open");
        p.items.iter().map(|r| r.2.as_str()).collect()
    }

    /// Ticks until the commands in the background are through.
    fn settle(a: &mut App) {
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < 60 {
            a.ownpoll();
            if a.own.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the command did not end");
    }

    #[test]
    fn the_chat_is_saved_once_and_never_over_a_file() {
        let d = Scratch::new("export");
        let f = d.join("sub/chat.md");
        let mut a = App::new();
        a.bs.clear();
        a.cmd("export");
        assert!(a.pk.is_none(), "nothing to export yet");
        a.pst.push("two\n\nlines".into());
        a.bs.push(B::U(
            format!("{}1 3 lines]", crate::text::PTAG),
            String::new(),
        ));
        a.bs.push(B::Th("secret".into()));
        a.bs.push(B::T("the answer\n".into()));
        a.cmd("export");
        assert_eq!(keys(&a)[0], "copy");
        assert!(keys(&a)[1].starts_with("save\t"));
        a.cmd(&format!("export {}", f.display()));
        settle(&mut a);
        let want = "> two\n>\n> lines\n\nthe answer";
        assert_eq!(std::fs::read_to_string(&f).unwrap(), want);
        a.bs.push(B::T("more".into()));
        a.cmd(&format!("export {}", f.display()));
        settle(&mut a);
        assert!(matches!(a.bs.last(), Some(B::Err(m)) if m.contains("already there")));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), want);
    }

    #[test]
    fn memory_lists_what_is_there_and_makes_what_is_not() {
        let d = Scratch::new("memory");
        let (cwd, user) = (d.join("top/work"), d.join("user"));
        std::fs::create_dir_all(cwd.join(".claude/rules")).unwrap();
        std::fs::write(cwd.join(".claude/rules/b.md"), "x").unwrap();
        std::fs::write(cwd.join(".claude/rules/note.txt"), "x").unwrap();
        std::fs::write(d.join("top/CLAUDE.md"), "x").unwrap();
        let v = memories(&cwd, &user, &d.join("auto"));
        let has = |f: &str, who: &str| {
            let is = |r: &Row| {
                r.2.strip_prefix("open\t")
                    .is_some_and(|p| Path::new(p) == d.join(f))
            };
            v.iter().any(|r| is(r) && r.1 == who)
        };
        assert!(has(
            "top/work/CLAUDE.md",
            "this project, shared, not there yet"
        ));
        assert!(has("top/CLAUDE.md", "from a folder above"));
        assert!(has("top/work/.claude/rules/b.md", "rule of this project"));
        assert!(!v.iter().any(|r| r.2.contains("note.txt")));
        assert_eq!(v[0].0, "CLAUDE.md");
        assert!(v.iter().all(|r| r.0.chars().count() <= 46));

        assert_eq!(
            seed(&cwd.join("CLAUDE.md")),
            "",
            "one above is read already"
        );
        std::fs::remove_file(d.join("top/CLAUDE.md")).unwrap();
        std::fs::write(d.join("top/AGENTS.md"), "x").unwrap();
        assert_eq!(seed(&cwd.join("CLAUDE.md")), "@../AGENTS.md\n");
        assert_eq!(seed(&cwd.join(".claude/rules/b.md")), "");
        for f in ["CLAUDE.md", ".claude/CLAUDE.md", "AGENTS.md"] {
            std::fs::write(cwd.join(f), "x").unwrap();
        }
        assert_eq!(seed(&cwd.join("CLAUDE.local.md")), "");
        let v = memories(&cwd, &user, &d.join("auto"));
        let v: Vec<&Path> = v.iter().take(3).map(|r| Path::new(&r.0)).collect();
        let want = ["CLAUDE.md", ".claude/CLAUDE.md", "AGENTS.md"].map(Path::new);
        assert_eq!(v, want);

        let mut a = App::new();
        let f = user.join("CLAUDE.md");
        a.ownpick(&format!("open\t{}", f.display()));
        assert!(f.exists() && a.cv);
        std::fs::write(&f, "mine").unwrap();
        a.ownpick(&format!("open\t{}", f.display()));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "mine");
    }

    #[test]
    fn hooks_name_their_file_and_a_broken_one_is_reported() {
        let d = Scratch::new("hooks");
        let own = d.join("settings.json");
        std::fs::write(
            &own,
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"check\nmore"}]}],"Stop":[{"hooks":[{"type":"command","command":"bell"}]}]}}"#,
        )
        .unwrap();
        let bad = d.join("bad.json");
        std::fs::write(&bad, "{").unwrap();
        let fs = [own, bad, d.join("none.json")].map(|path| crate::perms::Source {
            path,
            who: "you",
            fixed: false,
        });
        let (v, why) = hookrows(&fs);
        assert_eq!(
            (v[0].0.as_str(), v[0].1.as_str()),
            ("PreToolUse  Bash", "check  ·  you")
        );
        assert_eq!((v.len(), v[1].0.as_str()), (2, "Stop"));
        assert!(why.len() == 1 && why[0].contains("bad.json"));
    }

    #[test]
    fn a_plugin_row_does_the_opposite_of_its_state() {
        let v = pluginrows(
            r#"[{"id":"a@m","version":"1.0","scope":"user","enabled":true},{"id":"x@builtin","enabled":true},{"id":"b@m","scope":"project","enabled":false}]"#,
        );
        assert_eq!(v[0].2, "plugin\ta@m\tdisable\tuser");
        assert_eq!(v[1].2, "plugin\tb@m\tenable\tproject");
        assert!(pluginrows("[]").is_empty());
        assert_eq!(pluginrows("not json")[0].2, "stay");
    }

    #[test]
    fn the_news_are_the_three_newest_versions() {
        let t = "# Changelog\n\n## 4\n- d\n\n## 3\n- c\n\n## 2\n- b\n\n## 1\n- a\n";
        assert_eq!(news(t), "## 4\n- d\n\n## 3\n- c\n\n## 2\n- b");
    }

    #[test]
    fn leaving_and_branching_tell_which_tasks_would_stop() {
        let mut a = App::new();
        a.leaveask("login now".into());
        assert_eq!(keys(&a), ["go\tlogin now", "stay"]);
        assert!(!a.pk.as_ref().unwrap().items[0].1.contains("background"));
        a.tasks = vec![crate::Task::default(), crate::Task::default()];
        a.leaveask("login".into());
        assert!(
            a.pk.as_ref().unwrap().items[0]
                .1
                .starts_with("2 background tasks stop")
        );
        a.tasks.pop();
        assert!(a.owncmd("logout", ""));
        assert_eq!(a.pk.as_ref().unwrap().items[0].1, "1 background task stops");
        a.busy = true;
        a.ownpick("logout");
        assert!(a.own.is_empty(), "signing out waits for the turn");
        a.ownpick("go\tlogin");
        assert!(a.ext.is_none(), "a turn started in the meantime");
    }

    #[test]
    fn commands_that_change_nothing_here_say_what_helps() {
        let mut a = App::new();
        for (c, m) in NOTES {
            assert!(a.owncmd(c, ""));
            assert!(matches!(a.bs.last(), Some(B::Sys(t)) if t == m));
        }
        assert!(!a.owncmd("compact", ""));
        a.bs.clear();
        a.cmd("rewind");
        assert!(a.rw.is_none());
        a.bs.push(B::U("hi".into(), String::new()));
        a.cmd("rewind");
        assert_eq!(a.rw, Some((0, None)));
        for c in ["rewind", "export"] {
            assert!(a.cmds().iter().any(|x| x.0 == c), "{c} is in the menu");
        }
    }
}
