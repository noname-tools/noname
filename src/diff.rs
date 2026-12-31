//! noname's own `/diff`: what changed in the working folder, computed with git, in the shape the
//! diff panel reads. External diff drivers, textconv filters and pagers never run.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::snap::{self, Budget, Fail, Place, Shadow};
use crate::{App, Pk};

/// How long computing the changes may take.
const LIMIT: Duration = Duration::from_secs(60);
/// The most files listed.
const MAX_FILES: usize = 1000;
/// The most diff lines kept of one file.
const MAX_LINES: usize = 1000;
/// The most characters kept of one line.
const MAX_WIDTH: usize = 500;

/// A `/diff` that is being computed.
pub(crate) struct Job {
    rx: Receiver<Result<Value, String>>,
    /// What Claude Code said when it could not answer itself.
    instead_of: Option<String>,
}

#[derive(Default)]
struct File {
    path: String,
    status: &'static str,
    untracked: bool,
    binary: bool,
    added: usize,
    removed: usize,
    hunks: Vec<Value>,
}

#[derive(Default)]
struct Hunk {
    at: [u64; 4],
    lines: Vec<String>,
}

/// The changes of the working folder. Outside a git repository they are those since the snapshot
/// `first`; without `first` there is only the repository to compare with.
fn compute(place: &Place, first: Option<Result<Option<String>, Fail>>) -> Result<Value, String> {
    let budget = Budget::new(LIMIT);
    let failed = |f: Fail| f.why();
    if let Some(d) = repository(place, &budget).map_err(failed)? {
        return Ok(d);
    }
    match first {
        Some(Ok(Some(id))) => {
            let (raw, patch) = Shadow::open(place, &budget)
                .and_then(|s| s.diff(&id, &budget))
                .map_err(failed)?;
            Ok(shape(parse(&raw, &patch)))
        }
        Some(Ok(None)) => Ok(shape(vec![])),
        Some(Err(f)) => Err(format!("this is not a git repository and {}", f.why())),
        None => Err("this is not a git repository".into()),
    }
}

/// A command on the user's repository that changes nothing in it.
fn users(git: &Path, place: &Place, dir: &Path, args: &[&str]) -> Command {
    let mut c = snap::clean(git);
    c.current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("HOME", &place.home);
    match &place.config {
        Some(x) => c.env("XDG_CONFIG_HOME", x),
        None => c.env_remove("XDG_CONFIG_HOME"),
    };
    for set in [
        "core.fsmonitor=false",
        "core.hooksPath=/dev/null",
        "core.quotepath=false",
        "core.splitIndex=false",
    ] {
        c.args(["-c", set]);
    }
    c.arg("-c")
        .arg(format!("core.bigFileThreshold={}", place.max_bytes))
        .args(args);
    c
}

/// The changes against `HEAD` and the untracked files, or `None` outside a git repository.
fn repository(place: &Place, budget: &Budget) -> Result<Option<Value>, Fail> {
    let git = place.git.clone().ok_or(Fail::NoGit)?;
    let top = snap::run(
        &mut users(&git, place, &place.cwd, &["rev-parse", "--show-toplevel"]),
        vec![],
        budget,
    )?;
    if !top.ok {
        if top.err.contains("not a git repository") {
            return Ok(None);
        }
        return Err(Fail::Other(top.why()));
    }
    let top = PathBuf::from(top.line());
    let (cwd, home) = (snap::real(&place.cwd), snap::real(&place.home));
    // a repository around the whole home folder is only looked at where the user works
    let spec = match cwd.strip_prefix(&top) {
        Ok(r) if snap::too_high(&top, &home) && !r.as_os_str().is_empty() => {
            r.to_string_lossy().replace('\\', "/")
        }
        _ => ".".into(),
    };
    static NEXT: AtomicU32 = AtomicU32::new(0);
    crate::sys::private_dir(&place.base).map_err(|e| Fail::io("make", &place.base, &e))?;
    // git refreshes the index before it compares, so it gets a copy of the user's to do that in
    let index = place.base.join(format!(
        "diff-index-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let found = compare(&git, place, &top, &spec, &index, budget);
    match std::fs::remove_file(&index) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(Fail::io("remove", &index, &e));
        }
        _ => {}
    }
    found.map(Some)
}

