#![cfg_attr(windows, allow(dead_code))]

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub(crate) const SRV: &str = "noname";
pub(crate) const TOOL: &str = "code_agent";

pub(crate) enum Ev {
    Act(String),
    Done(String),
    Fail(String),
}

pub(crate) fn tools() -> Value {
    json!([{
        "name": TOOL,
        "description": "Run a task in a separate Claude Code session with Code Mode on. Code Mode lets that session write JavaScript that chains many tool calls (reads, greps, shell commands) in one step, so it suits tasks that need many tool calls: sweeping searches, bulk edits, checks across many files or hosts. The session starts with no context from this chat, so describe the task completely. It returns the session's final answer. Prefer normal tools or the Agent tool for small tasks.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": {"type": "string", "description": "The full task, self-contained."},
                "model": {"type": "string", "description": "Optional model alias such as haiku, sonnet, opus or fable."}
            },
            "required": ["task"]
        }
    }])
}

pub(crate) fn uuid() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| io::Read::read_exact(&mut f, &mut b))
        .is_ok();
    if !ok {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            ^ ((std::process::id() as u128) << 64);
        b = n.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

const STRIP: [&str; 13] = [
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING",
    "CLAUDE_CODE_REMOTE",
    "ANTHROPIC_UNIX_SOCKET",
];

fn short(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "~"
    } else {
        s
    }
}

fn act(name: &str, i: &Value) -> String {
    let a = [
        "command",
        "file_path",
        "pattern",
        "path",
        "url",
        "query",
        "description",
        "prompt",
    ]
    .iter()
    .find_map(|k| i[*k].as_str())
    .unwrap_or("");
    if a.is_empty() {
        name.to_string()
    } else {
        format!("{name}  {}", short(a, 160))
    }
}

/// The settings that make Claude Code touch `sig` when a turn ends. A turn that ends with an API
/// error fires `StopFailure` and never `Stop`.
fn hooks(sig: &std::path::Path) -> Value {
    let hk = format!("touch '{}'", sig.to_string_lossy().replace('\'', "'\\''"));
    let h = json!([{"hooks": [{"type": "command", "command": hk}]}]);
    json!({"hooks": {"Stop": h, "StopFailure": h}})
}

/// Start flags a session on a terminal of its own cannot work with: without hooks the end of a turn
/// goes unseen, and in a worktree of its own so does the transcript.
#[cfg(unix)]
const UNFIT: [&str; 5] = ["--bare", "--safe-mode", "--worktree", "-w", "--tmux"];

/// The arguments for `claude` in folder `cwd`: `args` with one `--settings`, a file next to `sig` that
/// holds noname's hooks and what the `--settings` in `args` say, because `claude` reads the flag once.
#[cfg(unix)]
fn with_hooks(args: &[String], cwd: &str, sig: &std::path::Path) -> io::Result<Vec<String>> {
    let (mut rest, mut theirs) = (vec![], None);
    let mut it = args.iter();
    while let Some(x) = it.next() {
        let name = x.split_once('=').map_or(x.as_str(), |f| f.0);
        if x == "--" {
            // the first message follows, which is no flag
            rest.push(x.clone());
            rest.extend(it.by_ref().cloned());
        } else if x == "--settings" {
            theirs = it.next().map(String::as_str);
        } else if let Some(v) = x.strip_prefix("--settings=") {
            theirs = Some(v);
        } else if UNFIT.contains(&name) {
            return Err(io::Error::other(format!("it does not work with {name}")));
        } else {
            rest.push(x.clone());
        }
    }
    let mut st = theirs.map_or_else(|| Ok(json!({})), |v| user_settings(v, cwd))?;
    add_hooks(&mut st, hooks(sig)).ok_or_else(|| {
        io::Error::other("your --settings have hooks in a form Claude Code does not know")
    })?;
    if st["disableAllHooks"] == true {
        return Err(io::Error::other(
            "your --settings turn all hooks off, and it needs one to see the end of a turn",
        ));
    }
    // as a file: settings can hold keys, which other users could read off a command line
    let file = sig.with_file_name("settings.json");
    std::fs::write(&file, st.to_string())?;
    let mut a = vec!["--settings".into(), file.to_string_lossy().into_owned()];
    a.extend(rest);
    Ok(a)
}

/// The settings a `--settings` value stands for: inline JSON, or a file relative to `cwd`.
#[cfg(unix)]
fn user_settings(v: &str, cwd: &str) -> io::Result<Value> {
    let inline = v.trim().starts_with('{') && v.trim().ends_with('}');
    // inline settings are not repeated in the error: they can hold keys
    let name = if inline { "" } else { v };
    let text = if inline {
        Ok(v.to_string())
    } else {
        let p = std::path::Path::new(cwd).join(v);
        std::fs::metadata(&p).and_then(|m| {
            // reading a pipe could wait for good, and this runs on the drawing thread
            if m.is_file() {
                std::fs::read_to_string(&p)
            } else {
                Err(io::Error::other("it is no regular file"))
            }
        })
    };
    let text = text.map_err(|e| {
        io::Error::other(format!(
            "your --settings file {name} cannot be read: {}",
            crate::sys::why(&e)
        ))
    })?;
    serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| io::Error::other(format!("your --settings {name} are no JSON object")))
}

/// Adds the hooks of `ours` behind those of `st`; `None` when `st` has its hooks in another form.
#[cfg(unix)]
fn add_hooks(st: &mut Value, ours: Value) -> Option<()> {
    let all = st
        .as_object_mut()?
        .entry("hooks")
        .or_insert_with(|| json!({}));
    let all = all.as_object_mut()?;
    for (event, list) in ours["hooks"].as_object()? {
        let to = all.entry(event.as_str()).or_insert_with(|| json!([]));
        to.as_array_mut()?.extend(list.as_array()?.iter().cloned());
    }
    Some(())
}

/// Removes the temp folder of a session that did not start.
#[cfg(unix)]
fn discard(dir: &std::path::Path) {
    // lint-allow(drop-call-result): the start error is what the user hears of, and the folder is in the temp dir
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
type Pty = (
    std::process::Child,
    std::os::fd::OwnedFd,
    std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
);

/// A new pty as (master, slave). Both are close-on-exec, so only the child given the slave as its
/// standard streams holds this pty, not every program started later.
#[cfg(unix)]
fn pty_pair(rows: u16, cols: u16) -> io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::{FromRawFd, OwnedFd};
    let (mut m, mut s) = (0, 0);
    let w = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `m` and `s` are valid for writes, the name and termios arguments may be null, and
    // `w` lives for the call.
    if unsafe {
        libc::openpty(
            &mut m,
            &mut s,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &w as *const _ as *mut _,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fcntl on two descriptors openpty just returned; it only sets a flag.
    unsafe {
        libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(s, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    // SAFETY: openpty succeeded, so both are open descriptors that nothing else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) })
}

#[cfg(unix)]
fn pty(args: &[String], cwd: &str, sig: &std::path::Path) -> io::Result<Pty> {
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};

    let args = with_hooks(args, cwd, sig)?;
    let (rows, cols) = (50u16, 200u16);
    let (m, s) = pty_pair(rows, cols)?;
    let mut c = Command::new(crate::sys::bin("claude"));
    for k in STRIP {
        c.env_remove(k);
    }
    crate::engine::claude::tokenv_pub(&mut c);
    c.args(args)
        .current_dir(cwd)
        .env("CLAUDE_CODE_EXPERIMENTAL_CODE_MODE", "1")
        .env("TERM", "xterm-256color")
        .env("COLUMNS", cols.to_string())
        .env("LINES", rows.to_string())
        .stdin(Stdio::from(s.try_clone()?))
        .stdout(Stdio::from(s.try_clone()?))
        .stderr(Stdio::from(s.try_clone()?));
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            libc::ioctl(0, libc::TIOCSCTTY as _, 0);
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let ch = c.spawn()?;
    drop(s);
    crate::engine::claude::track_pid(ch.id() as i32);
    let ps = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 0)));
    let p2 = ps.clone();
    let mut f = File::from(m.try_clone()?);
    std::thread::spawn(move || {
        let mut b = [0u8; 16384];
        while let Ok(n) = f.read(&mut b) {
            if n == 0 {
                break;
            }
            if let Ok(mut p) = p2.lock() {
                p.process(&b[..n]);
            }
        }
    });
    Ok((ch, m, ps))
}

pub(crate) struct Run {
    #[cfg(unix)]
    ch: std::process::Child,
    #[cfg(unix)]
    _m: std::os::fd::OwnedFd,
    #[cfg(unix)]
    ps: std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
    dir: PathBuf,
    sig: PathBuf,
    tr: PathBuf,
    pos: u64,
    part: Vec<u8>,
    pub(crate) tools: u64,
    txt: String,
    note: String,
    lp: Instant,
    sd: Option<Instant>,
    fin: bool,
    t0: Instant,
    seen: Instant,
    sh: u64,
    dlg: Option<(u8, Instant)>,
    /// Whether the last answer was an API error.
    bad: bool,
}

const LIM: Duration = Duration::from_secs(100 * 60);
const IDLE: Duration = Duration::from_secs(10 * 60);
const HOLD: Duration = Duration::from_secs(2);
/// How long a question stands still before it counts as drawn.
const DRAWN: Duration = Duration::from_millis(400);

fn dialog(sc: &str) -> Option<u8> {
    let v: Vec<&str> = sc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    // a question takes the place of the prompt box: with the box there, what looks like one is
    // part of the chat above it
    let edge = |l: Option<&&str>| l.is_some_and(|l| l.starts_with('─'));
    if let Some(i) = v.iter().rposition(|l| l.starts_with('❯'))
        && edge(v.get(i.wrapping_sub(1)))
        && edge(v.get(i + 1))
    {
        return None;
    }
    let b = &v[v.len().saturating_sub(16)..];
    let esc = b.iter().any(|l| l.to_lowercase().contains("esc to cancel"));
    let marked = |l: &str, any: bool| {
        l.strip_prefix('❯').map(str::trim_start).is_some_and(|r| {
            (r.chars().next().is_some_and(|c| c.is_ascii_digit()) && r.contains(". "))
                || (any && !r.is_empty())
        })
    };
    // the hint under a menu is the last line, below it there is no prompt box
    let last = b.last().is_some_and(|l| l.contains("esc to cancel"));
    if !b.iter().any(|l| marked(l, esc)) {
        // a question can be taller than what is looked at here, with the marked answer above
        let tall = last && v.iter().any(|l| marked(l, false)) && menu(sc).is_some();
        return tall.then_some(2);
    }
    let has = |p: &str| b.iter().any(|l| l.contains(p));
    if has("turn on Code Mode") {
        Some(0)
    } else if has("trust this folder")
        || has("trust this repository")
        || has("trust the files in this folder")
    {
        Some(1)
    } else if has("Do you want to") {
        Some(2)
    } else {
        (last && menu(sc).is_some()).then_some(2)
    }
}

