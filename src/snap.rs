//! Snapshots of the working folder for every engine but Claude, which keeps its own: a prompt
//! waits until the files are recorded, and a rewind brings them back.

mod git;
mod shadow;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub(crate) use git::{Budget, clean, run};
pub(crate) use shadow::{
    Place, Restored, Shadow, copy_keeping_time, fields, os_path, real, too_high,
};

use crate::engine::Pics;
use crate::{App, B};

/// How long a restore or a count of files may take.
const SLOW: Duration = Duration::from_secs(120);

/// Why the files cannot be kept or brought back.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Fail {
    /// git is not installed.
    NoGit,
    /// The working folder is the home folder, above it, or the root.
    Folder,
    /// The folder holds more files than this.
    TooMany(usize),
    /// The snapshot did not finish in time.
    Slow,
    /// The snapshot was removed.
    Gone,
    /// Anything else, in words.
    Other(String),
}

impl Fail {
    /// A failure with the file `p`: `what` could not be done with it.
    pub(crate) fn io(what: &str, p: &Path, e: &std::io::Error) -> Fail {
        Fail::Other(format!(
            "cannot {what} {}: {}",
            crate::shown_path(&p.to_string_lossy()),
            crate::sys::why(e)
        ))
    }

    /// What went wrong.
    pub(crate) fn why(&self) -> String {
        match self {
            Fail::NoGit => "git is not installed".into(),
            Fail::Folder => "this is your home folder or above it".into(),
            Fail::TooMany(n) => format!("this folder holds more than {n} files"),
            Fail::Slow => "the snapshot took too long".into(),
            Fail::Gone => "the snapshot is gone, they are kept for 7 days".into(),
            Fail::Other(m) => m.clone(),
        }
    }

    /// What the user can do about it.
    fn todo(&self) -> &'static str {
        match self {
            Fail::NoGit => "install git and restart noname",
            Fail::Folder => "start noname in a project folder",
            Fail::TooMany(_) | Fail::Slow => "add big folders to .gitignore and restart noname",
            Fail::Gone | Fail::Other(_) => "use git to get the files back",
        }
    }
}

