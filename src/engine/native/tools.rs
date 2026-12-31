//! The tools the native engine gives a model: read, write, edit, bash, grep and glob.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::{base, one, sv, tail};
use crate::rules::{Act, Kind, Request};
use crate::{Ln, Tk};

/// What a tool may do, which decides whether it needs permission.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Need {
    /// Only reads.
    Read,
    /// Changes files.
    Edit,
    /// Changes a file that [`guarded`] names.
    Guarded,
    /// Runs commands.
    Shell,
    /// Reads what [`peek`] names.
    Peek,
}

/// Why a `read` or `grep` needs a question, with the real place it would read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Peek {
    /// A `.env` file, in the project or outside it.
    Secret(PathBuf),
    /// A file or folder outside the working folder.
    Outside(PathBuf),
}

/// The result of one tool call: text for the model and what the chat shows.
pub(crate) struct Out {
    pub(crate) text: String,
    pub(crate) ok: bool,
    pub(crate) sum: String,
    pub(crate) body: Vec<Ln>,
}

impl Out {
    fn err(m: impl Into<String>) -> Out {
        let m = m.into();
        Out {
            sum: one(&m, 48),
            text: format!("error: {m}"),
            ok: false,
            body: vec![],
        }
    }
}

const MAX: usize = 30_000;
/// The largest file `read` and `edit` load.
const MAXFILE: u64 = 64 << 20;
const SKIP: [&str; 6] = [".git", "node_modules", "target", ".venv", "dist", "build"];

/// A command line run by the platform shell.
///
/// # Errors
///
/// On Windows, when the command has several lines: `cmd` would run only the first.
pub(crate) fn shell(c: &str) -> Result<Command, &'static str> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // cmd does not understand Rust's \" quoting, so the line goes in unchanged
        let mut x = Command::new("cmd");
        x.raw_arg(cmd_args(c)?);
        Ok(x)
    }
    #[cfg(not(windows))]
    {
        let mut x = Command::new("sh");
        x.args(["-c", c]);
        Ok(x)
    }
}

/// What `cmd` gets to run the line `c`. With `/S` it takes off exactly the outer pair of quotes and
/// keeps every quote inside; `/D` leaves out the AutoRun commands of the registry.
#[cfg(any(windows, test))]
fn cmd_args(c: &str) -> Result<String, &'static str> {
    let c = c.trim();
    if c.contains(['\n', '\r']) {
        return Err(
            "this shell is cmd, which runs only the first line of a command  ·  join the lines with && or write a script file and run it",
        );
    }
    Ok(format!("/D /S /C \"{c}\""))
}

/// The tool definitions in OpenAI's `tools` format.
pub(crate) fn defs() -> Value {
    let f = |n: &str, d: &str, p: Value, req: &[&str]| {
        json!({"type": "function", "function": {"name": n, "description": d,
            "parameters": {"type": "object", "properties": p, "required": req}}})
    };
    json!([
        f(
            "read",
            "Read a text file. Returns numbered lines.",
            json!({"path": {"type": "string"}, "offset": {"type": "integer", "description": "first line, from 1"}, "limit": {"type": "integer"}}),
            &["path"]
        ),
        f(
            "write",
            "Create or overwrite a file with the given content.",
            json!({"path": {"type": "string"}, "content": {"type": "string"}}),
            &["path", "content"]
        ),
        f(
            "edit",
            "Replace exact text in a file. old must occur once unless all is true.",
            json!({"path": {"type": "string"}, "old": {"type": "string"}, "new": {"type": "string"}, "all": {"type": "boolean"}}),
            &["path", "old", "new"]
        ),
        f(
            "bash",
            "Run a shell command in the working folder and return its output.",
            json!({"command": {"type": "string"}, "timeout": {"type": "integer", "description": "seconds, default 120"}}),
            &["command"]
        ),
        f(
            "grep",
            "Search file contents for a regular expression. Returns path:line:text. Skips .env files unless path names one.",
            json!({"pattern": {"type": "string"}, "path": {"type": "string"}, "glob": {"type": "string", "description": "only files matching this, like *.rs"}}),
            &["pattern"]
        ),
        f(
            "glob",
            "List files matching a pattern like src/**/*.rs.",
            json!({"pattern": {"type": "string"}}),
            &["pattern"]
        ),
    ])
}

/// What a call of tool `n` with arguments `a` may do; the folders `extra` count as part of the
/// project.
pub(crate) fn need(n: &str, a: &Value, extra: &[PathBuf]) -> Need {
    match n {
        "write" | "edit" if guarded(&sv(a, "path"), extra).is_some() => Need::Guarded,
        "write" | "edit" => Need::Edit,
        "bash" => Need::Shell,
        _ => Need::Read,
    }
}

/// Where `p` really is, with `..` and links resolved. The end of the path may not exist yet;
/// `None` for a link to nowhere, as writing to it creates a file its name does not show.
pub(crate) fn real(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in std::env::current_dir().ok()?.join(p).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
        if !matches!(c, Component::Prefix(_)) && out.symlink_metadata().is_ok() {
            out = out.canonicalize().ok()?;
        }
    }
    Some(out)
}