/// A question that Claude Code shows on its screen, with the answers to pick from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Menu {
    /// What it is about, such as the kind of question.
    pub(crate) head: String,
    /// The command or change it asks permission for; empty for other questions.
    pub(crate) what: String,
    pub(crate) q: String,
    /// The answers as (label, description).
    pub(crate) opts: Vec<(String, String)>,
    /// Which answers are ticked when it takes several.
    pub(crate) ticks: Option<Vec<bool>>,
    /// Whether a typed answer is possible too, as the last option.
    pub(crate) text: bool,
    /// Whether it is the only question of an AskUserQuestion, where tab only moves to "Submit".
    pub(crate) alone: bool,
}

impl Menu {
    /// The keys that pick the options `picks` and type `text`, in the order Claude Code wants them.
    fn keys(&self, picks: &[usize], text: &str) -> Vec<String> {
        let digit = |i: usize| (i + 1).to_string();
        let mut keys: Vec<String> = match &self.ticks {
            Some(t) => (0..t.len())
                .filter(|i| picks.contains(i) != t[*i])
                .map(digit)
                .collect(),
            None => picks.iter().take(1).map(|&i| digit(i)).collect(),
        };
        let typed = self.text && !text.is_empty();
        if typed {
            keys.push(digit(self.opts.len()));
            keys.push(format!("\x1b[200~{}\x1b[201~", clean(text)));
        }
        if self.ticks.is_some() {
            keys.push("\t".into());
        }
        if typed || (self.alone && self.ticks.is_some()) {
            keys.push("\r".into());
        }
        keys
    }
}

/// Whether `l` is a line across the screen, like the one above a question.
fn border(l: &str) -> bool {
    let l = l.trim();
    l.starts_with('╭') || (l.chars().count() > 20 && l.chars().all(|c| matches!(c, '─' | '▔')))
}

/// The question at the end of screen `sc`, `None` when it has another form.
fn menu(sc: &str) -> Option<Menu> {
    let v: Vec<&str> = sc
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let row = |l: &str| l.trim().trim_start_matches('❯').trim_start().to_string();
    let col = |l: &str| l.chars().take_while(|c| matches!(c, ' ' | '❯')).count();
    // the marked answer says where the numbers stand: a list in a description is further in
    let at = v
        .iter()
        .rfind(|l| {
            l.trim_start().starts_with('❯') && row(l).starts_with(|c: char| c.is_ascii_digit())
        })
        .map(|l| col(l));
    let own = |l: &str| at.is_none_or(|c| c == col(l));
    let first = v
        .iter()
        .rposition(|l| own(l) && row(l).starts_with("1. "))?;
    let top = v[..first].iter().rposition(|l| border(l));
    let mut body: Vec<String> = v[top.map_or(0, |t| t + 1)..first]
        .iter()
        .filter(|l| !l.trim().chars().all(|c| c == '╌'))
        .map(|l| {
            l.trim_start_matches(' ')
                .trim_start_matches("\u{2502} ")
                .to_string()
        })
        .collect();
    if top.is_none() {
        body.insert(0, "(the start does not fit the screen)".into());
    }
    let asks = body.first().and_then(|l| {
        let h = l.strip_prefix("Ask")?;
        h.strip_prefix(" · ")
            .or_else(|| h.starts_with("  ").then_some(""))
            .map(str::to_string)
    });
    let alone = body.first().is_some_and(|l| l.starts_with("Ask · "));
    let mut opts: Vec<(String, String)> = vec![];
    for r in &v[first..] {
        let l = row(r);
        if l.contains("esc to cancel") {
            break;
        }
        let n = format!("{}. ", opts.len() + 1);
        if let Some(o) = l.strip_prefix(&n).filter(|_| own(r)) {
            opts.push((o.trim().to_string(), String::new()));
        } else if let Some(o) = opts.last_mut() {
            let to = if asks.is_some() { &mut o.1 } else { &mut o.0 };
            if !to.is_empty() {
                to.push(' ');
            }
            to.push_str(&l);
        }
    }
    if opts.len() < 2 {
        return None;
    }
    let tick = |l: &str| {
        let on = l.starts_with("[✔] ");
        (on || l.starts_with("[ ] ")).then_some(on)
    };
    let mut ticks: Option<Vec<bool>> = opts.iter().map(|o| tick(&o.0)).collect();
    if ticks.is_some() {
        for o in &mut opts {
            o.0 = o.0.chars().skip(4).collect();
        }
    }
    let text = asks.is_some()
        && opts
            .last()
            .is_some_and(|o| o.0.starts_with("Type something"));
    if text {
        opts.pop();
        if let Some(t) = &mut ticks {
            t.pop();
        }
    }
    let (head, what, q) = if let Some(h) = asks {
        let h = if h.is_empty() { "question".into() } else { h };
        (h, String::new(), body[1..].join(" "))
    } else {
        let at = body.iter().rposition(|l| l.contains("Do you want to"));
        let (w, q) = body.split_at(at.unwrap_or(0));
        ("permission".into(), w.join("\n"), q.join(" "))
    };
    Some(Menu {
        head,
        what,
        q,
        opts,
        ticks,
        text,
        alone,
    })
}

/// The most bytes of an unfinished transcript line that are kept; a longer line is dropped.
const MAXPART: usize = crate::sys::MAXLINE;

/// `x` without control characters other than newline and tab, so a paste cannot end its own bracket.
fn clean(x: &str) -> String {
    x.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn lines(part: &mut Vec<u8>) -> Vec<String> {
    let Some(cut) = part.iter().rposition(|&b| b == b'\n') else {
        return vec![];
    };
    let rest = part.split_off(cut + 1);
    let done = std::mem::replace(part, rest);
    done.split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .collect()
}

impl Run {
    #[cfg(windows)]
    pub(crate) fn start(_: &str, _: &[String], _: &str) -> io::Result<Run> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the code agent needs a unix pty",
        ))
    }

    #[cfg(unix)]
    pub(crate) fn start(task: &str, flags: &[String], cwd: &str) -> io::Result<Run> {
        let id = uuid();
        let dir = crate::sys::tmpdir("cm")?;
        let sig = dir.join("stop");
        let mut a: Vec<String> = vec!["--session-id".into(), id.clone()];
        a.extend(flags.iter().cloned());
        a.extend(["--".into(), task.into()]);
        let (ch, m, ps) = pty(&a, cwd, &sig).inspect_err(|_| discard(&dir))?;
        let tr = PathBuf::from(format!(
            "{}/{id}.jsonl",
            crate::engine::claude::pdir_pub(cwd)
        ));
        Ok(Run {
            ch,
            _m: m,
            ps,
            dir,
            sig,
            tr,
            pos: 0,
            part: vec![],
            tools: 0,
            txt: String::new(),
            note: String::new(),
            lp: Instant::now(),
            sd: None,
            fin: false,
            t0: Instant::now(),
            seen: Instant::now(),
            sh: 0,
            dlg: None,
            bad: false,
        })
    }

    fn read(&mut self, out: &mut Vec<Ev>) -> bool {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(&self.tr) else {
            return false;
        };
        let n = f.metadata().map(|m| m.len()).unwrap_or(0);
        if n < self.pos {
            self.pos = 0;
            self.part.clear();
        }
        if n == self.pos || f.seek(SeekFrom::Start(self.pos)).is_err() {
            return false;
        }
        let mut b = vec![];
        let Ok(k) = f
            .take((n - self.pos).min(MAXPART as u64))
            .read_to_end(&mut b)
        else {
            return false;
        };
        self.pos += k as u64;
        self.part.extend_from_slice(&b);
        let ls = lines(&mut self.part);
        if self.part.len() > MAXPART {
            self.part.clear();
        }
        for l in ls {
            // lint-allow(swallowed-error): a line that is not JSON is not a transcript event, skip it
            let Ok(v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            if v["type"] != "assistant" {
                continue;
            }
            self.bad = v["isApiErrorMessage"] == true;
            let Some(cs) = v["message"]["content"].as_array() else {
                continue;
            };
            let mut t = String::new();
            for c in cs {
                match c["type"].as_str().unwrap_or("") {
                    "text" => t.push_str(c["text"].as_str().unwrap_or("")),
                    "tool_use" => {
                        self.tools += 1;
                        out.push(Ev::Act(act(
                            c["name"].as_str().unwrap_or("tool"),
                            &c["input"],
                        )));
                    }
                    _ => {}
                }
            }
            if !t.trim().is_empty() {
                self.txt = t.trim().to_string();
            }
        }
        k > 0
    }

    #[cfg(unix)]
    fn screen(&self) -> String {
        self.ps
            .lock()
            .map(|p| p.screen().contents())
            .unwrap_or_default()
    }

    #[cfg(unix)]
    fn tail(&self) -> String {
        let s = self.screen();
        let v: Vec<&str> = s
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .collect();
        v[v.len().saturating_sub(12)..].join("\n")
    }

    fn answer(&self) -> String {
        let t = if self.txt.is_empty() {
            "(the code agent finished without a text answer)".to_string()
        } else {
            self.txt.clone()
        };
        if self.note.is_empty() {
            t
        } else {
            format!("[{}]\n\n{t}", self.note)
        }
    }

    pub(crate) fn poll(&mut self) -> Vec<Ev> {
        let mut out = vec![];
        if self.fin || self.lp.elapsed().as_millis() < 250 {
            return out;
        }
        self.lp = Instant::now();
        let stop = self.sig.exists();
        if self.read(&mut out) {
            self.seen = Instant::now();
        }
        if stop {
            let sd = *self.sd.get_or_insert_with(Instant::now);
            let w = sd.elapsed().as_millis();
            if (!self.txt.is_empty() && w >= 250) || w > 1500 {
                self.fin = true;
                out.push(if self.bad {
                    Ev::Fail(self.answer())
                } else {
                    Ev::Done(self.answer())
                });
            }
            return out;
        }
        #[cfg(unix)]
        {
            let sc = self.screen();
            if self.note.is_empty() && sc.contains("Code Mode") && sc.contains("isn't available") {
                self.note = "Code Mode was not available, the agent ran with ordinary tools".into();
            }
            let h = {
                use std::hash::{Hash, Hasher};
                let mut x = std::collections::hash_map::DefaultHasher::new();
                sc.hash(&mut x);
                x.finish()
            };
            if h != self.sh {
                self.sh = h;
                self.seen = Instant::now();
            }
            let d = dialog(&sc);
            let held = match (d, self.dlg) {
                (Some(k), Some((j, t))) if k == j => t.elapsed() >= HOLD,
                (Some(k), _) => {
                    self.dlg = Some((k, Instant::now()));
                    false
                }
                (None, _) => {
                    self.dlg = None;
                    false
                }
            };
            let f = |m: String| Some(Ev::Fail(m));
            let bad = match d {
                Some(0) if held => f(
                    "Code Mode is not confirmed yet. Run `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1 claude` once in a terminal and choose \"Yes, turn on Code Mode\".".into(),
                ),
                Some(1) if held => f(
                    "This folder is not trusted for interactive Claude Code yet. Run `claude` here once and trust the folder.".into(),
                ),
                Some(_) if held => f(format!(
                    "The code agent stopped at a permission prompt. Use auto or bypass permission mode for code agents.\n\n{}",
                    self.tail()
                )),
                _ if crate::engine::claude::exited(&mut self.ch) && !self.sig.exists() => {
                    f(format!("The code agent exited early.\n\n{}", self.tail()))
                }
                _ if self.bad && self.seen.elapsed() >= HOLD && quiet(&sc) => f(self.answer()),
                _ if self.seen.elapsed() >= IDLE => f(format!(
                    "The code agent made no progress for {} minutes and was stopped. It may be waiting at a prompt.\n\n{}",
                    IDLE.as_secs() / 60,
                    self.tail()
                )),
                _ if self.t0.elapsed() >= LIM => f(format!(
                    "The code agent ran longer than {} minutes and was stopped.\n\n{}",
                    LIM.as_secs() / 60,
                    self.tail()
                )),
                _ => None,
            };
            if let Some(e) = bad {
                self.fin = true;
                out.push(e);
            }
        }
        out
    }
}

