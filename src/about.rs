//! What `/status`, `/usage`, `/memory` and `/skills` show for the engines other than Claude, which
//! has its own pages and lists.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use crate::engine::{Version, opencode};
use crate::instructions::{self, Places};
use crate::mcp::{Row, visible};
use crate::own::{Did, file_row};
use crate::rules;
use crate::{App, MODES, Pk, usage};

/// The tab names of the settings panel of these engines.
pub(crate) const TABS: [&str; 2] = ["Status", "Usage"];

/// The columns the labels of the panel take.
const LABEL: usize = 18;

/// The kind of [`Pk`] that is this panel.
pub(crate) const PANEL: u8 = 10;

impl Pk {
    /// The tab names of the settings panel this picker shows.
    pub fn tabs(&self) -> &'static [&'static str] {
        if self.kind == PANEL {
            &TABS
        } else {
            &usage::TABS
        }
    }
}

type Lines = Vec<(char, String)>;

/// Adds `k` with its value; a long value goes on under itself, see [`LABEL`].
fn kv(v: &mut Lines, k: &str, val: &str) {
    if !val.is_empty() {
        v.push(('k', format!("{:<LABEL$}{val}", format!("{k}:"))));
    }
}

/// Adds a further line of the value above.
fn more(v: &mut Lines, val: &str) {
    v.push(('k', format!("{:LABEL$}{val}", "")));
}

/// What the Status page is made of.
struct Status {
    engine: String,
    id: String,
    version: Version,
    model: String,
    effort: String,
    session: String,
    cwd: String,
    mode: String,
    env: Option<PathBuf>,
    /// The skills the engine itself reports, as commands.
    reported: Vec<String>,
    servers: Result<Vec<Row>, String>,
    /// Where noname's rules are, when they decide for the engine.
    rules: Option<rules::Places>,
}

/// The first line `program --version` prints, or why there is none.
fn version_of(program: &str) -> String {
    let mut c = Command::new(crate::sys::bin(program));
    c.arg("--version");
    let what = format!("{program} --version");
    match opencode::output(c, &what, Duration::from_secs(10)) {
        Ok((true, out, _)) => out.lines().next().unwrap_or("").trim().to_string(),
        Ok((false, _, e)) => format!("unknown ({})", crate::engine::one(&e, 80)),
        Err(e) => format!("unknown ({e})"),
    }
}

/// The names of `skills`, of the environment and the engine, each once.
fn skill_names(s: &Status, at: &Places) -> Vec<String> {
    let env: Vec<PathBuf> = s.env.clone().into_iter().collect();
    let mut v: Vec<String> = crate::engine::skills(&env)
        .into_iter()
        .chain(instructions::engine_skills(&s.id, at))
        .map(|k| k.0)
        .chain(s.reported.iter().cloned())
        .collect();
    v.sort();
    v.dedup();
    v
}

fn status_page(s: &Status, at: &Places) -> Lines {
    let mut v = vec![];
    kv(&mut v, "Engine", &s.engine);
    let version = match &s.version {
        Version::Known(t) => t.clone(),
        Version::Ask(p) => version_of(p),
        Version::Unknown => "unknown".into(),
    };
    kv(&mut v, "Version", &version);
    kv(&mut v, "Model", &s.model);
    kv(&mut v, "Effort", &s.effort);
    kv(&mut v, "Session ID", &s.session);
    kv(&mut v, "cwd", &s.cwd);
    kv(&mut v, "Permission mode", &s.mode);
    rules_lines(&mut v, s);
    v.push((' ', String::new()));
    let files: Vec<String> = instructions::docs(&s.id, at)
        .into_iter()
        .flatten()
        .filter(|d| d.path.is_file())
        .map(|d| shown(&d.path, at))
        .collect();
    kv(&mut v, "Instructions", &files.join(", "));
    kv(&mut v, "Skills", &skill_names(s, at).join(", "));
    server_lines(&mut v, &s.servers);
    v
}

