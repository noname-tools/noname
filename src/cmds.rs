//! The slash commands noname offers itself, in one table: the command menu and the routing of a
//! typed command read it, and a command neither noname nor the engine has here ends in the "not
//! available" note. The commands an engine brings along are not in it.
//!
//! A new command is a row in `TABLE` and its handler. `Has` says where it exists: everywhere, only
//! where a check says yes, or everywhere when typed but in the menu only where the check says yes.
//! `Run` says whose code runs it: noname's, noname's without an argument, noname's for the engines
//! other than Claude (which has its own), or the engine's. An engine's command of the same name
//! wins over a row that yields to the engine.

use crate::engine::{Can, claude};
use crate::*;

#[derive(Clone, Copy)]
enum Has {
    Everywhere,
    Where(fn(&App) -> bool),
    ListedWhere(fn(&App) -> bool),
}

#[derive(Clone, Copy)]
enum Run {
    Noname(fn(&mut App, &str)),
    NonameWithoutArg(fn(&mut App)),
    NonameBesidesClaude(fn(&mut App, &str)),
    Engine,
}

#[derive(Clone, Copy)]
enum About {
    Text(&'static str),
    Now(fn(&App) -> String),
}

struct Cmd {
    name: &'static str,
    aliases: &'static [&'static str],
    about: About,
    has: Has,
    run: Run,
    engine_wins: bool,
}

impl Cmd {
    const fn new(name: &'static str, about: &'static str, has: Has, run: Run) -> Cmd {
        Cmd {
            name,
            aliases: &[],
            about: About::Text(about),
            has,
            run,
            engine_wins: false,
        }
    }

    const fn claude(name: &'static str, about: &'static str) -> Cmd {
        Cmd::new(name, about, Has::Where(App::claude), Run::Engine)
    }

    /// A row for the engines other than Claude, where `Has` leaves Claude out: Claude has its own
    /// row or command of this name.
    const fn others(
        name: &'static str,
        about: &'static str,
        has: fn(&App) -> bool,
        run: fn(&mut App, &str),
    ) -> Cmd {
        Cmd::new(name, about, Has::Where(has), Run::NonameBesidesClaude(run))
    }

    const fn alias(mut self, aliases: &'static [&'static str]) -> Cmd {
        self.aliases = aliases;
        self
    }

    const fn yielding_to_engine(mut self) -> Cmd {
        self.engine_wins = true;
        self
    }

    const fn now(mut self, about: fn(&App) -> String) -> Cmd {
        self.about = About::Now(about);
        self
    }

    fn listed_in_menu(&self, a: &App) -> bool {
        match self.has {
            Has::Everywhere => true,
            Has::Where(f) | Has::ListedWhere(f) => f(a),
        }
    }

    fn noname_takes(&self, a: &App) -> bool {
        let has = match self.has {
            Has::Everywhere | Has::ListedWhere(_) => true,
            Has::Where(f) => f(a),
        };
        has && match self.run {
            Run::Noname(_) | Run::NonameWithoutArg(_) => true,
            Run::NonameBesidesClaude(_) => !a.claude(),
            Run::Engine => false,
        }
    }

    fn about(&self, a: &App) -> String {
        match self.about {
            About::Text(t) => t.into(),
            About::Now(f) => f(a),
        }
    }
}

