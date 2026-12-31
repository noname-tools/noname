//! The code view: a file tree, tabs and a text editor that can be opened over any chat
//! with ctrl+e or `/code`, or on its own with `noname code [path]`.

pub mod buf;
pub mod diff;
pub mod hl;
pub mod lsp;
pub mod tree;
pub mod vim;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::pal::{BASE, CY, FA, FG, GR, L2, LI, MU, PE, RD, WH};
use crate::sys::Queue;
use crate::{K, Ke, M, st};
use buf::{Buf, Pos, col};
use diff::Mark;
use hl::{Carry, Tok};
use lsp::{Diag, Item, Lsp, Sev};
use tree::{Git, Hit, Tree};

/// Width of the file tree when it is shown.
const TREEW: u16 = 30;
/// How often open files are checked for changes on disk.
const POLL: Duration = Duration::from_millis(400);
/// How often the git marks are refreshed.
const GPOLL: Duration = Duration::from_secs(3);
/// How often edited files are sent to the language server.
const SYNC: Duration = Duration::from_millis(250);
/// Rows of the completion list.
const CROWS: usize = 8;

/// What the code view asks the app to do after a key.
#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    /// Nothing for the app to do.
    Stay,
    /// Go back to the chat.
    Close,
    /// Quit noname (only on its own, `noname code`).
    Quit,
    /// Put this text into the chat input and go back to the chat.
    Send(String),
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Focus {
    Tree,
    Edit,
}

enum Prompt {
    Open {
        q: String,
        hits: Vec<String>,
        sel: usize,
    },
    Find(String),
    Goto(String),
    Cmd(String),
    Grep {
        q: String,
        hits: Vec<Hit>,
        sel: usize,
    },
}

struct Comp {
    items: Vec<Item>,
    shown: Vec<usize>,
    sel: usize,
    at: Pos,
    /// File, revision and cursor the list was made for; it is void once one of them differs.
    of: (PathBuf, u64, Pos),
}

/// File, revision, cursor and selection a paste was asked for; it is void once one of them differs.
type Spot = (PathBuf, u64, Pos, Option<Pos>);

/// Git marks of a file and the buffer revision they were computed for.
type Marks = (u64, Vec<Option<Mark>>);

struct Snap {
    st: HashMap<PathBuf, Git>,
    branch: Option<String>,
    heads: HashMap<PathBuf, Vec<String>>,
}

/// State of the code view; it lives as long as noname runs, so files, cursors and the tree stay as they were.
pub struct Code {
    tree: Tree,
    tabs: Vec<Buf>,
    act: usize,
    focus: Focus,
    side: bool,
    prompt: Option<Prompt>,
    help: bool,
    msg: Option<(String, Instant)>,
    clip: String,
    /// The system clipboard on its way for ctrl+v, and where it goes.
    crx: Option<(Receiver<crate::img::Clip>, Spot)>,
    files: Option<Vec<String>>,
    frx: Option<Receiver<Vec<String>>>,
    git: HashMap<PathBuf, Git>,
    grx: Option<Receiver<Snap>>,
    branch: Option<String>,
    heads: HashMap<PathBuf, Vec<String>>,
    gm: std::cell::RefCell<HashMap<PathBuf, Marks>>,
    srx: Option<Receiver<Result<Vec<Hit>, String>>>,
    /// Why the last project search could not run.
    serr: String,
    ls: bool,
    servers: HashMap<&'static str, Lsp>,
    nols: HashSet<&'static str>,
    sent: HashMap<PathBuf, u64>,
    stime: Instant,
    diags: HashMap<PathBuf, Vec<Diag>>,
    comp: Option<Comp>,
    jumps: Vec<(PathBuf, Pos)>,
    /// Where a definition was asked for, until the next key, paste or click.
    asked: Option<(PathBuf, Pos)>,
    tsel: Option<usize>,
    /// The first tab in view.
    tab0: std::cell::Cell<usize>,
    trust: bool,
    vim: Option<vim::Vim>,
    keep: bool,
    last: String,
    sf: String,
    gt: Option<Instant>,
    pt: Instant,
    last_q: String,
    confirm: Option<&'static str>,
    solo: bool,
    view: (usize, usize),
    hits: Hits,
    hc: std::cell::RefCell<HashMap<PathBuf, Vec<Carry>>>,
    /// Writes the saved tabs, so that their fsync never holds up the window.
    disk: Queue,
    /// Why one of those writes failed.
    errs: (Sender<std::io::Error>, Receiver<std::io::Error>),
}

impl Drop for Code {
    fn drop(&mut self) {
        self.disk.wait(Duration::from_secs(2));
    }
}

/// Clears `r` and draws a framed panel titled `t`; returns the area inside the frame.
fn panel(f: &mut Frame, r: Rect, t: &str) -> Rect {
    use ratatui::widgets::{Block, BorderType, Clear};
    f.render_widget(Clear, r);
    let b = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(st(FA()))
        .title(ratatui::text::Span::styled(
            format!(" {t} "),
            st(LI()).add_modifier(Modifier::BOLD),
        ))
        .style(Style::new().bg(BASE()));
    let inner = b.inner(r);
    f.render_widget(b, r);
    inner
}

#[derive(Default, Clone, Copy)]
struct Hits {
    tree: Rect,
    tabs: Rect,
    text: Rect,
    gut: u16,
}

