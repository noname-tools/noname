//! The tools the native engine gives a model: read, write, edit, bash, grep and glob.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::{base, one, sv, tail};
use crate::{Ln, Tk};

/// What a tool may do, which decides whether it needs permission.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Need {
    /// Only reads.
    Read,
    /// Changes files.
    Edit,
    /// Runs commands.
    Shell,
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
const SKIP: [&str; 6] = [".git", "node_modules", "target", ".venv", "dist", "build"];

/// A command line run by the platform shell.
pub(crate) fn shell(c: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // cmd does not understand Rust's \" quoting, so the line goes in unchanged
        let mut x = Command::new("cmd");
        x.arg("/C").raw_arg(c);
        x
    }
    #[cfg(not(windows))]
    {
        let mut x = Command::new("sh");
        x.args(["-c", c]);
        x
    }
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
            "Search file contents for a regular expression. Returns path:line:text.",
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

/// What tool `n` may do.
pub(crate) fn need(n: &str) -> Need {
    match n {
        "write" | "edit" => Need::Edit,
        "bash" => Need::Shell,
        _ => Need::Read,
    }
}

/// How the chat labels a call of tool `n`: kind and main argument.
pub(crate) fn label(n: &str, a: &Value) -> (Tk, String) {
    match n {
        "read" => (Tk::Read, base(&sv(a, "path"))),
        "write" | "edit" => (Tk::Edit, base(&sv(a, "path"))),
        "bash" => (Tk::Bash, one(&sv(a, "command"), 140)),
        "grep" => (Tk::Grep, sv(a, "pattern")),
        "glob" => (Tk::Grep, sv(a, "pattern")),
        _ => (Tk::Oth, one(&a.to_string(), 80)),
    }
}

fn cap(mut s: String) -> String {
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

/// Runs tool `n` with arguments `a`; a long command ends early when `stop` is set.
pub(crate) fn run(n: &str, a: &Value, stop: &AtomicBool) -> Out {
    match n {
        "read" => read(a),
        "write" => write(a),
        "edit" => edit(a),
        "bash" => bash(a, stop),
        "grep" => grep(a),
        "glob" => glob(a),
        _ => Out::err(format!("no tool named {n}")),
    }
}

fn read(a: &Value) -> Out {
    let p = sv(a, "path");
    let t = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) => return Out::err(format!("{p}: {e}")),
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
    let p = sv(a, "path");
    let c = sv(a, "content");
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
    let p = sv(a, "path");
    let (mut old, mut new) = (sv(a, "old"), sv(a, "new"));
    let t = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) => return Out::err(format!("{p}: {e}")),
    };
    if old.is_empty() {
        return Out::err("old is empty");
    }
    // read shows lines without their \r, so the model writes plain line ends for a CRLF file
    if old.contains('\n') && !old.contains('\r') && t.contains("\r\n") && !t.contains(&old) {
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
    let mut cmd = shell(&c);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::engine::claude::guard_pub(&mut cmd);
    let mut ch = match cmd.spawn() {
        Ok(ch) => ch,
        Err(e) => return Out::err(format!("shell failed to start: {e}")),
    };
    crate::engine::claude::track_child(&ch);
    let pipe = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || r.map(|r| drain(r, MAX)).unwrap_or_default())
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
                crate::engine::claude::reap_pub(&mut ch);
                break None;
            }
            Ok(None) if t0.elapsed() > Duration::from_secs(secs) => {
                crate::engine::claude::reap_pub(&mut ch);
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
    crate::engine::claude::untrack_pid(ch.id() as i32);
    let mut out = o.join().unwrap_or_default();
    let er = e.join().unwrap_or_default();
    if !er.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&er);
    }
    let out = crate::engine::claude::strip_pub(&out);
    let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    let (ok, sum, note) = match st.and_then(|s| s.code()) {
        Some(0) => (
            true,
            ls.last().map(|l| one(l, 48)).unwrap_or_else(|| "ok".into()),
            String::new(),
        ),
        Some(c) => (false, format!("exit {c}"), format!("\n[exit code {c}]")),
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
        text: cap(format!("{out}{note}")),
        ok,
        sum,
    }
}