const TABLE: &[Cmd] = &[
    Cmd::new(
        "clear",
        "",
        Has::Where(App::is_engine),
        Run::NonameBesidesClaude(|a, _| a.eanew()),
    )
    .alias(&["new"])
    .now(|a| format!("start a new {} thread", a.eng())),
    #[cfg(feature = "voice")]
    Cmd::new(
        "voice",
        "dictate: whisper or parakeet, runs on this machine",
        Has::Everywhere,
        Run::Noname(|a, arg| a.voice(arg.trim())),
    ),
    Cmd::new(
        "status",
        STATUS,
        Has::Where(|a| a.claude() || a.is_engine()),
        Run::NonameBesidesClaude(|a, _| a.epanel("status")),
    )
    .yielding_to_engine(),
    Cmd::claude("config", CONFIG).yielding_to_engine(),
    Cmd::new(
        "usage",
        USAGE,
        Has::Where(|a| a.claude() || a.is_engine()),
        Run::NonameBesidesClaude(|a, _| a.epanel("usage")),
    )
    .now(|a| {
        if a.claude() {
            USAGE.into()
        } else {
            "tokens of this session and limits".into()
        }
    })
    .yielding_to_engine(),
    Cmd::new(
        "stats",
        STATS,
        Has::Where(|a| a.claude() || a.is_engine()),
        Run::NonameBesidesClaude(|a, _| a.epanel("stats")),
    )
    .now(|a| {
        if a.claude() {
            STATS.into()
        } else {
            "tokens of this session and limits".into()
        }
    })
    .yielding_to_engine(),
    Cmd::others(
        "cost",
        "tokens of this session and limits",
        App::is_engine,
        |a, _| a.epanel("cost"),
    )
    .yielding_to_engine(),
    Cmd::others(
        "compact",
        "summarize the conversation to free context  ·  /compact WHAT TO KEEP",
        |a| a.can(Can::Compact),
        App::ecompact,
    )
    .yielding_to_engine(),
    Cmd::others(
        "context",
        "what fills the context",
        |a| a.can(Can::Context),
        |a, _| a.econtext(),
    )
    .yielding_to_engine(),
    Cmd::others(
        "btw",
        "side question, main chat keeps going",
        |a| a.can(Can::Btw),
        App::ebtw,
    )
    .yielding_to_engine(),
    Cmd::others("help", "keys and commands", App::is_engine, |a, _| {
        a.ehelp()
    })
    .yielding_to_engine(),
    Cmd::new(
        "permissions",
        "",
        Has::Everywhere,
        Run::NonameBesidesClaude(|a, _| a.rulesopen(0, None)),
    )
    .alias(&["allowed-tools"])
    .yielding_to_engine()
    .now(|a| {
        let who = a.agent_word();
        format!("what {who} may do without asking, and what never")
    }),
    Cmd::new(
        "add-dir",
        "",
        Has::Everywhere,
        Run::NonameBesidesClaude(|a, arg| a.rulesopen(crate::perms::FOLDERS, Some(arg))),
    )
    .yielding_to_engine()
    .now(|a| format!("let {} work in another folder too", a.agent_word())),
    Cmd::new(
        "branch",
        "go on in a copy of this session",
        Has::Where(|a| a.claude() || a.can(Can::Branch)),
        Run::NonameBesidesClaude(App::ebranch),
    )
    .yielding_to_engine(),
    Cmd::claude("hooks", "the hooks in your settings files").yielding_to_engine(),
    Cmd::claude("keybindings", "edit the keys of Claude Code's own screen").yielding_to_engine(),
    Cmd::claude("logout", "sign out from your Anthropic account").yielding_to_engine(),
    Cmd::new(
        "memory",
        "",
        Has::Where(|a| a.claude() || a.knows_instructions()),
        Run::NonameBesidesClaude(|a, _| a.ememory()),
    )
    .now(|a| {
        if a.claude() {
            "edit CLAUDE.md and what else Claude remembers".into()
        } else {
            format!("edit the instruction files {} reads", a.eng())
        }
    })
    .yielding_to_engine(),
    Cmd::claude("plugin", "turn plugins on or off, install them").yielding_to_engine(),
    Cmd::claude("release-notes", "what is new in Claude Code").yielding_to_engine(),
    Cmd::new(
        "skills",
        "your skills and commands",
        Has::Where(|a| a.claude() || a.is_engine()),
        Run::NonameBesidesClaude(|a, _| a.eskills()),
    )
    .yielding_to_engine(),
    Cmd::new(
        "phone",
        "talk on the phone, the text lands in this input (off to stop)",
        Has::ListedWhere(|_| crate::phone::available()),
        Run::Noname(|a, arg| a.phone(arg.trim())),
    ),
    Cmd::new(
        "rewind",
        "go back to one of your messages",
        Has::Everywhere,
        Run::Noname(|a, _| a.rwopen()),
    )
    .alias(&["checkpoint"])
    .yielding_to_engine(),
    Cmd::new(
        "export",
        "copy the chat or save it as Markdown",
        Has::Everywhere,
        Run::Noname(|a, arg| a.export(arg.trim())),
    )
    .yielding_to_engine(),
    Cmd::new(
        "noname",
        "noname settings",
        Has::Everywhere,
        Run::Noname(|a, _| a.ns = Some(0)),
    ),
    Cmd::new(
        "code",
        "open the code editor",
        Has::Everywhere,
        Run::Noname(|a, _| a.code_open()),
    ),
    Cmd::new(
        "codemode",
        "",
        Has::Where(|a| cfg!(unix) && a.claude()),
        Run::Engine,
    )
    .now(|_| {
        format!(
            "Claude Code Code Mode for this session, now {}",
            if claude::codemode() { "on" } else { "off" }
        )
    }),
    Cmd::new(
        "default-permission",
        "permission mode new sessions start in",
        Has::Everywhere,
        Run::Noname(App::defpermcmd),
    ),
    Cmd::new("theme", "", Has::Everywhere, Run::Noname(App::themecmd)).now(|_| {
        crate::pal::all()
            .iter()
            .map(|t| t.name)
            .collect::<Vec<_>>()
            .join(" ")
    }),
    Cmd::new(
        "background",
        crate::bg::LIST,
        Has::Everywhere,
        Run::Noname(App::bgcmd),
    )
    .alias(&["bg"]),
    Cmd::new(
        "resume",
        "pick an older session in this folder",
        Has::ListedWhere(|a| a.en.as_ref().is_some_and(|e| e.lists_sessions())),
        Run::NonameBesidesClaude(App::eresume),
    )
    .alias(&["continue"]),
    Cmd::new(
        "copy",
        "copy the last answer  ·  /copy code for the last code block",
        Has::Everywhere,
        Run::Noname(|a, arg| a.copylast(arg.trim() == "code")),
    ),
    Cmd::new(
        "model",
        "pick a model",
        Has::Everywhere,
        Run::NonameWithoutArg(|a| {
            if a.en.is_some() {
                a.allmodels();
            } else {
                a.modelpicker();
            }
        }),
    ),
    Cmd::new(
        "effort",
        "pick the effort level",
        Has::Where(|a| a.claude() || a.can(Can::Effort)),
        Run::NonameBesidesClaude(App::eeffort),
    ),
    Cmd::new(
        "tasks",
        "background shells, monitors, agents and workflows",
        Has::ListedWhere(App::claude),
        Run::Noname(|a, _| a.taskscmd()),
    )
    .alias(&["bashes"]),
    Cmd::new(
        "mcp",
        "mcp servers: reconnect, enable or disable",
        Has::Where(|a| a.claude() || a.en.as_ref().is_some_and(|e| e.lists_mcp())),
        Run::NonameBesidesClaude(|a, _| a.mcpopen()),
    ),
    Cmd::new(
        "diff",
        "all changes in this workspace",
        Has::Everywhere,
        Run::NonameBesidesClaude(|a, _| a.diffopen()),
    )
    .yielding_to_engine(),
    Cmd::new(
        "rename",
        "name this session",
        Has::Where(|a| a.claude() || a.can(Can::Rename)),
        Run::NonameBesidesClaude(App::erename),
    ),
    Cmd::claude(
        "remote-control",
        "continue this session from claude.ai or the app  ·  /rc",
    ),
    Cmd::new(
        "project",
        "project of this chat, shown in the window title",
        Has::Everywhere,
        Run::Noname(|a, arg| a.projcmd(arg.trim())),
    ),
    Cmd::new(
        "clear-folder",
        "folder that /clear moves session files to (see /noname)",
        Has::Everywhere,
        Run::Noname(App::clearfoldercmd),
    ),
    Cmd::claude("profile", "").now(|_| {
        format!(
            "claude config folder, before the first message  ·  now {}",
            claude::profile().as_deref().unwrap_or("default")
        )
    }),
];