/// The first bytes of the SHA-256 of `b` in hex.
pub(crate) fn hash(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A prompt that is ready for the engine.
pub(crate) struct Outgoing {
    /// Where its user message is in the chat.
    pub(crate) at: usize,
    /// What was typed.
    pub(crate) typed: String,
    /// What the engine gets.
    pub(crate) text: String,
    /// Pasted images.
    pub(crate) imgs: Pics,
    /// The chat of the engine used before, which goes along.
    pub(crate) carry: Option<String>,
    /// Whether a turn ran when it was typed.
    pub(crate) was: bool,
}

/// A snapshot and the user message it was taken before.
struct Mark {
    at: usize,
    block: String,
    id: String,
}

/// A prompt that waits for its snapshot.
struct Held {
    out: Outgoing,
    rx: Receiver<Result<String, Fail>>,
    cancel: Arc<AtomicBool>,
    since: Instant,
    limit: Duration,
}

enum After {
    /// The conversation goes back too.
    Conversation(usize),
    Nothing,
    /// The conversation could not be cut, so the files were put back.
    PutBack,
}

struct Restoring {
    after: After,
    rx: Receiver<Result<Restored, Fail>>,
}

/// Ends a git job nobody waits for any more.
struct GiveUp(Arc<AtomicBool>);

impl Drop for GiveUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

enum Count {
    Running {
        rx: Receiver<Result<usize, Fail>>,
        _give_up: GiveUp,
    },
    Done(Option<usize>),
}

/// What the window knows about snapshots.
#[derive(Default)]
pub(crate) struct Snaps {
    /// The working folder's place; only the running program and tests set one.
    pub(crate) place: Option<Place>,
    /// Why this folder gets no snapshots for the rest of the session.
    off: Option<Fail>,
    told: bool,
    complained: bool,
    pruned: bool,
    marks: Vec<Mark>,
    /// The first snapshot of this chat.
    first: Option<String>,
    held: Option<Held>,
    restoring: Option<Restoring>,
    /// The files were brought back, and the conversation is being cut.
    restored: Option<Restored>,
    /// Why the files stayed, to be said once the conversation is cut.
    stayed: Option<Option<Fail>>,
    count: Option<(usize, Count)>,
}

impl Snaps {
    /// Whether a prompt still waits for its snapshot.
    pub(crate) fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Whether files are being restored.
    pub(crate) fn restoring(&self) -> bool {
        self.restoring.is_some()
    }

    /// Forgets the messages of a chat that was left.
    pub(crate) fn clear(&mut self) {
        if let Some(h) = self.held.take() {
            h.cancel.store(true, Ordering::Relaxed);
        }
        self.marks.clear();
        self.first = None;
        self.count = None;
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn summary(r: &Restored) -> String {
    let mut t = format!("{} file{} restored", r.changed, plural(r.changed));
    if r.left > 0 {
        t.push_str(&format!(", {} left as is", r.left));
    }
    t
}

/// The text and the time of user message `i`, which tell it from another one at the same place.
fn block(bs: &[B], i: usize) -> Option<String> {
    match bs.get(i) {
        Some(B::U(t, when)) => Some(hash(format!("{when}\0{t}").as_bytes())),
        _ => None,
    }
}

/// The file that keeps the snapshots of session `key` for after a restart.
fn chat_file(place: &Place, key: &str) -> std::path::PathBuf {
    place.dir().join("chats").join(hash(key.as_bytes()))
}

/// The snapshots saved for session `key`, as (id or `-`, hash of the prompt).
fn saved(place: &Place, key: &str) -> Vec<(String, String)> {
    let f = chat_file(place, key);
    let t = match std::fs::read_to_string(&f) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return vec![],
        Err(e) => {
            crate::errs().push(Fail::io("read", &f, &e).why());
            return vec![];
        }
    };
    t.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

fn save(place: &Place, key: &str, lines: &[(String, String)], append: bool) {
    let f = chat_file(place, key);
    let text: String = lines.iter().map(|(a, b)| format!("{a} {b}\n")).collect();
    let done = f
        .parent()
        .map_or(Ok(()), crate::sys::private_dir)
        .and_then(|()| {
            let mut o = std::fs::OpenOptions::new();
            o.create(true).write(true).append(append).truncate(!append);
            crate::sys::owner_only(&mut o).open(&f)
        })
        .and_then(|mut file| file.write_all(text.as_bytes()));
    if let Err(e) = done {
        crate::errs().push(format!(
            "files cannot be rewound after a restart: {}",
            Fail::io("write", &f, &e).why()
        ));
    }
}

impl App {
    /// The place for snapshots, when the engine in use takes part.
    fn snap_place(&mut self) -> Option<Place> {
        if self.en.is_none() || self.claude() {
            return None;
        }
        if self.snaps.place.is_none() && crate::sys::is_live() {
            match std::env::current_dir() {
                Ok(d) => self.snaps.place = Some(Place::new(d)),
                Err(e) => self.snap_failed(Fail::Other(format!(
                    "no working folder: {}",
                    crate::sys::why(&e)
                ))),
            }
        }
        self.snaps.place.clone()
    }

    fn session_key(&self) -> Option<String> {
        let e = self.en.as_ref()?;
        e.session().map(|s| format!("{}:{s}", e.id()))
    }

    /// Records the files and then sends `out` to the engine.
    pub(crate) fn dispatch(&mut self, out: Outgoing) {
        let place = self.snap_place();
        let Some(place) = place.filter(|_| self.snaps.off.is_none()) else {
            self.send_marked(out, None);
            return;
        };
        let limit = place.limit;
        let budget = Budget::new(limit);
        let cancel = budget.cancel();
        let prune = !std::mem::replace(&mut self.snaps.pruned, true);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let taken =
                Shadow::open(&place, &budget).and_then(|s| s.snapshot(&budget).map(|id| (s, id)));
            match taken {
                Ok((s, id)) => {
                    let _ = tx.send(Ok(id));
                    if prune && let Err(e) = s.prune() {
                        crate::errs()
                            .push(format!("old file snapshots were not removed: {}", e.why()));
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        });
        self.snaps.held = Some(Held {
            out,
            rx,
            cancel,
            since: Instant::now(),
            limit,
        });
    }

    fn send_marked(&mut self, out: Outgoing, id: Option<String>) {
        let at = out.at;
        let prompt = hash(out.text.trim().as_bytes());
        self.snaps.marks.retain(|m| m.at < at);
        if let (Some(id), Some(block)) = (&id, block(&self.bs, at)) {
            self.snaps.first.get_or_insert_with(|| id.clone());
            self.snaps.marks.push(Mark {
                at,
                block,
                id: id.clone(),
            });
        }
        if !self.deliver(out) {
            return;
        }
        if let (Some(place), Some(key)) = (self.snap_place(), self.session_key())
            && place.dir().is_dir()
        {
            let line = (id.unwrap_or_else(|| "-".into()), prompt);
            save(&place, &key, &[line], /* append = */ true);
        }
    }

    fn snap_failed(&mut self, f: Fail) {
        match f {
            // said when the user wants the files back
            Fail::NoGit | Fail::Folder | Fail::TooMany(_) => self.snaps.off = Some(f),
            Fail::Slow => {
                let secs = self.snaps.place.as_ref().map_or(0, |p| p.limit.as_secs());
                self.fail(format!(
                    "files cannot be rewound in this folder: the snapshot took over {secs} seconds  ·  {}",
                    f.todo()
                ));
                self.snaps.off = Some(f);
                self.snaps.told = true;
            }
            Fail::Gone | Fail::Other(_) => {
                if !std::mem::replace(&mut self.snaps.complained, true) {
                    self.fail(format!(
                        "no snapshot of the files: {}  ·  files cannot be rewound to this message",
                        f.why()
                    ));
                }
            }
        }
    }

    /// Takes a prompt that still waits for its snapshot back into the input.
    pub(crate) fn unhold(&mut self) -> bool {
        let Some(h) = self.snaps.held.take() else {
            return false;
        };
        h.cancel.store(true, Ordering::Relaxed);
        let o = h.out;
        if matches!(self.bs.get(o.at), Some(B::U(..))) {
            self.bs.remove(o.at);
        }
        let mut t = o.typed;
        if !self.inp.is_empty() {
            t = format!("{t}\n{}", self.inp);
        }
        self.setinp(t);
        self.carry = o.carry;
        self.busy = o.was;
        self.tq = None;
        self.toast("not sent, the message is back in the input");
        true
    }

    /// Moves on what waits for snapshots, restores and counts.
    pub(crate) fn snappoll(&mut self) {
        self.heldpoll();
        self.restorepoll();
        self.countpoll();
    }

    fn heldpoll(&mut self) {
        let Some(h) = &self.snaps.held else { return };
        let got = match h.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) if h.since.elapsed() < h.limit => return,
            Err(TryRecvError::Empty) => Err(Fail::Slow),
            Err(TryRecvError::Disconnected) => Err(Fail::Other("it broke off".into())),
        };
        let Some(h) = self.snaps.held.take() else {
            return;
        };
        // git must not go on reading files the engine is about to change
        h.cancel.store(true, Ordering::Relaxed);
        let id = match got {
            Ok(id) => Some(id),
            Err(f) => {
                self.snap_failed(f);
                None
            }
        };
        self.send_marked(h.out, id);
    }

    /// The snapshot taken before user message `i`; else why the folder has none, or `None` when
    /// only this message has none.
    fn snapshot_of(&mut self, i: usize) -> Result<String, Option<Fail>> {
        let now = block(&self.bs, i);
        if let Some(m) = self
            .snaps
            .marks
            .iter()
            .find(|m| m.at == i && Some(&m.block) == now.as_ref())
        {
            return Ok(m.id.clone());
        }
        self.resumed_snapshot(i)
            .ok_or_else(|| self.snaps.off.clone())
    }

    /// The same for a message that came back with a resumed session.
    fn resumed_snapshot(&mut self, i: usize) -> Option<String> {
        let text = match self.bs.get(i) {
            Some(B::U(t, when)) if when.is_empty() => hash(t.trim().as_bytes()),
            _ => return None,
        };
        let later = self
            .bs
            .iter()
            .skip(i + 1)
            .filter(|b| matches!(b, B::U(t, _) if hash(t.trim().as_bytes()) == text))
            .count();
        let (place, key) = (self.snap_place()?, self.session_key()?);
        saved(&place, &key)
            .into_iter()
            .rev()
            .filter(|(_, p)| *p == text)
            .nth(later)
            .map(|(id, _)| id)
            .filter(|id| id != "-")
    }

    /// The first snapshot of this chat, which `/diff` compares with outside a git repository.
    pub(crate) fn first_snapshot(&mut self) -> Result<Option<String>, Fail> {
        if self.snaps.first.is_some() {
            return Ok(self.snaps.first.clone());
        }
        if let Some(f) = &self.snaps.off {
            return Err(f.clone());
        }
        let (Some(place), Some(key)) = (self.snap_place(), self.session_key()) else {
            return Ok(None);
        };
        Ok(saved(&place, &key)
            .into_iter()
            .map(|(id, _)| id)
            .find(|id| id != "-"))
    }

    /// Rewinds to user message `i` with the files: `mode` 0 is code and conversation, 2 code only.
    pub(crate) fn rewind_files(&mut self, i: usize, mode: usize) {
        match (self.snapshot_of(i), self.snap_place()) {
            (Ok(id), Some(place)) => {
                let after = if mode == 0 {
                    After::Conversation(i)
                } else {
                    After::Nothing
                };
                self.restore(place, id, after);
                self.toast("rewinding...");
            }
            (r, _) => {
                let why = r.err().flatten();
                if mode == 0 {
                    self.snaps.stayed = Some(why);
                    self.rewind_chat(i, mode);
                } else {
                    self.no_files(why);
                }
            }
        }
    }

    fn restore(&mut self, place: Place, id: String, after: After) {
        let rx = crate::job(move || {
            let budget = Budget::new(SLOW);
            Shadow::open(&place, &budget)?.restore(&id, &budget)
        });
        self.snaps.restoring = Some(Restoring { after, rx });
        self.snaps.count = None;
    }

    fn no_files(&mut self, why: Option<Fail>) {
        match why {
            None => self.fail(
                "files cannot be rewound to before this message: noname has no snapshot of it  ·  use git to get them back",
            ),
            Some(_) if self.snaps.told => self.toast("files cannot be rewound in this folder"),
            Some(f) => {
                self.snaps.told = true;
                self.fail(format!(
                    "files cannot be rewound in this folder: {}  ·  {}",
                    f.why(),
                    f.todo()
                ));
            }
        }
    }

    fn restorepoll(&mut self) {
        let Some(r) = &self.snaps.restoring else {
            return;
        };
        let got = match r.rx.try_recv() {
            Ok(x) => x,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(Fail::Other("it broke off".into())),
        };
        let Some(r) = self.snaps.restoring.take() else {
            return;
        };
        match (r.after, got) {
            (After::Conversation(i), Ok(done)) => {
                self.keepinp();
                self.snaps.restored = Some(done);
                self.rewind_chat(i, 0);
            }
            (After::Nothing, Ok(done)) => self.toast(summary(&done)),
            (After::PutBack, Ok(_)) => {}
            (After::Conversation(_), Err(f)) => self.fail(format!(
                "files not restored, so the conversation stays too: {}  ·  rewind only the conversation to go on without them",
                f.why()
            )),
            (After::Nothing, Err(f)) => self.fail(format!(
                "files not restored: {}  ·  restore them with git or by hand",
                f.why()
            )),
            (After::PutBack, Err(f)) => self.fail(format!(
                "the files stay rewound: {}  ·  check them with /diff",
                f.why()
            )),
        }
    }

    /// The conversation could not be cut, so files that were brought back return to how they were.
    pub(crate) fn unrestore(&mut self) {
        self.snaps.stayed = None;
        let Some(done) = self.snaps.restored.take() else {
            return;
        };
        if done.changed > 0
            && let Some(place) = self.snap_place()
        {
            self.restore(place, done.undo, After::PutBack);
        }
    }

    /// Says what happened to the files once the conversation is cut at user message `i`.
    pub(crate) fn rewound_note(&mut self, mode: usize) -> String {
        if let Some(done) = self.snaps.restored.take() {
            return format!("rewound, {}", summary(&done));
        }
        if self.en.is_some() && mode == 0 {
            "rewound the conversation, files stay as they are".into()
        } else {
            "rewound".into()
        }
    }

    /// Says why the files stayed, when the user asked for them too.
    pub(crate) fn say_stayed(&mut self) {
        match self.snaps.stayed.take() {
            Some(Some(_)) if self.snaps.told => {}
            Some(why) => self.no_files(why),
            None => {}
        }
    }

    /// Takes the messages from chat block `i` on out of what is kept about the session.
    pub(crate) fn forget_snapshots(&mut self, i: usize) {
        let gone = self
            .bs
            .iter()
            .skip(i)
            .filter(|b| matches!(b, B::U(..)))
            .count();
        self.snaps.marks.retain(|m| m.at < i);
        if let (Some(place), Some(key)) = (self.snap_place(), self.session_key()) {
            let mut lines = saved(&place, &key);
            if !lines.is_empty() {
                lines.truncate(lines.len().saturating_sub(gone));
                save(&place, &key, &lines, /* append = */ false);
            }
        }
    }

    /// Counts the files a rewind would change while its question is on screen.
    fn countpoll(&mut self) {
        let Some((sel, Some(option))) = self.rw else {
            self.snaps.count = None;
            return;
        };
        let asked = self.users().get(sel).copied();
        let Some(i) = asked.filter(|_| option != 1 && !self.claude()) else {
            return;
        };
        match &mut self.snaps.count {
            Some((at, c)) if *at == i => {
                if let Count::Running { rx, .. } = c {
                    match rx.try_recv() {
                        // a failure shows when the files are restored
                        Ok(r) => *c = Count::Done(r.ok()),
                        Err(TryRecvError::Disconnected) => *c = Count::Done(None),
                        Err(TryRecvError::Empty) => {}
                    }
                }
            }
            _ => {
                let c = match (self.snapshot_of(i), self.snap_place()) {
                    (Ok(id), Some(place)) => {
                        let budget = Budget::new(SLOW);
                        let give_up = GiveUp(budget.cancel());
                        let rx =
                            crate::job(move || Shadow::open(&place, &budget)?.count(&id, &budget));
                        Count::Running {
                            rx,
                            _give_up: give_up,
                        }
                    }
                    _ => Count::Done(None),
                };
                self.snaps.count = Some((i, c));
            }
        }
    }

    /// The line under the rewind options that says how many files will change.
    pub fn rewind_count(&self, i: usize) -> Option<String> {
        match &self.snaps.count {
            Some((at, c)) if *at == i => match c {
                Count::Running { .. } => Some("counting the files...".into()),
                Count::Done(Some(0)) => Some("no files will change".into()),
                Count::Done(Some(n)) => Some(format!("{n} file{} will change", plural(*n))),
                Count::Done(None) => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