/// A call of tool `n` with arguments `a` as the permission rules see it.
pub(crate) fn request(n: &str, a: &Value) -> Request {
    let path = || sv(a, "path");
    let read = |tool, path| Request::one(Kind::Reads, Act::Read { tool, path });
    let edit = |tool| {
        let path = path();
        Request::one(Kind::Edits, Act::Edit { tool, path })
    };
    match n {
        "read" => read("Read", path()),
        "grep" => read("Grep", searched(a)),
        "glob" => read("Glob", ".".into()),
        "write" => edit("Write"),
        "edit" => edit("Edit"),
        "bash" => Request::one(Kind::Runs, Act::Command(sv(a, "command"))),
        _ => Request::one(Kind::Other, Act::Tool(n.to_string())),
    }
}

/// The real path of `p` when an edit of it always needs a question, even in accept edits: it is
/// outside the working folder and the folders `extra`, in a `.git` or in noname's config folder,
/// where a change reaches beyond the project's own files. `None` for any other file.
pub(crate) fn guarded(p: &str, extra: &[PathBuf]) -> Option<String> {
    let Some(f) = real(Path::new(&crate::sys::untilde(p))) else {
        return Some(p.to_string());
    };
    let inside = |d: &Path| real(d).is_some_and(|d| f.starts_with(d));
    let git = f
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"));
    let ours = inside(Path::new("")) || extra.iter().any(|d| inside(d));
    let free = ours && !git && !inside(Path::new(&crate::sys::cfgdir()));
    (!free).then(|| shown(&f))
}

/// The real path `f` as the user reads it.
pub(crate) fn shown(f: &Path) -> String {
    crate::sys::unverbatim(f.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn searched(a: &Value) -> String {
    match sv(a, "path") {
        p if p.is_empty() => ".".into(),
        p => crate::sys::untilde(&p),
    }
}

fn checked_path(p: String) -> String {
    let climbs = Path::new(&p)
        .components()
        .any(|c| c == Component::ParentDir);
    match real(Path::new(&p)) {
        Some(f) if climbs => shown(&f),
        _ => p,
    }
}

fn outside(f: &Path) -> bool {
    !real(Path::new("")).is_some_and(|d| f.starts_with(d))
}

fn secret(p: &Path) -> bool {
    p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy().to_ascii_lowercase();
        (n == ".env" || n.starts_with(".env."))
            && !matches!(n.as_str(), ".env.example" | ".env.sample" | ".env.template")
    })
}

/// What a call of tool `n` with arguments `a` reads that needs a question first, if anything.
/// The places in `free` are read without one, except for their `.env` files.
pub(crate) fn peek(n: &str, a: &Value, free: &[PathBuf]) -> Option<Peek> {
    if !matches!(n, "read" | "grep") {
        return None;
    }
    let p = searched(a);
    let Some(f) = real(Path::new(&p)) else {
        return Some(Peek::Outside(p.into()));
    };
    if (secret(Path::new(&p)) || secret(&f)) && !f.is_dir() {
        return Some(Peek::Secret(f));
    }
    (outside(&f) && !free.iter().any(|d| f.starts_with(d))).then_some(Peek::Outside(f))
}

/// The real places the model may read without a question although they are outside the project:
/// the environment folders `envs` and every listed skill, also one that is a link elsewhere.
pub(crate) fn free_roots(envs: &[PathBuf], skills: &[(String, String, PathBuf)]) -> Vec<PathBuf> {
    let listed = skills
        .iter()
        .flat_map(|(_, _, f)| [Some(f.as_path()), f.parent()])
        .flatten();
    envs.iter()
        .map(PathBuf::as_path)
        .chain(listed)
        .filter_map(real)
        .collect()
}

fn path_outside(a: &Value) -> Option<String> {
    real(Path::new(&searched(a)))
        .filter(|f| outside(f))
        .map(|f| shown(&f))
}

/// How the chat labels a call of tool `n`: kind and main argument.
pub(crate) fn label(n: &str, a: &Value) -> (Tk, String) {
    match n {
        "read" => (
            Tk::Read,
            path_outside(a).unwrap_or_else(|| base(&sv(a, "path"))),
        ),
        "write" | "edit" => (Tk::Edit, base(&sv(a, "path"))),
        "bash" => (Tk::Bash, one(&sv(a, "command"), 140)),
        "grep" => (
            Tk::Grep,
            match path_outside(a) {
                Some(f) => format!("{} in {f}", sv(a, "pattern")),
                None => sv(a, "pattern"),
            },
        ),
        "glob" => (Tk::Grep, sv(a, "pattern")),
        _ => (Tk::Oth, one(&a.to_string(), 80)),
    }
}

pub(super) fn cap(mut s: String) -> String {
    if s.len() > MAX {
        let mut i = MAX;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
        s.push_str("\n[output cut]");
    }
    s
}

/// Runs tool `n` with arguments `a`; a long command ends early when `stop` is set. Searches pass
/// over the files `hidden` names.
pub(crate) fn run(n: &str, a: &Value, stop: &AtomicBool, hidden: &dyn Fn(&Path) -> bool) -> Out {
    match n {
        "read" => read(a),
        "write" => write(a),
        "edit" => edit(a),
        "bash" => bash(a, stop),
        "grep" => grep(a, hidden),
        "glob" => glob(a, hidden),
        _ => Out::err(format!("no tool named {n}")),
    }
}

/// The text argument `k`. A missing one is an error and not "", so a call with a misspelled
/// key cannot empty a file.
fn text(a: &Value, k: &str) -> Result<String, Out> {
    match a[k].as_str() {
        Some(x) => Ok(x.to_string()),
        None => Err(Out::err(format!("{k} is missing or not a string"))),
    }
}

