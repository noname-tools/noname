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

#[cfg(unix)]
type Pty = (
    std::process::Child,
    std::os::fd::OwnedFd,
    std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
);

#[cfg(unix)]
fn pty(args: &[String], cwd: &str, sig: &std::path::Path) -> io::Result<Pty> {
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};

    let st = hooks(sig);
    let (rows, cols) = (50u16, 200u16);
    let (mut m, mut s) = (0, 0);
    let w = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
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
    let m = unsafe { OwnedFd::from_raw_fd(m) };
    let s = unsafe { OwnedFd::from_raw_fd(s) };
    let mut c = Command::new(crate::sys::bin("claude"));
    for k in STRIP {
        c.env_remove(k);
    }
    crate::engine::claude::tokenv_pub(&mut c);
    c.arg("--settings")
        .arg(st.to_string())
        .args(args)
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

fn dialog(sc: &str) -> Option<u8> {
    let v: Vec<&str> = sc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let b = &v[v.len().saturating_sub(16)..];
    let esc = b.iter().any(|l| l.to_lowercase().contains("esc to cancel"));
    let menu = b.iter().any(|l| {
        l.strip_prefix('❯').map(str::trim_start).is_some_and(|r| {
            (r.chars().next().is_some_and(|c| c.is_ascii_digit()) && r.contains(". "))
                || (esc && !r.is_empty())
        })
    });
    if !menu {
        return None;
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
        None
    }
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
    pub(crate) fn start(_: &str, _: Option<&str>, _: &str, _: &str) -> io::Result<Run> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the code agent needs a unix pty",
        ))
    }

    #[cfg(unix)]
    pub(crate) fn start(task: &str, model: Option<&str>, mode: &str, cwd: &str) -> io::Result<Run> {
        let id = uuid();
        let dir = crate::sys::tmpdir("cm")?;
        let sig = dir.join("stop");
        let mut a: Vec<String> = vec![
            "--session-id".into(),
            id.clone(),
            "--permission-mode".into(),
            mode.into(),
        ];
        if let Some(md) = model.filter(|x| !x.trim().is_empty()) {
            a.extend(["--model".into(), md.trim().into()]);
        }
        a.extend(["--".into(), task.into()]);
        let (ch, m, ps) = pty(&a, cwd, &sig)?;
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
    Ask(String),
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
    /// Whether the prompt of the next turn came while the end of this one is still settling.
    more: bool,
    /// Since when a turn should run that Claude Code starts by itself, until its first answer.
    next: Option<Instant>,
    /// When the last turn was interrupted; what still gets written after that starts no turn.
    cut: Option<Instant>,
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
        && sc.contains("shift+tab")
}

/// The text on the screen `ps`.
#[cfg(unix)]
fn shown(ps: &std::sync::Mutex<vt100::Parser>) -> String {
    ps.lock().map(|p| p.screen().contents()).unwrap_or_default()
}

