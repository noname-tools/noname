//! The `/permissions` window: permission rules, read from their files and written back to them. With
//! Claude these are Claude Code's settings files, which a running claude notices by itself; with the
//! other engines they are noname's own, see `src/rules.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::value::RawValue;

use crate::sys;

/// The lists of a window as (title, key in a file, what it does).
pub type Lists = [(&'static str, &'static str, &'static str); 4];

/// The lists for Claude Code's rules.
pub const LISTS: Lists = [
    ("Allow", "allow", "Claude does this without asking"),
    (
        "Ask",
        "ask",
        "Claude always asks first, even when Allow has it too",
    ),
    (
        "Deny",
        "deny",
        "Claude never does this, whatever the other lists say",
    ),
    (
        "Folders",
        "additionalDirectories",
        "Claude may also work in these folders",
    ),
];

/// The place of the folders in [`LISTS`].
pub const FOLDERS: usize = 3;

type Obj<'a> = BTreeMap<String, &'a RawValue>;

/// What a window shows and where its rules are.
pub struct Book {
    /// The files, the one a new rule goes to first.
    pub files: Vec<Source>,
    /// The titles and texts.
    pub lists: &'static Lists,
    /// The working folder.
    pub cwd: PathBuf,
    /// Says what is wrong with a file and its content, when the window's own reading would not.
    pub check: Option<fn(&Path, &str) -> Option<String>>,
}

/// A file with permission rules.
#[derive(Clone)]
pub struct Source {
    /// Where it is.
    pub path: PathBuf,
    /// Whom its rules are for.
    pub who: &'static str,
    /// Whether only an administrator may change it.
    pub fixed: bool,
}

/// A rule being typed in.
#[derive(Clone, Default)]
pub struct New {
    /// The text so far.
    pub text: String,
    /// The file it goes to, a place in `Panel::files`.
    pub to: usize,
}

/// The open window.
pub struct Panel {
    /// The titles and texts.
    pub lists: &'static Lists,
    check: Option<fn(&Path, &str) -> Option<String>>,
    /// The open list, a place in [`LISTS`].
    pub tab: usize,
    /// Selected row; the first one adds a rule.
    pub sel: usize,
    /// The rules of each list, with the place of their file in `files`.
    pub rules: [Vec<(String, usize)>; 4],
    /// The files there are.
    pub files: Vec<Source>,
    /// The new rule, while one is typed in.
    pub new: Option<New>,
    /// Whether the next press deletes the selected rule.
    pub del: bool,
    /// What the last key did, and whether that worked.
    pub note: Option<(bool, String)>,
    /// The settings files that cannot be read, and why.
    pub bad: Vec<String>,
    cwd: PathBuf,
}

/// The settings files for a claude in the folder `cwd` with the config folder `user`. The first one is
/// where a new rule goes unless the user picks another.
pub(crate) fn files(cwd: &Path, user: &Path) -> Vec<Source> {
    let own = "this project, only you";
    let mut v = vec![Source {
        path: root(cwd).join(".claude/settings.local.json"),
        who: own,
        fixed: false,
    }];
    let mut more = |path: PathBuf, who, fixed| {
        if !v.iter().any(|x| x.path == path) {
            v.push(Source { path, who, fixed });
        }
    };
    let old = cwd.join(".claude/settings.local.json");
    if old.exists() {
        // from before Claude Code 2.1.211, which still reads it
        more(old, own, false);
    }
    more(user.join("settings.json"), "all projects", false);
    more(
        cwd.join(".claude/settings.json"),
        "this project, shared",
        false,
    );
    let all = managed();
    if all.exists() {
        more(all, "your organization", true);
    }
    v
}

fn managed() -> PathBuf {
    let d = if cfg!(windows) {
        "C:\\Program Files\\ClaudeCode"
    } else if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    Path::new(d).join("managed-settings.json")
}

/// The folder whose `.claude` has the rules only for this user: the top of the main checkout, as in Claude
/// Code, or `cwd` outside of a repository, when the home folder is one, and on Windows.
fn root(cwd: &Path) -> PathBuf {
    main(cwd)
        .filter(|_| !cfg!(windows))
        .unwrap_or_else(|| cwd.to_path_buf())
}

/// The top of the main checkout of the repository `cwd` is in, unless the home folder is one.
pub(crate) fn main(cwd: &Path) -> Option<PathBuf> {
    let top = cwd.ancestors().find(|d| d.join(".git").exists())?;
    (top != Path::new(&sys::home()))
        .then(|| sys::main_checkout(top).unwrap_or_else(|| top.to_path_buf()))
}

/// Turns an error in `part` of the settings file with the content `text` into the line it is in.
fn line(text: &str, part: &str) -> impl Fn(serde_json::Error) -> usize {
    let at = part.as_ptr() as usize - text.as_ptr() as usize;
    let before = text[..at].matches('\n').count();
    move |e| before + e.line().max(1)
}

/// The rules in list `key` of the file with the content `text`, or the line it is broken in.
fn rules(text: &str, key: &str) -> Result<Vec<String>, usize> {
    if text.trim().is_empty() {
        return Ok(vec![]);
    }
    let v: serde_json::Value = serde_json::from_str(text).map_err(line(text, text))?;
    Ok(v["permissions"][key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect())
}

/// `text`, the content of a settings file, with `rule` added to the list `key` or taken out of it.
/// Everything else stays as it is, down to the spaces. The error is the line the file is broken in.
pub(crate) fn change(text: &str, key: &str, rule: &str, add: bool) -> Result<String, usize> {
    if text.trim().is_empty() && !add {
        return Ok(text.into());
    }
    let text = if text.trim().is_empty() { "{}\n" } else { text };
    let top: Obj = serde_json::from_str(text).map_err(line(text, text))?;
    let at = |s: &str| s.as_ptr() as usize - text.as_ptr() as usize;
    let list = |v: &[&str]| {
        if v.is_empty() {
            return "[]".to_string();
        }
        format!("[\n      {}\n    ]", v.join(",\n      "))
    };
    let put = |old: &str, new: &str| {
        let from = at(old);
        format!("{}{new}{}", &text[..from], &text[from + old.len()..])
    };
    let raw = serde_json::Value::from(rule).to_string();
    let own = format!("{{\n    \"{key}\": {}\n  }}", list(&[&raw]));
    let Some(perms) = top.get("permissions").map(|p| p.get()) else {
        // the list is gone, and the rule with it
        if !add {
            return Ok(text.into());
        }
        let new = format!("\"permissions\": {own}");
        return Ok(insert(text, text.find('{'), &new, "  ", top.is_empty()));
    };
    if perms == "null" {
        return Ok(if add { put(perms, &own) } else { text.into() });
    }
    let p: Obj = serde_json::from_str(perms).map_err(line(text, perms))?;
    let Some(old) = p.get(key).map(|l| l.get()) else {
        if !add {
            return Ok(text.into());
        }
        let new = format!("\"{key}\": {}", list(&[&raw]));
        return Ok(insert(text, Some(at(perms)), &new, "    ", p.is_empty()));
    };
    let mut v: Vec<&str> = serde_json::from_str::<Option<Vec<&RawValue>>>(old)
        .map_err(line(text, old))?
        .unwrap_or_default()
        .into_iter()
        .map(RawValue::get)
        .collect();
    if add {
        v.push(&raw);
    } else {
        v.retain(|x| !serde_json::from_str::<String>(x).is_ok_and(|x| x == rule));
    }
    Ok(put(old, &list(&v)))
}

/// Puts the entry `new` first into the object of `text` that opens at `at`.
fn insert(text: &str, at: Option<usize>, new: &str, pad: &str, empty: bool) -> String {
    let (a, b) = text.split_at(at.map_or(0, |i| i + 1));
    let end = if empty {
        format!("\n{}", &pad[2..])
    } else {
        ",".into()
    };
    let b = if empty { b.trim_start() } else { b };
    format!("{a}\n{pad}{new}{end}{b}")
}

/// Checks and tidies what was typed in for list `tab`.
fn valid(tab: usize, text: &str) -> Result<String, String> {
    let s = text.trim();
    if tab == FOLDERS {
        let d = sys::resolve(s.trim_matches(['\'', '"']));
        return if s.is_empty() || !d.is_dir() {
            Err(format!("there is no folder  {s}"))
        } else {
            Ok(d.components()
                .collect::<PathBuf>()
                .to_string_lossy()
                .to_string())
        };
    }
    let (name, rest) = s.split_at(s.find('(').unwrap_or(s.len()));
    let named =
        name.starts_with(|c: char| c.is_ascii_uppercase() || c == '*') || name.starts_with("mcp__");
    let odd = |c: char| c.is_whitespace() || c == ')';
    if !named || name.contains(odd) {
        return Err("start with the name of a tool, like  Bash  Read  Edit  WebFetch".into());
    }
    if !rest.is_empty() && (rest.len() < 3 || !rest.ends_with(')')) {
        return Err(format!(
            "say what in brackets, like  {name}(…)  or only  {name}  for everything"
        ));
    }
    Ok(s.to_string())
}

impl Panel {
    /// Opens the window on list `tab` for a claude in the folder `cwd` with the config folder `user`.
    pub fn open(tab: usize, cwd: &Path, user: &Path) -> Panel {
        let book = Book {
            files: files(cwd, user),
            lists: &LISTS,
            cwd: cwd.to_path_buf(),
            check: None,
        };
        Panel::of(tab, book)
    }

    /// Opens the window on list `tab` of the rules in `book`.
    pub(crate) fn of(tab: usize, book: Book) -> Panel {
        let mut p = Panel {
            lists: book.lists,
            check: book.check,
            tab,
            sel: 0,
            rules: Default::default(),
            files: book.files,
            new: None,
            del: false,
            note: None,
            bad: vec![],
            cwd: book.cwd,
        };
        p.load();
        p
    }

    fn load(&mut self) {
        self.rules = Default::default();
        self.bad.clear();
        for (i, f) in self.files.iter().enumerate() {
            let text = match read(&f.path) {
                Ok(t) => t,
                Err(m) => {
                    self.bad.push(m);
                    continue;
                }
            };
            let wrong = self.check.and_then(|check| check(&f.path, &text));
            let said = wrong.is_some();
            self.bad.extend(wrong);
            for (list, l) in self.rules.iter_mut().zip(self.lists) {
                match rules(&text, l.1) {
                    Ok(v) => list.extend(v.into_iter().map(|r| (r, i))),
                    Err(e) => {
                        if !said {
                            self.bad.push(broken(&f.path, e));
                        }
                        break;
                    }
                }
            }
        }
    }

    /// The selected rule.
    pub fn rule(&self) -> Option<&(String, usize)> {
        self.rules[self.tab].get(self.sel.checked_sub(1)?)
    }

    /// Starts to type in a rule that begins with `text`.
    pub(crate) fn add(&mut self, text: &str) {
        self.note = None;
        self.new = Some(New {
            text: text.into(),
            to: 0,
        });
    }

    /// Takes pasted text.
    pub(crate) fn paste(&mut self, s: &str) {
        if let Some(n) = &mut self.new {
            n.text.push_str(s.trim().lines().next().unwrap_or(""));
        }
    }

    /// Handles a key; `false` closes the window.
    pub(crate) fn key(&mut self, k: KeyEvent) -> bool {
        self.note = None;
        if self.new.is_some() {
            self.newkey(k);
            return true;
        }
        let del = std::mem::take(&mut self.del);
        let n = self.lists.len();
        match k.code {
            KeyCode::Char(_) if k.modifiers.contains(KeyModifiers::CONTROL) => {}
            KeyCode::Esc => return del,
            KeyCode::Right | KeyCode::Tab => (self.tab, self.sel) = ((self.tab + 1) % n, 0),
            KeyCode::Left | KeyCode::BackTab => (self.tab, self.sel) = ((self.tab + n - 1) % n, 0),
            KeyCode::Up => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down => self.sel = (self.sel + 1).min(self.rules[self.tab].len()),
            KeyCode::Char('a' | '+') => self.add(""),
            KeyCode::Enter if self.sel == 0 => self.add(""),
            KeyCode::Delete | KeyCode::Backspace | KeyCode::Char('d') => match self.rule() {
                Some(r) if self.files[r.1].fixed => {
                    self.note = Some((false, "only your administrator can change this".into()));
                }
                Some(_) if del => self.remove(),
                r => self.del = r.is_some(),
            },
            _ => {}
        }
        true
    }

    fn newkey(&mut self, k: KeyEvent) {
        let ct = k.modifiers.contains(KeyModifiers::CONTROL);
        let Some(new) = &mut self.new else { return };
        let n = self.files.iter().filter(|f| !f.fixed).count();
        match k.code {
            KeyCode::Esc => self.new = None,
            KeyCode::Tab | KeyCode::Down => new.to = (new.to + 1) % n,
            KeyCode::BackTab | KeyCode::Up => new.to = (new.to + n - 1) % n,
            KeyCode::Backspace => {
                new.text.pop();
            }
            KeyCode::Char('u') if ct => new.text.clear(),
            KeyCode::Char(c) if !ct => new.text.push(c),
            KeyCode::Enter => {
                let new = new.clone();
                self.save(&new);
            }
            _ => {}
        }
    }

    fn save(&mut self, new: &New) {
        let r = valid(self.tab, &new.text).and_then(|r| {
            if self.rules[self.tab].contains(&(r.clone(), new.to)) {
                return Err(format!("already there  {r}"));
            }
            self.write(new.to, &r, /* add = */ true).map(|()| r)
        });
        match r {
            Ok(r) => {
                self.new = None;
                self.load();
                let at = self.rules[self.tab]
                    .iter()
                    .position(|x| *x == (r.clone(), new.to));
                self.sel = at.map_or(0, |i| i + 1);
                // a new file of one's own that git shows is easily committed by mistake
                self.note = Some(match self.hide(new.to) {
                    Ok(()) => (true, format!("added  {r}")),
                    Err(e) => (
                        false,
                        format!("added, but git still shows the file it is in: {e}"),
                    ),
                });
            }
            Err(m) => self.note = Some((false, m)),
        }
    }

    fn remove(&mut self) {
        let Some((r, i)) = self.rule().cloned() else {
            return;
        };
        self.note = Some(match self.write(i, &r, /* add = */ false) {
            Ok(()) => (true, format!("deleted  {r}")),
            Err(m) => (false, m),
        });
        self.load();
        self.sel = self.sel.min(self.rules[self.tab].len());
    }

    /// Adds `rule` to the open list in file `i`, or takes it out there.
    fn write(&self, i: usize, rule: &str, add: bool) -> Result<(), String> {
        let f = &self.files[i].path;
        // read again: claude itself writes to these files too
        let text = read(f)?;
        let new = change(&text, self.lists[self.tab].1, rule, add).map_err(|e| {
            let own = self.check.and_then(|check| check(f, &text));
            own.unwrap_or_else(|| broken(f, e))
        })?;
        if new == text {
            return Ok(());
        }
        put(f, &new).map_err(|e| format!("cannot write {}: {}", short(f), sys::why(&e)))
    }

    /// Keeps the settings of only this user out of git, as Claude Code does when it creates them.
    fn hide(&self, i: usize) -> Result<(), String> {
        let what = "**/.claude/settings.local.json";
        let git = root(&self.cwd).join(".git");
        if !self.files[i].path.ends_with(".claude/settings.local.json") || !git.is_dir() {
            return Ok(());
        }
        let f = git.join("info/exclude");
        let old = read(&f)?;
        if old.lines().any(|l| l == what) {
            return Ok(());
        }
        let nl = if old.is_empty() || old.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        put(&f, &format!("{old}{nl}{what}\n"))
            .map_err(|e| format!("cannot write {}: {}", short(&f), sys::why(&e)))
    }
}

/// The path `p` as the user knows it.
pub fn short(p: &Path) -> String {
    let p = p.to_string_lossy();
    sys::tilde(&p, &sys::home()).unwrap_or_else(|| p.to_string())
}

pub(crate) fn broken(f: &Path, line: usize) -> String {
    format!(
        "{} is broken in line {line}, so it counts for nothing. Repair it first",
        short(f)
    )
}

/// The content of `f`, empty when there is no such file yet.
pub(crate) fn read(f: &Path) -> Result<String, String> {
    match std::fs::read_to_string(f) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        r => r.map_err(|e| format!("cannot read {}: {}", short(f), sys::why(&e))),
    }
}

/// Replaces the content of `f` in one step. Others can read it as before.
pub(crate) fn put(f: &Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    if !f.exists() {
        std::fs::write(f, "")?;
    }
    let who = std::fs::metadata(f)?.permissions();
    if who.readonly() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    sys::save(f, text)?;
    std::fs::set_permissions(f, who)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    const FILE: &str = "{\n  \"zeta\": 1,\n  \"permissions\": {\n    \"deny\": [ \"Read(./.env)\" ],\n    \"allow\": [\n      \"Bash(ls)\"\n    ]\n  },\n  \"alpha\": {\"x\":[1,2]}\n}\n";

    #[test]
    fn a_change_leaves_the_rest_of_the_file_alone() {
        let s = change(FILE, "allow", "Bash(\"a\")", true).unwrap();
        let want = FILE.replace(
            "\"Bash(ls)\"\n",
            "\"Bash(ls)\",\n      \"Bash(\\\"a\\\")\"\n",
        );
        assert_eq!(s, want);
        assert_eq!(change(&s, "allow", "Bash(\"a\")", false).unwrap(), FILE);
        let s = change(FILE, "allow", "Bash(ls)", false).unwrap();
        assert!(s.contains("\"allow\": []"), "{s}");
        assert_eq!(rules(&s, "deny").unwrap(), ["Read(./.env)"]);
    }

    #[test]
    fn missing_lists_and_files_are_made() {
        for text in [
            "",
            "  ",
            "{}",
            "{ }\n",
            "{\"a\":1}",
            "{\"permissions\":{}}",
            "{\"permissions\":null}",
            FILE,
        ] {
            let s = change(text, "ask", "Edit", true).unwrap();
            assert_eq!(rules(&s, "ask").unwrap(), ["Edit"], "{text} -> {s}");
            let keep = |t: &str| -> Vec<String> {
                let v: serde_json::Value = serde_json::from_str(t).unwrap_or_default();
                let o = v.as_object().cloned().unwrap_or_default();
                o.keys().filter(|k| *k != "permissions").cloned().collect()
            };
            assert_eq!(keep(&s), keep(text), "{s}");
        }
        assert_eq!(
            change("", "ask", "Edit", true).unwrap(),
            "{\n  \"permissions\": {\n    \"ask\": [\n      \"Edit\"\n    ]\n  }\n}\n"
        );
        for text in ["{", "[]", "{\"permissions\":[]}", "{\"a\":1,}"] {
            assert!(change(text, "ask", "Edit", true).is_err(), "{text}");
        }
    }

    #[test]
    fn deleting_a_rule_never_brings_it_back() {
        for now in [
            "",
            "{}",
            "{\"permissions\": null}",
            "{\"permissions\": {\"deny\": []}}",
        ] {
            let d = Scratch::new("perms-gone");
            let f = d.join("settings.json");
            std::fs::write(&f, FILE).unwrap();
            let mut p = Panel::open(0, d.path(), d.path());
            press(&mut p, KeyCode::Down);
            assert_eq!(p.rule().map(|r| r.0.as_str()), Some("Bash(ls)"));
            // another window took the list out in the meantime
            std::fs::write(&f, now).unwrap();
            press(&mut p, KeyCode::Char('d'));
            press(&mut p, KeyCode::Char('d'));
            assert_eq!(std::fs::read_to_string(&f).unwrap(), now);
        }
    }

    #[test]
    fn only_d_twice_deletes() {
        let d = Scratch::new("perms-keys");
        let f = d.join("settings.json");
        std::fs::write(&f, FILE).unwrap();
        let mut p = Panel::open(0, d.path(), d.path());
        press(&mut p, KeyCode::Down);
        for (k, m) in [
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Char('d'), KeyModifiers::CONTROL),
        ] {
            p.key(KeyEvent::new(k, m));
            p.key(KeyEvent::new(k, m));
            assert_eq!(std::fs::read_to_string(&f).unwrap(), FILE, "{k:?}");
        }
    }

    #[test]
    fn a_list_of_the_wrong_kind_is_named_with_its_line() {
        let text = |v: &str| format!("{{\n\n  \"permissions\": {{\n    \"allow\": {v}\n  }}\n}}\n");
        assert_eq!(change(&text("\"x\""), "allow", "Edit", true), Err(4));
        let s = change(&text("null"), "allow", "Edit", true).unwrap();
        assert_eq!(rules(&s, "allow").unwrap(), ["Edit"], "{s}");
        assert_eq!(rules("{\n1", "allow"), Err(2));
    }

    #[test]
    fn rules_are_checked_before_they_are_saved() {
        for r in [
            "Bash",
            "Bash(npm run *)",
            "mcp__srv__tool",
            "Read(~/a b/**)",
            "*",
        ] {
            assert_eq!(valid(0, &format!(" {r} ")).as_deref(), Ok(r));
        }
        for r in [
            "", "bash(ls)", "npm run", "Bash(ls", "Bash()", "Bash ls", "(ls)",
        ] {
            assert!(valid(0, r).is_err(), "{r}");
        }
        let d = Scratch::new("perms-dir");
        let p = d.path().to_string_lossy().to_string();
        assert_eq!(valid(FOLDERS, &format!("{p}/")), Ok(p.clone()));
        assert!(valid(FOLDERS, &format!("{p}/none")).is_err());
        assert!(valid(FOLDERS, "").is_err());
    }

    fn press(p: &mut Panel, k: KeyCode) -> bool {
        p.key(KeyEvent::new(k, KeyModifiers::NONE))
    }

    fn typed(p: &mut Panel, s: &str) {
        for c in s.chars() {
            press(p, KeyCode::Char(c));
        }
    }

    #[test]
    fn rules_are_added_shown_and_deleted_in_the_right_file() {
        let d = Scratch::new("perms");
        let (top, user) = (d.join("repo"), d.join("claude"));
        let cwd = top.join("sub");
        for x in [&cwd, &user, &top.join(".git/info")] {
            std::fs::create_dir_all(x).unwrap();
        }
        let own = if cfg!(windows) { &cwd } else { &top }.join(".claude/settings.local.json");
        std::fs::write(user.join("settings.json"), FILE).unwrap();
        let mut p = Panel::open(0, &cwd, &user);
        assert_eq!(p.rules[0], [("Bash(ls)".to_string(), 1)]);
        // a new one is for this project unless another file is picked
        press(&mut p, KeyCode::Enter);
        typed(&mut p, "Bash(a *)");
        press(&mut p, KeyCode::Enter);
        assert!(p.new.is_none(), "{:?}", p.note);
        assert_eq!(p.rule(), Some(&("Bash(a *)".to_string(), 0)));
        let text = std::fs::read_to_string(&own).unwrap();
        assert_eq!(rules(&text, "allow").unwrap(), ["Bash(a *)"]);
        if !cfg!(windows) {
            let git = std::fs::read_to_string(top.join(".git/info/exclude")).unwrap();
            assert_eq!(git, "**/.claude/settings.local.json\n");
        }
        // what is wrong is said, and the text stays
        press(&mut p, KeyCode::Char('a'));
        typed(&mut p, "bash");
        press(&mut p, KeyCode::Enter);
        assert!(p.new.is_some() && p.note.as_ref().is_some_and(|n| !n.0));
        press(&mut p, KeyCode::Esc);
        // the second press deletes, any other key does not
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Down);
        assert_eq!(p.rule().map(|r| r.0.as_str()), Some("Bash(ls)"));
        press(&mut p, KeyCode::Char('d'));
        assert!(
            press(&mut p, KeyCode::Esc),
            "esc only calls the deletion off"
        );
        press(&mut p, KeyCode::Char('d'));
        assert_eq!(
            std::fs::read_to_string(user.join("settings.json")).unwrap(),
            FILE
        );
        press(&mut p, KeyCode::Char('d'));
        let text = std::fs::read_to_string(user.join("settings.json")).unwrap();
        assert!(rules(&text, "allow").unwrap().is_empty() && p.rules[0].len() == 1);
        assert!(!press(&mut p, KeyCode::Esc));
    }

    #[test]
    fn a_broken_file_is_named_and_stays_as_it_is() {
        let d = Scratch::new("perms-bad");
        let f = d.join("settings.json");
        std::fs::write(&f, "{\n oops").unwrap();
        let mut p = Panel::open(2, d.path(), d.path());
        assert!(
            p.bad.len() == 1 && p.bad[0].contains("line 2"),
            "{:?}",
            p.bad
        );
        press(&mut p, KeyCode::Char('a'));
        typed(&mut p, "Edit");
        let i = p.files.iter().position(|x| x.path == f).unwrap();
        while p.new.as_ref().unwrap().to != i {
            press(&mut p, KeyCode::Tab);
        }
        press(&mut p, KeyCode::Enter);
        assert!(
            p.note
                .as_ref()
                .is_some_and(|n| !n.0 && n.1.contains("line 2"))
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\n oops");
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_file_stays_readable_for_others_and_an_error_is_shown() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new("perms-mode");
        let f = d.join("settings.json");
        std::fs::write(&f, "{}").unwrap();
        let mode = |p: &Path, m| std::fs::set_permissions(p, PermissionsExt::from_mode(m));
        mode(&f, 0o644).unwrap();
        put(&f, "{ }").unwrap();
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o644
        );
        mode(d.path(), 0o500).unwrap();
        let mut p = Panel::open(0, d.path(), d.path());
        p.add("Edit");
        press(&mut p, KeyCode::Enter);
        // root may write everywhere
        let told = p
            .note
            .as_ref()
            .is_some_and(|n| n.1.contains("no permission"));
        assert!(told || p.rules[0].len() == 1, "{:?}", p.note);
        mode(d.path(), 0o700).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_locked_file_stays_as_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new("perms-locked");
        let f = d.join("settings.json");
        std::fs::write(&f, "{}").unwrap();
        std::fs::set_permissions(&f, PermissionsExt::from_mode(0o444)).unwrap();
        let e = put(&f, "x").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{}");
    }

    #[test]
    fn a_worktree_uses_the_file_of_the_main_checkout() {
        let d = Scratch::new("perms-tree");
        let (main, tree) = (d.join("main"), d.join("tree"));
        std::fs::create_dir_all(main.join(".git/worktrees/tree")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        let link = format!("gitdir: {}/.git/worktrees/tree\n", main.display());
        std::fs::write(tree.join(".git"), link).unwrap();
        assert_eq!(root(&tree), if cfg!(windows) { tree } else { main });
        assert_eq!(root(d.path()), d.path());
    }
}