pub(crate) enum Se {
    /// A turn started that noname did not ask for, like after a message from another session.
    Begin,
    Ev(Value),
    /// A prompt arrived in the transcript: its uuid and text.
    Said(String, String),
    Done(Value),
    Out(String),
    /// A question waits for an answer.
    Ask(Menu),
    /// A question waits that is only known as text.
    Raw(String),
    /// The question that waited is gone without an answer from here.
    Gone,
    /// Claude Code put messages back into its prompt box, they are in [`Sess::back`].
    Back,
    Fail(String),
}

#[cfg(unix)]
pub(crate) struct Sess {
    ch: std::process::Child,
    w: std::fs::File,
    _m: std::os::fd::OwnedFd,
    ps: std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
    dir: PathBuf,
    sig: PathBuf,
    tr: PathBuf,
    pos: u64,
    part: Vec<u8>,
    pub(crate) id: String,
    pub(crate) busy: bool,
    pub(crate) ask: bool,
    pub(crate) turns: u32,
    lp: Instant,
    sd: Option<Instant>,
    dlg: Option<(u8, Instant)>,
    /// The question asked last, and when it was answered.
    menu: Option<Menu>,
    told: Option<Instant>,
    dead: bool,
    pend: Option<(Vec<PathBuf>, String)>,
    nimg: usize,
    sl: Option<Instant>,
    act: bool,
    t0: Instant,
    us: Vec<(String, Value)>,
    pub(crate) tok: u64,
    /// When the last answer was an API error: when it came.
    bad: Option<Instant>,
    /// Whether the first message was interrupted before Claude Code was ready for input.
    cold: bool,
    /// Messages typed during a turn that the transcript does not have yet.
    wait: Vec<String>,
    /// The waiting messages that run as a turn of their own, until it prints something, and whether the
    /// transcript is past the turn before.
    goes: Option<(Vec<String>, bool)>,
    /// The messages an esc may put back into the prompt box, whether that esc is sent, and since when
    /// the box is looked at for them.
    look: Option<(
        Vec<String>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        Option<Instant>,
    )>,
    /// The messages an esc did put back there, for the input.
    pub(crate) back: Vec<String>,
    /// Whether the prompt of the next turn came while the end of this one is still settling.
    more: bool,
    /// Since when a turn should run that Claude Code starts by itself, until its first answer.
    next: Option<Instant>,
    /// When the last turn was interrupted; what still gets written after that starts no turn.
    cut: Option<Instant>,
    /// Types one message after another, so a later one cannot overtake.
    keys: crate::sys::Queue,
    /// How often esc was pressed; what was not typed yet by then stays out.
    esc: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

fn tagged(s: &str, t: &str) -> Option<String> {
    let a = format!("<{t}>");
    let i = s.find(&a)? + a.len();
    let j = s[i..].find(&format!("</{t}>")).map_or(s.len(), |j| i + j);
    Some(s[i..j].to_string())
}

fn idle(sc: &str) -> bool {
    dialog(sc).is_none()
        && sc
            .lines()
            .any(|l| l.trim_start().starts_with('❯') && !l.contains(". "))
        // the line below the prompt box; in the default mode it names no key for the mode
        && ["shift+tab", "? for shortcuts", "manual mode on"]
            .iter()
            .any(|x| sc.contains(x))
}

/// The text on the screen `ps`.
#[cfg(unix)]
fn shown(ps: &std::sync::Mutex<vt100::Parser>) -> String {
    ps.lock().map(|p| p.screen().contents()).unwrap_or_default()
}

/// The first line in the prompt box on screen `sc`: the `❯` line right below a border.
fn boxed(sc: &str) -> Option<&str> {
    let v: Vec<&str> = sc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    v.windows(2)
        .rev()
        .find_map(|w| w[1].strip_prefix('❯').filter(|_| w[0].starts_with('─')))
        .map(str::trim)
}

/// Whether the prompt box on screen `sc` holds text.
fn typed(sc: &str) -> bool {
    boxed(sc).is_some_and(|t| !t.is_empty())
}

/// Whether the prompt box on screen `sc` holds one of `texts`, as Claude Code shows them. Its own hints
/// stand in the box too, so any text is not enough.
fn holds(sc: &str, texts: &[String]) -> bool {
    boxed(sc).is_some_and(|b| {
        b.starts_with("[Pasted text")
            || b.starts_with("[Image")
            || texts.iter().any(|t| {
                let t = clean(t);
                let line = t.trim_start().lines().next().unwrap_or_default();
                let head: String = line.chars().take(30).collect();
                !head.is_empty() && b.starts_with(head.trim_end())
            })
    })
}

/// How long Claude Code may take after esc to put a message back into its prompt box.
const LOOK: Duration = Duration::from_millis(1500);

/// How the note starts that Claude Code writes when the user interrupts a turn.
const CUT: &str = "[Request interrupted";

/// Whether `t` is at least `HOLD` ago.
fn over(t: Option<Instant>) -> Option<bool> {
    t.map(|t| t.elapsed() >= HOLD)
}

/// Whether transcript line `v` belongs to a new turn when none runs: an answer, or a prompt. Claude Code
/// writes its own notes in the user's name too; only those with an origin, like a message from another
/// session or a finished background task, start a turn.
fn starts(v: &Value) -> bool {
    if v["isSidechain"] == true {
        return false;
    }
    match v["type"].as_str() {
        Some("assistant") => true,
        Some("user") => {
            let t = crate::engine::claude::rtext(&v["message"]);
            let note = ["<command-", "<local-command-", "<bash-", CUT];
            !t.is_empty()
                && v["isCompactSummary"] != true
                && (v["isMeta"] != true || v["origin"].is_object())
                && !note.iter().any(|n| t.starts_with(n))
        }
        _ => false,
    }
}

/// The permission dialog on screen `sc`: from the border above its question on. A dialog taller than
/// the screen has no border left and gives all of it, with a note that its start is missing.
fn question(sc: &str) -> String {
    let v: Vec<&str> = sc
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let q = v
        .iter()
        .rposition(|l| l.contains("Do you want to"))
        .unwrap_or(v.len());
    let top = v[..q].iter().rposition(|l| border(l));
    match top {
        // the dashed lines around the command only cost room
        Some(i) => v[i + 1..]
            .iter()
            .filter(|l| !l.trim().chars().all(|c| c == '╌'))
            .copied()
            .collect::<Vec<_>>()
            .join("\n"),
        None => format!("(the start does not fit the screen)\n{}", v.join("\n")),
    }
}

/// Whether the prompt waits for input and no turn runs.
fn quiet(sc: &str) -> bool {
    idle(sc) && !sc.contains("esc to interrupt")
}

fn sum(us: &[(String, Value)]) -> Value {
    let mut o = serde_json::Map::new();
    for k in [
        "input_tokens",
        "output_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ] {
        let n: u64 = us.iter().map(|u| u.1[k].as_u64().unwrap_or(0)).sum();
        o.insert(k.into(), n.into());
    }
    Value::Object(o)
}

fn slash(t: &str) -> Option<Instant> {
    let t = t.trim_start();
    (t.starts_with('/') && !t.starts_with("//") && !t[1..].starts_with(char::is_whitespace))
        .then(Instant::now)
}

#[cfg(unix)]
/// Writes `b` to the terminal and flushes it so a bracketed paste reaches the program whole.
fn feed(w: &mut impl io::Write, b: &[u8]) -> io::Result<()> {
    w.write_all(b)?;
    w.flush()
}

fn save(dir: &std::path::Path, n: &mut usize, imgs: &[(&str, &[u8])]) -> io::Result<Vec<PathBuf>> {
    let mut v = vec![];
    for (m, b) in imgs {
        *n += 1;
        let f = dir.join(format!("image-{n}.{}", crate::img::ext(m)));
        std::fs::write(&f, b)?;
        v.push(f);
    }
    Ok(v)
}

/// Text `t` in a form that Claude Code's prompt box takes for a message: it runs what starts with `!` as a
/// shell command, without asking, and ends at a word it takes for "quit".
#[cfg(unix)]
fn message(t: &str) -> String {
    let t = clean(t);
    match t.trim() {
        "exit" | "quit" | ":q" | ":q!" | ":wq" | ":wq!" => format!("{}.", t.trim()),
        x if x.starts_with('!') => format!(" {t}"),
        _ => t,
    }
}

/// Puts the message `first` on the command line `a`. With images `fs`, or too long for one argument,
/// it comes back instead, to be typed in once Claude Code is ready.
#[cfg(unix)]
fn opening(a: &mut Vec<String>, fs: Vec<PathBuf>, first: &str) -> Option<(Vec<PathBuf>, String)> {
    // Linux takes at most 128 KiB in one argument
    let m = message(first);
    if fs.is_empty() && m.len() < 128 * 1024 {
        a.extend(["--".into(), m]);
        None
    } else {
        Some((fs, first.to_string()))
    }
}

#[cfg(unix)]
impl Sess {
    pub(crate) fn start(
        resume: Option<&str>,
        flags: &[String],
        cwd: &str,
        first: &str,
        imgs: &[(&str, &[u8])],
    ) -> io::Result<Sess> {
        let resume = resume.filter(|x| crate::sweep::valid(x));
        let id = resume.map(str::to_string).unwrap_or_else(uuid);
        let dir = crate::sys::tmpdir("cs")?;
        let sig = dir.join("stop");
        // lint-allow(drop-call-result): usually absent, and a stale stop file at worst ends the first turn early
        let _ = std::fs::remove_file(&sig);
        let mut a: Vec<String> = vec![
            if resume.is_some() {
                "--resume"
            } else {
                "--session-id"
            }
            .into(),
            id.clone(),
        ];
        a.extend(flags.iter().cloned());
        let mut nimg = 0;
        let pend = opening(&mut a, save(&dir, &mut nimg, imgs)?, first);
        let tr = PathBuf::from(format!(
            "{}/{id}.jsonl",
            crate::engine::claude::pdir_pub(cwd)
        ));
        // lint-allow(result-to-default): a transcript that does not exist yet starts reading at 0
        let pos = std::fs::metadata(&tr).map(|m| m.len()).unwrap_or(0);
        let (ch, m, ps) = pty(&a, cwd, &sig).inspect_err(|_| discard(&dir))?;
        let w = std::fs::File::from(m.try_clone()?);
        Ok(Sess {
            ch,
            w,
            _m: m,
            ps,
            dir,
            sig,
            tr,
            pos,
            part: vec![],
            id,
            busy: true,
            ask: false,
            turns: 0,
            lp: Instant::now(),
            sd: None,
            dlg: None,
            menu: None,
            told: None,
            dead: false,
            pend,
            nimg,
            sl: slash(first),
            act: false,
            t0: Instant::now(),
            us: vec![],
            tok: 0,
            bad: None,
            cold: false,
            wait: vec![],
            goes: None,
            look: None,
            back: vec![],
            more: false,
            next: None,
            cut: None,
            keys: crate::sys::Queue::new(),
            esc: std::sync::Arc::default(),
        })
    }