impl Code {
    /// A code view rooted at `root`; `solo` means it runs without a chat (`noname code`).
    pub fn new(root: &Path, solo: bool) -> Code {
        let root =
            crate::sys::unverbatim(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
        Code {
            tree: Tree::new(&root),
            tabs: Vec::new(),
            act: 0,
            focus: Focus::Tree,
            side: true,
            prompt: None,
            help: false,
            msg: None,
            clip: String::new(),
            crx: None,
            files: None,
            frx: None,
            git: HashMap::new(),
            grx: None,
            branch: None,
            heads: HashMap::new(),
            gm: std::cell::RefCell::new(HashMap::new()),
            srx: None,
            serr: String::new(),
            ls: true,
            servers: HashMap::new(),
            nols: HashSet::new(),
            sent: HashMap::new(),
            stime: Instant::now(),
            diags: HashMap::new(),
            comp: None,
            jumps: Vec::new(),
            asked: None,
            tsel: None,
            tab0: Default::default(),
            trust: lsp::trusted(&root),
            vim: None,
            keep: false,
            last: String::new(),
            sf: state_file(),
            gt: None,
            pt: Instant::now(),
            last_q: String::new(),
            confirm: None,
            solo,
            view: (1, 1),
            hits: Hits::default(),
            hc: std::cell::RefCell::new(HashMap::new()),
            disk: Queue::new(),
            errs: channel(),
        }
    }

    /// The user went back to the chat, so nothing they asked for here may move them or paste
    /// any more.
    pub fn leave(&mut self) {
        self.asked = None;
        // a paste on the way back would come before the reload of a file changed meanwhile
        self.crx = None;
    }

    /// Opens the file at `p` in a tab, or switches to its tab when it is already open. Returns
    /// `false`, and says why, when the file cannot be opened.
    pub fn open(&mut self, p: &Path) -> bool {
        self.confirm = None;
        let p = crate::sys::unverbatim(p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
        if let Some(i) = self.tabs.iter().position(|b| b.path == p) {
            self.act = i;
        } else {
            match Buf::open(&p) {
                Ok(b) => {
                    self.tabs.push(b);
                    self.act = self.tabs.len() - 1;
                    if self.tabs[self.act].ro {
                        self.say("not valid UTF-8, opened read-only");
                    } else if std::fs::metadata(&p).is_ok_and(|m| m.permissions().readonly()) {
                        self.say("this file is read-only, changes to it cannot be saved");
                    }
                }
                Err(e) => {
                    self.say(format!("cannot open {}: {e}", self.rel(&p)));
                    return false;
                }
            }
        }
        self.focus = Focus::Edit;
        self.tree.reveal(&p);
        true
    }

    /// Whether the text cursor is drawn as a bar (typing) rather than a block (vim's normal and visual modes).
    pub fn bar(&self) -> bool {
        self.vim
            .as_ref()
            .is_none_or(|v| v.mode == vim::Mode::Insert)
    }

    /// Shows `m` in the status line for a few seconds.
    pub fn say(&mut self, m: impl Into<String>) {
        self.msg = Some((m.into(), Instant::now()));
    }

    fn rel(&self, p: &Path) -> String {
        p.strip_prefix(&self.tree.root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    }

    fn cur(&mut self) -> Option<&mut Buf> {
        self.tabs.get_mut(self.act)
    }

    /// Whether any open file has unsaved changes.
    pub fn dirty(&self) -> bool {
        self.tabs.iter().any(|b| b.dirty)
    }

    /// Checks open files for changes on disk and refreshes the git marks; call it every frame.
    pub fn tick(&mut self) {
        if let Some(rx) = &self.grx
            && let Ok(m) = rx.try_recv()
        {
            self.git = m.st;
            self.branch = m.branch;
            if self.heads != m.heads {
                self.heads = m.heads;
                self.gm.borrow_mut().clear();
            }
            self.grx = None;
        }
        if let Some(rx) = &self.srx
            && let Ok(v) = rx.try_recv()
        {
            if let Some(Prompt::Grep { hits, sel, .. }) = &mut self.prompt {
                (*hits, self.serr) = match v {
                    Ok(v) => (v, String::new()),
                    Err(e) => (vec![], e),
                };
                *sel = 0;
            }
            self.srx = None;
        }
        if let Some(rx) = &self.frx
            && let Ok(v) = rx.try_recv()
        {
            self.frx = None;
            self.files = Some(v);
            if matches!(self.prompt, Some(Prompt::Open { .. })) {
                self.requery();
            }
        }
        if let Some((rx, _)) = &self.crx {
            match rx.try_recv() {
                Ok(c) => self.clipped(c),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.crx = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let (was, asked) = (self.tree.sel, self.tree.loading());
        let first = self.tree.rows.get(self.tree.top).map(|r| r.path.clone());
        if self.tree.poll() {
            if asked {
                // the selection may have moved, so the tree scrolls to it again
                self.tsel = None;
            } else if self.tsel == Some(was) {
                // what other programs add or remove above must not scroll the view; at the very top
                // a new first row is to be seen
                if self.tree.top > 0 {
                    let kept = first.and_then(|p| self.tree.rows.iter().position(|r| r.path == p));
                    // the first row itself is gone: go by how far the selection moved
                    self.tree.top =
                        kept.unwrap_or((self.tree.top + self.tree.sel).saturating_sub(was));
                }
                self.tsel = Some(self.tree.sel);
            }
        }
        if let Ok(e) = self.errs.1.try_recv() {
            self.say(format!("tabs not saved: {}", crate::sys::why(&e)));
        }
        if self.grx.is_none() && self.gt.is_none_or(|t| t.elapsed() >= GPOLL) {
            self.gt = Some(Instant::now());
            let (tx, rx) = channel();
            let root = self.tree.root.clone();
            let trust = self.trust;
            let open: Vec<PathBuf> = self.tabs.iter().map(|b| b.path.clone()).collect();
            std::thread::spawn(move || {
                let heads = open
                    .into_iter()
                    .filter_map(|p| tree::head(&p).map(|h| (p, h)))
                    .collect();
                let snap = Snap {
                    st: tree::status(&root, trust),
                    branch: tree::branch(&root),
                    heads,
                };
                let _ = tx.send(snap);
            });
            self.grx = Some(rx);
            self.tree.refresh();
        }
        self.lsp_tick();
        if self.pt.elapsed() < POLL {
            return;
        }
        self.pt = Instant::now();
        let h = self.view.0;
        let mut said = None;
        for (i, b) in self.tabs.iter_mut().enumerate() {
            if !b.disk_changed() {
                continue;
            }
            if b.dirty {
                if !b.stale {
                    b.stale = true;
                    said = Some(format!(
                        "{} changed on disk  ·  ctrl+r loads it and drops your edits",
                        b.path
                            .file_name()
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_default()
                    ));
                }
            } else if b.reload() {
                if let Some((a, _)) = b.chg
                    && i == self.act
                    && (a < b.top || a >= b.top + h)
                {
                    b.top = a.saturating_sub(h / 3);
                }
                b.clamp();
                said = Some(format!(
                    "{} changed on disk, reloaded",
                    b.path
                        .file_name()
                        .map(|n| n.to_string_lossy())
                        .unwrap_or_default()
                ));
            }
        }
        if let Some(m) = said {
            self.say(m);
        }
        if self.keep {
            self.persist();
        }
    }

    /// Loads the tabs, cursors and open folders saved for this folder and whether vim keys were on,
    /// and keeps saving them from now on.
    pub fn restore(&mut self) {
        self.keep = true;
        let all = match std::fs::read_to_string(&self.sf) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.say(format!("saved tabs not loaded: {e}"));
                return;
            }
        };
        let all: serde_json::Value = match serde_json::from_str(&all) {
            Ok(v) => v,
            Err(e) => {
                self.say(format!("saved tabs not loaded: {e}"));
                return;
            }
        };
        if all["vim"].as_bool() == Some(true) {
            self.vim = Some(vim::Vim::new());
        }
        let root = self.tree.root.to_string_lossy();
        // older versions saved Windows paths with the prefix of resolved paths
        let v = all["roots"]
            .get(root.as_ref())
            .unwrap_or(&all["roots"][format!(r"\\?\{root}")]);
        let saved = |s: &str| crate::sys::unverbatim(PathBuf::from(s));
        let num = |x: &serde_json::Value| {
            x.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0)
        };
        if let Some(open) = v["open"].as_array() {
            self.tree
                .set_opened(open.iter().filter_map(|p| p.as_str()).map(saved));
        }
        for t in v["tabs"].as_array().into_iter().flatten() {
            let Some(p) = t["path"].as_str().map(saved) else {
                continue;
            };
            if !p.is_file() || self.tabs.iter().any(|b| b.path == p) {
                continue;
            }
            match Buf::open(&p) {
                Ok(mut b) => {
                    b.goto((num(&t["y"]), num(&t["x"])));
                    b.top = num(&t["top"]).min(b.l.len().saturating_sub(1));
                    self.tabs.push(b);
                }
                Err(e) => self.say(format!("cannot open {}: {e}", self.rel(&p))),
            }
        }
        if !self.tabs.is_empty() {
            self.act = num(&v["act"]).min(self.tabs.len() - 1);
            self.focus = Focus::Edit;
            self.side = v["side"].as_bool().unwrap_or(true);
            let p = self.tabs[self.act].path.clone();
            self.tree.reveal(&p);
        }
        self.last = self.snapshot().to_string();
    }

    fn snapshot(&self) -> serde_json::Value {
        let tabs: Vec<serde_json::Value> = self
            .tabs
            .iter()
            .map(|b| serde_json::json!({"path": b.path, "y": b.cur.0, "x": b.cur.1, "top": b.top}))
            .collect();
        serde_json::json!({
            "vim": self.vim.is_some(),
            "view": {"tabs": tabs, "act": self.act, "side": self.side, "open": self.tree.opened()},
        })
    }

    fn persist(&mut self) {
        let snap = self.snapshot();
        let s = snap.to_string();
        if s == self.last {
            return;
        }
        self.last = s;
        let f = self.sf.clone();
        let root = self.tree.root.to_string_lossy().into_owned();
        let tx = self.errs.0.clone();
        self.disk.run(move || {
            if let Err(e) = write_state(&f, &root, &snap) {
                // nobody receives once the view is gone, and then there is no status line either
                let _ = tx.send(e);
            }
        });
    }

    /// Tells the view the size of the screen it gets, so scrolling keeps the cursor visible.
    pub fn fit(&mut self, w: u16, h: u16) {
        let tw = if self.side { TREEW.min(w / 3) } else { 0 };
        let rows = usize::from(h.saturating_sub(2));
        let n = self.tabs.get(self.act).map_or(1, |b| b.l.len());
        let gut = n.to_string().len() + 3;
        let cols = usize::from(w.saturating_sub(tw)).saturating_sub(gut + 1);
        self.view = (rows.max(1), cols.max(1));
    }

    fn lsp_tick(&mut self) {
        if !self.ls {
            return;
        }
        let due = self.stime.elapsed() >= SYNC;
        for b in &self.tabs {
            let lang = b.lang.name;
            if self.nols.contains(lang) {
                continue;
            }
            if !self.servers.contains_key(lang) {
                let Some(cmd) = lsp::server(lang) else {
                    self.nols.insert(lang);
                    continue;
                };
                if !self.trust && lsp::needs_trust(cmd[0]) {
                    self.nols.insert(lang);
                    self.msg = Some((
                        format!(
                            "{} would run this project's code  ·  ctrl+k trusts the folder",
                            cmd[0]
                        ),
                        Instant::now(),
                    ));
                    continue;
                }
                match Lsp::start(&cmd, &self.tree.root) {
                    Ok(l) => {
                        self.servers.insert(lang, l);
                    }
                    Err(e) => {
                        self.nols.insert(lang);
                        self.msg = Some((format!("{} did not start: {e}", cmd[0]), Instant::now()));
                        continue;
                    }
                }
            }
            if self.sent.get(&b.path) == Some(&b.rev) || (!due && self.sent.contains_key(&b.path)) {
                continue;
            }
            if let Some(l) = self.servers.get_mut(lang) {
                if let Err(e) = l.sync(&b.path, lang, &b.l) {
                    self.msg = Some((
                        format!("language server: {}", crate::sys::why(&e)),
                        Instant::now(),
                    ));
                }
                self.sent.insert(b.path.clone(), b.rev);
                self.stime = Instant::now();
            }
        }
        let mut ev = Vec::new();
        let mut gone = Vec::new();
        for (lang, l) in &mut self.servers {
            ev.extend(l.poll());
            if l.dead() {
                gone.push(*lang);
            }
        }
        for lang in gone {
            self.servers.remove(lang);
            self.nols.insert(lang);
            self.sent.retain(|p, _| {
                self.tabs
                    .iter()
                    .any(|b| &b.path == p && b.lang.name != lang)
            });
        }
        for e in ev {
            match e {
                lsp::Event::Diags(p, d) => {
                    self.diags.insert(p, d);
                }
                lsp::Event::Items(p, at, line, items) => self.got_items(&p, at, &line, items),
                lsp::Event::Def(p, at, from) => self.got_def(&p, at, &from),
                lsp::Event::Note(m) => self.say(m),
            }
        }
    }

    fn server(&mut self) -> Option<(&mut Lsp, &Buf)> {
        let b = self.tabs.get(self.act)?;
        let l = self.servers.get_mut(b.lang.name)?;
        if self.sent.get(&b.path) != Some(&b.rev) {
            if let Err(e) = l.sync(&b.path, b.lang.name, &b.l) {
                self.msg = Some((
                    format!("language server: {}", crate::sys::why(&e)),
                    Instant::now(),
                ));
                return None;
            }
            self.sent.insert(b.path.clone(), b.rev);
        }
        Some((l, b))
    }

    fn ask_items(&mut self) {
        if let Some((l, b)) = self.server()
            && let Err(e) = l.complete(&b.path, b.cur)
        {
            self.say(format!("language server: {}", crate::sys::why(&e)));
        }
    }

    fn word_start(b: &Buf) -> Pos {
        let (y, x) = b.cur;
        let n = b.l[y]
            .chars()
            .take(x)
            .collect::<Vec<_>>()
            .iter()
            .rev()
            .take_while(|c| c.is_alphanumeric() || **c == '_')
            .count();
        (y, x - n)
    }

    /// Shows the answer to a request made at `at`, when `line` was the text of that line.
    fn got_items(&mut self, p: &Path, at: Pos, line: &str, items: Vec<Item>) {
        let Some(b) = self.tabs.get(self.act) else {
            return;
        };
        if b.path != p || b.cur.0 != at.0 || b.cur.1 < at.1 || items.is_empty() {
            return;
        }
        let was: Vec<char> = line.chars().collect();
        let now: Vec<char> = b.l[at.0].chars().collect();
        // only more of the word may have been typed since, or accepting would replace other text
        let typed = now.get(at.1..b.cur.1);
        if !typed.is_some_and(|t| t.iter().all(|c| c.is_alphanumeric() || *c == '_'))
            || was.get(..at.1) != now.get(..at.1)
            || was.get(at.1..) != now.get(b.cur.1..)
        {
            return;
        }
        let ws = Code::word_start(b);
        self.comp = Some(Comp {
            items,
            shown: Vec::new(),
            sel: 0,
            at: ws,
            of: (b.path.clone(), b.rev, b.cur),
        });
        self.refilter();
    }

    fn refilter(&mut self) {
        let Some(b) = self.tabs.get(self.act) else {
            self.comp = None;
            return;
        };
        let Some(c) = &mut self.comp else {
            return;
        };
        if b.cur.0 != c.at.0 || b.cur.1 < c.at.1 {
            self.comp = None;
            return;
        }
        let pre: String = b.l[b.cur.0]
            .chars()
            .skip(c.at.1)
            .take(b.cur.1 - c.at.1)
            .collect();
        let lp = pre.to_lowercase();
        let mut v: Vec<(i64, usize)> = c
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                let f = it.filter.to_lowercase();
                if f.starts_with(&lp) {
                    Some((1, i))
                } else {
                    tree::score(&f, &lp).map(|_| (0, i))
                }
            })
            .collect();
        let items = &c.items;
        v.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| items[a.1].sort.cmp(&items[b.1].sort))
                .then(a.1.cmp(&b.1))
        });
        c.shown = v.into_iter().map(|x| x.1).collect();
        c.sel = 0;
        c.of = (b.path.clone(), b.rev, b.cur);
        if c.shown.is_empty() || (c.shown.len() == 1 && c.items[c.shown[0]].text == pre) {
            self.comp = None;
        }
    }

    /// The completion list, unless the tab, its text or the cursor changed since it was made.
    fn fresh(&self) -> Option<&Comp> {
        let b = self.tabs.get(self.act)?;
        self.comp
            .as_ref()
            .filter(|c| c.of.0 == b.path && (c.of.1, c.of.2) == (b.rev, b.cur))
    }

    fn accept(&mut self) {
        let Some(c) = self.comp.take() else {
            return;
        };
        let Some(&i) = c.shown.get(c.sel) else {
            return;
        };
        let it = &c.items[i];
        let (from, past) = it.over.unwrap_or((c.at.1, 0));
        if let Some(b) = self.cur() {
            let (y, x) = b.cur;
            let end = (x + past).min(b.len(y));
            b.splice((y, from.min(x)), (y, end), &it.text);
        }
        self.follow();
    }

    fn ckey(&mut self, k: &Ke) -> bool {
        if self.fresh().is_none() {
            self.comp = None;
        }
        let Some(c) = &mut self.comp else {
            return false;
        };
        let n = c.shown.len().max(1);
        match k.code {
            K::Up => c.sel = (c.sel + n - 1) % n,
            K::Down => c.sel = (c.sel + 1) % n,
            K::PageUp => c.sel = c.sel.saturating_sub(CROWS),
            K::PageDown => c.sel = (c.sel + CROWS).min(n - 1),
            K::Tab | K::Enter => self.accept(),
            K::Esc => self.comp = None,
            _ => return false,
        }
        true
    }

    fn typed(&mut self, ch: char) {
        let Some(b) = self.tabs.get(self.act) else {
            return;
        };
        let before: Vec<char> = b.l[b.cur.0].chars().take(b.cur.1).collect();
        let trig = ch == '.'
            || (ch == ':' && before.len() >= 2 && before[before.len() - 2] == ':')
            || (ch == '>' && before.len() >= 2 && before[before.len() - 2] == '-');
        let ident = ch.is_alphanumeric() || ch == '_';
        if trig {
            self.comp = None;
            self.ask_items();
        } else if ident {
            let ws = Code::word_start(b);
            if b.cur.1 - ws.1 >= 2 || self.comp.is_some() {
                self.refilter();
                self.ask_items();
            }
        } else {
            self.comp = None;
        }
    }

    fn trust_root(&mut self) {
        if self.trust {
            if let Err(e) = lsp::untrust(&self.tree.root) {
                self.say(format!("still trusted: {e}"));
                return;
            }
            self.trust = false;
            self.servers.clear();
            self.nols.clear();
            self.sent.clear();
            self.diags.clear();
            self.comp = None;
            self.say("folder no longer trusted  ·  language servers stopped");
            return;
        }
        if let Err(e) = lsp::trust(&self.tree.root) {
            self.say(format!("not trusted: {e}"));
            return;
        }
        self.trust = true;
        self.servers.clear();
        self.nols.clear();
        self.sent.clear();
        self.say("folder trusted  ·  language servers start");
    }

    fn center(&mut self) {
        let h = self.view.0;
        if let Some(b) = self.cur()
            && (b.cur.0 < b.top || b.cur.0 >= b.top + h)
        {
            b.top = b.cur.0.saturating_sub(h / 3);
        }
        self.follow();
    }

    fn next_diag(&mut self) {
        let Some(b) = self.tabs.get(self.act) else {
            return;
        };
        let Some(ds) = self.diags.get(&b.path).filter(|d| !d.is_empty()) else {
            self.say("no problems in this file");
            return;
        };
        let mut v: Vec<&Diag> = ds.iter().collect();
        v.sort_by_key(|d| d.a);
        let worst = v.iter().map(|d| d.sev).min().unwrap_or(Sev::Info);
        let v: Vec<&Diag> = v.into_iter().filter(|d| d.sev == worst).collect();
        let d = v
            .iter()
            .find(|d| d.a > b.cur)
            .or(v.first())
            .map(|d| (*d).clone());
        if let Some(d) = d {
            if let Some(b) = self.cur() {
                b.goto(d.a);
            }
            self.center();
        }
    }

    fn definition(&mut self) {
        match self.server() {
            Some((l, b)) => {
                let asked = (b.path.clone(), b.cur);
                if let Err(e) = l.definition(&b.path, b.cur) {
                    self.say(format!("language server: {}", crate::sys::why(&e)));
                }
                self.asked = Some(asked);
            }
            None => self.say("no language server for this file"),
        }
    }

    /// Jumps to a definition, unless keys or clicks came in since it was asked for: they were
    /// meant for the file on screen.
    fn got_def(&mut self, p: &Path, at: Pos, from: &(PathBuf, Pos)) {
        if self.asked.take_if(|a| a == from).is_none() {
            return;
        }
        let here = self.tabs.get(self.act).map(|b| (b.path.clone(), b.cur));
        if !self.open(p) {
            return;
        }
        self.jumps.extend(here);
        if let Some(b) = self.cur() {
            b.goto(at);
        }
        self.center();
    }

    fn back(&mut self) {
        if let Some((p, at)) = self.jumps.pop() {
            if !self.open(&p) {
                return;
            }
            if let Some(b) = self.cur() {
                b.goto(at);
            }
            self.center();
        }
    }

    fn marks(&self, b: &Buf) -> Vec<Option<Mark>> {
        let Some(h) = self.heads.get(&b.path) else {
            return Vec::new();
        };
        let mut gm = self.gm.borrow_mut();
        if let Some((r, m)) = gm.get(&b.path)
            && *r == b.rev
        {
            return m.clone();
        }
        let m = diff::marks(h, &b.l);
        gm.insert(b.path.clone(), (b.rev, m.clone()));
        m
    }

    /// Fills in git marks, diagnostics and a completion list without git or a language server, for `--dump` screenshots.
    pub fn demo(&mut self) {
        let Some(b) = self.tabs.get(self.act) else {
            return;
        };
        let (p, y) = (b.path.clone(), b.cur.0);
        let at = (y.saturating_sub(40)..y)
            .rev()
            .find_map(|k| {
                b.l[k]
                    .find(".chars()")
                    .map(|i| (k, b.l[k][..i].chars().count() + 1))
            })
            .unwrap_or((y, b.len(y)));
        let y = at.0.saturating_sub(14);
        if b.l.len() <= y + 12 {
            return;
        }
        let mut h = b.l.clone();
        h[y] = format!("{} // old", h[y]);
        h.insert(y + 3, "    removed();".into());
        h.remove(y + 5);
        self.heads.insert(p.clone(), h);
        self.branch = Some("code-view".into());
        let e = y + 8;
        let ind = b.l[e].len() - b.l[e].trim_start().len();
        let w = y + 12;
        let wi = b.l[w].len() - b.l[w].trim_start().len();
        self.diags.insert(
            p.clone(),
            vec![
                Diag {
                    a: (e, ind),
                    b: (e, b.len(e)),
                    sev: Sev::Error,
                    msg: "mismatched types: expected `Carry`, found `bool`".into(),
                },
                Diag {
                    a: (w, wi),
                    b: (w, b.len(w)),
                    sev: Sev::Warn,
                    msg: "unused variable".into(),
                },
            ],
        );
        let it = |l: &str, d: &str| Item {
            label: l.into(),
            detail: d.into(),
            text: l.into(),
            filter: l.into(),
            sort: String::new(),
            over: None,
        };
        let Some(b) = self.cur() else {
            return;
        };
        b.goto((e, ind + 2));
        b.goto((at.0, at.1 + 2));
        let of = (p, b.rev, b.cur);
        self.comp = Some(Comp {
            items: vec![
                it("chars", "fn(&self) -> Chars<'_>"),
                it("char_indices", "fn(&self) -> CharIndices<'_>"),
                it("contains", "fn(&self, pat: P) -> bool"),
                it("clone", "fn(&self) -> Self"),
            ],
            shown: vec![0, 1, 2, 3],
            sel: 0,
            at,
            of,
        });
    }

    fn follow(&mut self) {
        let (h, w) = self.view;
        if let Some(b) = self.cur() {
            b.follow(h, w);
        }
    }

    /// Inserts pasted text at the cursor, or into the open prompt.
    pub fn paste(&mut self, s: &str) {
        self.confirm = None;
        self.asked = None;
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        if let Some(p) = &mut self.prompt {
            let one = s.lines().next().unwrap_or("");
            match p {
                Prompt::Open { q, .. }
                | Prompt::Find(q)
                | Prompt::Goto(q)
                | Prompt::Cmd(q)
                | Prompt::Grep { q, .. } => q.push_str(one),
            }
            self.requery();
            return;
        }
        if self.focus == Focus::Edit {
            if let Some(b) = self.cur() {
                b.insert(&s);
            }
            self.follow();
        }
    }

    /// Where a paste goes now, if the keys go to a file.
    fn spot(&self) -> Option<Spot> {
        if self.prompt.is_some() || self.focus != Focus::Edit {
            return None;
        }
        let b = self.tabs.get(self.act)?;
        Some((b.path.clone(), b.rev, b.cur, b.anc))
    }

    /// Reads the clipboard with `f` on a thread, so a clipboard tool that hangs does not freeze the
    /// editor. An answer that comes at once is pasted before the next key, a later one by `tick`.
    fn clipbg(&mut self, f: fn() -> crate::img::Clip) {
        if self.crx.is_some() {
            return;
        }
        let Some(to) = self.spot() else { return };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            // a failed send means the paste was dropped: the editor is gone or was left
            let _ = tx.send(f());
        });
        let now = rx.recv_timeout(Duration::from_millis(150));
        self.crx = Some((rx, to));
        if let Ok(c) = now {
            self.clipped(c);
        }
    }

    /// Pastes what the clipboard brought, unless the place ctrl+v was pressed at is gone.
    fn clipped(&mut self, c: crate::img::Clip) {
        let Some((_, to)) = self.crx.take() else {
            return;
        };
        let t = match c {
            crate::img::Clip::Text(t) => t,
            crate::img::Clip::NoText => return self.say(crate::img::NO_TEXT),
            _ => self.clip.clone(),
        };
        if t.is_empty() {
            if let Some(m) = crate::img::trouble() {
                self.say(m);
            }
        } else if self.spot() == Some(to) {
            self.paste(&t);
        } else {
            self.say("the clipboard was slow and the cursor moved on  ·  ctrl+v pastes here");
        }
    }

    fn requery(&mut self) {
        if let Some(Prompt::Grep { q, hits, .. }) = &mut self.prompt {
            if q.chars().count() < 2 {
                hits.clear();
                self.serr.clear();
                self.srx = None;
                return;
            }
            let (tx, rx) = channel();
            let (root, q) = (self.tree.root.clone(), q.clone());
            std::thread::spawn(move || {
                let _ = tx.send(tree::grep(&root, &q));
            });
            self.srx = Some(rx);
            return;
        }
        if let Some(Prompt::Open { q, hits, sel }) = &mut self.prompt {
            let Some(fs) = &self.files else {
                hits.clear();
                return;
            };
            let mut v: Vec<(i64, &String)> = fs
                .iter()
                .filter_map(|f| tree::score(f, q).map(|s| (s, f)))
                .collect();
            v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
            *hits = v.into_iter().take(200).map(|(_, f)| f.clone()).collect();
            *sel = 0;
        }
    }

    /// Handles a key and says what the app should do next.
    pub fn key(&mut self, k: Ke) -> Out {
        let ct = k.modifiers.contains(M::CONTROL);
        let sh = k.modifiers.contains(M::SHIFT);
        let al = k.modifiers.contains(M::ALT);
        self.asked = None;
        let asked = match k.code {
            K::Char('w') if ct => Some("close"),
            K::Char('q') if ct => Some("quit"),
            K::Char('s') if ct => Some("save"),
            _ => None,
        };
        if self.confirm != asked {
            self.confirm = None;
        }
        if self.help {
            self.help = false;
            return Out::Stay;
        }
        if matches!(self.prompt, Some(Prompt::Cmd(_))) && k.code == K::Enter {
            let Some(Prompt::Cmd(q)) = self.prompt.take() else {
                return Out::Stay;
            };
            return self.ex(q.trim());
        }
        if self.prompt.is_some() {
            self.pkey(k);
            return Out::Stay;
        }
        if self.focus == Focus::Edit && self.ckey(&k) {
            return Out::Stay;
        }
        if k.code == K::F(2) {
            self.vim = if self.vim.is_some() {
                None
            } else {
                Some(vim::Vim::new())
            };
            if let Some(b) = self.cur() {
                b.vline = false;
                b.vchar = false;
            }
            self.say(if self.vim.is_some() {
                "vim keys on  ·  f2 turns them off"
            } else {
                "vim keys off"
            });
            return Out::Stay;
        }
        if self.focus == Focus::Edit
            && let Some(o) = self.vkey(&k)
        {
            return o;
        }
        match k.code {
            K::F(1) => self.help = true,
            K::F(8) => self.next_diag(),
            K::F(12) => self.definition(),
            K::Char('o') if ct => self.back(),
            K::Char('k') if ct => self.trust_root(),
            K::Char(' ') if ct && self.focus == Focus::Edit => self.ask_items(),
            K::Char('t') if ct => {
                self.prompt = Some(Prompt::Grep {
                    q: String::new(),
                    hits: Vec::new(),
                    sel: 0,
                });
            }
            K::Char('q') if ct => {
                if self.solo && self.dirty() && self.confirm != Some("quit") {
                    self.confirm = Some("quit");
                    self.say("unsaved changes  ·  ctrl+q again quits without saving");
                    return Out::Stay;
                }
                return if self.solo { Out::Quit } else { Out::Close };
            }
            K::Esc if !self.solo && self.focus == Focus::Tree => return Out::Close,
            K::Char('b') if ct => {
                self.side = !self.side || self.tabs.is_empty();
                self.focus = if self.side { Focus::Tree } else { Focus::Edit };
            }
            K::Char('p') if ct => {
                self.prompt = Some(Prompt::Open {
                    q: String::new(),
                    hits: Vec::new(),
                    sel: 0,
                });
                self.files = None;
                let root = self.tree.root.clone();
                self.frx = Some(crate::job(move || tree::files(&root)));
            }
            K::Char('f') if ct && !self.tabs.is_empty() => {
                self.prompt = Some(Prompt::Find(self.last_q.clone()));
            }
            K::Char('g') if ct && !self.tabs.is_empty() => {
                self.prompt = Some(Prompt::Goto(String::new()));
            }
            K::Char('w') if ct => self.close_tab(),
            K::PageUp if ct => self.cycle(/* fwd = */ false),
            K::PageDown if ct => self.cycle(/* fwd = */ true),
            K::Char(',') if al => self.cycle(/* fwd = */ false),
            K::Char('.') if al => self.cycle(/* fwd = */ true),
            K::Char('s') if ct => self.save(),
            K::Char('r') if ct => self.reload(),
            K::Char('l') if ct && !self.solo => {
                if let Some(t) = self.snippet() {
                    return Out::Send(t);
                }
            }
            _ => match self.focus {
                Focus::Tree => self.tkey(k),
                Focus::Edit => self.ekey(k, ct, sh, al),
            },
        }
        Out::Stay
    }

    fn vkey(&mut self, k: &Ke) -> Option<Out> {
        let h = self.view.0;
        let v = self.vim.as_mut()?;
        let b = self.tabs.get_mut(self.act)?;
        match v.key(b, k, h) {
            vim::Act::Pass => return None,
            vim::Act::Done => {}
            vim::Act::Find => self.prompt = Some(Prompt::Find(String::new())),
            vim::Act::Cmd => self.prompt = Some(Prompt::Cmd(String::new())),
            vim::Act::Again(fwd) => {
                let q = self.last_q.clone();
                let found = !q.is_empty() && b.find(&q, fwd);
                b.anc = None;
                if !found {
                    self.msg = Some((format!("not found: {q}"), Instant::now()));
                }
            }
            vim::Act::Yank(t) => {
                crate::copy(&t);
                self.clip = t;
            }
            vim::Act::Paste(after) => {
                let t = self.clip.clone();
                vim::paste(b, &t, after);
            }
            vim::Act::Over { times, yank } => match v.over(b, &self.clip, times) {
                Some(old) if yank && !old.is_empty() => {
                    crate::copy(&old);
                    self.clip = old;
                }
                Some(_) => {}
                None if self.clip.is_empty() => {
                    self.msg = Some(("nothing in the register to paste".into(), Instant::now()));
                }
                None => {}
            },
        }
        self.comp = None;
        self.follow();
        Some(Out::Stay)
    }

    fn ex(&mut self, q: &str) -> Out {
        if let Ok(n) = q.parse::<usize>() {
            if let Some(b) = self.cur() {
                b.goto((n.saturating_sub(1), 0));
            }
            self.center();
            return Out::Stay;
        }
        let dirty = self.tabs.get(self.act).is_some_and(|b| b.dirty);
        let last = |c: &Code| {
            if c.tabs.is_empty() {
                if c.solo { Out::Quit } else { Out::Close }
            } else {
                Out::Stay
            }
        };
        match q {
            "w" => self.save(),
            "wq" | "x" => {
                self.save();
                if self.tabs.get(self.act).is_some_and(|b| !b.dirty) {
                    self.confirm = Some("close");
                    self.close_tab();
                    return last(self);
                }
            }
            "q" if dirty => self.say("unsaved changes  ·  :w saves, :q! drops them"),
            "q" | "q!" => {
                self.confirm = Some("close");
                self.close_tab();
                return last(self);
            }
            "qa" if self.dirty() => self.say("unsaved changes  ·  :qa! drops them"),
            "qa" | "qa!" => return if self.solo { Out::Quit } else { Out::Close },
            "e!" => self.reload(),
            "" => {}
            _ => self.say(format!("unknown command: {q}")),
        }
        Out::Stay
    }

    fn reload(&mut self) {
        let h = self.view.0;
        let Some(b) = self.cur() else {
            return;
        };
        if !b.reload() {
            self.say("not loaded: the file is gone or cannot be read  ·  your text stays");
            return;
        }
        b.top = b.chg.map_or(b.top, |c| c.0.saturating_sub(h / 3));
        b.clamp();
        self.say("loaded from disk");
    }

    fn cycle(&mut self, fwd: bool) {
        let n = self.tabs.len();
        if n > 0 {
            self.act = if fwd {
                (self.act + 1) % n
            } else {
                (self.act + n - 1) % n
            };
            self.focus = Focus::Edit;
            let p = self.tabs[self.act].path.clone();
            self.tree.reveal(&p);
        }
    }

    fn close_tab(&mut self) {
        let Some(b) = self.tabs.get(self.act) else {
            return;
        };
        let sure = self.confirm.take() == Some("close");
        if b.dirty && !sure {
            self.confirm = Some("close");
            self.say("unsaved changes  ·  ctrl+w again closes without saving");
            return;
        }
        let b = self.tabs.remove(self.act);
        self.hc.borrow_mut().remove(&b.path);
        self.gm.borrow_mut().remove(&b.path);
        self.sent.remove(&b.path);
        self.diags.remove(&b.path);
        self.comp = None;
        if let Some(l) = self.servers.get_mut(b.lang.name)
            && let Err(e) = l.close(&b.path)
        {
            self.say(format!("language server: {}", crate::sys::why(&e)));
        }
        self.act = self.act.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            self.focus = Focus::Tree;
            self.side = true;
        }
    }

    fn save(&mut self) {
        let force = self.confirm.take() == Some("save");
        let Some(b) = self.tabs.get_mut(self.act) else {
            return;
        };
        let name = b
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match b.save(force) {
            Ok(()) => {
                let p = b.path.clone();
                let lang = b.lang.name;
                self.say(format!("saved {name}"));
                self.gt = None;
                if let Some(l) = self.servers.get_mut(lang)
                    && let Err(e) = l.saved(&p)
                {
                    self.say(format!("language server: {}", crate::sys::why(&e)));
                }
            }
            Err(e) if e.to_string() == "changed on disk" => {
                self.confirm = Some("save");
                self.say(format!(
                    "{name} changed on disk  ·  ctrl+s again overwrites it"
                ));
            }
            Err(e) => self.say(format!(
                "{name} not saved: {}  ·  check that you may write it",
                crate::sys::why(&e)
            )),
        }
    }

    fn snippet(&mut self) -> Option<String> {
        let root = self.tree.root.clone();
        let b = self.tabs.get(self.act)?;
        let rel = b
            .path
            .strip_prefix(&root)
            .unwrap_or(&b.path)
            .to_string_lossy()
            .replace('\\', "/");
        let Some((a, z)) = b.sel() else {
            return Some(format!("@{rel} "));
        };
        let z = if z.1 == 0 && z.0 > a.0 {
            (z.0 - 1, b.len(z.0 - 1))
        } else {
            z
        };
        let body = b.l[a.0..=z.0].join("\n");
        Some(format!(
            "{rel} lines {}-{}:\n```{}\n{body}\n```\n",
            a.0 + 1,
            z.0 + 1,
            if b.lang.name == "text" {
                ""
            } else {
                b.lang.name
            }
        ))
    }

    fn pkey(&mut self, k: Ke) {
        let sh = k.modifiers.contains(M::SHIFT);
        let Some(p) = &mut self.prompt else {
            return;
        };
        let q = match p {
            Prompt::Open { q, .. }
            | Prompt::Find(q)
            | Prompt::Goto(q)
            | Prompt::Cmd(q)
            | Prompt::Grep { q, .. } => q,
        };
        match k.code {
            K::Esc => {
                self.prompt = None;
                return;
            }
            K::Backspace => {
                q.pop();
            }
            K::Char(c) if !k.modifiers.contains(M::CONTROL) => q.push(c),
            K::Up | K::Down => {
                let n = match &self.prompt {
                    Some(Prompt::Open { hits, .. }) => hits.len(),
                    Some(Prompt::Grep { hits, .. }) => hits.len(),
                    _ => 0,
                }
                .max(1);
                if let Some(Prompt::Open { sel, .. } | Prompt::Grep { sel, .. }) = &mut self.prompt
                {
                    *sel = if k.code == K::Up {
                        (*sel + n - 1) % n
                    } else {
                        (*sel + 1) % n
                    };
                }
                return;
            }
            // the file to open is not known yet
            K::Enter
                if matches!(self.prompt, Some(Prompt::Open { .. })) && self.files.is_none() =>
            {
                return;
            }
            K::Enter => {
                match self.prompt.take() {
                    Some(Prompt::Open { hits, sel, .. }) => {
                        if let Some(f) = hits.get(sel) {
                            let p = self.tree.root.join(f);
                            self.open(&p);
                        }
                    }
                    Some(Prompt::Find(q)) => {
                        let found = self.cur().is_some_and(|b| b.find(&q, !sh));
                        if !found {
                            self.say(format!("not found: {q}"));
                        }
                        self.last_q = q.clone();
                        if self.vim.is_some() {
                            if let Some(b) = self.cur() {
                                b.anc = None;
                            }
                        } else {
                            self.prompt = Some(Prompt::Find(q));
                        }
                        self.follow();
                    }
                    Some(Prompt::Grep { q, hits, sel }) => {
                        if let Some(h) = hits.get(sel) {
                            let p = self.tree.root.join(&h.rel);
                            if self.open(&p)
                                && let Some(b) = self.cur()
                            {
                                let x =
                                    b.l.get(h.line)
                                        .and_then(|l| buf::hits(l, &q).first().map(|h| h.0))
                                        .unwrap_or(0);
                                b.goto((h.line, x));
                            }
                            self.last_q = q;
                            self.center();
                        }
                    }
                    Some(Prompt::Goto(q)) => {
                        if let Ok(n) = q.trim().parse::<usize>() {
                            if let Some(b) = self.cur() {
                                b.goto((n.saturating_sub(1), 0));
                            }
                            self.follow();
                        }
                    }
                    Some(Prompt::Cmd(_)) | None => {}
                }
                return;
            }
            _ => return,
        }
        self.requery();
    }

    fn tkey(&mut self, k: Ke) {
        let t = &mut self.tree;
        let n = t.rows.len();
        match k.code {
            K::Up => t.sel = t.sel.saturating_sub(1),
            K::Down => t.sel = (t.sel + 1).min(n.saturating_sub(1)),
            K::PageUp => t.sel = t.sel.saturating_sub(self.view.0),
            K::PageDown => t.sel = (t.sel + self.view.0).min(n.saturating_sub(1)),
            K::Home => t.sel = 0,
            K::End => t.sel = n.saturating_sub(1),
            K::Left => t.left(),
            K::Enter | K::Right | K::Char(' ') => {
                if let Some(p) = t.enter() {
                    self.open(&p);
                }
            }
            K::Tab if !self.tabs.is_empty() => self.focus = Focus::Edit,
            _ => {}
        }
    }

    fn ekey(&mut self, k: Ke, ct: bool, sh: bool, al: bool) {
        if k.code == K::Esc {
            if self.tabs.get(self.act).is_some_and(|b| b.anc.is_some()) {
                if let Some(b) = self.cur() {
                    b.anc = None;
                }
            } else if self.side {
                self.focus = Focus::Tree;
            }
            return;
        }
        let h = self.view.0;
        let Some(b) = self.tabs.get_mut(self.act) else {
            return;
        };
        let mv = matches!(
            k.code,
            K::Left | K::Right | K::Up | K::Down | K::Home | K::End | K::PageUp | K::PageDown
        );
        if mv {
            b.mark(sh);
        }
        match k.code {
            K::Left if ct || al => b.word(/* right = */ false),
            K::Right if ct || al => b.word(/* right = */ true),
            K::Left => b.step(/* right = */ false),
            K::Right => b.step(/* right = */ true),
            K::Up => b.vert(/* down = */ false, 1),
            K::Down => b.vert(/* down = */ true, 1),
            K::PageUp => b.vert(/* down = */ false, h),
            K::PageDown => b.vert(/* down = */ true, h),
            K::Home if ct => b.moveto((0, 0)),
            K::End if ct => {
                let y = b.l.len() - 1;
                b.moveto((y, b.len(y)));
            }
            K::Home => b.home(),
            K::End => b.end(),
            K::Char('z') if ct => {
                b.undo(/* re = */ false);
            }
            K::Char('y') if ct => {
                b.undo(/* re = */ true);
            }
            K::Char('a') if ct => b.all(),
            K::Char('c' | 'x') if ct => {
                let t = match b.sel() {
                    Some((a, z)) => b.get(a, z),
                    None => format!("{}\n", b.l[b.cur.0]),
                };
                if k.code == K::Char('x') {
                    match b.sel() {
                        Some((a, z)) => b.splice(a, z, ""),
                        None => {
                            let y = b.cur.0;
                            if y + 1 < b.l.len() {
                                b.splice((y, 0), (y + 1, 0), "");
                            } else {
                                let n = b.len(y);
                                b.splice((y, 0), (y, n), "");
                            }
                        }
                    }
                }
                let n = t.chars().count();
                let sys = crate::copy(&t);
                self.clip = t;
                self.say(if sys {
                    format!("copied {n} chars")
                } else {
                    format!("copied {n} chars inside noname (no system clipboard tool)")
                });
            }
            K::Char('v') if ct => {
                self.clipbg(crate::img::clip);
                return;
            }
            K::Char('d') if ct => {
                let (y, x) = b.cur;
                let line = b.l[y].clone();
                let n = b.len(y);
                b.splice((y, n), (y, n), &format!("\n{line}"));
                b.goto((y + 1, x));
            }
            K::Enter => b.newline(),
            K::Tab => b.tab(),
            K::BackTab => {
                let y = b.cur.0;
                let ind = b.l[y]
                    .chars()
                    .take_while(|c| *c == ' ')
                    .count()
                    .min(buf::TABW);
                let ind = if b.l[y].starts_with('\t') { 1 } else { ind };
                if ind > 0 {
                    let x = b.cur.1;
                    b.splice((y, 0), (y, ind), "");
                    b.goto((y, x.saturating_sub(ind)));
                }
            }
            K::Backspace => b.del(/* back = */ true),
            K::Delete => b.del(/* back = */ false),
            K::Char(c) if !ct && !al => b.insert(&c.to_string()),
            _ => {}
        }
        self.follow();
        match k.code {
            K::Char(c) if !ct && !al => self.typed(c),
            K::Backspace if self.comp.is_some() => self.refilter(),
            _ => self.comp = None,
        }
    }

    /// Handles a mouse event: wheel scrolls, a click picks a tab, a tree row or a text position.
    pub fn mouse(&mut self, m: MouseEvent) {
        let hit = |r: Rect| r.contains(Position::new(m.column, m.row));
        let hs = self.hits;
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.comp = None;
                let up = m.kind == MouseEventKind::ScrollUp;
                if hit(hs.tree) {
                    let t = &mut self.tree;
                    t.top = if up {
                        t.top.saturating_sub(3)
                    } else {
                        (t.top + 3).min(t.rows.len().saturating_sub(1))
                    };
                } else if let Some(b) = self.tabs.get_mut(self.act) {
                    b.top = if up {
                        b.top.saturating_sub(3)
                    } else {
                        (b.top + 3).min(b.l.len().saturating_sub(1))
                    };
                }
            }
            MouseEventKind::Down(_) | MouseEventKind::Drag(_) => {
                self.confirm = None;
                self.asked = None;
                let drag = matches!(m.kind, MouseEventKind::Drag(_));
                if hit(hs.tree) && !drag {
                    let i = self.tree.top + usize::from(m.row - hs.tree.y);
                    if i < self.tree.rows.len() {
                        let again = self.tree.sel == i;
                        self.tree.sel = i;
                        self.focus = Focus::Tree;
                        if (again || !self.tree.rows[i].dir)
                            && let Some(p) = self.tree.enter()
                        {
                            self.open(&p);
                        }
                    }
                } else if hit(hs.tabs) && !drag {
                    let mut x = hs.tabs.x;
                    for i in self.first_tab(hs.tabs.width)..self.tabs.len() {
                        let w = u16::try_from(self.tab_width(i)).unwrap_or(u16::MAX);
                        if m.column < x + w {
                            self.act = i;
                            self.focus = Focus::Edit;
                            break;
                        }
                        x += w;
                    }
                } else if hit(hs.text) && m.column + 1 == hs.text.right() {
                    let h = usize::from(hs.text.height.max(1));
                    if let Some(b) = self.tabs.get_mut(self.act) {
                        let n = b.l.len();
                        let y = usize::from(m.row - hs.text.y);
                        b.top = (y * n / h).saturating_sub(h / 2).min(n.saturating_sub(1));
                    }
                } else if hit(hs.text) {
                    self.comp = None;
                    let Some(b) = self.tabs.get_mut(self.act) else {
                        return;
                    };
                    let y = (b.top + usize::from(m.row - hs.text.y)).min(b.l.len() - 1);
                    let c = b.left + usize::from(m.column.saturating_sub(hs.text.x + hs.gut));
                    let p = (y, buf::idx(&b.l[y], c));
                    if drag {
                        if b.anc.is_none() {
                            b.anc = Some(b.cur);
                        }
                        b.moveto(p);
                    } else {
                        b.goto(p);
                    }
                    self.focus = Focus::Edit;
                }
            }
            _ => {}
        }
    }

    /// The first tab drawn in a row `w` wide. It stays the same as long as the active tab fits, and
    /// goes back when there is room for the tabs before it.
    fn first_tab(&self, w: u16) -> usize {
        let fits =
            |a: usize, b: usize| (a..b).map(|i| self.tab_width(i)).sum::<usize>() <= usize::from(w);
        let n = self.tabs.len();
        let mut first = self.tab0.get().min(self.act);
        while first < self.act && !fits(first, (self.act + 1).min(n)) {
            first += 1;
        }
        while first > 0 && fits(first - 1, n) {
            first -= 1;
        }
        self.tab0.set(first);
        first
    }

    /// Columns tab `i` takes, with the space on both sides.
    fn tab_width(&self, i: usize) -> usize {
        self.tab_label(i).width() + 2
    }

    fn tab_label(&self, i: usize) -> String {
        let b = &self.tabs[i];
        let n = b
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if b.dirty { format!("{n} ●") } else { n }
    }

    /// How each line up to `upto` starts. Only the lines from the first changed one on are read again.
    fn carries(&self, b: &Buf, upto: usize) -> std::cell::RefMut<'_, Vec<Carry>> {
        let mut hc = std::cell::RefMut::map(self.hc.borrow_mut(), |h| {
            h.entry(b.path.clone()).or_default()
        });
        let v = &mut *hc;
        v.truncate(b.low.replace(usize::MAX).saturating_add(1));
        while v.len() <= upto.min(b.l.len()) {
            let i = v.len();
            let c = if i == 0 {
                Carry::None
            } else {
                b.lang.line(&b.l[i - 1], v[i - 1]).1
            };
            v.push(c);
        }
        hc
    }

    /// Draws the view over the whole frame; `chat` is a short state of the chat behind it. Returns where the text cursor goes, if it is shown.
    pub fn draw(&mut self, f: &mut Frame, chat: &str) -> Option<(u16, u16)> {
        let a = f.area();
        let buf = f.buffer_mut();
        for y in a.top()..a.bottom() {
            for x in a.left()..a.right() {
                buf[(x, y)].reset();
                buf[(x, y)].set_bg(BASE());
            }
        }
        if a.width < 20 || a.height < 5 {
            return None;
        }
        let tw = if self.side { TREEW.min(a.width / 3) } else { 0 };
        let body = Rect::new(a.x, a.y + 1, a.width, a.height - 2);
        let tr = Rect::new(body.x, body.y, tw, body.height);
        let ed = Rect::new(body.x + tw, body.y, a.width - tw, body.height);
        self.hits.tree = tr;
        self.hits.tabs = Rect::new(a.x + tw, a.y, a.width - tw, 1);
        self.hits.text = ed;
        self.draw_tabs(f, Rect::new(a.x, a.y, a.width, 1), tw);
        if tw > 0 {
            self.draw_tree(f, tr);
        }
        let cur = self.draw_text(f, ed);
        self.draw_status(f, Rect::new(a.x, a.bottom() - 1, a.width, 1), chat);
        if let Some(p) = cur
            && self.prompt.is_none()
            && self.focus == Focus::Edit
        {
            self.draw_comp(f, p);
        }
        if let Some(Prompt::Grep { q, hits, sel }) = &self.prompt {
            let n = u16::try_from(hits.len().clamp(1, 14)).unwrap_or(14);
            let w = (a.width * 4 / 5).max(40).min(a.width);
            let h = (n + 2).min(a.height.saturating_sub(1));
            let r = Rect::new(
                a.x + (a.width - w) / 2,
                a.bottom().saturating_sub(1 + h),
                w,
                h,
            );
            let r = panel(f, r, "search in files");
            let b = f.buffer_mut();
            if hits.is_empty() {
                let t = if q.chars().count() < 2 {
                    "type at least two letters"
                } else if !self.serr.is_empty() {
                    &self.serr
                } else {
                    "nothing found"
                };
                b.set_stringn(r.x + 1, r.y, t, usize::from(r.width), st(FA()));
            }
            let n = usize::from(r.height);
            let off = sel.saturating_sub(n.saturating_sub(1));
            for (i, h) in hits.iter().enumerate().skip(off).take(n) {
                let on = i == *sel;
                let y = r.y + u16::try_from(i - off).unwrap_or(0);
                let loc = format!("{}:{}", h.rel, h.line + 1);
                b.set_stringn(r.x, y, if on { " › " } else { "   " }, 3, st(LI()));
                let (x, _) = b.set_stringn(
                    r.x + 3,
                    y,
                    &loc,
                    usize::from(r.width.saturating_sub(3)),
                    st(if on { WH() } else { MU() }).add_modifier(if on {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                );
                b.set_stringn(
                    x + 2,
                    y,
                    &h.text,
                    usize::from(r.right().saturating_sub(x + 2)),
                    st(FA()),
                );
            }
        }
        if let Some(Prompt::Open { hits, sel, .. }) = &self.prompt {
            let n = u16::try_from(hits.len().clamp(1, 12)).unwrap_or(12);
            let w = (a.width * 2 / 3).max(40).min(a.width);
            let h = (n + 2).min(a.height.saturating_sub(1));
            let r = Rect::new(
                a.x + (a.width - w) / 2,
                a.bottom().saturating_sub(1 + h),
                w,
                h,
            );
            let r = panel(f, r, "open file");
            let b = f.buffer_mut();
            if hits.is_empty() {
                b.set_stringn(
                    r.x + 1,
                    r.y,
                    if self.files.is_none() {
                        "reading files..."
                    } else {
                        "no matching files"
                    },
                    usize::from(r.width),
                    st(FA()),
                );
            }
            let n = usize::from(r.height);
            let off = sel.saturating_sub(n.saturating_sub(1));
            for (i, h) in hits.iter().enumerate().skip(off).take(n) {
                let on = i == *sel;
                let s = if on {
                    st(WH()).add_modifier(Modifier::BOLD)
                } else {
                    st(MU())
                };
                let y = r.y + u16::try_from(i - off).unwrap_or(0);
                b.set_stringn(r.x, y, if on { " › " } else { "   " }, 3, st(LI()));
                b.set_stringn(r.x + 3, y, h, usize::from(r.width.saturating_sub(3)), s);
            }
        }
        if self.help {
            self.draw_help(f);
            return None;
        }
        cur.filter(|_| self.prompt.is_none() && self.focus == Focus::Edit)
            .map(|p| (p.x, p.y))
    }

    fn draw_tabs(&self, f: &mut Frame, r: Rect, tw: u16) {
        let b = f.buffer_mut();
        let name = self
            .tree
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if tw > 0 {
            b.set_stringn(
                r.x + 1,
                r.y,
                &name,
                usize::from(tw.saturating_sub(2)),
                st(L2()).add_modifier(Modifier::BOLD),
            );
        }
        let mut x = r.x + tw;
        for i in self.first_tab(r.width.saturating_sub(tw))..self.tabs.len() {
            let l = format!(" {} ", self.tab_label(i));
            let s = if i == self.act {
                st(WH()).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                st(MU())
            };
            let (nx, _) = b.set_stringn(x, r.y, &l, usize::from(r.right().saturating_sub(x)), s);
            x = nx;
            if x >= r.right() {
                break;
            }
        }
        if self.tabs.is_empty() {
            b.set_stringn(
                x + 1,
                r.y,
                "no file open  ·  ctrl+p finds one",
                usize::from(r.right().saturating_sub(x + 1)),
                st(FA()),
            );
        }
    }

    fn draw_tree(&mut self, f: &mut Frame, r: Rect) {
        let h = usize::from(r.height);
        let t = &mut self.tree;
        if self.tsel != Some(t.sel) {
            self.tsel = Some(t.sel);
            if t.sel < t.top {
                t.top = t.sel;
            } else if t.sel >= t.top + h {
                t.top = t.sel + 1 - h;
            }
        }
        t.top = t.top.min(t.rows.len().saturating_sub(h));
        let open: Vec<&PathBuf> = self.tabs.iter().map(|b| &b.path).collect();
        let b = f.buffer_mut();
        if t.rows.is_empty() && t.loading() {
            let w = usize::from(r.width.saturating_sub(1));
            b.set_stringn(r.x, r.y, " reading files...", w, st(FA()));
        }
        for (i, row) in self
            .tree
            .rows
            .iter()
            .enumerate()
            .skip(self.tree.top)
            .take(h)
        {
            let y = r.y + u16::try_from(i - self.tree.top).unwrap_or(0);
            let on = i == self.tree.sel;
            let name = row
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let icon = if row.dir {
                if self
                    .tree
                    .rows
                    .get(i + 1)
                    .is_some_and(|n| n.depth > row.depth)
                {
                    "▾ "
                } else {
                    "▸ "
                }
            } else {
                "  "
            };
            let bad = self
                .diags
                .iter()
                .any(|(p, d)| p.starts_with(&row.path) && d.iter().any(|x| x.sev == Sev::Error));
            let mut s = match self.git.get(&row.path) {
                _ if bad => st(RD()),
                Some(Git::New) => st(GR()),
                Some(Git::Mod) => st(L2()),
                None if row.dir => st(FG()),
                None => st(MU()),
            };
            if open.contains(&&row.path) {
                s = s.add_modifier(Modifier::BOLD);
            }
            if on {
                s = if self.focus == Focus::Tree && self.prompt.is_none() {
                    s.add_modifier(Modifier::REVERSED)
                } else {
                    s.add_modifier(Modifier::UNDERLINED)
                };
            }
            let ind = " ".repeat(row.depth.min(12) * 2 + 1);
            let w = usize::from(r.width.saturating_sub(1));
            let (x, _) = b.set_stringn(r.x, y, &ind, w, Style::new());
            let (x, _) =
                b.set_stringn(x, y, icon, w.saturating_sub(usize::from(x - r.x)), st(FA()));
            b.set_stringn(x, y, &name, w.saturating_sub(usize::from(x - r.x)), s);
        }
        for y in r.top()..r.bottom() {
            b[(r.right() - 1, y)].set_char('│').set_fg(FA());
        }
        let (top, n) = (self.tree.top, self.tree.rows.len());
        if n > h {
            let th = (h * h / n).max(1);
            let ty = (top * h / n).min(h - th);
            for i in ty..ty + th {
                let y = r.y + u16::try_from(i).unwrap_or(0);
                b[(r.right() - 1, y)].set_char('┃').set_fg(MU());
            }
        }
    }

    fn draw_text(&mut self, f: &mut Frame, r: Rect) -> Option<Position> {
        let Some(bf) = self.tabs.get(self.act) else {
            let b = f.buffer_mut();
            let lines = [
                "noname code",
                "",
                "ctrl+p   open a file by name",
                "enter    open the file in the tree",
                "f1       all keys",
            ];
            for (i, l) in lines.iter().enumerate() {
                let y = r.y + 2 + u16::try_from(i).unwrap_or(0);
                if y < r.bottom() {
                    let s = if i == 0 {
                        st(LI()).add_modifier(Modifier::BOLD)
                    } else {
                        st(FA())
                    };
                    b.set_stringn(r.x + 4, y, l, usize::from(r.width.saturating_sub(4)), s);
                }
            }
            return None;
        };
        let h = usize::from(r.height);
        let digits = bf.l.len().to_string().len();
        let gut = u16::try_from(digits + 3).unwrap_or(8);
        self.hits.gut = gut;
        let tw = usize::from(r.width.saturating_sub(gut + 1));
        let top = bf.top.min(bf.l.len().saturating_sub(1));
        let cs = self.carries(bf, top + h);
        let gm = self.marks(bf);
        let ds: &[Diag] = self.diags.get(&bf.path).map_or(&[], Vec::as_slice);
        let sel = bf.sel();
        let chg = bf.chg;
        let (cy, cx) = bf.cur;
        let mut cpos = None;
        let b = f.buffer_mut();
        for (k, line) in bf.l.iter().enumerate().skip(top).take(h) {
            let y = r.y + u16::try_from(k - top).unwrap_or(0);
            let mark = chg.is_some_and(|(a, z)| k >= a && k < z);
            let num = format!("{:>digits$} ", k + 1);
            let (mc, ms) = if mark {
                ("▎", CY())
            } else {
                match gm.get(k).copied().flatten() {
                    Some(Mark::Add) => ("▎", GR()),
                    Some(Mark::Mod) => ("▎", L2()),
                    Some(Mark::Del) => ("▔", RD()),
                    None => (" ", FA()),
                }
            };
            b.set_stringn(r.x, y, mc, 1, st(ms));
            let und = under(ds, k, line.chars().count());
            let worst = und.iter().flatten().min().copied();
            let nc = match worst {
                Some(Sev::Error) => RD(),
                Some(Sev::Warn) => L2(),
                _ if k == cy => MU(),
                _ => FA(),
            };
            b.set_stringn(r.x + 1, y, &num, usize::from(gut), st(nc));
            let (runs, _) = bf.lang.line(line, cs[k]);
            let mut toks = runs
                .into_iter()
                .flat_map(|(n, t)| std::iter::repeat_n(t, n));
            let mut c = 0usize;
            let x0 = r.x + gut;
            for (i, ch) in line.chars().enumerate() {
                let t = toks.next().unwrap_or(Tok::Plain);
                let w = buf::cw(ch, c);
                let insel = sel.is_some_and(|(a, z)| (k, i) >= a && (k, i) < z);
                if c + w > bf.left && c < bf.left + tw {
                    let mut s = st(match t {
                        Tok::Plain => FG(),
                        Tok::Kw => LI(),
                        Tok::Ty => CY(),
                        Tok::Str => GR(),
                        Tok::Num => L2(),
                        Tok::Com => FA(),
                        Tok::Call => PE(),
                    });
                    if t == Tok::Com {
                        s = s.add_modifier(Modifier::ITALIC);
                    }
                    if insel {
                        s = s.bg(crate::heat(2));
                    }
                    if let Some(v) = und.get(i).copied().flatten() {
                        s = s
                            .add_modifier(Modifier::UNDERLINED)
                            .underline_color(match v {
                                Sev::Error => RD(),
                                Sev::Warn => L2(),
                                Sev::Info => FA(),
                            });
                    }
                    let sx = x0 + u16::try_from(c.saturating_sub(bf.left)).unwrap_or(0);
                    if ch == '\t' {
                        let n = w.min(bf.left + tw - c.max(bf.left));
                        b.set_stringn(sx, y, " ".repeat(n), n, s);
                    } else if sx < r.right() {
                        b.set_stringn(sx, y, ch.to_string(), usize::from(r.right() - sx), s);
                    }
                }
                c += w;
            }
            if sel.is_some_and(|(a, z)| k >= a.0 && k < z.0) && c >= bf.left && c < bf.left + tw {
                let sx = x0 + u16::try_from(c - bf.left).unwrap_or(0);
                b.set_stringn(sx, y, " ", 1, Style::new().bg(crate::heat(2)));
            }
            if k == cy {
                let cc = col(line, cx);
                if cc >= bf.left && cc < bf.left + tw {
                    cpos = Some(Position::new(
                        x0 + u16::try_from(cc - bf.left).unwrap_or(0),
                        y,
                    ));
                }
            }
        }
        let n = bf.l.len();
        let errs: Vec<usize> = ds
            .iter()
            .filter(|d| d.sev == Sev::Error)
            .map(|d| d.a.0)
            .collect();
        bar(b, Rect::new(r.right() - 1, r.y, 1, r.height), top, n, &errs);
        cpos
    }

    fn draw_comp(&self, f: &mut Frame, at: Position) {
        let Some(c) = self.fresh() else {
            return;
        };
        let a = f.area();
        let n = c.shown.len().min(CROWS);
        if n == 0 {
            return;
        }
        let off = c.sel.saturating_sub(n - 1);
        let rows: Vec<&Item> = c.shown[off..off + n].iter().map(|&i| &c.items[i]).collect();
        let lw = rows
            .iter()
            .map(|i| i.label.width())
            .max()
            .unwrap_or(0)
            .min(32);
        let dw = rows
            .iter()
            .map(|i| i.detail.width())
            .max()
            .unwrap_or(0)
            .min(30);
        let w = u16::try_from(lw + dw + if dw > 0 { 5 } else { 2 })
            .unwrap_or(40)
            .min(a.width);
        let h = u16::try_from(n).unwrap_or(1);
        let back = self
            .tabs
            .get(self.act)
            .map_or(0, |b| b.cur.1.saturating_sub(c.at.1));
        let cx = at.x.saturating_sub(u16::try_from(back).unwrap_or(0));
        let x = cx.saturating_sub(1).min(a.right().saturating_sub(w));
        let y = if at.y + 1 + h <= a.bottom().saturating_sub(1) {
            at.y + 1
        } else {
            at.y.saturating_sub(h)
        };
        let r = Rect::new(x, y, w, h);
        f.render_widget(ratatui::widgets::Clear, r);
        let b = f.buffer_mut();
        for (k, it) in rows.iter().enumerate() {
            let on = off + k == c.sel;
            let bg = crate::heat(if on { 2 } else { 1 });
            let yy = r.y + u16::try_from(k).unwrap_or(0);
            for xx in r.left()..r.right() {
                b[(xx, yy)].reset();
                b[(xx, yy)].set_bg(bg);
            }
            let ls = if on {
                st(WH()).add_modifier(Modifier::BOLD)
            } else {
                st(FG())
            };
            b.set_stringn(r.x + 1, yy, &it.label, lw, ls.bg(bg));
            if dw > 0 {
                let dx = r.x + 1 + u16::try_from(lw + 2).unwrap_or(0);
                b.set_stringn(
                    dx,
                    yy,
                    &it.detail,
                    usize::from(r.right().saturating_sub(dx + 1)),
                    st(if on { MU() } else { FA() }).bg(bg),
                );
            }
        }
    }

    fn draw_status(&mut self, f: &mut Frame, r: Rect, chat: &str) {
        if self
            .msg
            .as_ref()
            .is_some_and(|m| m.1.elapsed() > Duration::from_secs(5))
        {
            self.msg = None;
        }
        let b = f.buffer_mut();
        let w = usize::from(r.width);
        if let Some(p) = &self.prompt {
            let (lab, q, hint) = match p {
                Prompt::Open { q, .. } => ("open", q, "↑↓ pick  ·  enter open  ·  esc"),
                Prompt::Find(q) => ("find", q, "enter next  ·  shift+enter back  ·  esc"),
                Prompt::Goto(q) => ("line", q, "enter go  ·  esc"),
                Prompt::Cmd(q) => (":", q, "w  q  wq  q!  qa  e!  <line>  ·  esc"),
                Prompt::Grep { q, .. } => ("search", q, "↑↓ pick  ·  enter open  ·  esc"),
            };
            let (x, _) = b.set_stringn(
                r.x + 1,
                r.y,
                format!("{lab} › "),
                w,
                st(LI()).add_modifier(Modifier::BOLD),
            );
            let (x, _) = b.set_stringn(x, r.y, q, w.saturating_sub(usize::from(x - r.x)), st(WH()));
            b.set_stringn(x, r.y, "▏", 1, st(LI()));
            let hx = r
                .right()
                .saturating_sub(u16::try_from(hint.width() + 1).unwrap_or(0));
            if hx > x + 2 {
                b.set_stringn(hx, r.y, hint, w, st(FA()));
            }
            return;
        }
        let mut left = String::new();
        let mut warn = false;
        let mut x0 = r.x + 1;
        if let Some(v) = &self.vim
            && self.focus == Focus::Edit
            && !self.tabs.is_empty()
        {
            let (t, c) = match v.mode {
                vim::Mode::Normal => (" NORMAL ", LI()),
                vim::Mode::Insert => (" INSERT ", GR()),
                vim::Mode::Visual => (" VISUAL ", PE()),
                vim::Mode::Line => (" V-LINE ", PE()),
            };
            let (x, _) = b.set_stringn(
                r.x,
                r.y,
                t,
                w,
                Style::new().fg(BASE()).bg(c).add_modifier(Modifier::BOLD),
            );
            x0 = x + 1;
        }
        if let Some(bf) = self.tabs.get(self.act) {
            left.push_str(&self.rel(&bf.path));
            if bf.dirty {
                left.push_str("  ●");
            }
            if bf.ro {
                left.push_str("  read-only");
            }
            if bf.stale {
                left.push_str("  changed on disk");
                warn = true;
            }
        }
        let mut sev = None;
        if let Some((m, _)) = &self.msg {
            if !left.is_empty() {
                left.push_str("  ·  ");
            }
            left.push_str(m);
        } else if let Some(bf) = self.tabs.get(self.act)
            && let Some(d) = self.diags.get(&bf.path).and_then(|ds| {
                ds.iter()
                    .filter(|d| d.a.0 <= bf.cur.0 && d.b.0 >= bf.cur.0)
                    .min_by_key(|d| d.sev)
            })
        {
            left.push_str("  ·  ");
            left.push_str(&d.msg);
            sev = Some(d.sev);
        }
        let mut right = Vec::new();
        if let Some(bf) = self.tabs.get(self.act)
            && let Some(ds) = self.diags.get(&bf.path)
        {
            let e = ds.iter().filter(|d| d.sev == Sev::Error).count();
            let w = ds.iter().filter(|d| d.sev == Sev::Warn).count();
            let mut v = Vec::new();
            if e > 0 {
                v.push(format!("{e} error{}", if e == 1 { "" } else { "s" }));
            }
            if w > 0 {
                v.push(format!("{w} warning{}", if w == 1 { "" } else { "s" }));
            }
            if !v.is_empty() {
                right.push((5, v.join(" ")));
            }
        }
        if let Some(br) = &self.branch {
            right.push((2, format!("⎇ {br}")));
        }
        if let Some(bf) = self.tabs.get(self.act) {
            let at = format!(
                "ln {}, col {}",
                bf.cur.0 + 1,
                col(&bf.l[bf.cur.0], bf.cur.1) + 1
            );
            right.push((3, at));
            right.push((0, bf.lang.name.to_string()));
        }
        if !chat.is_empty() {
            right.push((1, chat.to_string()));
        }
        let keys = if self.solo {
            "f1 keys  ·  ctrl+q quit"
        } else {
            "f1 keys  ·  ctrl+e chat"
        };
        right.push((4, keys.into()));
        let join = |v: &[(u8, String)]| {
            v.iter()
                .map(|x| x.1.as_str())
                .collect::<Vec<_>>()
                .join("  ·  ")
        };
        while right.len() > 1 && join(&right).width() + 40 > w {
            if let Some(i) = right.iter().enumerate().min_by_key(|x| x.1.0).map(|x| x.0) {
                right.remove(i);
            }
        }
        let rt = join(&right);
        let rw = rt.width();
        b.set_stringn(
            x0,
            r.y,
            &left,
            w.saturating_sub(rw + 4 + usize::from(x0 - r.x)),
            st(match (warn, sev) {
                (true, _) | (_, Some(Sev::Error)) => RD(),
                (_, Some(Sev::Warn)) => L2(),
                _ => MU(),
            }),
        );
        let rx = r.right().saturating_sub(u16::try_from(rw + 1).unwrap_or(0));
        b.set_stringn(rx, r.y, &rt, rw, st(FA()));
    }

    fn help_keys(&self) -> Vec<(&'static str, &'static str)> {
        let keys: &[(&'static str, &'static str)] = &[
            ("ctrl+p", "open a file by name"),
            ("ctrl+b", "show or hide the file tree"),
            ("tab / esc", "editor / file tree"),
            ("ctrl+s", "save"),
            ("ctrl+w", "close the tab"),
            ("alt+, alt+.", "previous / next tab (also ctrl+pgup/pgdn)"),
            ("ctrl+f", "find (enter next, shift+enter back)"),
            ("ctrl+g", "go to line"),
            ("ctrl+t", "search text in all files"),
            ("ctrl+space", "complete (also while typing)"),
            ("f12 / ctrl+o", "go to definition / jump back"),
            ("f8", "next problem"),
            ("f2", "vim keys on / off (:w :q, / n N, v V)"),
            (
                "ctrl+k",
                "trust the folder so language servers may start, or stop trusting it",
            ),
            ("ctrl+z / ctrl+y", "undo / redo"),
            (
                "ctrl+c / x / v",
                "copy / cut / paste (line when nothing selected)",
            ),
            ("ctrl+a", "select all"),
            ("ctrl+d", "duplicate line"),
            ("shift+arrows", "select"),
            ("ctrl+arrows", "jump by word"),
            ("shift+tab", "outdent the line"),
            ("ctrl+r", "load the file again from disk"),
        ];
        let chat: &[(&str, &str)] = if self.solo {
            &[("ctrl+q", "quit")]
        } else {
            &[
                ("ctrl+l", "send the selection to the chat"),
                ("ctrl+e", "back to the chat"),
                ("ctrl+q", "back to the chat"),
            ]
        };
        keys.iter().chain(chat).copied().collect()
    }

    fn draw_help(&self, f: &mut Frame) {
        let keys = self.help_keys();
        let a = f.area();
        let w = 80.min(a.width);
        let h = u16::try_from(keys.len() + 4)
            .unwrap_or(u16::MAX)
            .min(a.height);
        let r = Rect::new(a.x + (a.width - w) / 2, a.y + (a.height - h) / 2, w, h);
        let r = panel(f, r, "keys  ·  any key closes");
        let b = f.buffer_mut();
        for (i, (k, d)) in keys.iter().enumerate() {
            let y = r.y + 1 + u16::try_from(i).unwrap_or(0);
            if y >= r.bottom() {
                break;
            }
            b.set_stringn(r.x + 2, y, k, 18, st(WH()));
            b.set_stringn(
                r.x + 21,
                y,
                d,
                usize::from(r.width.saturating_sub(22)),
                st(MU()),
            );
        }
    }
}

/// Puts the view `snap` of the folder `root` into the file `f`, which keeps those of other folders.
fn write_state(f: &str, root: &str, snap: &serde_json::Value) -> std::io::Result<()> {
    let old = match std::fs::read_to_string(f) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut all: serde_json::Value = serde_json::from_str(&old)
        .ok()
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    all["vim"] = snap["vim"].clone();
    if !all["roots"].is_object() {
        all["roots"] = serde_json::json!({});
    }
    all["roots"][root] = snap["view"].clone();
    let dir = Path::new(f)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    crate::sys::private_dir(&dir).and_then(|()| crate::sys::save(f, all.to_string()))
}

/// File that keeps the open tabs of each folder and whether vim keys are on.
fn state_file() -> String {
    crate::sys::cfgfile("code.json")
}

/// Severity of the diagnostic under each of the `n` characters of line `k`, worst first.
fn under(ds: &[Diag], k: usize, n: usize) -> Vec<Option<Sev>> {
    let mut v = vec![None; n];
    for d in ds {
        if d.a.0 > k || d.b.0 < k {
            continue;
        }
        let a = if d.a.0 == k { d.a.1 } else { 0 };
        let z = if d.b.0 == k { d.b.1 } else { n };
        let (a, z) = if a >= z {
            let a = a.min(n.saturating_sub(1));
            (a, a + 1)
        } else {
            (a, z)
        };
        for s in v.iter_mut().take(z.min(n)).skip(a) {
            if s.is_none_or(|x| d.sev < x) {
                *s = Some(d.sev);
            }
        }
    }
    v
}

/// Draws a scrollbar for `n` lines starting at `top` into the one column `r`, with error marks on lines `errs`.
fn bar(b: &mut ratatui::buffer::Buffer, r: Rect, top: usize, n: usize, errs: &[usize]) {
    let h = usize::from(r.height);
    if n <= h || h == 0 {
        return;
    }
    let th = (h * h / n).max(1);
    let ty = (top * h / n).min(h - th);
    for i in 0..h {
        let y = r.y + u16::try_from(i).unwrap_or(0);
        let on = i >= ty && i < ty + th;
        b[(r.x, y)]
            .set_char(if on { '┃' } else { '│' })
            .set_fg(if on { MU() } else { crate::heat(1) });
    }
    for &e in errs {
        let y = r.y + u16::try_from(e * h / n).unwrap_or(0);
        if y < r.bottom() {
            b[(r.x, y)].set_char('▪').set_fg(RD());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(c: &mut Code, code: K, m: M) -> Out {
        c.key(Ke::new(code, m))
    }

    /// A view with `a.txt` holding `t` open; its language server is off and its state stays in the scratch folder.
    fn view(t: &str) -> (crate::scratch::Scratch, Code) {
        let s = crate::scratch::Scratch::new("code-tab");
        std::fs::write(s.join("a.txt"), t).unwrap();
        let mut c = Code::new(s.path(), /* solo = */ true);
        c.ls = false;
        c.sf = s.join("state.json").to_string_lossy().into_owned();
        c.open(&s.join("a.txt"));
        (s, c)
    }

    /// Writes `t` to `p` the way another program would, with a later modification time.
    fn rewrite(p: &Path, t: &str) {
        std::fs::write(p, t).unwrap();
        let at = std::time::SystemTime::now() + Duration::from_secs(2);
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(at).unwrap();
    }

    fn click(c: &mut Code, column: u16) {
        c.hits.tabs = Rect::new(0, 0, 80, 1);
        c.mouse(MouseEvent {
            kind: MouseEventKind::Down(ratatui::crossterm::event::MouseButton::Left),
            column,
            row: 0,
            modifiers: M::NONE,
        });
    }

    fn item(l: &str) -> Item {
        Item {
            label: l.into(),
            detail: String::new(),
            text: l.into(),
            filter: l.into(),
            sort: String::new(),
            over: None,
        }
    }

    #[test]
    fn a_completion_list_ends_with_its_text() {
        let list = |c: &mut Code| {
            let p = c.tabs[0].path.clone();
            c.act = 0;
            c.tabs[0].goto((2, 4));
            c.got_items(&p, (2, 4), "foo.", vec![item("push"), item("pop")]);
            assert!(c.fresh().is_some());
        };
        let (s, mut c) = view("a\nb\nfoo.\n");
        std::fs::write(s.join("b.txt"), "x\n").unwrap();
        c.open(&s.join("b.txt"));
        list(&mut c);
        press(&mut c, K::Char('.'), M::ALT);
        assert!(c.fresh().is_none());
        press(&mut c, K::Enter, M::NONE);
        assert_eq!(c.tabs[1].l, ["", "x"]);
        list(&mut c);
        click(&mut c, 9);
        press(&mut c, K::Tab, M::NONE);
        assert_eq!(c.act, 1);
        assert_eq!(c.tabs[0].l[2], "foo.");
        list(&mut c);
        rewrite(&s.join("a.txt"), "z\n");
        c.pt = Instant::now() - POLL;
        c.tick();
        press(&mut c, K::Enter, M::NONE);
        assert_eq!(c.tabs[0].l, ["z", ""]);
    }

    #[test]
    fn a_completion_replaces_what_the_server_names() {
        let (_s, mut c) = view("obj.old;\n");
        let p = c.tabs[0].path.clone();
        c.tabs[0].goto((0, 4));
        let it = Item {
            over: Some((3, 3)),
            text: "[\"my-prop\"]".into(),
            ..item("my-prop")
        };
        c.got_items(&p, (0, 4), "obj.old;", vec![it]);
        press(&mut c, K::Char('m'), M::NONE);
        press(&mut c, K::Tab, M::NONE);
        assert_eq!(c.tabs[0].l[0], "obj[\"my-prop\"];");
    }

    #[test]
    fn a_late_completion_list_replaces_no_other_text() {
        let line = "x = obj.(keep_me)";
        let (_s, mut c) = view("x = obj.(keep_me)\n");
        let p = c.tabs[0].path.clone();
        c.tabs[0].goto((0, 8));
        press(&mut c, K::End, M::NONE);
        let it = Item {
            over: Some((8, 0)),
            filter: String::new(),
            ..item("len")
        };
        c.got_items(&p, (0, 8), line, vec![it, item("zzz")]);
        assert!(c.comp.is_none());
        c.tabs[0].goto((0, 8));
        press(&mut c, K::Char('l'), M::NONE);
        c.got_items(&p, (0, 8), line, vec![item("len"), item("last")]);
        assert!(c.comp.is_some());
    }

    #[test]
    fn a_late_definition_leaves_a_typing_user_alone() {
        let (s, mut c) = view("call\n");
        std::fs::write(s.join("b.txt"), "def\n").unwrap();
        let other = crate::sys::unverbatim(s.join("b.txt").canonicalize().unwrap());
        let from = (c.tabs[0].path.clone(), (0, 0));
        c.asked = Some(from.clone());
        press(&mut c, K::Char('x'), M::NONE);
        c.got_def(&other, (0, 0), &from);
        assert_eq!((c.act, c.tabs.len()), (0, 1));
        let from = (from.0, (0, 1));
        c.asked = Some(from.clone());
        c.leave();
        c.got_def(&other, (0, 0), &from);
        assert_eq!((c.act, c.tabs.len()), (0, 1), "back in the chat");
        c.asked = Some(from.clone());
        c.got_def(&other, (0, 0), &from);
        assert_eq!(c.tabs[c.act].path, other);
    }

    #[test]
    fn a_jump_to_a_file_that_does_not_open_keeps_the_cursor() {
        let (s, mut c) = view("one\ntwo\n");
        c.jumps.push((s.join("gone.txt"), (1, 2)));
        press(&mut c, K::Char('o'), M::CONTROL);
        assert_eq!(c.tabs[0].cur, (0, 0));
        let from = (c.tabs[0].path.clone(), (0, 0));
        c.asked = Some(from.clone());
        c.got_def(&s.join("gone.txt"), (1, 2), &from);
        assert_eq!((c.tabs[0].cur, c.jumps.len()), ((0, 0), 0));
    }

    #[test]
    fn a_reload_that_fails_says_so_and_keeps_the_text() {
        let (s, mut c) = view("keep\n");
        std::fs::remove_file(s.join("a.txt")).unwrap();
        for vim in [false, true] {
            c.msg = None;
            if vim {
                c.ex("e!");
            } else {
                press(&mut c, K::Char('r'), M::CONTROL);
            }
            assert!(
                c.msg
                    .as_ref()
                    .is_some_and(|m| m.0.starts_with("not loaded"))
            );
            assert_eq!(c.tabs[0].l, ["keep"]);
        }
    }

    #[test]
    fn the_active_tab_is_drawn_and_clicks_hit_what_is_drawn() {
        let (s, mut c) = view("x\n");
        for i in 0..8 {
            let p = s.join(format!("some_long_name_{i}.txt"));
            std::fs::write(&p, "y").unwrap();
            c.open(&p);
        }
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 10)).unwrap();
        t.draw(|f| {
            c.draw(f, "");
        })
        .unwrap();
        let top: String = (0..100)
            .map(|x| t.backend().buffer()[(x, 0)].symbol().to_string())
            .collect();
        assert!(top.contains("some_long_name_7.txt"), "tab row {top:?}");
        let first = top
            .split_whitespace()
            .find(|w| w.starts_with("some_"))
            .unwrap();
        c.mouse(MouseEvent {
            kind: MouseEventKind::Down(ratatui::crossterm::event::MouseButton::Left),
            column: c.hits.tabs.x + 1,
            row: 0,
            modifiers: M::NONE,
        });
        assert!(c.tabs[c.act].path.ends_with(first));
        let was = c.tab0.get();
        assert!(was > 0 && was == c.act);
        t.draw(|f| {
            c.draw(f, "");
        })
        .unwrap();
        assert_eq!(c.tab0.get(), was, "a click moves no tab");
        c.act = 0;
        assert_eq!(c.first_tab(80), 0);
        assert_eq!(c.first_tab(u16::MAX), 0);
    }

    #[test]
    fn the_tree_follows_other_programs_without_scrolling() {
        let (s, mut c) = view("x\n");
        for i in 0..20 {
            std::fs::write(s.join(format!("f{i:02}")), "y").unwrap();
        }
        c.tree.build();
        let wait = |c: &mut Code, n: usize| {
            for _ in 0..200 {
                c.gt = None;
                c.tick();
                if c.tree.rows.len() == n {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(c.tree.rows.len(), n);
        };
        wait(&mut c, 21);
        // the user has scrolled away from the selection
        (c.tree.sel, c.tree.top, c.tsel) = (1, 10, Some(1));
        std::fs::write(s.join("e"), "y").unwrap();
        wait(&mut c, 22);
        assert_eq!((c.tree.sel, c.tree.top, c.tsel), (2, 11, Some(2)));
        c.tree.top = 0;
        std::fs::write(s.join("d"), "y").unwrap();
        wait(&mut c, 23);
        assert_eq!(
            (c.tree.sel, c.tree.top),
            (3, 0),
            "the new first row is seen"
        );
    }

    #[test]
    fn the_view_stays_on_its_rows_when_the_selection_is_far_away() {
        let (s, mut c) = view("x\n");
        for i in 0..20 {
            std::fs::write(s.join(format!("f{i:02}")), "y").unwrap();
        }
        c.tree.build();
        let wait = |c: &mut Code, n: usize| {
            for _ in 0..6_000 {
                c.gt = None;
                c.tick();
                if c.tree.rows.len() == n {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(c.tree.rows.len(), n);
        };
        let first = |c: &Code| c.tree.rows[c.tree.top].path.clone();
        wait(&mut c, 21);
        // the wheel has scrolled past the selection; a file appears between the two
        (c.tree.sel, c.tree.top, c.tsel) = (0, 10, Some(0));
        let seen = first(&c);
        std::fs::write(s.join("e"), "y").unwrap();
        wait(&mut c, 22);
        assert_eq!(first(&c), seen, "added above the view, below the selection");
        // the selection is below the view; a file appears between the two
        (c.tree.sel, c.tree.top, c.tsel) = (20, 5, Some(20));
        let seen = first(&c);
        std::fs::write(s.join("f15a"), "y").unwrap();
        wait(&mut c, 23);
        assert_eq!(first(&c), seen, "added below the view, above the selection");
    }

    #[test]
    fn saving_twice_overwrites_a_file_changed_on_disk() {
        let (s, mut c) = view("one\n");
        let p = s.join("a.txt");
        press(&mut c, K::Char('X'), M::NONE);
        rewrite(&p, "agent\n");
        press(&mut c, K::Char('s'), M::CONTROL);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "agent\n");
        press(&mut c, K::Char('w'), M::CONTROL);
        press(&mut c, K::Char('s'), M::CONTROL);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "agent\n");
        press(&mut c, K::Char('s'), M::CONTROL);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "Xone\n");
    }

    #[test]
    fn closing_asks_for_every_unsaved_tab() {
        let (s, mut c) = view("one\n");
        for n in ["b.txt", "c.txt"] {
            std::fs::write(s.join(n), "x\n").unwrap();
            c.open(&s.join(n));
        }
        for i in 0..3 {
            c.act = i;
            press(&mut c, K::Char('A'), M::NONE);
        }
        c.act = 0;
        press(&mut c, K::Char('w'), M::CONTROL);
        click(&mut c, 12);
        assert_eq!(c.act, 1);
        press(&mut c, K::Char('w'), M::CONTROL);
        c.paste("y");
        press(&mut c, K::Char('w'), M::CONTROL);
        assert_eq!(c.tabs.len(), 3);
        press(&mut c, K::Char('w'), M::CONTROL);
        assert_eq!(c.tabs.len(), 2);
        press(&mut c, K::Char('w'), M::CONTROL);
        assert_eq!(c.tabs.len(), 2);
    }

    #[test]
    fn demo_leaves_a_short_file_alone() {
        let s = crate::scratch::Scratch::new("code-demo");
        std::fs::write(s.join("a.txt"), "one line\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ true);
        press(&mut c, K::Enter, M::NONE);
        c.demo();
        assert!(c.heads.is_empty());
        assert!(c.comp.is_none());
    }

    #[test]
    fn opens_edits_saves_and_closes() {
        let s = crate::scratch::Scratch::new("code-view");
        std::fs::write(s.join("a.txt"), "hello\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ true);
        assert_eq!(c.tree.rows.len(), 1);
        press(&mut c, K::Enter, M::NONE);
        assert_eq!(c.tabs.len(), 1);
        assert_eq!(c.focus, Focus::Edit);
        press(&mut c, K::End, M::NONE);
        press(&mut c, K::Char('!'), M::NONE);
        assert!(c.dirty());
        assert_eq!(press(&mut c, K::Char('q'), M::CONTROL), Out::Stay);
        press(&mut c, K::Char('s'), M::CONTROL);
        assert_eq!(
            std::fs::read_to_string(s.join("a.txt")).unwrap(),
            "hello!\n"
        );
        assert_eq!(press(&mut c, K::Char('q'), M::CONTROL), Out::Quit);
        press(&mut c, K::Char('w'), M::CONTROL);
        assert!(c.tabs.is_empty());
    }

    #[test]
    fn help_in_noname_code_has_no_chat_keys() {
        let s = crate::scratch::Scratch::new("code-help");
        let solo = Code::new(s.path(), /* solo = */ true).help_keys();
        assert!(!solo.iter().any(|(_, d)| d.contains("chat")));
        let over = Code::new(s.path(), /* solo = */ false).help_keys();
        assert!(over.iter().any(|(k, _)| *k == "ctrl+e"));
    }

    #[test]
    fn reloads_files_changed_on_disk() {
        let s = crate::scratch::Scratch::new("code-reload");
        let p = s.join("b.rs");
        std::fs::write(&p, "fn a() {}\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.open(&p);
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&p, "fn a() {}\nfn b() {}\n").unwrap();
        let t = std::time::SystemTime::now() + Duration::from_secs(2);
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(t)
            .unwrap();
        c.ls = false;
        c.pt = Instant::now() - POLL;
        c.tick();
        assert_eq!(c.tabs[0].l.len(), 2);
        assert_eq!(c.tabs[0].chg, Some((1, 2)));
    }

    #[test]
    fn sends_the_selection_to_the_chat() {
        let s = crate::scratch::Scratch::new("code-send");
        let p = s.join("m.py");
        std::fs::write(&p, "a = 1\nb = 2\nc = 3\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.open(&p);
        press(&mut c, K::Down, M::SHIFT);
        press(&mut c, K::Down, M::SHIFT);
        let Out::Send(t) = press(&mut c, K::Char('l'), M::CONTROL) else {
            panic!("no send");
        };
        assert_eq!(t, "m.py lines 1-2:\n```python\na = 1\nb = 2\n```\n");
    }

    #[test]
    fn quick_open_finds_files() {
        let s = crate::scratch::Scratch::new("code-open");
        std::fs::create_dir_all(s.join("src")).unwrap();
        std::fs::write(s.join("src/engine.rs"), "x").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ true);
        press(&mut c, K::Char('p'), M::CONTROL);
        for ch in "eng".chars() {
            press(&mut c, K::Char(ch), M::NONE);
        }
        let t0 = Instant::now();
        while c.frx.is_some() && t0.elapsed() < Duration::from_secs(30) {
            c.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        press(&mut c, K::Enter, M::NONE);
        assert_eq!(c.tabs.len(), 1);
        assert!(c.tabs[0].path.ends_with("src/engine.rs"));
    }

    #[cfg(unix)]
    #[test]
    fn quick_open_does_not_wait_for_git() {
        let s = crate::scratch::Scratch::new("code-slow-git");
        std::fs::write(s.join("engine.rs"), "x").unwrap();
        let run = |c: &str, a: &[&str]| {
            let o = crate::snap::clean(Path::new(c))
                .args(a)
                .current_dir(s.path())
                .output();
            assert!(o.unwrap().status.success(), "{c} {a:?}");
        };
        run("git", &["init", "-q"]);
        std::fs::create_dir_all(s.join(".git/info")).unwrap();
        // git waits here until somebody writes: a listing that takes until the keys are through
        let x = s.join(".git/info/exclude");
        if x.exists() {
            std::fs::remove_file(&x).unwrap();
        }
        run("mkfifo", &[&x.to_string_lossy()]);
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let w = std::thread::spawn(move || {
            let free = gate.recv_timeout(Duration::from_secs(60)).is_ok();
            drop(std::fs::File::options().write(true).open(&x).unwrap());
            std::fs::remove_file(&x).unwrap();
            free
        });
        let mut c = Code::new(s.path(), /* solo = */ true);
        c.ls = false;
        press(&mut c, K::Char('p'), M::CONTROL);
        press(&mut c, K::Char('e'), M::NONE);
        press(&mut c, K::Enter, M::NONE);
        assert!(matches!(c.prompt, Some(Prompt::Open { .. })));
        assert!(go.send(()).is_ok());
        assert!(w.join().unwrap(), "the keys waited for git");
        let hit = |c: &Code| matches!(&c.prompt, Some(Prompt::Open { hits, .. }) if hits.iter().any(|h| h == "engine.rs"));
        let t0 = Instant::now();
        while !hit(&c) && t0.elapsed() < Duration::from_secs(30) {
            c.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(hit(&c), "the file never shows up");
    }

    #[test]
    fn typing_at_the_end_of_a_long_file_keeps_the_colouring() {
        let (_s, mut c) = view(&"let a = 1; // note\n".repeat(100));
        c.tabs[0].lang = hl::Lang::of(Path::new("a.rs"));
        drop(c.carries(&c.tabs[0], 100));
        // a mark that survives only while the lines above the edit are not read again
        c.hc.borrow_mut().get_mut(&c.tabs[0].path).unwrap()[10] = Carry::Block;
        press(&mut c, K::End, M::CONTROL);
        press(&mut c, K::Char('a'), M::NONE);
        assert_eq!(c.carries(&c.tabs[0], 100)[10], Carry::Block);
        c.tabs[0].goto((0, 0));
        press(&mut c, K::Char('a'), M::NONE);
        assert_eq!(c.carries(&c.tabs[0], 100)[10], Carry::None);
    }

    #[test]
    fn completes_the_word_before_the_cursor() {
        let s = crate::scratch::Scratch::new("code-comp");
        let p = s.join("c.rs");
        std::fs::write(&p, "fn main() { v.pu }\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.open(&p);
        c.tabs[0].goto((0, 16));
        let it = |l: &str| Item {
            label: l.into(),
            detail: String::new(),
            text: l.into(),
            filter: l.into(),
            sort: String::new(),
            over: None,
        };
        let tp = c.tabs[0].path.clone();
        c.got_items(
            &tp,
            (0, 16),
            "fn main() { v.pu }",
            vec![it("len"), it("push"), it("push_str"), it("pop")],
        );
        let shown: Vec<&str> = c
            .comp
            .as_ref()
            .unwrap()
            .shown
            .iter()
            .map(|&i| c.comp.as_ref().unwrap().items[i].label.as_str())
            .collect();
        assert_eq!(shown, ["push", "push_str"]);
        press(&mut c, K::Down, M::NONE);
        press(&mut c, K::Tab, M::NONE);
        assert_eq!(c.tabs[0].l[0], "fn main() { v.push_str }");
        assert!(c.comp.is_none());
    }

    #[test]
    fn underlines_diagnostic_ranges() {
        let d = |a, b, sev| Diag {
            a,
            b,
            sev,
            msg: String::new(),
        };
        let ds = [
            d((0, 2), (0, 4), Sev::Warn),
            d((0, 3), (1, 1), Sev::Error),
            d((2, 9), (2, 9), Sev::Error),
        ];
        assert_eq!(
            under(&ds, 0, 5),
            [
                None,
                None,
                Some(Sev::Warn),
                Some(Sev::Error),
                Some(Sev::Error)
            ]
        );
        assert_eq!(under(&ds, 1, 3), [Some(Sev::Error), None, None]);
        assert_eq!(under(&ds, 2, 3), [None, None, Some(Sev::Error)]);
    }

    #[test]
    fn git_marks_follow_edits() {
        let s = crate::scratch::Scratch::new("code-gm");
        let p = s.join("g.txt");
        std::fs::write(&p, "a\nb\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.open(&p);
        c.heads
            .insert(c.tabs[0].path.clone(), vec!["a".into(), "b".into()]);
        assert_eq!(c.marks(&c.tabs[0]), [None, None]);
        press(&mut c, K::End, M::NONE);
        press(&mut c, K::Char('!'), M::NONE);
        assert_eq!(c.marks(&c.tabs[0]), [Some(Mark::Mod), None]);
    }

    #[test]
    fn highlighting_follows_undo_and_reload() {
        let (s, mut c) = view("int a;\nint b;\n");
        c.tabs[0].lang = hl::Lang::of(Path::new("a.c"));
        let start = |c: &Code| c.carries(&c.tabs[0], 1)[1];
        assert_eq!(start(&c), Carry::None);
        press(&mut c, K::Char('/'), M::NONE);
        press(&mut c, K::Char('*'), M::NONE);
        assert_eq!(start(&c), Carry::Block);
        press(&mut c, K::Char('z'), M::CONTROL);
        assert!(!c.dirty());
        assert_eq!(start(&c), Carry::None);
        std::fs::write(s.join("a.txt"), "/*\n*/\n").unwrap();
        press(&mut c, K::Char('r'), M::CONTROL);
        assert_eq!(start(&c), Carry::Block);
    }

    #[test]
    fn searches_text_in_all_files() {
        let s = crate::scratch::Scratch::new("code-grep");
        std::fs::write(s.join("x.txt"), "one\nİ Needle here\n").unwrap();
        let hits = tree::hits("x.txt:2:  İ Needle here\nbroken line\n");
        assert_eq!(
            hits,
            [Hit {
                rel: "x.txt".into(),
                line: 1,
                text: "İ Needle here".into()
            }]
        );
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.prompt = Some(Prompt::Grep {
            q: "needle".into(),
            hits,
            sel: 0,
        });
        press(&mut c, K::Enter, M::NONE);
        assert_eq!(c.tabs[0].cur, (1, 2));
    }

    #[test]
    fn vim_keys_edit_and_save() {
        let s = crate::scratch::Scratch::new("code-vim");
        let p = s.join("v.txt");
        std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ true);
        c.open(&p);
        assert!(c.bar());
        press(&mut c, K::F(2), M::NONE);
        assert!(!c.bar());
        for ch in "jdd".chars() {
            press(&mut c, K::Char(ch), M::NONE);
        }
        assert_eq!(c.clip, "two\n");
        press(&mut c, K::Char('p'), M::NONE);
        assert_eq!(c.tabs[0].l, ["one", "three", "two"]);
        for ch in ":wq".chars() {
            press(&mut c, K::Char(ch), M::NONE);
        }
        assert_eq!(press(&mut c, K::Enter, M::NONE), Out::Quit);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\nthree\ntwo\n");
    }

    /// Asks for a slow clipboard, does `act` while it is still on its way and lets it answer.
    fn slow_paste(c: &mut Code, act: impl FnOnce(&mut Code)) {
        use std::sync::Mutex;
        // held while the clipboard must not answer; the outer lock keeps tests apart
        static ONE: Mutex<()> = Mutex::new(());
        static GATE: Mutex<()> = Mutex::new(());
        fn slow() -> crate::img::Clip {
            drop(GATE.lock().unwrap_or_else(|p| p.into_inner()));
            crate::img::Clip::Text("x".into())
        }
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        let gate = GATE.lock().unwrap_or_else(|p| p.into_inner());
        c.clipbg(slow);
        c.tick();
        assert!(c.crx.is_some());
        act(c);
        drop(gate);
        let t = Instant::now();
        while c.crx.is_some() && t.elapsed() < Duration::from_secs(60) {
            c.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(c.crx.is_none());
    }

    #[test]
    fn a_slow_clipboard_does_not_hold_up_the_editor() {
        let (_s, mut c) = view("ab\n");
        slow_paste(&mut c, |c| assert_eq!(c.tabs[0].l, ["ab"]));
        assert_eq!(c.tabs[0].l, ["xab"]);
    }

    #[test]
    fn a_quick_clipboard_pastes_before_the_next_key() {
        // a busy machine can miss the short wait now and then, but not every time
        let quick = (0..50).any(|_| {
            let (_s, mut c) = view("ab\n");
            c.clipbg(|| crate::img::Clip::Text("x".into()));
            press(&mut c, K::Char('y'), M::NONE);
            c.tabs[0].l == ["xyab"]
        });
        assert!(quick);
    }

    #[test]
    fn a_clipboard_without_text_pastes_nothing_into_the_editor() {
        let (_s, mut c) = view("ab\n");
        c.clip = "old".into();
        let (_tx, rx) = channel();
        c.crx = Some((rx, c.spot().unwrap()));
        c.clipped(crate::img::Clip::NoText);
        assert_eq!(c.tabs[0].l, ["ab"]);
        assert_eq!(
            c.msg.as_ref().map(|m| m.0.as_str()),
            Some(crate::img::NO_TEXT)
        );
    }

    /// The rows of the view drawn at `w` columns, with `chat` as the state of the chat.
    fn drawn(c: &mut Code, w: u16, chat: &str) -> Vec<String> {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 10))
            .expect("the test backend cannot fail");
        t.draw(|f| {
            c.draw(f, chat);
        })
        .expect("the test backend cannot fail");
        t.backend()
            .to_string()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn wide_text_on_the_right_of_the_status_line_stays_whole() {
        let (_s, mut c) = view("ab\n");
        c.branch = Some("設計資料".into());
        let v = drawn(&mut c, 120, "確認と更新の作業中");
        let last = v.last().expect("ten rows");
        for part in ["⎇ 設計資料", "確認と更新の作業中", "ctrl+q quit"] {
            assert!(last.contains(part), "{part}: {last:?}");
        }
    }

    #[test]
    fn wide_completions_are_shown_whole_with_their_detail() {
        let (_s, mut c) = view("\n");
        let item = |label: &str, detail: &str| Item {
            label: label.into(),
            detail: detail.into(),
            text: String::new(),
            filter: String::new(),
            sort: String::new(),
            over: None,
        };
        let b = &c.tabs[0];
        c.comp = Some(Comp {
            items: vec![item("設計資料の確認", "型の説明"), item("x", "y")],
            shown: vec![0, 1],
            sel: 0,
            at: b.cur,
            of: (b.path.clone(), b.rev, b.cur),
        });
        let v = drawn(&mut c, 80, "");
        let row = |s: &str| v.iter().find(|l| l.contains(s)).cloned();
        let long = row("設計資料の確認").expect("the whole label shows");
        assert!(long.contains("型の説明"), "{long:?}");
    }

    #[test]
    fn a_late_clipboard_goes_nowhere_else() {
        let late = |c: &Code| c.msg.as_ref().is_some_and(|m| m.0.contains("was slow"));

        let (s, mut c) = view("ab\n");
        let p = s.join("other.rs");
        std::fs::write(&p, "cd\n").unwrap();
        slow_paste(&mut c, |c| {
            c.tabs.push(Buf::open(&p).unwrap());
            c.act = c.tabs.len() - 1;
        });
        assert!(c.tabs.iter().all(|b| !b.dirty) && late(&c));

        let (_s, mut c) = view("ab\n");
        slow_paste(&mut c, |c| {
            press(c, K::Char('g'), M::CONTROL);
        });
        assert!(matches!(&c.prompt, Some(Prompt::Goto(q)) if q.is_empty()) && late(&c));

        let (_s, mut c) = view("ab\n");
        slow_paste(&mut c, |c| {
            press(c, K::Right, M::NONE);
        });
        assert_eq!(c.tabs[0].l, ["ab"]);
        assert!(late(&c));

        let (_s, mut c) = view("ab\n");
        slow_paste(&mut c, |c| c.focus = Focus::Tree);
        assert_eq!(c.tabs[0].l, ["ab"]);
        assert!(late(&c));
    }

    #[test]
    fn going_back_to_the_chat_drops_a_slow_paste() {
        // every way back: ctrl+e, ctrl+q, ctrl+l (send) and esc in the file tree
        for (k, m) in [
            (K::Char('e'), M::CONTROL),
            (K::Char('q'), M::CONTROL),
            (K::Char('l'), M::CONTROL),
            (K::Esc, M::NONE),
        ] {
            let (_s, mut c) = view("ab\n");
            c.solo = false;
            let (tx, rx) = channel();
            c.crx = Some((rx, c.spot().unwrap()));
            if k == K::Esc {
                c.focus = Focus::Tree;
            }
            let mut a = crate::App::new();
            a.code = Some(c);
            a.cv = true;
            a.code_key(Ke::new(k, m));
            assert!(!a.cv, "{k:?}");
            assert!(
                tx.send(crate::img::Clip::Text("x".into())).is_err(),
                "{k:?}"
            );
        }
    }

    #[test]
    fn duplicating_a_line_keeps_the_column() {
        let (_s, mut c) = view("abc\n");
        c.tabs[0].goto((0, 1));
        press(&mut c, K::Char('d'), M::CONTROL);
        assert_eq!(c.tabs[0].l, ["abc", "abc"]);
        assert_eq!(c.tabs[0].cur, (1, 1));
    }

    /// A view of `t` after `ks` typed with vim keys on.
    fn vim_view(t: &str, ks: &str) -> (crate::scratch::Scratch, Code) {
        let (s, mut c) = view(t);
        press(&mut c, K::F(2), M::NONE);
        for ch in ks.chars() {
            press(&mut c, K::Char(ch), M::NONE);
        }
        (s, c)
    }

    #[test]
    fn copy_and_cut_take_all_of_a_visual_selection() {
        for (ks, clip, left) in [
            ("vll", "abc", "def"),
            ("lllvhh", "bcd", "aef"),
            ("v", "a", "bcdef"),
        ] {
            let (_s, mut c) = vim_view("abcdef\n", ks);
            press(&mut c, K::Char('c'), M::CONTROL);
            assert_eq!(c.clip, clip);
            press(&mut c, K::Char('x'), M::CONTROL);
            assert_eq!(c.clip, clip);
            assert_eq!(c.tabs[0].l, [left]);
            press(&mut c, K::Char('x'), M::NONE);
            assert_eq!(c.tabs[0].l[0].len(), left.len() - 1, "back in normal mode");
        }
        let (_s, mut c) = vim_view("abcdef\n", "vll");
        c.paste("X");
        assert_eq!(c.tabs[0].l, ["Xdef"]);
    }

    #[test]
    fn copy_takes_all_of_a_mouse_selection_with_vim_keys() {
        for key in ['c', 'x'] {
            let (_s, mut c) = vim_view("abcdef\n", "");
            c.tabs[0].anc = Some((0, 0));
            c.tabs[0].cur = (0, 6);
            press(&mut c, K::Char(key), M::CONTROL);
            assert_eq!(c.clip, "abcdef", "ctrl+{key}");
        }
    }

    #[test]
    fn pasting_over_whole_lines_keeps_their_place() {
        for (ks, want) in [
            ("yyGVp", &["one", "two", "one"][..]),
            ("yyjVp", &["one", "one", "three"]),
            ("yyjVjp", &["one", "one"]),
            ("yyVGp", &["one"]),
            ("ylGVp", &["one", "two", "o"]),
        ] {
            let (_s, c) = vim_view("one\ntwo\nthree\n", ks);
            assert_eq!(c.tabs[0].l, want, "{ks}");
        }
    }

    /// A view of `t` after `ks` typed with vim keys on and `reg` in the register.
    fn vim_register(t: &str, reg: &str, ks: &str) -> (crate::scratch::Scratch, Code) {
        let (s, mut c) = vim_view(t, "");
        c.clip = reg.into();
        for ch in ks.chars() {
            press(&mut c, K::Char(ch), M::NONE);
        }
        (s, c)
    }

    #[test]
    fn visual_paste_does_what_vim_does() {
        const FOO: &str = "foo bar baz\n";
        const ABC: &str = "a\nb\nc\n";
        const TWO: &str = "one two\nthree four\nfive\n";
        for (t, reg, ks, want, cur, after) in [
            (FOO, "XYZ\n", "wvep", "foo \nXYZ\n baz", (1, 0), "bar"),
            (FOO, "XYZ\n", "wveP", "foo \nXYZ\n baz", (1, 0), "XYZ\n"),
            (FOO, "XYZ\n", "wevbp", "foo \nXYZ\n baz", (1, 0), "bar"),
            (FOO, "XYZ\n", "vep", "\nXYZ\n bar baz", (1, 0), "foo"),
            (FOO, "XYZ\n", "wwvep", "foo bar \nXYZ\n", (1, 0), "baz"),
            (FOO, "XYZ\n", "vwwep", "\nXYZ\n", (1, 0), "foo bar baz"),
            (
                FOO,
                "XYZ\n",
                "wve3p",
                "foo \nXYZ\nXYZ\nXYZ\n baz",
                (1, 0),
                "bar",
            ),
            (
                FOO,
                "XYZ\n",
                "wve2P",
                "foo \nXYZ\nXYZ\n baz",
                (1, 0),
                "XYZ\n",
            ),
            (
                FOO,
                "  in\nout\n",
                "wvep",
                "foo \n  in\nout\n baz",
                (1, 2),
                "bar",
            ),
            (FOO, "\n", "wvep", "foo \n\n baz", (1, 0), "bar"),
            (FOO, "x\n\n", "wvep", "foo \nx\n\n baz", (1, 0), "bar"),
            (FOO, "QQ", "wvep", "foo QQ baz", (0, 5), "bar"),
            (FOO, "QQ", "wveP", "foo QQ baz", (0, 5), "QQ"),
            (FOO, "Q", "wve3p", "foo QQQ baz", (0, 6), "bar"),
            (FOO, "a\nb", "wvep", "foo a\nb baz", (0, 4), "bar"),
            (FOO, "a\nb", "wve2p", "foo a\nba\nb baz", (0, 4), "bar"),
            ("aé b😀c d\n", "ü\n", "wvep", "aé \nü\nc d", (1, 0), "b😀"),
            (
                TWO,
                "XYZ\n",
                "wvjbep",
                "one \nXYZ\n four\nfive",
                (1, 0),
                "two\nthree",
            ),
            (
                TWO,
                "X\nY\n",
                "wvjp",
                "one \nX\nY\n four\nfive",
                (1, 0),
                "two\nthree",
            ),
            (TWO, "Q", "wvjp", "one Q four\nfive", (0, 4), "two\nthree"),
            ("a\n\nb\n", "XYZ\n", "jvp", "a\n\nXYZ\nb", (2, 0), "\n"),
            ("a\n\nb\n", "Q", "jvp", "a\nQb", (1, 0), "\n"),
            (
                "ab cd\n\nb\n",
                "XYZ\n",
                "wvjp",
                "ab \nXYZ\nb",
                (1, 0),
                "cd\n\n",
            ),
            ("a\n\n", "XYZ\n", "jvp", "a\n\nXYZ\n", (2, 0), "XYZ\n"),
            (ABC, "XYZ\n", "jVp", "a\nXYZ\nc", (1, 0), "b\n"),
            (ABC, "XYZ\n", "jVP", "a\nXYZ\nc", (1, 0), "XYZ\n"),
            (ABC, "X\nY\n", "jVjp", "a\nX\nY", (1, 0), "b\nc\n"),
            (ABC, "Q", "jVp", "a\nQ\nc", (1, 0), "b\n"),
            (ABC, "q\nr", "jVp", "a\nq\nr\nc", (1, 0), "b\n"),
            (ABC, "XYZ\n", "jV3p", "a\nXYZ\nXYZ\nXYZ\nc", (1, 0), "b\n"),
            (ABC, "Q", "jV3p", "a\nQ\nQ\nQ\nc", (1, 0), "b\n"),
            (ABC, "  X\n", "jVp", "a\n  X\nc", (1, 2), "b\n"),
            (ABC, "XYZ\n", "GVp", "a\nb\nXYZ", (2, 0), "c\n"),
            ("a\n\nc\n", "XYZ\n", "jVp", "a\nXYZ\nc", (1, 0), "\n"),
        ] {
            let (_s, mut c) = vim_register(t, reg, ks);
            let case = format!("{t:?} {reg:?} {ks}");
            assert_eq!(c.tabs[0].l.join("\n"), want, "{case}");
            assert_eq!(c.tabs[0].cur, cur, "{case}");
            assert_eq!(c.clip, after, "{case}");
            assert_eq!(c.tabs[0].anc, None, "{case}");
            press(&mut c, K::Char('u'), M::NONE);
            assert_eq!(c.tabs[0].l.join("\n") + "\n", t, "{case}: one undo");
        }
    }

    #[test]
    fn an_undo_after_a_visual_paste_keeps_what_was_done_before() {
        for reg in ["XYZ\n", "Q"] {
            let (_s, c) = vim_register("abc\n\n", reg, "xjvpu");
            assert_eq!(c.tabs[0].l, ["bc", ""], "{reg:?}");
        }
    }

    #[test]
    fn visual_paste_of_an_empty_register_keeps_the_selection() {
        for (ks, anc, cur) in [
            ("wvep", (0, 4), (0, 6)),
            ("wveP", (0, 4), (0, 6)),
            ("V3p", (0, 0), (0, 0)),
        ] {
            let (_s, c) = vim_register("foo bar baz\n", "", ks);
            assert_eq!(c.tabs[0].l, ["foo bar baz"], "{ks}");
            assert_eq!((c.tabs[0].anc, c.tabs[0].cur), (Some(anc), cur), "{ks}");
            assert!(!c.tabs[0].dirty, "{ks}");
            let said = c.msg.as_ref().map(|m| m.0.as_str());
            assert_eq!(said, Some("nothing in the register to paste"), "{ks}");
        }
    }

    #[test]
    fn tabs_saved_under_a_prefixed_windows_root_come_back() {
        let s = crate::scratch::Scratch::new("code-keep-prefix");
        std::fs::write(s.join("b.rs"), "x\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.sf = s.join("state.json").to_string_lossy().into_owned();
        let key = format!(r"\\?\{}", c.tree.root.display());
        let tab = serde_json::json!({"path": c.tree.root.join("b.rs")});
        let all = serde_json::json!({"roots": {key: {"tabs": [tab]}}});
        std::fs::write(&c.sf, all.to_string()).unwrap();
        c.restore();
        assert_eq!(c.tabs.len(), 1);
    }

    #[test]
    fn a_saved_tab_that_cannot_open_says_why() {
        let s = crate::scratch::Scratch::new("code-keep-binary");
        std::fs::write(s.join("b.rs"), "x\0y\n").unwrap();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.sf = s.join("state.json").to_string_lossy().into_owned();
        let key = c.tree.root.to_string_lossy().into_owned();
        let tab = serde_json::json!({"path": c.tree.root.join("b.rs")});
        let all = serde_json::json!({"roots": {key: {"tabs": [tab]}}});
        std::fs::write(&c.sf, all.to_string()).unwrap();
        c.restore();
        assert!(c.tabs.is_empty());
        let msg = c.msg.as_ref().map(|m| m.0.as_str());
        assert_eq!(msg, Some("cannot open b.rs: binary file"));
    }

    #[test]
    fn tabs_survive_a_restart() {
        let s = crate::scratch::Scratch::new("code-keep");
        std::fs::create_dir_all(s.join("src")).unwrap();
        std::fs::write(s.join("src/a.rs"), "a\nb\nc\n").unwrap();
        std::fs::write(s.join("b.rs"), "x\n").unwrap();
        let sf = s.join("state.json").to_string_lossy().into_owned();
        let mut c = Code::new(s.path(), /* solo = */ false);
        c.sf = sf.clone();
        c.restore();
        c.open(&s.join("src/a.rs"));
        c.open(&s.join("b.rs"));
        c.act = 0;
        c.tabs[0].goto((2, 1));
        press(&mut c, K::F(2), M::NONE);
        c.persist();
        c.disk.wait(Duration::from_secs(30));
        let mut d = Code::new(s.path(), /* solo = */ false);
        d.sf = sf;
        d.restore();
        assert_eq!(d.tabs.len(), 2);
        assert_eq!(d.act, 0);
        assert_eq!(d.tabs[0].cur, (2, 1));
        assert!(d.vim.is_some());
        assert!(d.tree.rows.iter().any(|r| r.path.ends_with("src/a.rs")));
    }
}