/// Description of `/status`, also in the list Claude starts with.
pub(crate) const STATUS: &str = "version, account, model and MCP servers";
/// Description of `/config`, also in the list Claude starts with.
pub(crate) const CONFIG: &str = "settings in effect";
/// Description of `/usage`, also in the list Claude starts with.
pub(crate) const USAGE: &str = "plan limits";
/// Description of `/stats`, also in the list Claude starts with.
pub(crate) const STATS: &str = "your Claude Code usage over time";

impl App {
    /// The slash commands for the command menu as (name, description) pairs: those the engine
    /// reports, else Claude's usual ones while it has not said, plus noname's own.
    pub fn cmds(&self) -> Vec<(String, String)> {
        let mut v = self.en.as_ref().map_or_else(Vec::new, |e| e.commands());
        if v.is_empty() && !self.is_engine() {
            v = CMDS
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect();
        }
        for c in TABLE {
            let shown = c.listed_in_menu(self);
            if !c.engine_wins && (shown || c.noname_takes(self)) {
                v.retain(|x| x.0 != c.name);
            }
            if shown && !v.iter().any(|x| x.0 == c.name) {
                v.push((c.name.into(), c.about(self)));
            }
        }
        if self.claude() {
            claude::add_tty_cmds(&mut v);
        }
        v
    }