/// Whether the prompt box on screen `sc` holds text: the `❯` line right below a border.
fn typed(sc: &str) -> bool {
    let v: Vec<&str> = sc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    v.windows(2)
        .rev()
        .find_map(|w| w[1].strip_prefix('❯').filter(|_| w[0].starts_with('─')))
        .is_some_and(|t| !t.trim().is_empty())
}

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
    let top = v[..q].iter().rposition(|l| {
        let l = l.trim();
        l.starts_with('╭') || (l.chars().count() > 20 && l.chars().all(|c| c == '─'))
    });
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
        let pend = if imgs.is_empty() {
            a.extend(["--".into(), first.into()]);
            None
        } else {
            Some((save(&dir, &mut nimg, imgs)?, first.to_string()))
        };
        let tr = PathBuf::from(format!(
            "{}/{id}.jsonl",
            crate::engine::claude::pdir_pub(cwd)
        ));
        // lint-allow(result-to-default): a transcript that does not exist yet starts reading at 0
        let pos = std::fs::metadata(&tr).map(|m| m.len()).unwrap_or(0);
        let (ch, m, ps) = pty(&a, cwd, &sig)?;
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
            more: false,
            next: None,
            cut: None,
        })
    }

    fn put(&mut self, b: &[u8]) {
        // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
        let _ = feed(&mut self.w, b);
    }

    pub(crate) fn send(&mut self, t: &str, imgs: &[(&str, &[u8])]) {
        if self.busy && self.pend.is_none() {
            // Claude Code takes it in during the turn or runs it after the turn
            self.wait.push(t.to_string());
            // lint-allow(result-to-default): when the images cannot be saved the text is still sent
            let fs = save(&self.dir, &mut self.nimg, imgs).unwrap_or_default();
            self.typein(&fs, t, /* clear = */ false);
            return;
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
        // lint-allow(result-to-default): when the images cannot be saved the text is still sent
        let fs = save(&self.dir, &mut self.nimg, imgs).unwrap_or_default();
        if let Some((f, p)) = &mut self.pend {
            // the first message still waits for Claude Code to start, so this one goes along with it
            f.extend(fs);
            p.push('\n');
            p.push_str(t);
        } else if std::mem::take(&mut self.cold) {
            self.pend = Some((fs, t.to_string()));
        } else {
            self.typein(&fs, t, self.cut.is_some());
        }
    }

    /// Types `t` and the images `fs` into Claude Code and sends them. With `clear` the prompt box is
    /// emptied first: Claude Code puts an interrupted message back into it.
    fn typein(&mut self, fs: &[PathBuf], t: &str, clear: bool) {
        let mut b = vec![];
        for f in fs {
            b.push(format!("\x1b[200~{}\x1b[201~", clean(&f.to_string_lossy())));
        }
        let t = if fs.is_empty() {
            clean(t)
        } else {
            format!(" {}", clean(t))
        };
        b.push(format!("\x1b[200~{t}\x1b[201~"));
        // lint-allow(swallowed-error): without a second handle to the terminal there is nothing to type into
        let Ok(mut w) = self.w.try_clone() else {
            return;
        };
        let gap = if fs.is_empty() { 0 } else { 300 };
        let ps = clear.then(|| std::sync::Arc::clone(&self.ps));
        std::thread::spawn(move || {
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
            // lint-allow(drop-call-result): a dead terminal is noticed through the child exiting, not here
            let _ = feed(&mut w, b"\r");
        });
    }

    pub(crate) fn key(&mut self, t: &str) {
        let t = t.trim();
        let k = match t.to_lowercase().as_str() {
            "n" | "no" | "esc" => "\x1b".to_string(),
            "y" | "yes" => "1".to_string(),
            _ => t.chars().take(1).collect(),
        };
        self.ask = false;
        self.dlg = None;
        self.put(k.as_bytes());
    }

    pub(crate) fn int(&mut self) {
        self.put(b"\x1b");
        self.cold |= self.pend.take().is_some();
        self.sl = None;
        self.bad = None;
        self.busy = false;
        self.ask = false;
        self.wait.clear();
        self.more = false;
        self.next = None;
        self.cut = Some(Instant::now());
    }

    fn screen(&self) -> String {
        shown(&self.ps)
    }

    fn end(&mut self, out: &mut Vec<Se>) {
        self.sd = None;
        self.sl = None;
        self.bad = None;
        self.next = (self.more || !self.wait.is_empty()).then(Instant::now);
        self.more = false;
        self.busy = self.next.is_some();
        self.act = false;
        self.wait.clear();
        self.ask = false;
        self.turns += 1;
        let ms = self.t0.elapsed().as_millis() as u64;
        out.push(Se::Done(json!({"usage": sum(&self.us), "duration_ms": ms})));
        self.us.clear();
        self.t0 = Instant::now();
    }

    /// Takes the messages that prompt `t` in the transcript holds off the waiting ones.
    fn took(&mut self, t: &str) {
        let t = crate::engine::claude::bare(t);
        self.wait
            .retain(|w| !t.contains(&crate::engine::claude::bare(w)));
    }

    /// The permission dialog on the screen, from its top border on, or the whole screen without one.
    fn question(&self) -> String {
        question(&self.screen())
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
                self.typein(&fs, &t, /* clear = */ false);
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
            (Some(k), Some((j, t))) if k == j => t.elapsed() >= HOLD,
            (Some(k), _) => {
                self.dlg = Some((k, Instant::now()));
                false
            }
            (None, _) => {
                self.dlg = None;
                self.ask = false;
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
            Some(_) if held && !self.ask => {
                self.ask = true;
                out.push(Se::Ask(self.question()));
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
        crate::engine::claude::reap_pub(&mut self.ch);
        // lint-allow(drop-call-result): cleanup in drop has nowhere to report, the folder is in the temp dir
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        #[cfg(unix)]
        crate::engine::claude::reap_pub(&mut self.ch);
        // lint-allow(drop-call-result): cleanup in drop has nowhere to report, the folder is in the temp dir
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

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
                .arg("30")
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
            more: false,
            next: None,
            cut: None,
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
        s.send("something else", &[]);
        assert_eq!(
            s.pend.as_ref().map(|p| p.1.as_str()),
            Some("something else")
        );
        s.ps.lock().unwrap().process(READY.as_bytes());
        std::thread::sleep(Duration::from_millis(200));
        s.poll();
        assert!(s.pend.is_none() && s.busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_message_sent_before_the_start_waits_with_the_first() {
        let first = (vec![PathBuf::from("a.png")], "first".to_string());
        let (mut s, _tty) = fake(Some(first), "starting");
        s.send("second", &[("image/png", b"x")]);
        let p = s.pend.as_ref().unwrap();
        assert_eq!((p.0.len(), p.1.as_str()), (2, "first\nsecond"));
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
        s.send("go on", &[]);
        append(&s, &cut);
        s.read(&mut evs);
        assert!(s.busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_message_keeps_the_session_busy_until_it_ran() {
        let (mut s, _tty) = fake(None, READY);
        s.send("then  this", &[]);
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
        s.send("and that", &[]);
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
        s.send("lost", &[]);
        let mut evs = vec![];
        s.end(&mut evs);
        let t = Instant::now();
        while s.busy && t.elapsed() < Duration::from_secs(20) {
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
        s.send("hi", &[]);
        let mut f = std::fs::File::from(tty);
        let (mut got, mut b) = (vec![], [0; 64]);
        while !got.ends_with(b"\r") {
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        assert_eq!(got, b"\x1b\x03\x1b[200~hi\x1b[201~\r");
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
        while s.busy && t.elapsed() < Duration::from_secs(20) {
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