/// The text of regular file `p`. A device or a pipe could go on forever and a huge file fills
/// the memory, so both are refused.
fn load(p: &str) -> Result<String, Out> {
    let bad = |e: std::io::Error| Out::err(format!("{p}: {e}"));
    let m = std::fs::metadata(p).map_err(bad)?;
    if m.is_dir() {
        return Err(Out::err(format!("{p} is a folder")));
    }
    if !m.is_file() {
        return Err(Out::err(format!("{p} is not a regular file")));
    }
    let mut b = Vec::new();
    // files in /proc report a length of 0, so the read itself is limited too
    std::fs::File::open(p)
        .and_then(|f| f.take(MAXFILE + 1).read_to_end(&mut b))
        .map_err(bad)?;
    // the size is checked first: the cut can fall in the middle of a letter
    if b.len() as u64 > MAXFILE {
        return Err(Out::err(format!(
            "{p} is larger than {} MB, use grep or bash for a part of it",
            MAXFILE >> 20
        )));
    }
    String::from_utf8(b).map_err(|e| bad(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

fn read(a: &Value) -> Out {
    let p = checked_path(crate::sys::untilde(&sv(a, "path")));
    let t = match load(&p) {
        Ok(t) => t,
        Err(o) => return o,
    };
    let off = a["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let lim = a["limit"].as_u64().unwrap_or(2000) as usize;
    let all = t.lines().count();
    let s: String = t
        .lines()
        .enumerate()
        .skip(off - 1)
        .take(lim)
        .map(|(i, l)| format!("{:>6}\t{l}\n", i + 1))
        .collect();
    Out {
        text: cap(s),
        ok: true,
        sum: format!("{all} lines"),
        body: vec![],
    }
}

fn write(a: &Value) -> Out {
    let p = crate::sys::untilde(&sv(a, "path"));
    let c = match text(a, "content") {
        Ok(c) => c,
        Err(o) => return o,
    };
    if let Some(d) = Path::new(&p).parent()
        && !d.as_os_str().is_empty()
        && let Err(e) = std::fs::create_dir_all(d)
    {
        return Out::err(format!("{}: {e}", d.display()));
    }
    if let Err(e) = std::fs::write(&p, &c) {
        return Out::err(format!("{p}: {e}"));
    }
    let n = c.lines().count();
    Out {
        text: format!("wrote {n} lines to {p}"),
        ok: true,
        sum: format!("+{n}"),
        body: c.lines().take(40).map(|l| Ln::A(0, l.into())).collect(),
    }
}

fn edit(a: &Value) -> Out {
    let p = crate::sys::untilde(&sv(a, "path"));
    let (mut old, mut new) = match (text(a, "old"), text(a, "new")) {
        (Ok(o), Ok(n)) => (o, n),
        (Err(o), _) | (_, Err(o)) => return o,
    };
    let t = match load(&p) {
        Ok(t) => t,
        Err(o) => return o,
    };
    if old.is_empty() {
        return Out::err("old is empty");
    }
    // read shows lines without their \r, so the model writes plain line ends for a CRLF file
    let crlf = t.matches("\r\n").count();
    let plain = if old.contains('\n') {
        !old.contains('\r') && crlf > 0 && !t.contains(&old)
    } else {
        crlf * 2 > t.matches('\n').count()
    };
    if plain {
        old = old.replace('\n', "\r\n");
        new = new.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    let n = t.matches(&old).count();
    let all = a["all"].as_bool().unwrap_or(false);
    if n == 0 {
        return Out::err(format!("old text not found in {p}"));
    }
    if n > 1 && !all {
        return Out::err(format!(
            "old text occurs {n} times in {p}; add context or set all"
        ));
    }
    let r = if all {
        t.replace(&old, &new)
    } else {
        t.replacen(&old, &new, 1)
    };
    if let Err(e) = std::fs::write(&p, r) {
        return Out::err(format!("{p}: {e}"));
    }
    let mut body: Vec<Ln> = old.lines().map(|l| Ln::D(0, l.into())).collect();
    body.extend(new.lines().map(|l| Ln::A(0, l.into())));
    let (d, ad) = (old.lines().count(), new.lines().count());
    Out {
        text: format!("edited {p} ({n} replaced)"),
        ok: true,
        sum: format!("+{ad} -{d}"),
        body,
    }
}

fn bash(a: &Value, stop: &AtomicBool) -> Out {
    let c = sv(a, "command");
    let secs = a["timeout"].as_u64().unwrap_or(120).clamp(1, 1800);
    let mut cmd = match shell(&c) {
        Ok(cmd) => cmd,
        Err(e) => return Out::err(e.to_string()),
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::proc::guard(&mut cmd);
    let mut ch = match cmd.spawn() {
        Ok(ch) => ch,
        Err(e) => return Out::err(format!("shell failed to start: {e}")),
    };
    crate::proc::track_child(&ch);
    let pipe = |r: Option<Box<dyn Read + Send>>| {
        let to = Arc::new(Mutex::new(Kept::default()));
        let kept = to.clone();
        let h = std::thread::spawn(move || {
            if let Some(r) = r {
                drain(r, MAX, &to);
            }
        });
        (h, kept)
    };
    let o = pipe(
        ch.stdout
            .take()
            .map(|x| Box::new(x) as Box<dyn Read + Send>),
    );
    let e = pipe(
        ch.stderr
            .take()
            .map(|x| Box::new(x) as Box<dyn Read + Send>),
    );
    let t0 = Instant::now();
    let mut stopped = false;
    let st = loop {
        match ch.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if stop.load(Ordering::Relaxed) => {
                stopped = true;
                crate::proc::reap(&mut ch);
                break None;
            }
            Ok(None) if t0.elapsed() > Duration::from_secs(secs) => {
                crate::proc::reap(&mut ch);
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    // the shell ran in its own process group: whatever it left running in the background
    // would hold the output pipes open and the reads below would never end
    #[cfg(unix)]
    crate::sys::kill(ch.id() as i32);
    crate::proc::untrack_pid(ch.id() as i32);
    // a daemon that left the group still holds them, so the wait for the rest has an end
    let t1 = Instant::now();
    while !(o.0.is_finished() && e.0.is_finished()) && t1.elapsed() < GRACE {
        std::thread::sleep(Duration::from_millis(5));
    }
    let got = |k: &Mutex<Kept>| k.lock().unwrap_or_else(PoisonError::into_inner).text();
    let clean = |k: &Mutex<Kept>| crate::text::strip(&got(k));
    let (out, er) = (clean(&o.1), clean(&e.1));
    // each keeps its own end, and gets what the other one leaves free
    let room = |other: &str| MAX - other.len().min(MAX / 2);
    let (a, b) = (room(&er), room(&out));
    let (mut out, er) = (middle(out, a), middle(er, b));
    if !er.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&er);
    }
    let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    let (ok, sum, note) = match st.map(|s| (s, s.code())) {
        Some((_, Some(0))) => (
            true,
            ls.last().map(|l| one(l, 48)).unwrap_or_else(|| "ok".into()),
            String::new(),
        ),
        Some((_, Some(c))) => (false, format!("exit {c}"), format!("\n[exit code {c}]")),
        // ended by a signal: a crash, or a kill from outside
        Some((s, None)) => (false, s.to_string(), format!("\n[{s}]")),
        None if stopped => (
            false,
            "interrupted".into(),
            "\n[stopped by the user]".into(),
        ),
        None => (
            false,
            format!("timed out after {secs}s"),
            format!("\n[killed after {secs}s]"),
        ),
    };
    Out {
        body: tail(&ls),
        text: format!("{out}{note}"),
        ok,
        sum,
    }
}

/// How long `bash` waits for the last output once the shell has ended.
const GRACE: Duration = Duration::from_secs(1);

/// The output of a command as far as it was read: its start and its end, where the errors of a
/// build usually are.
#[derive(Default)]
struct Kept {
    bytes: Vec<u8>,
    end: std::collections::VecDeque<u8>,
    cut: bool,
    err: Option<std::io::Error>,
}

impl Kept {
    /// The output as text. Bytes that are not UTF-8 are replaced, the rest stays.
    fn text(&self) -> String {
        let mut all = self.bytes.clone();
        if self.cut {
            all.extend_from_slice(b"\n[output cut]\n");
        }
        all.extend(&self.end);
        let mut s = String::from_utf8_lossy(&all).into_owned();
        if let Some(e) = &self.err {
            s.push_str(&format!("\n[output unreadable: {e}]"));
        }
        s
    }
}

/// `s` as it is, or only its start and end when it is longer than `max` bytes.
fn middle(s: String, max: usize) -> String {
    if s.len() <= max {
        return s;
    }
    let (mut a, mut b) = (max / 2, s.len() - max / 2);
    while !s.is_char_boundary(a) {
        a -= 1;
    }
    while !s.is_char_boundary(b) {
        b += 1;
    }
    format!("{}\n[output cut]\n{}", &s[..a], &s[b..])
}

/// Reads `r` to its end but keeps only the first and last `max / 2` bytes in `to`, so a command
/// that prints without end cannot fill the memory.
fn drain(mut r: impl Read, max: usize, to: &Mutex<Kept>) {
    let mut buf = [0u8; 8192];
    loop {
        let n = r.read(&mut buf);
        let mut k = to.lock().unwrap_or_else(PoisonError::into_inner);
        match n {
            Ok(0) => break,
            Ok(n) => {
                let head = (max / 2).saturating_sub(k.bytes.len()).min(n);
                k.bytes.extend_from_slice(&buf[..head]);
                k.end.extend(&buf[head..n]);
                let over = k.end.len().saturating_sub(max - max / 2);
                k.end.drain(..over);
                k.cut |= over > 0;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                k.err = Some(e);
                break;
            }
        }
    }
}

/// Files under `root`, skipping version control and build folders.
fn walk(root: &Path, out: &mut Vec<PathBuf>) {
    // lint-allow(swallowed-error): an unreadable folder is skipped like in any file search
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let n = e.file_name();
        let n = n.to_string_lossy();
        if out.len() >= 20_000 {
            return;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => {
                if !SKIP.contains(&n.as_ref()) {
                    walk(&p, out);
                }
            }
            Ok(t) if t.is_file() => out.push(p),
            _ => {}
        }
    }
}

/// Whether `s` matches glob `p`: `*` within a path part, `**` across parts, `?` one character.
pub(crate) fn gmatch(p: &str, s: &str) -> bool {
    fn go(p: &[char], s: &[char]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some('*'), _) if p.get(1) == Some(&'*') => {
                let r = if p.get(2) == Some(&'/') {
                    &p[3..]
                } else {
                    &p[2..]
                };
                (0..=s.len()).any(|i| go(r, &s[i..]))
            }
            (Some('*'), _) => (0..=s.len())
                .take_while(|&i| i == 0 || s[i - 1] != '/')
                .any(|i| go(&p[1..], &s[i..])),
            (Some('?'), Some(c)) if *c != '/' => go(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &s[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = p.chars().collect();
    let s: Vec<char> = s.chars().collect();
    go(&p, &s)
}

fn rel(p: &Path) -> String {
    p.strip_prefix(".")
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn glob(a: &Value, hidden: &dyn Fn(&Path) -> bool) -> Out {
    let pat = sv(a, "pattern");
    let pat = pat.trim_start_matches("./");
    let mut fs = vec![];
    walk(Path::new("."), &mut fs);
    let hits: Vec<String> = fs
        .iter()
        .map(|p| rel(p))
        .filter(|r| gmatch(pat, r) || (!pat.contains('/') && gmatch(pat, &base(r))))
        .filter(|r| !hidden(Path::new(r)))
        .take(500)
        .collect();
    Out {
        sum: format!("{} files", hits.len()),
        text: if hits.is_empty() {
            "no files match".into()
        } else {
            hits.join("\n")
        },
        ok: true,
        body: vec![],
    }
}

/// Plain substring search in `path`, a folder or one file, for when there is no ripgrep.
fn search(pat: &str, path: &Path, g: &str, hidden: &dyn Fn(&Path) -> bool) -> String {
    let mut fs = vec![];
    if path.is_file() {
        fs.push(path.to_path_buf());
    } else {
        walk(path, &mut fs);
        fs.retain(|f| !secret(f) && !hidden(f));
    }
    let mut s = String::new();
    for f in fs {
        let r = rel(&f);
        if !g.is_empty() && !gmatch(g, &base(&r)) && !gmatch(g, &r) {
            continue;
        }
        if let Ok(b) = std::fs::read(&f) {
            // a zero byte marks a binary file, as for ripgrep; text in another encoding counts
            if b.contains(&0) {
                continue;
            }
            let t = String::from_utf8_lossy(&b);
            for (i, l) in t.lines().enumerate().filter(|(_, l)| l.contains(pat)) {
                s.push_str(&format!("{r}:{}:{}\n", i + 1, one(l, 300)));
            }
        }
    }
    s
}

/// What ripgrep found. Status 1 means no match and 2 an error; when there is output all the same,
/// only some of the files were unreadable.
fn found(status: Option<i32>, out: &[u8], err: &[u8]) -> Result<String, Out> {
    if status == Some(2) && out.is_empty() {
        return Err(Out::err(String::from_utf8_lossy(err).trim()));
    }
    Ok(String::from_utf8_lossy(out).into_owned())
}

/// The lines of `out` without those of `.env` files and of the files `hidden` names.
fn without_secrets(out: &str, hidden: &dyn Fn(&Path) -> bool) -> String {
    let mut last: Option<(&str, bool)> = None;
    out.split_inclusive('\n')
        .filter_map(|l| match l.split_once('\0') {
            Some((f, rest)) => {
                let keep = match last {
                    Some((known, keep)) if known == f => keep,
                    _ => !secret(Path::new(f)) && !hidden(Path::new(f)),
                };
                last = Some((f, keep));
                keep.then(|| format!("{f}:{rest}"))
            }
            None => Some(l.to_string()),
        })
        .collect()
}

fn grep(a: &Value, hidden: &dyn Fn(&Path) -> bool) -> Out {
    let pat = sv(a, "pattern");
    let path = checked_path(searched(a));
    let one_file = Path::new(&path).is_file();
    let g = sv(a, "glob");
    let text = if let Some(rg) = crate::sys::which("rg") {
        let mut c = Command::new(rg);
        c.args([
            "--no-config",
            "-n",
            "--no-heading",
            "-S",
            "--max-columns",
            "300",
            "-e",
            &pat,
        ]);
        if !g.is_empty() {
            c.args(["-g", &g]);
        }
        if !one_file {
            c.arg("--null");
        }
        // `--` keeps a path like `--pre=sh` from turning into an option that runs commands
        c.arg("--").arg(&path).stdin(Stdio::null());
        match c.output() {
            Ok(o) => match found(o.status.code(), &o.stdout, &o.stderr) {
                Ok(t) if one_file => t,
                Ok(t) => without_secrets(&t, hidden),
                Err(o) => return o,
            },
            Err(e) => return Out::err(format!("rg: {e}")),
        }
    } else {
        search(&pat, Path::new(&path), &g, hidden)
    };
    let n = text.lines().count();
    let text: String = text.lines().take(300).collect::<Vec<_>>().join("\n");
    Out {
        sum: format!("{n} matches"),
        text: if n == 0 {
            "no matches".into()
        } else {
            cap(text)
        },
        ok: true,
        body: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing(_: &Path) -> bool {
        false
    }

    #[test]
    fn globs_match_like_a_shell() {
        assert!(gmatch("src/**/*.rs", "src/engine/native/tools.rs"));
        assert!(gmatch("src/**/*.rs", "src/lib.rs"));
        assert!(gmatch("*.rs", "lib.rs"));
        assert!(!gmatch("*.rs", "src/lib.rs"));
        assert!(gmatch("Cargo.???l", "Cargo.toml"));
        assert!(!gmatch("src/*.rs", "src/a/b.rs"));
    }

    #[test]
    fn edits_beyond_the_project_are_guarded() {
        for p in [
            "Cargo.toml",
            "src/new/a.rs",
            "src/../new.txt",
            "src/.github/x",
        ] {
            assert_eq!(guarded(p, &[]), None, "{p}");
        }
        let here = std::env::current_dir().unwrap();
        assert_eq!(guarded(&here.join("a.txt").to_string_lossy(), &[]), None);
        for p in [
            "~/a.txt",
            "../a.txt",
            "src/../../a.txt",
            "new/../../a.txt",
            ".git/config",
            "src/.GIT/hooks/x",
        ] {
            assert!(guarded(p, &[]).is_some(), "{p}");
        }
        let d = crate::scratch::Scratch::new("guarded");
        assert!(guarded(&d.join("a.txt").to_string_lossy(), &[]).is_some());
        assert!(guarded(&crate::sys::cfgfile("engines/x"), &[]).is_some());
    }

    #[test]
    fn cmd_gets_one_quoted_line() {
        let c = r#""C:\a b\x.exe" "y z""#;
        assert_eq!(cmd_args(c), Ok(format!("/D /S /C \"{c}\"")));
        assert_eq!(cmd_args("echo a\r\n"), Ok(r#"/D /S /C "echo a""#.into()));
        assert!(cmd_args("echo a\necho b").unwrap_err().contains("&&"));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_to_the_real_place() {
        use std::os::unix::fs::symlink;
        let d = crate::scratch::Scratch::new("links");
        let to = d.path().canonicalize().unwrap().join("to");
        std::fs::create_dir_all(to.join("sub")).unwrap();
        symlink(to.join("sub"), d.join("dir")).unwrap();
        symlink(to.join("missing"), d.join("nowhere")).unwrap();
        assert_eq!(real(&d.join("dir/new/a")), Some(to.join("sub/new/a")));
        assert_eq!(real(&d.join("dir/../a")), Some(to.join("a")));
        assert_eq!(real(&d.join("nowhere")), None);
    }

    #[test]
    fn edit_replaces_once_and_refuses_ambiguity() {
        let d = crate::scratch::Scratch::new("edit");
        let f = d.join("a.txt");
        let fp = f.to_string_lossy().to_string();
        std::fs::write(&f, "one\ntwo\ntwo\n").unwrap();
        let o = edit(&json!({"path": fp, "old": "two", "new": "2"}));
        assert!(!o.ok && o.text.contains("2 times"));
        let o = edit(&json!({"path": fp, "old": "one", "new": "1"}));
        assert!(o.ok && o.sum == "+1 -1");
        let o = edit(&json!({"path": fp, "old": "two", "new": "2", "all": true}));
        assert!(o.ok);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "1\n2\n2\n");
        let o = read(&json!({"path": fp, "offset": 2, "limit": 1}));
        assert_eq!(o.text, "     2\t2\n");
        assert_eq!(o.sum, "3 lines");
    }

    #[test]
    fn edit_matches_plain_line_ends_in_a_crlf_file() {
        let d = crate::scratch::Scratch::new("crlf");
        let f = d.join("a.txt");
        let fp = f.to_string_lossy().to_string();
        std::fs::write(&f, "one\r\ntwo\r\nthree\r\n").unwrap();
        let o = edit(&json!({"path": fp, "old": "one\ntwo", "new": "1\n2\n2b"}));
        assert!(o.ok, "{}", o.text);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "1\r\n2\r\n2b\r\nthree\r\n"
        );
    }

    #[test]
    fn a_new_line_in_a_crlf_file_ends_like_the_others() {
        let d = crate::scratch::Scratch::new("crlf1");
        let f = d.join("a.txt");
        let fp = f.to_string_lossy().to_string();
        std::fs::write(&f, "one\r\ntwo\r\n").unwrap();
        let o = edit(&json!({"path": fp, "old": "one", "new": "one\nhalf"}));
        assert!(o.ok, "{}", o.text);
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "one\r\nhalf\r\ntwo\r\n"
        );
    }

    #[test]
    fn a_call_without_its_text_leaves_the_file_alone() {
        let d = crate::scratch::Scratch::new("missing");
        let f = d.join("a.txt");
        let fp = f.to_string_lossy().to_string();
        std::fs::write(&f, "precious\n").unwrap();
        for o in [
            write(&json!({"path": fp, "contents": "x"})),
            write(&json!({"path": fp, "content": {"a": 1}})),
            edit(&json!({"path": fp, "old": "precious", "new_string": "x"})),
            edit(&json!({"path": fp, "old_string": "precious", "new": "x"})),
        ] {
            assert!(!o.ok && o.text.contains("missing"), "{}", o.text);
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "precious\n");
        assert!(edit(&json!({"path": fp, "old": "precious", "new": ""})).ok);
        assert!(write(&json!({"path": fp, "content": ""})).ok);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "");
    }

    #[cfg(unix)]
    #[test]
    fn only_regular_files_are_read() {
        for p in ["/dev/zero", "/"] {
            let o = read(&json!({"path": p}));
            assert!(!o.ok, "{}", o.text);
        }
        let o = edit(&json!({"path": "/dev/zero", "old": "a", "new": "b"}));
        assert!(!o.ok && o.text.contains("not a regular file"));
    }

    #[test]
    fn a_broken_pattern_is_an_error_and_not_no_match() {
        let bad = found(Some(2), b"", b"rg: regex parse error:\n    main(\n");
        assert!(bad.is_err_and(|o| !o.ok && o.text.contains("regex parse error")));
        assert!(found(Some(1), b"", b"").is_ok_and(|t| t.is_empty()));
        assert!(found(Some(2), b"a:1:x\n", b"b: denied").is_ok_and(|t| t == "a:1:x\n"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_daemon_that_keeps_the_output_open_does_not_hang_the_call() {
        let t = std::time::Instant::now();
        let o = bash(
            &json!({"command": "setsid sleep 60 & echo $!; echo started", "timeout": 50}),
            &AtomicBool::new(false),
        );
        let took = t.elapsed();
        let pid = o.text.lines().next().and_then(|l| l.parse::<i32>().ok());
        if let Some(pid) = pid {
            crate::sys::kill(pid);
        }
        assert!(took < Duration::from_secs(40), "{took:?}");
        assert!(o.ok && o.text.contains("started"), "{}", o.text);
    }

    #[cfg(unix)]
    #[test]
    fn bash_reports_exit_codes_and_timeouts() {
        let go = AtomicBool::new(false);
        let o = bash(&json!({"command": "echo hi; echo err >&2"}), &go);
        assert!(o.ok && o.text.contains("hi") && o.text.contains("err"));
        let o = bash(&json!({"command": "exit 3"}), &go);
        assert!(!o.ok && o.sum == "exit 3");
        let o = bash(&json!({"command": "sleep 5", "timeout": 1}), &go);
        assert!(!o.ok && o.sum.contains("timed out"));
        // a background job that keeps the output pipe open does not hang the call
        let t = std::time::Instant::now();
        let o = bash(&json!({"command": "sleep 30 & echo started"}), &go);
        assert!(o.ok && o.text.contains("started"));
        assert!(t.elapsed() < Duration::from_secs(25));
        let o = bash(&json!({"command": "sleep 30"}), &AtomicBool::new(true));
        assert_eq!(o.sum, "interrupted");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_ended_by_a_signal_is_not_a_timeout() {
        let o = bash(&json!({"command": "kill -9 $$"}), &AtomicBool::new(false));
        assert!(!o.ok && o.sum.starts_with("signal: 9"), "{}", o.sum);
        assert!(o.text.contains("[signal: 9"), "{}", o.text);
    }

    #[test]
    fn command_output_survives_bad_utf8_and_is_capped_while_read() {
        let kept = |b: &[u8], max| {
            let k = Mutex::new(Kept::default());
            drain(b, max, &k);
            k.into_inner().unwrap().text()
        };
        assert_eq!(kept(b"ok \xff done", MAX), "ok \u{fffd} done");
        assert_eq!(kept(&[b'x'; 100_000], 10), "xxxxx\n[output cut]\nxxxxx");
        assert_eq!(kept(b"0123456789", 10), "0123456789");
    }

    #[cfg(unix)]
    #[test]
    fn bash_keeps_output_that_is_not_utf8() {
        let o = bash(
            &json!({"command": "printf 'a\\377b\\n'"}),
            &AtomicBool::new(false),
        );
        assert!(o.ok && o.text.starts_with("a\u{fffd}b"), "{}", o.text);
    }

    #[test]
    fn the_search_without_ripgrep_takes_a_file_path() {
        let d = crate::scratch::Scratch::new("grepfile");
        let f = d.join("a.rs");
        std::fs::write(&f, "fn main() {}\nlet x = 1;\n").unwrap();
        let s = search("let x", &f, "", &nothing);
        assert!(s.ends_with("a.rs:2:let x = 1;\n"), "{s}");
        assert!(search("let x", d.path(), "", &nothing).contains(":2:let x"));
    }

    #[test]
    fn a_big_file_is_too_big_even_when_the_cut_splits_a_letter() {
        use std::io::{Seek, Write};
        let d = crate::scratch::Scratch::new("bigutf8");
        let f = d.join("big.txt");
        let mut h = std::fs::File::create(&f).unwrap();
        // the zeros before it are a hole in the file, which takes no disk space where holes exist
        h.seek(std::io::SeekFrom::Start(MAXFILE)).unwrap();
        h.write_all("é".as_bytes()).unwrap();
        let o = read(&json!({"path": f.to_string_lossy()}));
        assert!(o.text.contains("larger than"), "{}", o.text);
    }

    #[test]
    fn the_search_without_ripgrep_reads_text_in_another_encoding() {
        let d = crate::scratch::Scratch::new("grepenc");
        std::fs::write(d.join("a.txt"), b"caf\xe9 x = 1\n").unwrap();
        std::fs::write(d.join("b.bin"), b"\0x = 1\xff\n").unwrap();
        let s = search("x = 1", d.path(), "", &nothing);
        assert!(s.contains("a.txt:1:caf\u{fffd} x = 1"), "{s}");
        assert!(!s.contains("b.bin"), "{s}");
    }

    #[test]
    fn a_search_of_a_folder_leaves_env_files_and_links_alone() {
        let d = crate::scratch::Scratch::new("grepsecret");
        let far = crate::scratch::Scratch::new("grepfar");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        for (f, t) in [
            (d.join(".env"), "key = hidden1"),
            (d.join("sub/.env.local"), "key = hidden2"),
            (d.join(".env.example"), "key = template"),
            (d.join("sub/a.txt"), "key = plain"),
            (far.join("far.txt"), "key = hidden3"),
        ] {
            std::fs::write(f, t).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(far.path(), d.join("dir")).unwrap();
            symlink(far.join("far.txt"), d.join("file")).unwrap();
            symlink(d.join(".env"), d.join("config")).unwrap();
        }
        for g in ["", ".env*", "*", "**/*"] {
            let o = grep(
                &json!({"pattern": "key", "path": d.path(), "glob": g}),
                &nothing,
            );
            assert!(o.ok && !o.text.contains("hidden"), "{g}: {}", o.text);
        }
        let o = grep(
            &json!({"pattern": "key", "path": d.path(), "glob": ".env*"}),
            &nothing,
        );
        assert!(
            o.text.ends_with(".env.example:1:key = template"),
            "{}",
            o.text
        );
        assert_eq!(o.sum, "1 matches");
        let s = search("key", d.path(), "", &nothing);
        assert!(!s.contains("hidden"), "{s}");
        assert!(s.contains("template") && s.contains("plain"), "{s}");
        let o = grep(&json!({"pattern": "key", "path": d.join(".env")}), &nothing);
        assert!(o.text.contains("hidden1"), "{}", o.text);
        assert!(search("key", &d.join(".env"), "", &nothing).contains("hidden1"));
    }

    #[test]
    fn a_glob_never_lists_beyond_the_project() {
        let d = crate::scratch::Scratch::new("globout");
        std::fs::write(d.join("far.txt"), "x").unwrap();
        for p in [
            "../*".to_string(),
            "../**".into(),
            "src/../../*".into(),
            format!("{}/*", d.path().display()),
            "/**".into(),
            "~/*".into(),
        ] {
            let o = glob(&json!({"pattern": p}), &nothing);
            assert_eq!(o.text, "no files match", "{p}");
        }
    }

    #[test]
    fn a_path_that_looks_like_an_option_stays_a_path() {
        let o = grep(&json!({"pattern": "x", "path": "--version"}), &nothing);
        assert!(!o.text.contains("ripgrep"), "{}", o.text);
    }

    #[test]
    fn a_tilde_path_is_in_the_home_folder() {
        let name = "~/tilde.txt";
        let at = PathBuf::from(crate::sys::home()).join("tilde.txt");
        let o = write(&json!({"path": name, "content": "one\n"}));
        assert!(o.ok, "{}", o.text);
        assert!(edit(&json!({"path": name, "old": "one", "new": "two"})).ok);
        assert!(read(&json!({"path": name})).text.contains("two"));
        let o = grep(&json!({"pattern": "two", "path": name}), &nothing);
        assert!(o.text.contains("two"), "{}", o.text);
        assert_eq!(std::fs::read_to_string(&at).unwrap(), "two\n");
        assert!(!Path::new(name).exists());
        std::fs::remove_file(at).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn long_output_of_a_command_keeps_its_end() {
        let o = bash(
            &json!({"command": "seq 1 20000; echo THE_END >&2; exit 1"}),
            &AtomicBool::new(false),
        );
        assert!(o.text.starts_with("1\n2\n"));
        assert!(o.text.contains("[output cut]"));
        assert!(o.text.contains("THE_END"));
        assert!(o.text.len() < MAX + 100, "{}", o.text.len());
        // the warnings of a build do not push out the end of its output
        let o = bash(
            &json!({"command": "seq 1 5000; echo LAST_TEST; seq 1 9000 >&2; echo LAST_WARNING >&2"}),
            &AtomicBool::new(false),
        );
        assert!(o.text.contains("LAST_TEST") && o.text.contains("LAST_WARNING"));
        assert!(o.text.len() < MAX + 100, "{}", o.text.len());
    }

    #[test]
    fn only_writes_and_commands_need_permission() {
        let need = |n, p: &str| need(n, &json!({"path": p}), &[]);
        assert_eq!(need("read", "/x"), Need::Read);
        assert_eq!(need("glob", ""), Need::Read);
        assert_eq!(need("edit", "a"), Need::Edit);
        assert_eq!(need("write", ".git/config"), Need::Guarded);
        assert_eq!(need("bash", ""), Need::Shell);
    }

    #[test]
    fn an_extra_folder_counts_as_the_project_but_not_its_git() {
        let d = crate::scratch::Scratch::new("extra");
        let extra = [d.path().to_path_buf()];
        let p = |f: &str| d.join(f).to_string_lossy().into_owned();
        assert_eq!(guarded(&p("a.txt"), &extra), None);
        assert!(guarded(&p(".git/config"), &extra).is_some());
        assert!(guarded(&p("../a.txt"), &extra).is_some());
        assert_eq!(need("write", &json!({"path": p("a")}), &extra), Need::Edit);
    }

    #[test]
    fn a_search_passes_over_hidden_files() {
        let d = crate::scratch::Scratch::new("hidden");
        for f in ["open.txt", "shut.txt"] {
            std::fs::write(d.join(f), "needle\n").unwrap();
        }
        let hidden = |p: &Path| p.ends_with("shut.txt");
        let o = grep(&json!({"pattern": "needle", "path": d.path()}), &hidden);
        assert!(o.text.contains("open.txt"), "{}", o.text);
        assert!(!o.text.contains("shut.txt"), "{}", o.text);
        let s = search("needle", d.path(), "", &hidden);
        assert!(s.contains("open.txt") && !s.contains("shut.txt"), "{s}");
        let o = glob(&json!({"pattern": "src/**/*.rs"}), &|p| {
            p.ends_with("lib.rs")
        });
        assert!(o.text.contains("src/rules.rs"), "{}", o.text);
        assert!(!o.text.lines().any(|l| l == "src/lib.rs"), "{}", o.text);
    }
}