    fn put(&mut self, b: &[u8]) {
        // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
        let _ = feed(&mut self.w, b);
    }

    /// The files of the images `imgs`; when they cannot be saved the text is still sent, and it says so.
    fn kept(&mut self, imgs: &[(&str, &[u8])]) -> Vec<PathBuf> {
        save(&self.dir, &mut self.nimg, imgs).unwrap_or_else(|e| {
            crate::report(format!(
                "your message went without its images: {}  ·  attach them again",
                crate::sys::why(&e)
            ));
            vec![]
        })
    }

    pub(crate) fn send(&mut self, t: &str, imgs: &[(&str, &[u8])]) -> Result<(), String> {
        // a message that came back is noticed before this one is typed behind it
        self.looked();
        if self.busy && self.pend.is_none() {
            // Claude Code takes it in during the turn or runs it after the turn
            self.wait.push(t.to_string());
            let fs = self.kept(imgs);
            return self.typein(&fs, t, /* clear = */ false);
        }
        // lint-allow(drop-call-result): the stop file is usually absent, and a stale one is removed by poll
        let _ = std::fs::remove_file(&self.sig);
        self.sd = None;
        self.busy = true;
        self.act = false;
        self.t0 = Instant::now();
        self.us.clear();
        self.bad = None;
        self.more = false;
        self.next = None;
        self.sl = slash(t);
        let fs = self.kept(imgs);
        if let Some((f, p)) = &mut self.pend {
            // the first message still waits for Claude Code to start, so this one goes along with it
            f.extend(fs);
            p.push('\n');
            p.push_str(t);
        } else if std::mem::take(&mut self.cold) {
            self.pend = Some((fs, t.to_string()));
        } else if let Err(e) = self.typein(&fs, t, self.cut.is_some()) {
            self.busy = false;
            return Err(e);
        }
        Ok(())
    }