/// The rules files that are there, and what is wrong when one is broken.
fn rules_lines(v: &mut Lines, s: &Status) {
    let Some(places) = &s.rules else {
        kv(v, "Rules", &format!("not applied by {}", s.engine));
        return;
    };
    let files: Vec<String> = places
        .book()
        .files
        .iter()
        .filter(|f| f.path.is_file())
        .map(|f| {
            let path = crate::shown_path(&f.path.to_string_lossy());
            format!("{}  {path}", f.who)
        })
        .collect();
    if files.is_empty() {
        kv(v, "Rules", "none");
    }
    for (i, f) in files.iter().enumerate() {
        if i == 0 {
            kv(v, "Rules", f);
        } else {
            more(v, f);
        }
    }
    if let Some(why) = rules::Rules::load(places).broken() {
        more(v, why);
    }
}

/// One line for each MCP server, with its state.
fn server_lines(v: &mut Lines, servers: &Result<Vec<Row>, String>) {
    let lines: Vec<String> = match servers {
        Ok(rows) => rows
            .iter()
            .map(|r| format!("{}  {}", visible(&r.name), r.state))
            .collect(),
        Err(why) => vec![format!(
            "not listed: {}  ·  see /mcp",
            crate::engine::one(why, 120)
        )],
    };
    for (i, line) in lines.iter().enumerate() {
        if i == 0 {
            kv(v, "MCP servers", line);
        } else {
            more(v, line);
        }
    }
}

/// `path` as the panel names it: inside the working folder relative to it, else with `~`.
fn shown(path: &std::path::Path, at: &Places) -> String {
    match path.strip_prefix(&at.cwd) {
        Ok(r) => r.to_string_lossy().into_owned(),
        Err(_) => crate::shown_path(&path.to_string_lossy()),
    }
}

impl App {
    /// The id of the engine, such as `native` or `acp:gemini`.
    fn engine_id(&self) -> String {
        self.en.as_ref().map_or_else(String::new, |e| e.id())
    }

    /// Whether noname knows which instruction files the engine reads.
    pub(crate) fn knows_instructions(&self) -> bool {
        self.is_engine() && instructions::docs(&self.engine_id(), &Places::here()).is_some()
    }

    fn usage_page(&self) -> Lines {
        let mut v = vec![];
        if self.stok > 0 {
            let n = format!("{} since noname took up the session", self.stok);
            kv(&mut v, "Tokens", &n);
        } else {
            kv(&mut v, "Tokens", "none counted yet");
        }
        if self.ctx >= 0.0 {
            let n = format!("{} tokens ({:.0}%)", self.ctx_tok, self.ctx);
            let n = if self.ctx_tok > 0 {
                n
            } else {
                format!("{:.0}%", self.ctx)
            };
            kv(&mut v, "Context", &n);
        } else if self.ctx_tok > 0 {
            let n = format!("{} tokens, the window is not known", self.ctx_tok);
            kv(&mut v, "Context", &n);
        }
        let limits = [("5 hour limit", self.h5), ("Week limit", self.d7)];
        for (name, used) in limits.into_iter().filter(|l| l.1 >= 0.0) {
            v.push((' ', String::new()));
            usage::row(&mut v, name, f64::from(used), None, 0);
        }
        v
    }

    /// `/status`, `/usage`, `/cost` and `/stats`: the settings panel on the page of `cmd`.
    pub(crate) fn epanel(&mut self, cmd: &str) {
        let Some(e) = &self.en else { return };
        let status = Status {
            engine: e.name().to_string(),
            id: e.id(),
            version: e.version(),
            model: self.mname.clone(),
            effort: self.effs.clone(),
            session: e.session().unwrap_or_else(|| "no message sent yet".into()),
            cwd: self.cwd.clone(),
            mode: MODES.get(self.mode).copied().unwrap_or("").to_string(),
            env: crate::env_dir(),
            servers: Ok(vec![]),
            rules: e.follows_rules().then(rules::Places::here),
            // an ACP agent reports its skills as commands
            reported: if e.id().starts_with("acp:") {
                e.commands().into_iter().map(|c| c.0).collect()
            } else {
                vec![]
            },
        };
        let listing = e.mcp_servers();
        let loading = vec![('m', "loading…".to_string())];
        self.pk = Some(Pk {
            kind: PANEL,
            title: "settings".into(),
            tab: usize::from(cmd != "status"),
            pages: vec![loading, self.usage_page()],
            ..Default::default()
        });
        // the files, the engine's program and its server list may take a while
        self.own.push(crate::job(move || {
            let mut status = status;
            if let Some(list) = listing {
                status.servers = list();
            }
            Ok(Did::Status(status_page(&status, &Places::here())))
        }));
    }