fn compare(
    git: &Path,
    place: &Place,
    top: &Path,
    spec: &str,
    index: &Path,
    budget: &Budget,
) -> Result<Value, Fail> {
    let run = |args: &[&str], own_index: bool| {
        let mut c = users(git, place, top, args);
        if own_index {
            c.env("GIT_INDEX_FILE", index);
        }
        snap::run(&mut c, vec![], budget)
    };
    let need = |args: &[&str]| {
        let o = run(args, true)?;
        if o.ok {
            Ok(o.out)
        } else {
            Err(Fail::Other(o.why()))
        }
    };
    let theirs = run(&["rev-parse", "--git-path", "index"], false)?;
    let theirs = top.join(theirs.line());
    if theirs.is_file() {
        snap::copy_keeping_time(&theirs, index)?;
    }
    // it exits with failure when files changed, which is what is asked about
    run(&["update-index", "-q", "--refresh"], true)?;
    let head = run(&["rev-parse", "-q", "--verify", "HEAD^{tree}"], false)?;
    let base = if head.ok {
        head.line()
    } else {
        String::from_utf8_lossy(&need(&["hash-object", "-t", "tree", "--stdin"])?)
            .trim()
            .to_string()
    };
    let raw = need(&[
        "diff-index",
        "--raw",
        "-z",
        "--no-renames",
        &base,
        "--",
        spec,
    ])?;
    let patch = need(&[
        "diff-index",
        "-p",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        &base,
        "--",
        spec,
    ])?;
    let mut files = parse(&raw, &patch);
    let others = need(&["ls-files", "-z", "-o", "--exclude-standard", "--", spec])?;
    for p in snap::fields(&others) {
        budget.check()?;
        if !p.ends_with(b"/") && files.len() <= MAX_FILES {
            files.extend(untracked(top, &p, place.max_bytes)?);
        }
    }
    Ok(shape(files))
}

/// A file git does not know yet, as an added one.
fn untracked(top: &Path, path: &[u8], max: u64) -> Result<Option<File>, Fail> {
    let full = top.join(snap::os_path(path));
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let m = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if gone(&e) => return Ok(None),
        Err(e) => return Err(Fail::io("read", &full, &e)),
    };
    let mut f = File {
        path: String::from_utf8_lossy(path).into_owned(),
        status: "added",
        untracked: true,
        ..File::default()
    };
    let text = if m.is_symlink() {
        let to = std::fs::read_link(&full).map_err(|e| Fail::io("read", &full, &e))?;
        to.to_string_lossy().into_owned()
    } else if !m.is_file() || m.len() > max {
        f.binary = true;
        return Ok(Some(f));
    } else {
        match std::fs::read(&full) {
            Ok(b) if !b.iter().take(8000).any(|&c| c == 0) => {
                String::from_utf8_lossy(&b).into_owned()
            }
            // a file that cannot be read is named, as a binary one is
            _ => {
                f.binary = true;
                return Ok(Some(f));
            }
        }
    };
    let total = text.lines().count();
    f.added = total;
    if total > 0 {
        let lines = text
            .lines()
            .take(MAX_LINES)
            .map(|l| format!("+{l}"))
            .collect();
        let hunk = Hunk {
            at: [0, 0, 1, total as u64],
            lines,
        };
        f.hunks.push(finish(hunk, total));
    }
    Ok(Some(f))
}

fn clean_line(l: &str) -> String {
    let l: String = l.trim_end_matches('\r').chars().take(MAX_WIDTH).collect();
    crate::text::defang(&l.replace('\t', "    "))
}

/// The hunk as the panel reads it; `total` counts all its lines, also those that were cut.
fn finish(h: Hunk, total: usize) -> Value {
    let mut lines: Vec<String> = h.lines.iter().map(|l| clean_line(l)).collect();
    if total > lines.len() {
        lines.push(format!(" … {} more lines not shown", total - lines.len()));
    }
    json!({"oldStart": h.at[0], "oldLines": h.at[1], "newStart": h.at[2], "newLines": h.at[3], "lines": lines})
}

/// The start and length of both sides from a `@@ -1,2 +3,4 @@` line.
fn header(l: &str) -> [u64; 4] {
    let mut at = [0, 1, 0, 1];
    for (i, side) in l.split_whitespace().skip(1).take(2).enumerate() {
        for (j, n) in side.get(1..).unwrap_or("").split(',').enumerate().take(2) {
            if let Ok(n) = n.parse() {
                at[i * 2 + j] = n;
            }
        }
    }
    at
}

/// The files of git's raw list `raw` (`-z`) with their changes from the patch `patch` of the same
/// comparison, which has its files in the same order.
fn parse(raw: &[u8], patch: &[u8]) -> Vec<File> {
    let patch = String::from_utf8_lossy(patch);
    let mut sections: Vec<Vec<&str>> = vec![];
    for l in patch.split('\n') {
        if l.starts_with("diff --git ") {
            sections.push(vec![]);
        } else if let Some(s) = sections.last_mut() {
            s.push(l);
        }
    }
    let mut sections = sections.into_iter();
    let mut files = vec![];
    for [head, path] in snap::fields(raw).as_chunks::<2>().0 {
        let letter = String::from_utf8_lossy(head)
            .split_whitespace()
            .last()
            .unwrap_or("M")
            .to_string();
        let mut f = File {
            path: String::from_utf8_lossy(path).into_owned(),
            status: match letter.as_str() {
                "A" => "added",
                "D" => "deleted",
                "T" => "type changed",
                "U" => "conflict",
                _ => "modified",
            },
            ..File::default()
        };
        // git shows a changed type as the old file going and the new one coming
        for _ in 0..if letter == "T" { 2 } else { 1 } {
            if let Some(s) = sections.next() {
                read_section(&s, &mut f);
            }
        }
        if files.len() <= MAX_FILES {
            files.push(f);
        }
    }
    files
}