    /// Types `t` and the images `fs` into Claude Code and sends them. With `clear` the prompt box is
    /// emptied first: Claude Code puts an interrupted message back into it.
    fn typein(&mut self, fs: &[PathBuf], t: &str, clear: bool) -> Result<(), String> {
        let mut b = vec![];
        for f in fs {
            b.push(format!("\x1b[200~{}\x1b[201~", clean(&f.to_string_lossy())));
        }
        let t = if fs.is_empty() {
            message(t)
        } else {
            format!(" {}", clean(t))
        };
        b.push(format!("\x1b[200~{t}\x1b[201~"));
        let mut w = self.w.try_clone().map_err(|e| {
            format!(
                "your message was not sent to code mode: {}  ·  send it again",
                crate::sys::why(&e)
            )
        })?;
        let gap = if fs.is_empty() { 0 } else { 300 };
        let ps = clear.then(|| std::sync::Arc::clone(&self.ps));
        use std::sync::atomic::Ordering::SeqCst;
        let (esc, old) = (std::sync::Arc::clone(&self.esc), self.esc.load(SeqCst));
        let cut = move || esc.load(SeqCst) != old;
        self.keys.run(move || {
            if cut() {
                return;
            }
            if let Some(ps) = ps {
                std::thread::sleep(Duration::from_millis(300));
                if typed(&shown(&ps)) {
                    // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
                    let _ = feed(&mut w, b"\x03");
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
            for p in b {
                // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
                let _ = feed(&mut w, p.as_bytes());
                std::thread::sleep(Duration::from_millis(gap));
            }
            std::thread::sleep(Duration::from_millis(250));
            if cut() {
                return;
            }
            // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
            let _ = feed(&mut w, b"\r");
        });
        Ok(())
    }

    pub(crate) fn key(&mut self, t: &str) {
        let t = t.trim();
        let k = match t.to_lowercase().as_str() {
            "n" | "no" | "esc" => "\x1b".to_string(),
            "y" | "yes" => "1".to_string(),
            _ => t.chars().take(1).collect(),
        };
        self.told();
        self.put(k.as_bytes());
    }

    /// Notes that the open question was answered. It stays on the screen for a moment after that.
    fn told(&mut self) {
        self.told = self.ask.then(Instant::now).or(self.told);
        self.ask = false;
        self.dlg = None;
    }

    /// Answers the open question with the options `picks` and the typed answer `text`, if there is one.
    pub(crate) fn answer(&mut self, picks: &[usize], text: &str) {
        let Some(m) = self.menu.clone() else { return };
        let keys = m.keys(picks, text);
        self.told();
        let Ok(mut w) = self.w.try_clone() else {
            crate::report(
                "your answer did not reach code mode  ·  press esc and send your message again"
                    .into(),
            );
            return;
        };
        std::thread::spawn(move || {
            for k in keys {
                // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
                let _ = feed(&mut w, k.as_bytes());
                std::thread::sleep(Duration::from_millis(150));
            }
        });
    }

    /// Whether the messages that waited at esc run now.
    pub(crate) fn goes_next(&self) -> bool {
        self.busy && self.goes.is_some()
    }

    /// Ends the turn. Claude Code runs what waits as the next one, so that stays busy.
    pub(crate) fn int(&mut self) {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        if !self.wait.is_empty()
            && self.pend.is_none()
            && let Ok(mut w) = self.w.try_clone()
        {
            let sent = std::sync::Arc::new(AtomicBool::new(false));
            let done = std::sync::Arc::clone(&sent);
            // behind the messages still being typed, so that they all wait when it arrives
            self.keys.run(move || {
                std::thread::sleep(Duration::from_millis(300));
                // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
                let _ = feed(&mut w, b"\x1b");
                done.store(true, SeqCst);
            });
            // lint-allow(drop-call-result): the stop file is usually absent, and a stale one would end the next turn
            let _ = std::fs::remove_file(&self.sig);
            self.sd = None;
            self.sl = None;
            self.bad = None;
            self.told();
            let texts = std::mem::take(&mut self.wait);
            // the turn may have ended by itself just now: this esc then hits the waiting messages
            self.look = Some((texts.clone(), sent, None));
            self.goes = Some((texts, false));
            self.act = false;
            self.more = false;
            self.next = Some(Instant::now());
            self.cut = None;
            return;
        }
        // Claude Code puts a prompt without an answer back into its box, its screen tells whether it did
        if let Some((texts, _)) = self.goes.take() {
            self.look = Some((texts, std::sync::Arc::new(AtomicBool::new(true)), None));
        }
        self.esc.fetch_add(1, SeqCst);
        self.put(b"\x1b");
        self.cold |= self.pend.take().is_some();
        self.sl = None;
        self.bad = None;
        self.busy = false;
        self.told();
        self.wait.clear();
        self.more = false;
        self.next = None;
        self.cut = Some(Instant::now());
    }

    fn screen(&self) -> String {
        shown(&self.ps)
    }

    /// Takes the messages an esc put back into the prompt box; the turn they were for does not run.
    fn looked(&mut self) {
        let sc = self.screen();
        let Some((texts, sent, since)) = &mut self.look else {
            return;
        };
        if !sent.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if !holds(&sc, texts) {
            if since.get_or_insert_with(Instant::now).elapsed() >= LOOK {
                self.look = None;
            }
            return;
        }
        self.back = std::mem::take(texts);
        self.look = None;
        self.goes = None;
        self.next = None;
        self.more = false;
        self.sd = None;
        self.busy = false;
        // the box is emptied before the next message is typed
        self.cut = Some(Instant::now());
    }

    fn end(&mut self, out: &mut Vec<Se>) {
        self.sd = None;
        self.sl = None;
        self.bad = None;
        self.next = (self.more || !self.wait.is_empty()).then(Instant::now);
        let wait = std::mem::take(&mut self.wait);
        self.goes = (!wait.is_empty()).then_some((wait, self.more));
        self.more = false;
        self.busy = self.next.is_some();
        self.act = false;
        if std::mem::take(&mut self.ask) {
            out.push(Se::Gone);
        }
        self.turns += 1;
        let ms = self.t0.elapsed().as_millis() as u64;
        out.push(Se::Done(json!({"usage": sum(&self.us), "duration_ms": ms})));
        self.us.clear();
        self.t0 = Instant::now();
    }

    /// Takes the messages that prompt `t` in the transcript holds off the waiting ones.
    fn took(&mut self, t: &str) {
        let t = crate::engine::claude::bare(t);
        let waits = |w: &String| !t.contains(&crate::engine::claude::bare(w));
        self.wait.retain(waits);
        // one the turn took in while esc was on its way does not run after it
        if let Some(g) = &mut self.goes {
            g.0.retain(waits);
            self.goes.take_if(|g| g.0.is_empty());
        }
    }

    /// Passes on the question on screen `sc`, unless it is the one that was asked or just answered.
    fn asked(&mut self, sc: &str, out: &mut Vec<Se>) {
        let m = menu(sc);
        // ticks and typed text change while an answer goes in
        let id = |m: &Option<Menu>| m.clone().map(|m| (m.head, m.what, m.q));
        let same = id(&m) == id(&self.menu);
        if same && (self.ask || over(self.told) == Some(false)) {
            return;
        }
        // noname asks for every answer itself, so the overview of them needs no look
        if m.as_ref().is_some_and(|m| m.opts[0].0 == "Submit answers") {
            self.menu = m;
            self.ask = true;
            self.answer(&[0], "");
            return;
        }
        if self.ask {
            out.push(Se::Gone);
        }
        self.ask = true;
        out.push(match &m {
            Some(m) => Se::Ask(m.clone()),
            None => Se::Raw(question(sc)),
        });
        self.menu = m;
    }

    fn tail(&self, n: usize) -> String {
        let s = self.screen();
        let v: Vec<&str> = s
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .collect();
        v[v.len().saturating_sub(n)..].join("\n")
    }

    fn read(&mut self, out: &mut Vec<Se>) {
        use std::io::{Read, Seek, SeekFrom};
        // lint-allow(swallowed-error): the transcript appears only after the first turn, so absence is normal
        let Ok(mut f) = std::fs::File::open(&self.tr) else {
            return;
        };
        let n = f.metadata().map(|m| m.len()).unwrap_or(0);
        if n <= self.pos || f.seek(SeekFrom::Start(self.pos)).is_err() {
            return;
        }
        let mut b = vec![];
        // lint-allow(swallowed-error): a failed read is retried from the same position on the next poll
        let Ok(k) = f.take(n - self.pos).read_to_end(&mut b) else {
            return;
        };
        self.pos += k as u64;
        self.part.extend_from_slice(&b);
        for l in lines(&mut self.part) {
            // lint-allow(swallowed-error): a line that is not JSON is not a transcript event, skip it
            let Ok(mut v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            // a prompt after an answer is that of the next turn, one sent during a turn comes as an attachment
            self.more |= self.busy && self.act && v["type"] == "user" && starts(&v);
            let own = !self.busy && over(self.cut).unwrap_or(true) && starts(&v);
            if own {
                self.busy = true;
                self.act = false;
                self.sl = None;
                self.us.clear();
                self.t0 = Instant::now();
                self.next = Some(self.t0);
                out.push(Se::Begin);
            }
            if v["isSidechain"] == true || v["isMeta"] == true {
                continue;
            }
            if let Some((u, t)) = crate::engine::claude::queued(&v) {
                self.took(&t);
                out.push(Se::Said(u, t));
            }
            match v["type"].as_str().unwrap_or("") {
                "assistant" => {
                    self.act = true;
                    self.goes.take_if(|g| g.1);
                    // the line that started the turn may be a late one of the turn before
                    self.next = self.next.filter(|_| own);
                    let bad = v["isApiErrorMessage"] == true;
                    self.bad = bad.then(Instant::now);
                    let u = &v["message"]["usage"];
                    // an API error carries zeros, which would empty the context meter
                    if u.is_object() && !bad {
                        let id = v["message"]["id"].as_str().unwrap_or("").to_string();
                        match self.us.iter_mut().find(|x| x.0 == id) {
                            Some(x) => x.1 = u.clone(),
                            None => self.us.push((id, u.clone())),
                        }
                        let n = |k: &str| u[k].as_u64().unwrap_or(0);
                        self.tok = n("input_tokens")
                            + n("cache_creation_input_tokens")
                            + n("cache_read_input_tokens")
                            + n("output_tokens");
                    }
                    out.push(Se::Ev(v))
                }
                "system" if v["subtype"] == "local_command" => {
                    let c = v["content"].as_str().unwrap_or("");
                    let o = tagged(c, "local-command-stdout")
                        .or_else(|| tagged(c, "local-command-stderr"));
                    if let Some(o) = o {
                        let o = crate::engine::claude::strip_pub(&o).trim().to_string();
                        if !o.is_empty() {
                            out.push(Se::Out(o));
                        }
                        if self.sl.is_some() && !self.act {
                            self.end(out);
                        }
                    }
                }
                "user" => {
                    let tr = v["message"]["content"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|c| c["type"] == "tool_result"));
                    if tr {
                        if let Some(r) = v.get("toolUseResult").cloned() {
                            v["tool_use_result"] = r;
                        }
                        out.push(Se::Ev(v));
                    } else if v["isCompactSummary"] != true
                        && let Some(u) = v["uuid"].as_str()
                    {
                        let t = crate::engine::claude::rtext(&v["message"]);
                        if let Some(g) = &mut self.goes {
                            g.1 = true;
                            // the note of the turn that esc ended, not of the one that runs now
                            if t.starts_with(CUT) {
                                continue;
                            }
                        }
                        if t.starts_with(CUT) {
                            // an answer of no ends the turn, and Claude Code runs no stop hook for that
                            if self.busy && over(self.cut).unwrap_or(true) {
                                self.wait.clear();
                                self.more = false;
                                self.end(out);
                            }
                            continue;
                        }
                        out.push(Se::Said(u.to_string(), t));
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn poll(&mut self) -> Vec<Se> {
        let mut out = vec![];
        if self.dead || self.lp.elapsed().as_millis() < 150 {
            return out;
        }
        self.lp = Instant::now();
        let stop = self.sig.exists();
        self.read(&mut out);
        self.looked();
        if !self.back.is_empty() {
            out.push(Se::Back);
        }
        if stop && !self.busy {
            // lint-allow(drop-call-result): a stop file that stays is seen and removed on the next poll
            let _ = std::fs::remove_file(&self.sig);
        }
        if stop && self.busy {
            let sd = *self.sd.get_or_insert_with(Instant::now);
            if sd.elapsed().as_millis() >= 400 {
                self.read(&mut out);
                // lint-allow(drop-call-result): a stop file that stays is seen and removed on the next poll
                let _ = std::fs::remove_file(&self.sig);
                self.end(&mut out);
            }
            return out;
        }
        if self.pend.is_some() && idle(&self.screen()) {
            if let Some((fs, t)) = self.pend.take() {
                self.t0 = Instant::now();
                self.sl = slash(&t);
                if let Err(e) = self.typein(&fs, &t, /* clear = */ false) {
                    out.push(Se::Fail(e));
                }
            }
            return out;
        }
        if let Some(t) = self.sl
            && self.busy
            && !self.act
            && self.pend.is_none()
        {
            let sc = self.screen();
            let e = t.elapsed();
            if e >= Duration::from_millis(1500) && sc.contains("Esc to close") {
                out.push(Se::Out(self.tail(24)));
                self.put(b"\x1b");
                self.end(&mut out);
                return out;
            }
            if e >= Duration::from_secs(4) && quiet(&sc) {
                self.end(&mut out);
                return out;
            }
        }
        let sc = self.screen();
        let held = [self.bad, self.next]
            .into_iter()
            .any(|t| over(t) == Some(true));
        if self.busy && held && quiet(&sc) {
            self.end(&mut out);
            return out;
        }
        let d = dialog(&sc);
        let held = match (d, self.dlg) {
            (Some(k), Some((j, t))) if k == j => t.elapsed() >= if k == 2 { DRAWN } else { HOLD },
            (Some(k), _) => {
                self.dlg = Some((k, Instant::now()));
                false
            }
            (None, _) => {
                self.dlg = None;
                if std::mem::take(&mut self.ask) {
                    out.push(Se::Gone);
                }
                false
            }
        };
        let fail = match d {
            Some(0) if held => Some(
                "Code Mode is not confirmed yet. Run `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1 claude` once in a terminal and choose \"Yes, turn on Code Mode\".".to_string(),
            ),
            Some(1) if held => Some(
                "This folder is not trusted for interactive Claude Code yet. Run `claude` here once and trust the folder.".to_string(),
            ),
            Some(_) if held => {
                self.asked(&sc, &mut out);
                None
            }
            _ if crate::engine::claude::exited(&mut self.ch) => {
                Some(format!("The code mode session exited.\n\n{}", self.tail(12)))
            }
            _ => None,
        };
        if let Some(m) = fail {
            self.dead = true;
            self.busy = false;
            out.push(Se::Fail(m));
        }
        out
    }
}

#[cfg(unix)]
impl Drop for Sess {
    fn drop(&mut self) {
        let dir = std::mem::take(&mut self.dir);
        crate::engine::claude::bury(&mut self.ch, move || {
            // lint-allow(drop-call-result): cleanup in drop has nowhere to report, the folder is in the temp dir
            let _ = std::fs::remove_dir_all(dir);
        });
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let dir = std::mem::take(&mut self.dir);
        let gone = move || {
            // lint-allow(drop-call-result): cleanup in drop has nowhere to report, the folder is in the temp dir
            let _ = std::fs::remove_dir_all(dir);
        };
        #[cfg(unix)]
        crate::engine::claude::bury(&mut self.ch, gone);
        #[cfg(not(unix))]
        gone();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_pty_is_not_passed_on_to_later_programs() {
        use std::os::fd::AsRawFd;
        let (m, s) = pty_pair(24, 80).unwrap();
        for fd in [m.as_raw_fd(), s.as_raw_fd()] {
            // SAFETY: F_GETFD only reads the flags of an open descriptor
            let f = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert_eq!(f & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
        }
        // the child still gets its end: the standard streams are copies without the flag
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "test -t 0"]).stdin(s.try_clone().unwrap());
        assert!(c.status().unwrap().success());
    }

    /// Claude Code 2.1.355 after a finished turn, the message was a numbered one.
    #[test]
    fn an_answer_above_the_prompt_box_is_no_permission_question() {
        let line = "─".repeat(200);
        let sc = format!(
            "❯ 1. DYW rename the file\n\n● Done, both are changed. Do you want to see the diff?\n\n✻ Brewed for 0s · done 10:51 AM\n\n                    ◐ medium · /effort\n{line}\n❯\u{a0}\n{line}\n  ⏵⏵ accept edits on (shift+tab to cycle) · ← for agents"
        );
        assert_eq!(dialog(&sc), None);
        assert_eq!(dialog(&sc.replace("❯\u{a0}\n", "❯ u\n")), None);
    }

    /// Claude Code 2.1.355 with one multi-select question: tab only moves to Submit.
    #[test]
    fn one_multi_select_question_is_submitted() {
        let line = "─".repeat(200);
        let sc = format!(
            "❯ ASKM direct\n{line}\n  Ask · Size\n\n  Which sizes?\n\n  ❯ 1. [ ] Small\n           S\n    2. [ ] Large\n           L\n    3. [ ] Type something else\n       Submit\n\n  ↑/↓ to navigate · space to toggle · esc to cancel"
        );
        let m = menu(&sc).expect("a question");
        assert_eq!(m.keys(&[0], ""), ["1", "\t", "\r"]);
    }

    #[test]
    fn dialogs_need_the_menu() {
        let task =
            "> fix it. Do you want to check that trust this folder works?\n\n  Working… (3s)";
        assert_eq!(dialog(task), None);
        let p =
            "Bash command\n  rm -rf x\nDo you want to proceed?\n❯ 1. Yes\n  2. No\nEsc to cancel";
        assert_eq!(dialog(p), Some(2));
        let t = "Quick safety check\n❯ 1. Yes, I trust this folder\n  2. No, exit";
        assert_eq!(dialog(t), Some(1));
        let n = "Quick safety check: Is this a project you trust?\n ❯ No, exit\n   Yes, I trust this folder\n Enter to confirm · Esc to cancel";
        assert_eq!(dialog(n), Some(1));
        let r = "Trust this repository?\n ❯ No, exit\n   Yes, I trust this repository\n enter to confirm · esc to cancel";
        assert_eq!(dialog(r), Some(1));
        let i = "> trust this folder\n❯ say hi\n? for shortcuts";
        assert_eq!(dialog(i), None);
        let c = "Code Mode\n❯ 1. Yes, turn on Code Mode\n  2. No";
        assert_eq!(dialog(c), Some(0));
        let old = format!("Do you want to proceed?\n{}❯ 1. Yes", "line\n".repeat(30));
        assert_eq!(dialog(&old), None);
    }

    fn opts(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|o| (o.0.into(), o.1.into())).collect()
    }

    #[test]
    fn a_numbered_description_is_no_answer() {
        let line = "─".repeat(80);
        let sc = format!(
            "{line}\n  Ask · Way\n\n  Which way?\n\n  ❯ 1. Fast\n       1. build it, then 2. ship it\n    2. Careful\n       1. test it first, 2. then ship it\n    3. Type something else\n\n  ↑/↓ to navigate · enter to select · esc to cancel"
        );
        assert_eq!(dialog(&sc), Some(2));
        let m = menu(&sc).expect("a question");
        let l: Vec<&str> = m.opts.iter().map(|o| o.0.as_str()).collect();
        assert_eq!(l, ["Fast", "Careful"]);
        assert_eq!(m.opts[1].1, "1. test it first, 2. then ship it");
    }

    #[test]
    fn every_kind_of_question_is_read_from_the_screen() {
        let line = "─".repeat(80);
        let dash = "╌".repeat(80);
        let sc = format!(
            "● old\n{line}\n Bash command\n{dash}\n \u{2502} touch a\n \u{2502} && ls\n{dash}\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to\n      /tmp from this project\n   3. No\n\n tab to amend · esc to cancel"
        );
        let m = menu(&sc).expect("a question");
        assert_eq!((dialog(&sc), m.head.as_str()), (Some(2), "permission"));
        assert_eq!(m.what, "Bash command\ntouch a\n&& ls");
        assert_eq!(m.q, "Do you want to proceed?");
        assert_eq!(
            m.opts[1].0,
            "Yes, and always allow access to /tmp from this project"
        );
        assert_eq!((m.opts.len(), m.text, &m.ticks), (3, false, &None));
        assert_eq!(m.keys(&[1], ""), ["2"]);

        let bar = "▔".repeat(80);
        let sc = format!(
            "● My plan\n{bar}\n   Exit plan mode?\n\n   Claude wants to exit plan mode\n\n   ❯ 1. Yes, and switch to default (ask each time) for this session\n     2. No\n\n   enter to confirm · esc to cancel"
        );
        let m = menu(&sc).expect("a question");
        assert_eq!(dialog(&sc), Some(2));
        assert_eq!((m.what.as_str(), m.opts.len()), ("", 2));
        assert_eq!(m.q, "Exit plan mode? Claude wants to exit plan mode");

        let sc = format!(
            "{line}\n  Ask · Colour\n\n  Which colour?\n\n  ❯ 1. Red\n       warm\n    2. Blue\n       cold\n    3. Type something else\n\n  ↑/↓ to navigate · enter to select · esc to cancel"
        );
        let m = menu(&sc).expect("a question");
        assert_eq!(dialog(&sc), Some(2));
        assert_eq!((m.head.as_str(), m.q.as_str()), ("Colour", "Which colour?"));
        assert_eq!(m.opts, opts(&[("Red", "warm"), ("Blue", "cold")]));
        assert!(m.text && m.ticks.is_none());
        assert_eq!(m.keys(&[], "green"), ["3", "\x1b[200~green\x1b[201~", "\r"]);

        let sc = format!(
            "{line}\n  Ask  Colour ✔   Size   Submit\n  Which sizes?\n  ❯ 1. [✔] Small\n           S\n    2. [ ] Large\n           L\n    3. [ ] Type something else\n       Next\n  ↑/↓ to navigate · space to toggle · esc to cancel"
        );
        let m = menu(&sc).expect("a question");
        assert_eq!(m.opts, opts(&[("Small", "S"), ("Large", "L")]));
        assert_eq!(m.ticks, Some(vec![true, false]));
        assert_eq!(m.keys(&[1], ""), ["1", "2", "\t"]);

        // a list in an answer is no question
        assert_eq!(
            dialog("● Pick:\n ❯ 1. a\n   2. b\n esc to cancel\n❯ \n  shift+tab"),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_question_is_asked_once() {
        let line = "─".repeat(80);
        let sc = |q: &str| {
            format!(
                "\x1b[2J\x1b[H{line}\r\n {q}\r\n Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. No\r\n esc to cancel"
            )
        };
        let (mut s, _tty) = fake(None, &sc("one"));
        let next = |s: &mut Sess| {
            let t = Instant::now();
            loop {
                let out = s.poll();
                if !out.is_empty() || t.elapsed() >= Duration::from_secs(60) {
                    return out;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        assert!(matches!(&next(&mut s)[..], [Se::Ask(m)] if m.what == "one"));
        // the answered question is still on the screen for a moment
        s.int();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1000) {
            let out = s.poll();
            // a machine that stalled past that moment may well ask again
            if over(s.told) != Some(false) {
                break;
            }
            assert!(out.is_empty());
            std::thread::sleep(Duration::from_millis(20));
        }
        s.ps.lock().unwrap().process(sc("two").as_bytes());
        assert!(matches!(&next(&mut s)[..], [Se::Ask(m)] if m.what == "two"));
        s.ps.lock().unwrap().process(READY.as_bytes());
        assert!(matches!(&next(&mut s)[..], [Se::Gone]));
    }

    #[test]
    fn the_default_mode_waits_for_input_too() {
        let r = "\u{2500}".repeat(80);
        for f in [
            "⏸ manual mode on · ? for shortcuts · ← for agents",
            "⏵⏵ accept edits on (shift+tab to cycle) · ← for agents",
        ] {
            assert!(idle(&format!("{r}\n❯ \n{r}\n  {f}")), "{f}");
        }
    }

    #[test]
    fn a_question_taller_than_a_dialog_is_seen() {
        let line = "\u{2500}".repeat(80);
        // what was said above it must not turn it into the dialog that confirms Code Mode
        let mut sc =
            format!("> how do I turn on Code Mode\n{line}\n  Ask · Plan\n\n  Which way?\n\n");
        for i in 1..=4 {
            let m = if i == 1 { "❯" } else { " " };
            sc += &format!("  {m} {i}. Option {i}\n       one\n       two\n       three\n");
        }
        sc += &format!("    5. Type something else\n{line}\n    6. Chat about this\n\n");
        sc += "  enter to select · esc to cancel";
        assert_eq!(dialog(&sc), Some(2));
    }

    #[cfg(unix)]
    #[test]
    fn a_message_is_never_a_command_of_the_prompt_box() {
        assert_eq!(message("!ls"), " !ls");
        assert_eq!(message("\u{1b}!ls"), " !ls");
        assert_eq!(message(" exit "), "exit.");
        for t in ["exit the loop", "/context", "hi!"] {
            assert_eq!(message(t), t);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_first_message_too_long_for_an_argument_is_typed_in() {
        let mut a = vec![];
        let big = "x".repeat(200_000);
        assert_eq!(opening(&mut a, vec![], &big), Some((vec![], big.clone())));
        // the space that keeps a `!` from running as a command makes it one byte too long
        let bang = format!("!{}", "x".repeat(128 * 1024 - 2));
        assert_eq!(opening(&mut a, vec![], &bang), Some((vec![], bang.clone())));
        assert!(a.is_empty());
        assert_eq!(opening(&mut a, vec![], "hi"), None);
        assert_eq!(a, ["--", "hi"]);
    }

    #[test]
    fn pasted_text_loses_its_escapes() {
        assert_eq!(
            clean("a\x1b[200~b\x1b[201~c\r\nd\te\u{9b}"),
            "a[200~b[201~c\nd\te"
        );
    }

    #[test]
    fn slash_only_for_commands() {
        assert!(slash("/context").is_some());
        assert!(slash("  /model sonnet").is_some());
        assert!(slash("/ not a command").is_none());
        assert!(slash("//x").is_none());
        assert!(slash("hi /x").is_none());
    }

    #[test]
    fn tagged_reads_command_output() {
        let c = "<local-command-stdout>hi\nthere</local-command-stdout>";
        assert_eq!(
            tagged(c, "local-command-stdout").as_deref(),
            Some("hi\nthere")
        );
        assert_eq!(tagged(c, "local-command-stderr"), None);
    }

    #[test]
    fn sum_adds_usage() {
        let u = vec![
            ("a".into(), json!({"input_tokens": 3, "output_tokens": 1})),
            (
                "b".into(),
                json!({"input_tokens": 2, "cache_read_input_tokens": 9}),
            ),
        ];
        let s = sum(&u);
        assert_eq!(s["input_tokens"], 5);
        assert_eq!(s["cache_read_input_tokens"], 9);
    }

    #[test]
    fn a_turn_that_ends_with_an_api_error_touches_the_stop_file_too() {
        let h = hooks(std::path::Path::new("/tmp/it's/stop"));
        let c = &h["hooks"]["Stop"][0]["hooks"][0]["command"];
        assert_eq!(c, "touch '/tmp/it'\\''s/stop'");
        assert_eq!(h["hooks"]["StopFailure"], h["hooks"]["Stop"]);
    }

    #[cfg(unix)]
    #[test]
    fn settings_of_the_user_are_merged_with_the_hooks() {
        let dir = crate::sys::tmpdir("cstest").unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        let own = r#"{"model":"m","hooks":{"Stop":[{"hooks":[]}],"PreToolUse":[1]}}"#;
        std::fs::write(dir.join("mine.json"), own).unwrap();
        let flags = |v: &str| -> Vec<String> {
            ["--settings", v, "--add-dir", "/x", "--", "--bare"]
                .map(String::from)
                .to_vec()
        };
        for v in ["mine.json", own] {
            let a = with_hooks(&flags(v), &cwd, &dir.join("stop")).unwrap();
            assert_eq!(a[2..], ["--add-dir", "/x", "--", "--bare"]);
            assert_eq!(a.iter().filter(|x| *x == "--settings").count(), 1);
            let st: Value = serde_json::from_str(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
            assert_eq!(st["model"], "m");
            assert_eq!(st["hooks"]["PreToolUse"], json!([1]));
            assert_eq!(st["hooks"]["Stop"].as_array().unwrap().len(), 2);
            assert_eq!(st["hooks"]["StopFailure"].as_array().unwrap().len(), 1);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn code_mode_does_not_start_without_what_it_cannot_take_over() {
        let dir = crate::sys::tmpdir("cstest").unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        std::fs::write(dir.join("bad.json"), "no json").unwrap();
        for (flag, why) in [
            ("--settings=gone.json", "cannot be read"),
            ("--settings=.", "no regular file"),
            ("--settings=bad.json", "no JSON"),
            (r#"--settings={"hooks":[]}"#, "form"),
            (r#"--settings={"disableAllHooks":true}"#, "hooks off"),
            ("--worktree=x", "--worktree"),
            ("--bare", "--bare"),
        ] {
            let e = with_hooks(&[flag.into()], &cwd, &dir.join("stop")).unwrap_err();
            assert!(e.to_string().contains(why), "{flag}: {e}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A session on a terminal of its own that shows `screen`, with `sleep` in place of Claude Code.
    #[cfg(unix)]
    pub(crate) fn fake(
        pend: Option<(Vec<PathBuf>, String)>,
        screen: &str,
    ) -> (Sess, std::os::fd::OwnedFd) {
        use std::os::fd::{FromRawFd, OwnedFd};
        let (mut m, mut s) = (0, 0);
        // SAFETY: both pointers are valid for the call, the others may be null
        let r = unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(r, 0);
        // SAFETY: openpty just opened both descriptors and nothing else owns them
        let (m, s) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        let mut p = vt100::Parser::new(50, 200, 0);
        p.process(screen.as_bytes());
        let dir = crate::sys::tmpdir("cstest").unwrap();
        let x = Sess {
            ch: std::process::Command::new("sleep")
                .arg("100")
                .spawn()
                .unwrap(),
            w: std::fs::File::from(m.try_clone().unwrap()),
            _m: m,
            ps: std::sync::Arc::new(std::sync::Mutex::new(p)),
            sig: dir.join("stop"),
            tr: dir.join("t.jsonl"),
            dir,
            pos: 0,
            part: vec![],
            id: "x".into(),
            busy: true,
            ask: false,
            turns: 0,
            lp: Instant::now(),
            sd: None,
            dlg: None,
            menu: None,
            told: None,
            dead: false,
            pend,
            nimg: 0,
            sl: None,
            act: false,
            t0: Instant::now(),
            us: vec![],
            tok: 7,
            bad: None,
            cold: false,
            wait: vec![],
            goes: None,
            look: None,
            back: vec![],
            more: false,
            next: None,
            cut: None,
            keys: crate::sys::Queue::new(),
            esc: std::sync::Arc::default(),
        };
        (x, s)
    }

    #[cfg(unix)]
    const READY: &str = "\x1b[2J\x1b[H❯ \r\n  shift+tab to cycle";

    #[cfg(unix)]
    #[test]
    fn an_interrupt_before_the_start_drops_the_first_message() {
        let (mut s, _tty) = fake(Some((vec![], "delete everything".into())), "starting");
        s.int();
        assert!(!s.busy && s.pend.is_none());
        s.send("something else", &[]).expect("sent");
        assert_eq!(
            s.pend.as_ref().map(|p| p.1.as_str()),
            Some("something else")
        );
        s.ps.lock().unwrap().process(READY.as_bytes());
        std::thread::sleep(Duration::from_millis(200));
        s.poll();
        assert!(s.pend.is_none() && s.busy);
    }

    /// Claude Code 2.1.355 runs a pasted "!…" as a shell command, without asking.
    #[cfg(unix)]
    #[test]
    fn a_message_with_a_bang_is_not_a_shell_command() {
        use std::io::Read;
        let (mut s, tty) = fake(None, READY);
        s.busy = false;
        s.send("!echo boom > bang.txt", &[]).expect("sent");
        let mut b = [0u8; 200];
        let n = std::fs::File::from(tty)
            .read(&mut b)
            .expect("the terminal reads");
        let typed = String::from_utf8_lossy(&b[..n]).into_owned();
        assert!(!typed.starts_with("\x1b[200~!"), "{typed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_message_sent_before_the_start_waits_with_the_first() {
        let first = (vec![PathBuf::from("a.png")], "first".to_string());
        let (mut s, _tty) = fake(Some(first), "starting");
        s.send("second", &[("image/png", b"x")]).expect("sent");
        let p = s.pend.as_ref().unwrap();
        assert_eq!((p.0.len(), p.1.as_str()), (2, "first\nsecond"));
    }

    #[cfg(unix)]
    #[test]
    fn images_that_cannot_be_saved_are_not_dropped_without_a_word() {
        let _g = crate::ERRS_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let first = (vec![], "first".to_string());
        let (mut s, _tty) = fake(Some(first), "starting");
        let gone = s.dir.join("gone");
        let dir = std::mem::replace(&mut s.dir, gone);
        assert!(crate::heard(|| {
            s.send("look", &[("image/png", b"x")])
                .expect("the text goes on");
            crate::errs()
                .iter()
                .any(|m| m.starts_with("your message went without its images: "))
        }));
        s.dir = dir;
    }

    /// Writes `v` to the end of the transcript of `s`.
    #[cfg(unix)]
    fn append(s: &Sess, v: &Value) {
        use io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&s.tr)
            .expect("the transcript opens");
        writeln!(f, "{v}").expect("the transcript takes a line");
    }

    #[cfg(unix)]
    #[test]
    fn a_no_to_a_permission_ends_the_turn() {
        let cut = json!({"type": "user", "uuid": "u", "message": {"content": [{"type": "text", "text": "[Request interrupted by user for tool use]"}]}});
        let (mut s, _tty) = fake(None, READY);
        append(&s, &cut);
        let mut evs = vec![];
        s.read(&mut evs);
        assert!(!s.busy && matches!(&evs[..], [Se::Done(_)]));
        // the note of an interrupt can come after the next message is out
        let (mut s, _tty) = fake(None, READY);
        s.int();
        s.send("go on", &[]).expect("sent");
        append(&s, &cut);
        s.read(&mut evs);
        assert!(s.busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_message_keeps_the_session_busy_until_it_ran() {
        let (mut s, _tty) = fake(None, READY);
        s.send("then  this", &[]).expect("sent");
        let mut evs = vec![];
        s.end(&mut evs);
        assert!(s.busy && s.next.is_some());
        s.act = true;
        s.next = None;
        s.end(&mut evs);
        assert!(!s.busy && matches!(&evs[..], [Se::Done(_), Se::Done(_)]));
        // its prompt can be there before the end of the turn before it has settled
        for (id, text) in [("u1", "first"), ("u2", "second")] {
            s.busy = true;
            append(
                &s,
                &json!({"type": "user", "uuid": id, "message": {"content": text}}),
            );
            s.read(&mut evs);
            assert_eq!(s.more, id == "u2");
            append(
                &s,
                &json!({"type": "assistant", "message": {"id": id, "content": []}}),
            );
            s.read(&mut evs);
        }
        s.end(&mut evs);
        assert!(s.busy && s.next.is_some());
        s.end(&mut evs);
        assert!(!s.busy);
        // taken in while the turn still ran, so its end is the end of both
        s.busy = true;
        s.send("and that", &[]).expect("sent");
        s.took("and that");
        s.end(&mut evs);
        assert!(!s.busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_turn_that_starts_by_itself_is_a_turn() {
        let peer = json!({"type": "user", "uuid": "u", "isMeta": true, "origin": {"kind": "peer"}, "message": {"content": "<cross-session-message>hi"}});
        let answer = json!({"type": "assistant", "message": {"id": "m", "usage": {"input_tokens": 1}, "content": [{"type": "text", "text": "ok"}]}});
        for v in [&peer, &answer] {
            let (mut s, _tty) = fake(None, "Working… (esc to interrupt)");
            s.busy = false;
            append(&s, v);
            s.read(&mut vec![]);
            assert!(s.busy, "{v}");
        }
        for v in [
            json!({"type": "user", "uuid": "u", "isMeta": true, "message": {"content": "a caveat"}}),
            json!({"type": "user", "uuid": "u", "message": {"content": "<command-name>/x</command-name>"}}),
            json!({"type": "user", "uuid": "u", "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]}}),
        ] {
            let (mut s, _tty) = fake(None, READY);
            s.busy = false;
            append(&s, &v);
            s.read(&mut vec![]);
            assert!(!s.busy, "{v}");
        }
        // what is still written after an interrupt starts nothing
        let (mut s, _tty) = fake(None, READY);
        s.int();
        append(&s, &answer);
        s.read(&mut vec![]);
        assert!(!s.busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_message_that_never_runs_does_not_hang() {
        let (mut s, _tty) = fake(None, READY);
        s.send("lost", &[]).expect("sent");
        let mut evs = vec![];
        s.end(&mut evs);
        let t = Instant::now();
        while s.busy && t.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(160));
            evs.extend(s.poll());
        }
        assert!(!s.busy);
    }

    #[test]
    fn text_in_the_prompt_box_is_seen() {
        let r = "─".repeat(40);
        let sc = |t: &str| format!("❯ said before\n● ok\n{r}\n❯ {t}\n{r}\n  shift+tab to cycle");
        assert!(typed(&sc("put back")));
        assert!(typed(&sc("two\n  lines")));
        assert!(!typed(&sc("")));
        assert!(!typed("❯ said before\n● ok"));
    }

    #[cfg(unix)]
    #[test]
    fn an_interrupted_message_does_not_go_along_with_the_next() {
        use std::io::Read;
        let r = "─".repeat(40);
        let (mut s, tty) = fake(None, &format!("{r}\r\n❯ delete it\r\n{r}\r\n"));
        // SAFETY: `t` is a zeroed plain struct and the descriptor is open for both calls
        unsafe {
            use std::os::fd::AsRawFd;
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(tty.as_raw_fd(), &mut t), 0);
            libc::cfmakeraw(&mut t);
            assert_eq!(libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &t), 0);
        }
        s.int();
        s.send("hi", &[]).expect("sent");
        let mut f = std::fs::File::from(tty);
        let (mut got, mut b) = (vec![], [0; 64]);
        while !got.ends_with(b"\r") {
            let mut p = libc::pollfd {
                fd: std::os::fd::AsRawFd::as_raw_fd(&f),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `p` is one valid entry and the descriptor is open
            let ready = unsafe { libc::poll(&mut p, 1, 60_000) };
            assert_eq!(ready, 1, "nothing more was typed: {got:?}");
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        assert_eq!(got, b"\x1b\x03\x1b[200~hi\x1b[201~\r");
    }

    #[cfg(unix)]
    #[test]
    fn a_second_message_after_esc_does_not_overtake_the_first() {
        use std::io::Read;
        let (mut s, tty) = fake(None, READY);
        raw(&tty);
        s.int();
        s.send("FIRST", &[]).expect("sent");
        std::thread::sleep(Duration::from_millis(80));
        s.send("SECOND", &[]).expect("sent");
        let mut f = std::fs::File::from(tty);
        let (mut got, mut b) = (vec![], [0; 64]);
        while got.iter().filter(|c| **c == b'\r').count() < 2 {
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        let g = String::from_utf8_lossy(&got).to_string();
        assert!(g.find("FIRST") < g.find("SECOND"), "typed: {g:?}");

        // esc while a message is on its way to start a turn keeps it out: the two before it end the
        // running turn and the one of SECOND, which waited
        s.int();
        s.int();
        s.send("THIRD", &[]).expect("sent");
        s.int();
        s.send("LAST", &[]).expect("sent");
        while !String::from_utf8_lossy(&got).contains("LAST") {
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        let g = String::from_utf8_lossy(&got).to_string();
        assert!(!g.contains("THIRD\x1b[201~\r"), "typed: {g:?}");
    }

    /// Lets `tty` pass on every key as it comes, without echo.
    #[cfg(unix)]
    fn raw(tty: &std::os::fd::OwnedFd) {
        // SAFETY: `t` is a zeroed plain struct and the descriptor is open for both calls
        unsafe {
            use std::os::fd::AsRawFd;
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(tty.as_raw_fd(), &mut t), 0);
            libc::cfmakeraw(&mut t);
            assert_eq!(libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &t), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_message_that_waits_at_esc_goes_next_and_comes_back_at_a_second_one() {
        use std::io::Read;
        for returns in [false, true] {
            let (mut s, tty) = fake(None, "Working… (esc to interrupt)");
            raw(&tty);
            s.send("NEXT", &[]).expect("sent");
            s.int();
            assert!(s.busy && s.goes_next() && s.back.is_empty());
            let mut f = std::fs::File::from(tty);
            let (mut got, mut b) = (vec![], [0; 64]);
            while !String::from_utf8_lossy(&got).contains("\r\x1b") {
                let n = f.read(&mut b).unwrap();
                got.extend_from_slice(&b[..n]);
            }

            let user = |t: &str| json!({"type": "user", "uuid": "u", "message": {"content": t}});
            let lines = format!("{}\n{}\n", user(CUT), user("NEXT"));
            std::fs::write(&s.tr, lines).unwrap();
            let mut out = vec![];
            s.read(&mut out);
            assert!(s.busy, "the note of the ended turn does not end this one");
            assert!(!out.iter().any(|e| matches!(e, Se::Done(_))));
            s.int();
            assert!(!s.busy);
            // no answer in the transcript says nothing, the box of Claude Code does
            assert!(looks(&mut s, "").is_empty());
            if returns {
                assert_eq!(looks(&mut s, "NEXT"), ["NEXT"]);
            } else {
                // it went on with the message, what stands there much later is something else
                std::thread::sleep(LOOK);
                assert!(looks(&mut s, "").is_empty());
                assert!(looks(&mut s, "NEXT").is_empty());
            }
        }
    }

    /// Shows `text` in the prompt box of `s` and returns what `s` takes back from there.
    #[cfg(unix)]
    fn looks(s: &mut Sess, text: &str) -> Vec<String> {
        let r = "\u{2500}".repeat(40);
        let sc = format!("\x1b[2J\x1b[H{r}\r\n❯ {text}\r\n{r}\r\n  shift+tab\r\n esc to interrupt");
        s.ps.lock().unwrap().process(sc.as_bytes());
        s.looked();
        std::mem::take(&mut s.back)
    }

    #[cfg(unix)]
    #[test]
    fn a_message_esc_hit_as_its_turn_started_comes_back() {
        use std::io::Read;
        let (mut s, tty) = fake(None, "Working… (esc to interrupt)");
        raw(&tty);
        s.send("NEXT", &[]).expect("sent");
        s.int();
        let mut f = std::fs::File::from(tty);
        let (mut got, mut b) = (vec![], [0; 64]);
        while !String::from_utf8_lossy(&got).contains("\r\x1b") {
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        // the esc counts as sent only once the thread that wrote it says so
        let t = Instant::now();
        while !s
            .look
            .as_ref()
            .is_some_and(|l| l.1.load(std::sync::atomic::Ordering::SeqCst))
            && t.elapsed() < Duration::from_secs(60)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(looks(&mut s, "Press up to edit queued messages").is_empty());
        assert_eq!(looks(&mut s, "NEXT"), ["NEXT"]);
        assert!(!s.busy && !s.goes_next());

        s.send("MORE", &[]).expect("sent");
        got.clear();
        while !got.ends_with(b"\r") {
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        assert!(got.starts_with(b"\x1b[200~") || got.starts_with(b"\x03"));
    }

    #[cfg(unix)]
    #[test]
    fn a_message_taken_in_as_esc_came_does_not_keep_the_turn_busy() {
        let (mut s, _tty) = fake(None, "Working… (esc to interrupt)");
        s.send("taken in", &[]).expect("sent");
        s.int();
        let lines = [
            json!({"type": "attachment", "uuid": "a", "attachment": {"type": "queued_command", "commandMode": "prompt", "prompt": "taken in"}}),
            json!({"type": "assistant", "message": {"content": []}}),
            json!({"type": "user", "uuid": "u", "message": {"content": CUT}}),
        ];
        std::fs::write(&s.tr, lines.map(|l| format!("{l}\n")).concat()).unwrap();
        s.read(&mut vec![]);
        assert!(!s.busy);
    }

    #[test]
    fn a_permission_dialog_is_shown_from_its_border_on() {
        let line = "─".repeat(80);
        let cmd: String = (0..30).map(|i| format!("  step {i}\n")).collect();
        let sc = format!(
            "● old answer\n{line}\n Bash command\n\n{cmd} Do you want to proceed?\n ❯ 1. Yes\n   2. No\n"
        );
        let q = question(&sc);
        assert!(q.starts_with(" Bash command\n  step 0\n"), "{q}");
        assert!(q.ends_with("   2. No"), "{q}");
        let q = question("  step 7\n Do you want to proceed?\n ❯ 1. Yes");
        assert!(
            q.starts_with("(the start does not fit the screen)\n  step 7"),
            "{q}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn prompts_in_the_transcript_are_reported() {
        let (mut s, _tty) = fake(None, READY);
        let l = [
            json!({"type": "user", "uuid": "u1", "message": {"content": "hello"}}),
            json!({"type": "user", "uuid": "u2", "isMeta": true, "message": {"content": "meta"}}),
            json!({"type": "user", "uuid": "u3", "isCompactSummary": true, "message": {"content": "sum"}}),
        ];
        std::fs::write(&s.tr, l.map(|x| format!("{x}\n")).concat()).unwrap();
        let mut evs = vec![];
        s.read(&mut evs);
        assert!(matches!(&evs[..], [Se::Said(u, t)] if u == "u1" && t == "hello"));
    }

    #[cfg(unix)]
    #[test]
    fn an_api_error_ends_the_turn_without_a_stop_file() {
        let (mut s, _tty) = fake(None, READY);
        std::fs::write(&s.tr, "{\"type\":\"assistant\",\"isApiErrorMessage\":true,\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":0},\"content\":[{\"type\":\"text\",\"text\":\"API Error: 529 overloaded\"}]}}\n").unwrap();
        let t = Instant::now();
        let mut evs = vec![];
        while s.busy && t.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(160));
            evs.extend(s.poll());
        }
        assert!(!s.busy);
        assert!(matches!(&evs[..], [Se::Ev(_), Se::Done(_)]));
        assert_eq!(s.tok, 7);
    }

    #[test]
    fn lines_keep_partial_utf8() {
        let s = "{\"a\":\"ü\"}\n{\"b\":\"€".as_bytes();
        let mut p = s[..s.len() - 1].to_vec();
        assert_eq!(lines(&mut p), vec!["{\"a\":\"ü\"}".to_string()]);
        p.extend_from_slice(&s[s.len() - 1..]);
        p.extend_from_slice(b"\"}\n");
        assert_eq!(lines(&mut p), vec!["{\"b\":\"€\"}".to_string()]);
        assert!(p.is_empty());
    }
}