    /// `/memory`: the instruction files the engine reads, to open in the editor.
    pub(crate) fn ememory(&mut self) {
        let id = self.engine_id();
        self.ownlist("memory  ·  enter opens it in the editor", vec![]);
        self.own.push(crate::job(move || {
            let at = Places::here();
            let rows = instructions::docs(&id, &at)
                .into_iter()
                .flatten()
                .map(|d| file_row(&d.path, d.who, &at.cwd, "blank"))
                .collect();
            Ok(Did::Rows(rows))
        }));
    }

    /// `/skills`: the skills of the environment and of the engine.
    pub(crate) fn eskills(&mut self) {
        let Some(e) = &self.en else { return };
        let id = e.id();
        // Codex takes a skill as `$name`, the others as a command
        let sign = if id == "codex" { '$' } else { '/' };
        let commands = if id.starts_with("acp:") {
            e.commands()
        } else {
            vec![]
        };
        let env = crate::env_dir();
        self.ownlist("skills  ·  enter picks one", vec![]);
        self.own.push(crate::job(move || {
            let env: Vec<PathBuf> = env.into_iter().collect();
            let mut rows: Vec<(String, String, String)> = crate::engine::skills(&env)
                .into_iter()
                .map(|(n, d, f)| (n, d, format!("open\t{}", f.display())))
                .collect();
            rows.extend(
                instructions::engine_skills(&id, &Places::here())
                    .into_iter()
                    .map(|(n, d, _)| {
                        let typed = format!("type\t{sign}{n} ");
                        (n, d, typed)
                    }),
            );
            for (n, d) in commands {
                if !rows.iter().any(|r| r.0 == n) {
                    let typed = format!("type\t/{n} ");
                    rows.push((n, d, typed));
                }
            }
            if rows.is_empty() {
                rows.push(("no skills found".into(), String::new(), "stay".into()));
            }
            Ok(Did::Rows(rows))
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Ev, by_name};
    use crate::scratch::Scratch;

    fn engine(name: &str) -> App {
        App::with_engine(by_name(name, vec![]).expect("a known engine"))
            .expect("the folder is read")
    }

    fn wait(a: &mut App) {
        let t0 = std::time::Instant::now();
        while !a.own.is_empty() {
            assert!(t0.elapsed().as_secs() < 30, "the job hangs");
            a.ownpoll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn text(l: &Lines) -> String {
        l.iter().map(|x| format!("{}\n", x.1)).collect()
    }

    #[test]
    fn status_and_usage_open_the_panel_on_their_page() {
        for (cmd, tab) in [("status", 0), ("usage", 1), ("cost", 1), ("stats", 1)] {
            let mut a = engine("native");
            a.cmd(cmd);
            let p = a.pk.as_ref().expect("a panel");
            assert_eq!((p.kind, p.tab, p.pages.len()), (PANEL, tab, 2), "{cmd}");
            wait(&mut a);
            let status = text(&a.pk.as_ref().expect("a panel").pages[0]);
            for want in [
                "Engine:           native",
                "noname ",
                "Permission mode:",
                "no message sent yet",
                "Instructions:",
            ] {
                assert!(status.contains(want), "{want:?} in {status}");
            }
        }
    }

    #[test]
    fn the_usage_page_has_tokens_context_and_reported_limits() {
        let mut a = engine("native");
        assert!(text(&a.usage_page()).contains("none counted yet"));
        a.apply(Ev::Recap {
            tok: 1500,
            secs: None,
        });
        a.apply(Ev::Context {
            used: Some(100),
            window: Some(1000),
        });
        let t = text(&a.usage_page());
        assert!(
            t.contains("1500 since") && t.contains("100 tokens (10%)"),
            "{t}"
        );
        assert!(!t.contains("limit") && !t.contains('$'));
        a.apply(Ev::Context {
            used: Some(100),
            window: None,
        });
        assert!(text(&a.usage_page()).contains("the window is not known"));
        a.apply(Ev::Limits {
            h5: Some(40.0),
            d7: None,
        });
        let t = text(&a.usage_page());
        assert!(t.contains("5 hour limit") && t.contains("40% used"), "{t}");
        assert!(!t.contains("Week limit"));
    }

    #[test]
    fn a_status_page_names_instruction_files_and_skills() {
        let d = Scratch::new("about");
        std::fs::create_dir_all(d.join("p")).expect("folders");
        std::fs::write(d.join("p/AGENTS.md"), "rules").expect("a file");
        let skill = d.join("env/.claude/skills/paint");
        std::fs::create_dir_all(&skill).expect("folders");
        std::fs::write(skill.join("SKILL.md"), "---\nname: paint\n---\n").expect("a file");
        let at = Places {
            cwd: d.join("p"),
            home: d.join("home"),
            config: d.join("config"),
            codex: d.join("codex"),
        };
        let s = Status {
            engine: "native".into(),
            id: "native".into(),
            version: Version::Unknown,
            model: "m".into(),
            effort: String::new(),
            session: "s1".into(),
            cwd: "~/p".into(),
            mode: "default".into(),
            env: Some(d.join("env")),
            reported: vec!["review".into()],
            servers: Ok(vec![
                Row {
                    name: "files".into(),
                    state: "3 tools  connected".into(),
                    log: vec![],
                },
                Row {
                    name: "db".into(),
                    state: "failed  no such command".into(),
                    log: vec![],
                },
            ]),
            rules: None,
        };
        let t = text(&status_page(&s, &at));
        assert!(t.contains("Instructions:     AGENTS.md"), "{t}");
        assert!(t.contains("Skills:           paint, review"), "{t}");
        assert!(
            t.contains("MCP servers:      files  3 tools  connected\n"),
            "{t}"
        );
        assert!(
            t.contains("\n                  db  failed  no such command\n"),
            "{t}"
        );
        assert!(t.contains("Version:          unknown") && !t.contains("Effort:"));
    }

    #[test]
    fn the_status_page_lists_the_rules_files_and_says_when_one_is_broken() {
        let d = Scratch::new("about-rules");
        let places = rules::Places {
            cfg: d.join("config"),
            cwd: d.join("p"),
        };
        std::fs::create_dir_all(d.join("config")).expect("folders");
        std::fs::create_dir_all(d.join("p")).expect("folders");
        let mut s = Status {
            engine: "native".into(),
            id: "native".into(),
            version: Version::Unknown,
            model: String::new(),
            effort: String::new(),
            session: String::new(),
            cwd: String::new(),
            mode: String::new(),
            env: None,
            reported: vec![],
            servers: Ok(vec![]),
            rules: Some(places.clone()),
        };
        let page = |s: &Status| {
            let mut v = vec![];
            rules_lines(&mut v, s);
            text(&v)
        };
        assert_eq!(page(&s), "Rules:            none\n");
        let global = d.join("config/permissions.json");
        std::fs::write(&global, "{\"permissions\": {}}").expect("a file");
        let t = page(&s);
        assert!(t.starts_with("Rules:            all projects  "), "{t}");
        assert!(t.contains("permissions.json") && !t.contains("broken"));
        std::fs::write(&global, "{ not json").expect("a file");
        let t = page(&s);
        assert!(t.contains("is broken in line"), "{t}");
        s.rules = None;
        s.engine = "opencode".into();
        assert_eq!(page(&s), "Rules:            not applied by opencode\n");
    }

    #[test]
    fn a_server_list_that_fails_says_so_in_one_line() {
        let mut v = vec![];
        server_lines(&mut v, &Err("codex\nis gone".into()));
        assert_eq!(v.len(), 1);
        assert!(v[0].1.contains("not listed: codex"), "{v:?}");
        let mut v = vec![];
        server_lines(&mut v, &Ok(vec![]));
        assert!(v.is_empty());
    }

    #[test]
    fn memory_lists_the_files_and_makes_a_missing_one_when_picked() {
        let mut a = engine("native");
        a.cmd("memory");
        wait(&mut a);
        let p = a.pk.as_ref().expect("a list");
        assert_eq!(p.kind, 9);
        assert_eq!(p.items.len(), 1);
        assert!(p.items[0].2.starts_with("blank\t"), "{:?}", p.items);
    }

    #[test]
    fn memory_is_not_available_for_an_agent_noname_does_not_know() {
        let mut a = engine("acp:goose");
        a.cmd("memory");
        assert!(a.pk.is_none());
        assert!(
            a.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("/memory is not available with goose"))
        );
    }

    #[test]
    fn skills_say_when_there_are_none() {
        let mut a = engine("native");
        a.cmd("skills");
        wait(&mut a);
        let p = a.pk.as_ref().expect("a list");
        assert_eq!(p.items[0].0, "no skills found");
    }
}