fn read_section(lines: &[&str], f: &mut File) {
    let mut open: Option<(Hunk, usize)> = None;
    let mut kept: usize = 0;
    let close = |open: &mut Option<(Hunk, usize)>, f: &mut File| {
        if let Some((h, total)) = open.take() {
            f.hunks.push(finish(h, total));
        }
    };
    for l in lines {
        if l.starts_with("@@ ") {
            close(&mut open, f);
            open = Some((
                Hunk {
                    at: header(l),
                    lines: vec![],
                },
                0,
            ));
        } else if let Some((h, total)) = &mut open {
            let marker = l.chars().next();
            if !matches!(marker, Some(' ' | '+' | '-')) {
                continue;
            }
            f.added += usize::from(marker == Some('+'));
            f.removed += usize::from(marker == Some('-'));
            *total += 1;
            if kept < MAX_LINES {
                h.lines.push((*l).to_string());
                kept += 1;
            }
        } else if l.starts_with("Binary files ") {
            f.binary = true;
        }
    }
    close(&mut open, f);
}

fn shape(mut files: Vec<File>) -> Value {
    files.truncate(MAX_FILES);
    let added: usize = files.iter().map(|f| f.added).sum();
    let removed: usize = files.iter().map(|f| f.removed).sum();
    let stats: Vec<Value> = files
        .iter()
        .map(|f| {
            json!({"path": f.path, "added": f.added, "removed": f.removed, "isBinary": f.binary,
                "isUntracked": f.untracked, "status": f.status})
        })
        .collect();
    let hunks: Vec<Value> = files
        .iter()
        .map(|f| json!({"path": f.path, "hunks": f.hunks}))
        .collect();
    json!({"perFileStats": stats, "hunks": hunks,
        "stats": {"filesCount": files.len(), "linesAdded": added, "linesRemoved": removed}})
}

/// The rows of the diff list as (label, change, path).
fn rows(d: &Value) -> Vec<(String, String, String)> {
    d["perFileStats"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| {
            let st = crate::engine::sv(x, "status");
            let r = if x["isBinary"] == true {
                "binary".to_string()
            } else {
                format!(
                    "+{} -{}",
                    x["added"].as_u64().unwrap_or(0),
                    x["removed"].as_u64().unwrap_or(0)
                )
            };
            let path = crate::engine::sv(x, "path");
            let label = if x["isUntracked"] == true {
                format!("{path}  new")
            } else if !st.is_empty() && st != "modified" {
                format!("{path}  {st}")
            } else {
                path.clone()
            };
            (label, r, path)
        })
        .collect()
}

impl App {
    /// Puts the changes `d` into the open diff list.
    pub(crate) fn showdiff(&mut self, d: Value) {
        let rows = rows(&d);
        let s = &d["stats"];
        if let Some(k) = &mut self.pk
            && k.kind == 3
        {
            k.title = format!(
                "diff  {} files  +{} -{}",
                s["filesCount"].as_u64().unwrap_or(0),
                s["linesAdded"].as_u64().unwrap_or(0),
                s["linesRemoved"].as_u64().unwrap_or(0)
            );
            k.sel = k.sel.min(rows.len().saturating_sub(1));
            k.items = rows;
        }
        self.diff = Some(d);
    }

    /// Opens the diff list and computes the changes in the background.
    pub(crate) fn diffopen(&mut self) {
        self.pk = Some(Pk {
            kind: 3,
            title: "diff".into(),
            ..Default::default()
        });
        let first = self.first_snapshot();
        self.diffjob(Some(first), None);
    }

    /// Claude Code could not list the changes, and `said` why: noname tries itself.
    pub(crate) fn diff_instead(&mut self, said: String) {
        self.diffjob(None, Some(said));
    }

    fn diffjob(&mut self, first: Option<Result<Option<String>, Fail>>, instead_of: Option<String>) {
        let place = match self.snaps.place.clone() {
            Some(p) => Ok(p),
            None if crate::sys::is_live() => std::env::current_dir()
                .map(Place::new)
                .map_err(|e| format!("no working folder: {}", crate::sys::why(&e))),
            None => Err("no working folder".to_string()),
        };
        let rx = crate::job(move || compute(&place?, first));
        self.dfq = Some(Job { rx, instead_of });
    }

    /// Shows the changes once they are computed.
    pub(crate) fn diffpoll(&mut self) {
        let Some(j) = &self.dfq else { return };
        let got = match j.rx.try_recv() {
            Ok(x) => x,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("it broke off".into()),
        };
        let Some(j) = self.dfq.take() else { return };
        let open = self.pk.as_ref().is_some_and(|p| p.kind == 3);
        match got {
            Ok(_) if !open => {}
            Ok(d) if rows(&d).is_empty() => {
                self.pk = None;
                self.toast("no changes");
            }
            Ok(d) => self.showdiff(d),
            Err(m) => {
                if open {
                    self.pk = None;
                }
                match j.instead_of {
                    Some(said) => self.fail(said),
                    None if open => self.fail(format!(
                        "the changes could not be listed: {m}  ·  check them with git diff"
                    )),
                    None => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