/// Reads `r` to its end but keeps at most `max` bytes, so a command that prints without
/// end cannot fill the memory. Bytes that are not UTF-8 are replaced, the rest of the output stays.
fn drain(mut r: impl Read, max: usize) -> String {
    let mut kept = Vec::new();
    let mut cut = false;
    let mut buf = [0u8; 8192];
    let mut err = None;
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let room = max.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                cut |= n > room;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    let mut s = String::from_utf8_lossy(&kept).into_owned();
    if cut {
        s.push_str("\n[output cut]");
    }
    if let Some(e) = err {
        s.push_str(&format!("\n[output unreadable: {e}]"));
    }
    s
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

fn glob(a: &Value) -> Out {
    let pat = sv(a, "pattern");
    let pat = pat.trim_start_matches("./");
    let mut fs = vec![];
    walk(Path::new("."), &mut fs);
    let hits: Vec<String> = fs
        .iter()
        .map(|p| rel(p))
        .filter(|r| gmatch(pat, r) || (!pat.contains('/') && gmatch(pat, &base(r))))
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
fn search(pat: &str, path: &Path, g: &str) -> String {
    let mut fs = vec![];
    if path.is_file() {
        fs.push(path.to_path_buf());
    } else {
        walk(path, &mut fs);
    }
    let mut s = String::new();
    for f in fs {
        let r = rel(&f);
        if !g.is_empty() && !gmatch(g, &base(&r)) && !gmatch(g, &r) {
            continue;
        }
        if let Ok(t) = std::fs::read_to_string(&f) {
            for (i, l) in t.lines().enumerate().filter(|(_, l)| l.contains(pat)) {
                s.push_str(&format!("{r}:{}:{}\n", i + 1, one(l, 300)));
            }
        }
    }
    s
}

fn grep(a: &Value) -> Out {
    let pat = sv(a, "pattern");
    let path = {
        let p = sv(a, "path");
        if p.is_empty() { ".".to_string() } else { p }
    };
    let g = sv(a, "glob");
    let text = if let Some(rg) = crate::sys::which("rg") {
        let mut c = Command::new(rg);
        c.args([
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
        // `--` keeps a path like `--pre=sh` from turning into an option that runs commands
        c.arg("--").arg(&path).stdin(Stdio::null());
        match c.output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
            Err(e) => return Out::err(format!("rg: {e}")),
        }
    } else {
        search(&pat, Path::new(&path), &g)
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
        assert!(t.elapsed() < Duration::from_secs(10));
        let o = bash(&json!({"command": "sleep 30"}), &AtomicBool::new(true));
        assert_eq!(o.sum, "interrupted");
    }

    #[test]
    fn command_output_survives_bad_utf8_and_is_capped_while_read() {
        let s = drain(&b"ok \xff done"[..], MAX);
        assert_eq!(s, "ok \u{fffd} done");
        let big = vec![b'x'; 100_000];
        let s = drain(&big[..], 10);
        assert_eq!(s, "xxxxxxxxxx\n[output cut]");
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
        let s = search("let x", &f, "");
        assert!(s.ends_with("a.rs:2:let x = 1;\n"), "{s}");
        assert!(search("let x", d.path(), "").contains(":2:let x"));
    }

    #[test]
    fn a_path_that_looks_like_an_option_stays_a_path() {
        let o = grep(&json!({"pattern": "x", "path": "--version"}));
        assert!(!o.text.contains("ripgrep"), "{}", o.text);
    }

    #[test]
    fn only_writes_and_commands_need_permission() {
        assert_eq!(need("read"), Need::Read);
        assert_eq!(need("glob"), Need::Read);
        assert_eq!(need("edit"), Need::Edit);
        assert_eq!(need("bash"), Need::Shell);
    }
}