    /// Runs `/c arg` when the table gives it to noname's own code here; `false` leaves it to the
    /// engine.
    pub(crate) fn tablecmd(&mut self, c: &str, arg: &str) -> bool {
        let Some(row) = TABLE.iter().find(|x| x.name == c || x.aliases.contains(&c)) else {
            return false;
        };
        if !row.noname_takes(self) || (row.engine_wins && self.listed(c)) {
            return false;
        }
        match row.run {
            Run::Noname(f) => f(self, arg),
            Run::NonameWithoutArg(f) if arg.trim().is_empty() => f(self),
            Run::NonameBesidesClaude(f) if self.is_engine() => f(self, arg),
            Run::NonameWithoutArg(_) | Run::NonameBesidesClaude(_) | Run::Engine => return false,
        }
        true
    }

    /// Whether the engine can do `c`, for the commands Claude has its own of.
    fn can(&self, c: Can) -> bool {
        self.is_engine() && self.en.as_ref().is_some_and(|e| e.can(c))
    }

    /// Says that neither noname nor the engine has `/c` here.
    pub(crate) fn unavailable(&mut self, c: &str) {
        self.toast(format!("/{c} is not available with {}", self.eng()));
    }

    fn agent_word(&self) -> &'static str {
        if self.claude() { "Claude" } else { "the agent" }
    }

    /// Opens the `/permissions` window with noname's own rules on list `tab`, with `new` as the
    /// start of a new rule.
    fn rulesopen(&mut self, tab: usize, new: Option<&str>) {
        let book = crate::rules::Places::here().book();
        let mut p = crate::perms::Panel::of(tab, book);
        if let Some(t) = new {
            p.add(t.trim());
        }
        self.prm = Some(p);
    }

    fn taskscmd(&mut self) {
        if self.tasks.is_empty() {
            self.toast("no tasks");
        } else {
            self.tk = Some((self.tasks.len() - 1, false));
        }
    }

    fn defpermcmd(&mut self, arg: &str) {
        let arg = arg.trim();
        if arg.is_empty() {
            self.pp = Some(defmode().unwrap_or(0));
        } else if let Some(i) = modeidx(arg) {
            self.setdefmode(i);
        } else {
            self.toast(format!("unknown mode  {arg}"));
        }
    }

    fn themecmd(&mut self, arg: &str) {
        let arg = arg.trim();
        let bad = pal::reload();
        if !bad.is_empty() {
            self.toast(format!("theme file skipped  {}", bad.join(", ")));
        }
        if arg.is_empty() {
            self.tp = Some((pal::cur(), pal::cur()));
        } else if let Some(i) = pal::find(arg) {
            self.settheme(i);
        } else {
            self.toast(format!("unknown theme  {arg}"));
        }
    }

    fn bgcmd(&mut self, arg: &str) {
        let arg = arg.trim();
        if arg.is_empty() {
            let v = bg::avail();
            let i = v.iter().position(|k| Some(*k) == self.bgw).unwrap_or(0);
            self.bp = Some((i, self.bgw));
        } else if arg == "off" {
            self.setbg(None);
        } else if let Some(k) = bg::canon(arg) {
            self.setbg(Some(k));
        } else {
            self.toast(format!("unknown background  {arg}"));
        }
    }

    // noname's own setting, the same with every engine
    fn clearfoldercmd(&mut self, arg: &str) {
        match sweep::set_folder(arg) {
            Ok(f) => self.toast(format!("move folder  {f}")),
            Err(e) => self.fail(format!("move folder not changed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, Ev, Prompt, Reply, by_name};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Fake {
        own: &'static [&'static str],
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl Engine for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn model(&self) -> String {
            String::new()
        }
        fn send(&mut self, _p: &Prompt) -> Result<(), String> {
            Ok(())
        }
        fn poll(&mut self) -> Vec<Ev> {
            vec![]
        }
        fn ingest(&mut self, _e: serde_json::Value) -> Vec<Ev> {
            vec![]
        }
        fn stop(&mut self) -> bool {
            self.calls.borrow_mut().push("stop".into());
            true
        }
        fn reset(&mut self) {
            self.calls.borrow_mut().push("reset".into());
        }
        fn resume(&mut self, id: &str) {
            self.calls.borrow_mut().push(format!("resume {id}"));
        }
        fn session(&self) -> Option<String> {
            None
        }
        fn command(&mut self, c: &str, arg: &str) -> Reply {
            self.calls.borrow_mut().push(format!("command {c} {arg}"));
            Reply::Toast("the engine ran it".into())
        }
        fn commands(&self) -> Vec<(String, String)> {
            self.own
                .iter()
                .map(|c| (c.to_string(), "the engine's".to_string()))
                .collect()
        }
        fn limits(&self) -> bool {
            false
        }
        fn set_env(&mut self, _dirs: Vec<std::path::PathBuf>) {}
    }

    fn fake(own: &'static [&'static str]) -> (App, Rc<RefCell<Vec<String>>>) {
        let e = Fake {
            own,
            ..Default::default()
        };
        let calls = e.calls.clone();
        let a = App::with_engine(Box::new(e)).expect("the folder is read");
        (a, calls)
    }

    fn about(a: &App, name: &str) -> Vec<String> {
        a.cmds()
            .into_iter()
            .filter(|c| c.0 == name)
            .map(|c| c.1)
            .collect()
    }

    fn engine(name: &str) -> App {
        App::with_engine(by_name(name, vec![]).expect("a known engine"))
            .expect("the folder is read")
    }

    fn toast(a: &App) -> &str {
        a.toast.as_ref().map_or("", |t| t.0.as_str())
    }

    fn names(a: &App) -> Vec<String> {
        a.cmds().into_iter().map(|c| c.0).collect()
    }

    #[test]
    fn permission_commands_open_nonames_own_rules_without_claude() {
        for (line, tab) in [("permissions", 0), ("allowed-tools", 0)] {
            let mut a = engine("codex");
            a.cmd(line);
            let p = a.prm.as_ref().expect("the window");
            assert_eq!(p.tab, tab, "{line}");
            assert!(p.lists[0].2.starts_with("noname "), "{line}");
            assert!(
                p.files.iter().all(|f| !f.path.ends_with("settings.json")),
                "{line}"
            );
        }
        let mut a = engine("agy");
        a.cmd("permissions");
        assert!(a.prm.is_some());
        let mut a = engine("codex");
        a.cmd("add-dir /tmp/x");
        assert!(a.prm.is_some_and(|p| p.tab == crate::perms::FOLDERS));
    }

    #[test]
    fn every_name_and_alias_is_in_the_table_once() {
        let mut all: Vec<&str> = TABLE
            .iter()
            .flat_map(|c| std::iter::once(c.name).chain(c.aliases.iter().copied()))
            .collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn the_menu_of_an_engine_has_each_command_once() {
        for e in ["native", "codex", "agy"] {
            let a = engine(e);
            let mut v = names(&a);
            let n = v.len();
            v.sort();
            v.dedup();
            assert_eq!(v.len(), n, "{e}: {v:?}");
            for c in [
                "clear", "model", "rewind", "export", "code", "theme", "copy", "diff",
            ] {
                assert!(v.iter().any(|x| x == c), "{e} lacks /{c}");
            }
            for c in ["profile", "codemode"] {
                assert!(!v.iter().any(|x| x == c), "{e} lists /{c}");
            }
            assert_eq!(v.iter().any(|x| x == "mcp"), e != "agy", "{e}");
        }
    }

    #[test]
    fn clear_of_an_engine_names_it() {
        let a = engine("codex");
        let clear = a.cmds().into_iter().find(|c| c.0 == "clear");
        assert_eq!(
            clear.map(|c| c.1).as_deref(),
            Some("start a new codex thread")
        );
    }

    #[test]
    fn a_command_of_claude_only_is_left_to_the_other_engine() {
        let mut a = engine("native");
        assert!(!a.tablecmd("remote-control", ""));
        a.cmd("remote-control");
        assert!(toast(&a).contains("/remote-control is not available with native"));
    }

    #[test]
    fn a_command_of_nobody_is_not_available() {
        let mut a = engine("native");
        a.cmd("frobnicate now");
        assert!(toast(&a).contains("/frobnicate is not available with native"));
    }

    #[test]
    fn an_alias_runs_the_same_command() {
        for c in ["background off", "bg off"] {
            let mut a = engine("native");
            a.bgw = crate::bg::canon("rain");
            a.cmd(c);
            assert_eq!(a.bgw, None, "{c}");
        }
        for c in ["tasks", "bashes"] {
            let mut a = engine("native");
            a.cmd(c);
            assert!(toast(&a).contains("no tasks"), "{c}");
        }
    }

    #[test]
    fn resume_without_a_session_list_is_not_available() {
        let mut a = engine("agy");
        assert!(!names(&a).contains(&"resume".to_string()));
        for c in ["resume", "continue"] {
            a.toast = None;
            a.cmd(c);
            assert!(
                toast(&a).contains("/resume is not available with agy"),
                "{c}"
            );
        }
    }

    #[test]
    fn an_engine_has_noname_status_memory_skills_and_help() {
        for e in ["native", "codex", "agy"] {
            let a = engine(e);
            let v = names(&a);
            for c in ["status", "usage", "stats", "cost", "skills", "help"] {
                assert!(v.iter().any(|x| x == c), "{e} lacks /{c}");
            }
            assert_eq!(v.iter().any(|x| x == "memory"), e != "agy", "{e}");
        }
    }

    #[test]
    fn a_command_an_engine_cannot_do_is_not_listed_and_is_left_to_it() {
        let (mut a, calls) = fake(&[]);
        for c in ["compact", "context", "btw", "effort", "rename", "branch"] {
            assert!(!names(&a).iter().any(|x| x == c), "/{c} is listed");
            a.cmd(c);
        }
        assert_eq!(
            *calls.borrow(),
            [
                "command compact ",
                "command context ",
                "command btw ",
                "command effort ",
                "command rename ",
                "command branch ",
            ]
        );
    }

    #[test]
    fn the_native_engine_has_every_session_command() {
        let v = names(&engine("native"));
        for c in ["compact", "context", "btw", "effort", "rename", "branch"] {
            assert!(v.iter().any(|x| x == c), "native lacks /{c}");
        }
    }

    #[test]
    fn model_with_a_name_goes_to_the_engine() {
        let mut a = engine("codex");
        a.cmd("model gpt-x");
        assert_eq!(a.mname, "gpt-x");
        assert!(a.pk.is_none());
    }

    #[test]
    fn the_engines_own_export_and_rewind_win() {
        let (mut a, calls) = fake(&["export", "rewind", "checkpoint"]);
        for c in ["export", "rewind", "checkpoint"] {
            a.cmd(c);
        }
        assert_eq!(
            *calls.borrow(),
            ["command export ", "command rewind ", "command checkpoint "]
        );
        assert_eq!(about(&a, "export"), ["the engine's"]);
        assert_eq!(about(&a, "rewind"), ["the engine's"]);
    }

    #[test]
    fn nonames_own_commands_win_over_an_engines_of_that_name() {
        let (mut a, calls) = fake(&["theme", "clear", "model"]);
        a.cmd("theme");
        a.cmd("clear");
        a.cmd("model");
        assert_eq!(*calls.borrow(), ["stop", "reset"]);
        assert_eq!(about(&a, "clear"), ["start a new fake thread"]);
        assert_eq!(about(&a, "model"), ["pick a model"]);
    }

    #[test]
    fn an_engine_keeps_its_own_command_of_a_claude_only_name() {
        let (mut a, calls) = fake(&["diff"]);
        a.cmd("diff now");
        assert_eq!(*calls.borrow(), ["command diff now"]);
        assert_eq!(about(&a, "diff"), ["the engine's"]);
    }

    #[test]
    fn resume_and_continue_with_an_id_ask_the_engine_for_that_session() {
        for c in ["resume abc", "continue abc"] {
            let (mut a, calls) = fake(&[]);
            a.cmd(c);
            assert_eq!(*calls.borrow(), ["resume abc"], "{c}");
        }
    }

    #[test]
    fn new_starts_the_session_over_like_clear() {
        let (mut a, calls) = fake(&[]);
        a.bs.push(B::Sys("old".into()));
        a.cmd("new");
        assert!(a.bs.is_empty());
        assert_eq!(*calls.borrow(), ["stop", "reset"]);
    }
}
