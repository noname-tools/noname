//! The default engine: a long-lived `claude` process spoken to over stream-json on stdin and stdout.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicU8;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::Instant;

use serde_json::{Value, json};

use crate::engine::{Engine, Ev, Prompt, Reply, one};
use crate::*;

pub(crate) struct Lv {
    inp: crate::sys::Pipe,
    /// Whether the user was told that Claude does not take its input.
    deaf: bool,
    /// When esc asked the running turn to end, until it has.
    int: Option<Instant>,
    /// Whether noname ended this claude itself, so its end is no surprise.
    felled: bool,
    rx: Receiver<Value>,
    ch: Child,
    rid: u64,
    sm: HashMap<String, String>,
    /// Counts assistant messages, so stream block keys of one message never meet another's.
    g: u64,
    /// The id of the last message whose text is in the chat from its stream, or in Code Mode from
    /// its transcript line. Any other answer has its only copy in the `assistant` event.
    streamed: String,
    /// The blocks of the message that streams: index, chat key and whether it is a tool call.
    blocks: Vec<(u64, String, bool)>,
    /// Keys of reply and thinking blocks claude gave up, emptied once their replacement is here.
    stale: Vec<String>,
    areq: Option<(String, Value, Value)>,
    pq: VecDeque<Value>,
    dead: bool,
    ld: String,
    lb: usize,
    /// The older messages of a resumed session while a thread reads them.
    load: Option<Load>,
    sid: String,
    args: Vec<String>,
    brx: Option<Receiver<Value>>,
    bch: Option<Child>,
    uid: HashMap<usize, String>,
    /// Prompts sent, as (chat block, [`bare`] text, whether Claude reported it), to find the message each one became.
    asked: Vec<(usize, String, bool)>,
    /// Mode changes Claude has not confirmed, as (request id, mode before it).
    pm: Vec<(String, usize)>,
    /// Effort changes Claude has not answered, as (request id, level shown before it, `--effort`
    /// of the restart arguments before it).
    effort_asked: Vec<(String, String, Option<String>)>,
    /// Code Mode messages that wait for the running turn to end, because the session starts again after it.
    #[cfg(unix)]
    held: Vec<(String, crate::engine::Pics)>,
    rwp: Option<(usize, bool)>,
    rc: bool,
    c0: f64,
    pub cmds: Vec<(String, String)>,
    cms: Vec<Cmr>,
    #[cfg(unix)]
    cs: Option<crate::cm::Sess>,
    /// Whether Code Mode took messages the headless claude has not loaded.
    #[cfg(unix)]
    unseen: bool,
    #[cfg_attr(windows, allow(dead_code))]
    cre: bool,
}

/// How long claude may take to end a turn after esc.
const ENDS: std::time::Duration = std::time::Duration::from_secs(10);

/// A transcript a thread reads. The thread gives up once this is dropped.
struct Load {
    sid: String,
    rx: Receiver<io::Result<Old>>,
    /// How much of the file is read, in percent.
    pct: Arc<AtomicU8>,
    t0: Instant,
}

/// The older messages of a session: chat blocks, the id of the message in each prompt's block, and the todo list.
#[derive(Default)]
struct Old {
    bs: Vec<B>,
    uid: HashMap<usize, String>,
    todo: Vec<(u8, String)>,
}

/// A raw event from one of Claude's sources, handed to [`App::claude_ev`].
pub(crate) enum ClaudeEv {
    /// A line of the main session's stream.
    Line(Value),
    /// A line of the `/btw` side session's stream.
    Btw(Value),
    /// An event of a code agent run: task id, tool calls so far, event.
    Agent(String, u64, crate::cm::Ev),
    /// An event of the Code Mode session.
    #[cfg(unix)]
    Code(crate::cm::Se),
}

/// The permission question in block `b`, when it waits for an answer.
#[cfg(unix)]
fn waits(b: &mut B) -> Option<&mut Ask> {
    match b {
        B::Ask(a) if a.ans.is_none() => Some(a),
        _ => None,
    }
}

/// The Claude state in engine slot `en`, when Claude is the engine.
pub(crate) fn cl(en: &mut Option<Box<dyn Engine>>) -> Option<&mut Lv> {
    en.as_mut().and_then(|e| e.claude())
}

/// The Claude state in engine slot `en`, when Claude is the engine.
pub(crate) fn clr(en: &Option<Box<dyn Engine>>) -> Option<&Lv> {
    en.as_ref().and_then(|e| e.claude_ref())
}

/// Claude in the engine slot. Prompts, stopping, answers and commands come in through this
/// trait like for every engine; events that need the whole `App` (settings panels, permission
/// dialogs, Code Mode) come back as [`Ev::Claude`] and run in the `App` methods below, which
/// reach this state through [`cl`].
impl Engine for Lv {
    fn name(&self) -> &str {
        "claude"
    }

    fn model(&self) -> String {
        String::new()
    }

    fn send(&mut self, p: &Prompt) -> Result<(), String> {
        #[cfg(unix)]
        if codemode() {
            let txt = if p.imgs.is_empty() {
                p.text.to_string()
            } else {
                noimg(p.text)
            };
            return self.code_send(&txt, p.imgs, p.mode, p.effort);
        }
        #[cfg(unix)]
        let (text, imgs) = joined(&self.unwait(p.text, p.imgs));
        #[cfg(not(unix))]
        let (text, imgs) = (p.text, p.imgs);
        let c = if imgs.is_empty() {
            Value::String(text.to_string())
        } else {
            let mut c: Vec<Value> = imgs.iter().map(|(m, b)| json!({"type": "image", "source": {"type": "base64", "media_type": m, "data": crate::img::b64(b)}})).collect();
            c.push(json!({"type": "text", "text": text}));
            Value::Array(c)
        };
        Lv::send(
            self,
            &json!({"type": "user", "message": {"role": "user", "content": c}}),
        );
        Ok(())
    }

    fn queues(&self) -> bool {
        true
    }

    fn alive(&mut self) -> bool {
        #[cfg(unix)]
        if codemode() {
            return true;
        }
        !(self.dead || exited(&mut self.ch))
    }

    fn reply(&mut self, s: &str) -> Option<String> {
        #[cfg(unix)]
        if codemode()
            && let Some(c) = self.cs.as_mut()
            && c.ask
        {
            c.key(s);
            return Some(format!("answered  {}", s.trim()));
        }
        #[cfg(not(unix))]
        let _ = s;
        None
    }

    fn poll(&mut self) -> Vec<Ev> {
        let mut v: Vec<Ev> = self
            .rx
            .try_iter()
            .map(|e| Ev::Claude(ClaudeEv::Line(e)))
            .collect();
        if let Some(r) = &self.brx {
            v.extend(r.try_iter().map(|e| Ev::Claude(ClaudeEv::Btw(e))));
        }
        for c in &mut self.cms {
            for e in c.run.poll() {
                v.push(Ev::Claude(ClaudeEv::Agent(c.tid.clone(), c.run.tools, e)));
            }
        }
        #[cfg(unix)]
        if let Some(c) = &mut self.cs {
            v.extend(c.poll().into_iter().map(|e| Ev::Claude(ClaudeEv::Code(e))));
        }
        v
    }

    fn ingest(&mut self, _e: Value) -> Vec<Ev> {
        vec![]
    }

    fn stop(&mut self) -> bool {
        if self.inp.stuck() {
            // it would not read the interrupt either
            self.felled = true;
            bury(&mut self.ch, || ());
            return true;
        }
        #[cfg(unix)]
        let (code, goes) = match &mut self.cs {
            Some(c) => {
                c.int();
                (true, c.goes_next())
            }
            None => (false, false),
        };
        #[cfg(not(unix))]
        let (code, goes) = (false, false);
        self.ctrl("int", json!({"subtype": "interrupt"}));
        let queued: Vec<Value> = self.pq.drain(..).collect();
        for x in queued {
            let id = sv(&x, "request_id");
            self.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "deny", "message": "The user interrupted."}}}));
        }
        if let Some((id, _, _)) = self.areq.take() {
            self.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "deny", "message": "The user denied this action."}}}));
        }
        !goes && (code || self.dead || exited(&mut self.ch))
    }

    fn answer(&mut self, c: char) -> Vec<Ev> {
        let Some((id, inp, sug)) = self.areq.take() else {
            return vec![];
        };
        let r = match c {
            'n' => json!({"behavior": "deny", "message": "The user denied this action."}),
            'a' => json!({"behavior": "allow", "updatedInput": inp, "updatedPermissions": sug}),
            _ => json!({"behavior": "allow", "updatedInput": inp}),
        };
        self.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": r}}));
        // questions that waited go through the control request handler again, which shows
        // the first and queues the rest behind it
        self.pq
            .drain(..)
            .map(|e| Ev::Claude(ClaudeEv::Line(e)))
            .collect()
    }

    fn reset(&mut self) {}

    fn resume(&mut self, _id: &str) {}

    fn session(&self) -> Option<String> {
        Some(self.sid.clone()).filter(|s| !s.is_empty())
    }

    fn command(&mut self, _c: &str, _arg: &str) -> Reply {
        Reply::Claude
    }

    fn commands(&self) -> Vec<(String, String)> {
        vec![]
    }

    fn limits(&self) -> bool {
        true
    }

    fn set_env(&mut self, _dirs: Vec<std::path::PathBuf>) {}

    fn claude(&mut self) -> Option<&mut Lv> {
        Some(self)
    }

    fn claude_ref(&self) -> Option<&Lv> {
        Some(self)
    }
}

impl Lv {
    /// What goes out now that the message `txt` with the images `im` is sent: a command alone, else all
    /// messages up to the next command that waits. The rest of them waits on.
    #[cfg(unix)]
    fn unwait(
        &mut self,
        txt: &str,
        im: &[(&'static str, Vec<u8>)],
    ) -> Vec<(String, crate::engine::Pics)> {
        let one = (txt.to_string(), im.to_vec());
        if self.iscmd(txt) {
            return vec![one];
        }
        if !txt.is_empty() || !im.is_empty() {
            self.held.push(one);
        }
        let n = self.held.iter().position(|h| self.iscmd(&h.0));
        let n = n.map_or(self.held.len(), |n| n.max(1));
        self.held.drain(..n).collect()
    }

    /// Whether the message `t` is a slash command and not a path.
    #[cfg(unix)]
    fn iscmd(&self, t: &str) -> bool {
        let Some(w) = t
            .strip_prefix('/')
            .and_then(|r| r.split_whitespace().next())
        else {
            return false;
        };
        !crate::is_path(t)
            && (self.cmds.iter().any(|c| c.0 == w) || !std::path::Path::new("/").join(w).exists())
    }

    /// Sends `txt` to the Code Mode session, starting it (or a fresh one after a mode change)
    /// with permission mode `mode` and effort `effort` when none runs.
    #[cfg(unix)]
    fn code_send(
        &mut self,
        txt: &str,
        im: &[(&'static str, Vec<u8>)],
        mode: usize,
        effort: &str,
    ) -> Result<(), String> {
        // without text and images it only sends what waits
        let new = !txt.is_empty() || !im.is_empty();
        if self.cre && self.cs.as_ref().is_some_and(|c| c.busy) {
            // the running session keeps its old mode and model
            if new {
                self.held.push((txt.to_string(), im.to_vec()));
            }
            return Ok(());
        }
        let mut out = self.unwait(txt, im);
        let (txt, im) = &joined(&out);
        let im: Vec<(&str, &[u8])> = im.iter().map(|(m, b)| (*m, b.as_slice())).collect();
        if self.cre {
            self.cs = None;
        }
        if let Some(c) = &mut self.cs {
            self.unseen = true;
            return c.send(txt, &im);
        }
        self.cre = false;
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let ef = Some(effort).filter(|v| EFF.contains(v));
        let f = cm_flags(&self.args, PM[mode], None, ef);
        let old = Some(self.sid.clone()).filter(|x| {
            !x.is_empty() && std::path::Path::new(&format!("{}/{x}.jsonl", pdir(&cwd))).exists()
        });
        match crate::cm::Sess::start(old.as_deref(), &f, &cwd, txt, &im) {
            Ok(c) => {
                self.sid = c.id.clone();
                self.cs = Some(c);
                self.unseen = true;
                Ok(())
            }
            Err(e) => {
                // one on its own is reported as not sent, with older ones it waits
                if new && out.len() == 1 {
                    out.clear();
                }
                self.held.splice(0..0, out);
                Err(format!(
                    "code mode could not start: {}  ·  /codemode off goes on without it",
                    crate::sys::why(&e)
                ))
            }
        }
    }

    /// Ends the Code Mode session, if one runs, and returns the session the headless claude has to load
    /// again: a code session that ended by itself leaves turns behind that it has not seen either.
    #[cfg(unix)]
    fn endcode(&mut self) -> Option<String> {
        let live = self.cs.take().map(|c| c.id.clone());
        let unseen = std::mem::take(&mut self.unseen);
        live.or_else(|| unseen.then(|| self.sid.clone()))
    }

    /// The permission mode that "always allow" switches to for the open question, if it does.
    pub(crate) fn granted(&mut self) -> Option<usize> {
        let m = self
            .areq
            .as_ref()?
            .2
            .as_array()?
            .iter()
            .filter(|x| x["type"] == "setMode")
            .find_map(|x| PM.iter().position(|p| x["mode"] == *p))?;
        self.args = with_mode(&self.args, PM[m]);
        Some(m)
    }

    /// Notes that esc asked the running turn to end; `lpoll` ends a claude that never does.
    pub(crate) fn cutting(&mut self) {
        // what a Code Mode session runs after esc is the next turn, not one that ignores it
        #[cfg(unix)]
        if self.cs.as_ref().is_some_and(|c| c.busy) {
            return;
        }
        self.int = Some(Instant::now());
    }

    /// Whether a Code Mode message waits for the session to start again.
    pub(crate) fn holds(&self) -> bool {
        #[cfg(unix)]
        return !self.held.is_empty();
        #[cfg(not(unix))]
        false
    }

    /// Remembers that the prompt in chat block `at` went out as `text`.
    pub(crate) fn sent(&mut self, at: usize, text: &str) {
        self.asked.push((at, bare(text), false));
    }

    /// Whether the messages that waited at esc run as the next turn.
    pub(crate) fn goes_next(&self) -> bool {
        #[cfg(unix)]
        return self.cs.as_ref().is_some_and(|c| c.goes_next());
        #[cfg(not(unix))]
        false
    }

    /// Whether a rewind waits for the files to be restored.
    pub(crate) fn rewinding(&self) -> bool {
        self.rwp.is_some()
    }

    /// Forgets the prompts Claude did not take in and returns how many there were. Code Mode has a claude
    /// of its own that they went to.
    fn unread(&mut self) -> usize {
        if codemode() {
            return 0;
        }
        self.reread();
        self.asked.drain(..).filter(|a| !a.2).count()
    }

    /// Links the prompts that Claude wrote down without reporting them, as one that dies may have.
    fn reread(&mut self) {
        if let Ok(d) = std::env::current_dir()
            && crate::sweep::valid(&self.sid)
            && let Ok(f) = tail(
                &format!("{}/{}.jsonl", pdir(&d.to_string_lossy()), self.sid),
                TAIL,
            )
        {
            self.catchup(&f);
        }
    }

    /// Links the prompts in transcript `f` that Claude did not report.
    fn catchup(&mut self, f: &str) {
        for l in f.lines() {
            // lint-allow(swallowed-error): a line that is not JSON holds no prompt, skip it
            let Ok(o) = serde_json::from_str::<Value>(l) else {
                continue;
            };
            let (u, t) = match queued(&o) {
                Some(q) => q,
                None if o["type"] == "user" => (sv(&o, "uuid"), rtext(&o["message"])),
                None => continue,
            };
            if !self.uid.values().any(|x| *x == u) {
                self.said(&u, &t);
            }
        }
    }

    /// Links the reported message `u` with text `t` to the prompts it came from and returns their
    /// chat blocks. Claude joins prompts that waited together into the last one's message, so one
    /// message can hold several.
    fn said(&mut self, u: &str, t: &str) -> Vec<usize> {
        let t = bare(t);
        for s in 0..self.asked.len() {
            let (mut e, mut rest, mut new) = (s, t.as_str(), false);
            while let Some(a) = self.asked.get(e)
                && !rest.is_empty()
                && let Some(r) = rest.strip_prefix(a.1.as_str())
            {
                rest = r;
                new |= !a.2;
                e += 1;
            }
            if rest.is_empty() && new {
                for a in &mut self.asked[s..e] {
                    a.2 = true;
                    self.uid.insert(a.0, u.to_string());
                }
                self.asked.drain(..s);
                return self.asked[..e - s].iter().map(|a| a.0).collect();
            }
        }
        vec![]
    }

    /// The chat blocks of the prompts that Claude has not taken yet.
    fn waiting(&self) -> impl Iterator<Item = usize> {
        self.asked
            .iter()
            .filter(|a| !a.2 && !a.1.starts_with('/'))
            .map(|a| a.0)
    }

    /// Writes one line to Claude's stdin.
    fn send(&mut self, v: &Value) {
        // lint-allow(drop-call-result): a dead claude is noticed through its closed output, not here
        let _ = self.inp.write_all(format!("{v}\n").as_bytes());
    }

    /// Sends control request `req`, with an id that starts with `tag`.
    fn ctrl(&mut self, tag: &str, req: Value) {
        self.rid += 1;
        let id = format!("{tag}-{}", self.rid);
        self.send(&json!({"type": "control_request", "request_id": id, "request": req}));
    }
}

struct Cmr {
    rid: String,
    mid: Value,
    run: crate::cm::Run,
    tid: String,
}

/// The messages `v` as one.
#[cfg(unix)]
fn joined(v: &[(String, crate::engine::Pics)]) -> (String, crate::engine::Pics) {
    let t: Vec<&str> = v
        .iter()
        .map(|h| h.0.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    (t.join("\n"), v.iter().flat_map(|h| &h.1).cloned().collect())
}

fn init() -> Value {
    let mut v = json!({"subtype": "initialize", "hooks": null, "perTaskStopAffordance": true});
    if cfg!(unix) {
        v["sdkMcpServers"] = json!([crate::cm::SRV]);
        v["sdkMcpServerConfigs"] = json!({crate::cm::SRV: {"timeout": 7_200_000}});
    }
    v
}

/// Slash commands that `claude -p` answers with "isn't available in this environment"
/// (measured with Claude Code 2.1.353); more are learned at run time from `unavailable_headless`.
static TTY: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

const TTY0: [(&str, &str); 15] = [
    ("login", "sign in or switch Anthropic accounts"),
    ("privacy-settings", "view and update privacy settings"),
    ("sandbox", "configure the bash sandbox"),
    ("bug", "report a bug or share the session"),
    ("chrome", "open Claude in Chrome settings"),
    ("desktop", "continue the session in Claude Desktop"),
    ("feedback", "send feedback to Anthropic"),
    ("install-github-app", "set up Claude GitHub Actions"),
    ("mobile", "show the QR code for the Claude mobile app"),
    ("passes", "share a free week of Claude Code"),
    (
        "remote-env",
        "choose the default environment for cloud agents",
    ),
    ("stickers", "check sticker availability"),
    ("teleport", "resume a cloud session here"),
    ("upgrade", "upgrade your plan"),
    ("web-setup", "set up cloud sessions with GitHub"),
];

/// Whether the slash command `c` only works in interactive Claude Code.
pub(crate) fn needs_tty(c: &str) -> bool {
    TTY0.iter().any(|x| x.0 == c) || TTY.lock().is_ok_and(|v| v.iter().any(|x| x == c))
}

fn learn_tty(c: &str) {
    if let Ok(mut v) = TTY.lock()
        && !v.iter().any(|x| x == c)
    {
        v.push(c.to_string());
    }
}

/// The command in `names` closest to the unknown `c`, for a "did you mean" hint: the same name in
/// other case, else the nearest one at most two edits away (one for names of up to four letters).
fn near<'a>(c: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let c = c.to_lowercase();
    let max = if c.chars().count() <= 4 { 1 } else { 2 };
    names
        .into_iter()
        .map(|n| (edits(&c, &n.to_lowercase()), n))
        .filter(|x| x.0 <= max)
        .min_by_key(|x| x.0)
        .map(|x| x.1)
}

/// The Levenshtein distance between `a` and `b`, counted in chars.
fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = (diag + usize::from(x != *y)).min(row[j] + 1).min(up + 1);
            diag = up;
        }
    }
    row[b.len()]
}

/// The session Claude Code switched to while running a command (`/branch` prints "You're now in
/// the new one (<id>)"): the first session id in `out` other than `sid` that `has` a transcript.
fn moved(out: &str, sid: &str, has: impl Fn(&str) -> bool) -> Option<String> {
    let flat: String = out.lines().map(str::trim).collect::<Vec<_>>().join("");
    let ok = |w: &str| {
        w.len() == 36
            && w.char_indices().all(|(i, c)| {
                if [8, 13, 18, 23].contains(&i) {
                    c == '-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
    };
    [out, flat.as_str()].into_iter().find_map(|t| {
        t.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
            .find(|w| ok(w) && *w != sid && has(w))
            .map(str::to_string)
    })
}

/// Runs `/cmd` in interactive Claude Code on this terminal with the extra `args` from `lhandoff`.
/// Returns what the command printed. On Unix it comes back by itself once the command is done;
/// on Windows it waits until the user leaves Claude Code.
pub(crate) fn interactive(cmd: &str, args: &[String]) -> io::Result<String> {
    let mut c = Command::new(crate::sys::bin("claude"));
    tokenv(&mut c);
    c.args(args);
    c.arg(format!("/{cmd}"));
    #[cfg(unix)]
    return crate::tty::relay(&mut c, cmd);
    #[cfg(windows)]
    c.status().map(|_| String::new())
}

static CMODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

/// Whether new messages go to a Claude Code session with Code Mode on.
pub(crate) fn codemode() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let mut m = CMODE.load(Relaxed);
    if m == u8::MAX {
        m = defcode() as u8;
        // a choice made in the meantime counts more than the saved one
        if let Err(now) = CMODE.compare_exchange(u8::MAX, m, Relaxed, Relaxed) {
            m = now;
        }
    }
    cfg!(unix) && m == 1
}

/// Turns Code Mode on or off for this run.
pub(crate) fn setcodemode(on: bool) {
    CMODE.store(on as u8, std::sync::atomic::Ordering::Relaxed);
}

/// Whether Code Mode is on when noname starts.
pub(crate) fn defcode() -> bool {
    std::fs::read_to_string(crate::sys::cfgfile("codemode")).is_ok_and(|x| x.trim() == "on")
}

/// Saves whether Code Mode is on when noname starts.
pub(crate) fn setdefcode(on: bool) {
    crate::wcfg(
        &crate::sys::cfgfile("codemode"),
        if on { "on" } else { "off" },
    );
}

static PROF: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);

/// Whether `n` can name a profile: letters, digits, `-` and `_`, so it stays one folder under home.
pub(crate) fn profok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Profile name from user input: `None` for the default (`default`, `~` or empty), `Err` when the name is not allowed.
pub(crate) fn profname(s: &str) -> Result<Option<String>, ()> {
    let s = s.trim();
    let s = s.strip_prefix(".claude-").unwrap_or(s);
    match s {
        "" | "default" | "~" => Ok(None),
        x if profok(x) => Ok(Some(x.to_string())),
        _ => Err(()),
    }
}

/// The profile noname starts with, saved in `/noname`.
pub(crate) fn defprofile() -> Option<String> {
    std::fs::read_to_string(crate::sys::cfgfile("profile"))
        // lint-allow(swallowed-error): no profile file means the default profile
        .ok()
        // lint-allow(swallowed-error): a hand-edited name that is not allowed falls back to the default profile
        .and_then(|x| profname(&x).ok().flatten())
}

/// Saves the profile noname starts with; `None` is the default profile.
pub(crate) fn setdefprofile(n: Option<&str>) {
    crate::wcfg(&crate::sys::cfgfile("profile"), n.unwrap_or("default"));
}

/// Active profile of this run; `None` is the default config folder.
pub(crate) fn profile() -> Option<String> {
    let Ok(mut p) = PROF.lock() else {
        return None;
    };
    p.get_or_insert_with(defprofile).clone()
}

/// Sets the active profile; only takes effect for engines started afterwards.
pub(crate) fn setprofile(n: Option<String>) {
    if let Ok(mut p) = PROF.lock() {
        *p = Some(n);
    }
}

/// Config folder of profile `n`: `~/.claude-<n>`.
pub(crate) fn profdir(n: &str) -> String {
    let h = crate::sys::home();
    if cfg!(windows) {
        format!("{h}\\.claude-{n}")
    } else {
        format!("{h}/.claude-{n}")
    }
}

/// Today as a day number in local time, and the local UTC offset in seconds.
fn stats_day() -> (i64, i64) {
    let tz = crate::sys::utc_offset();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    ((now + tz).div_euclid(86_400), tz)
}

/// Claude Code's stats cache plus the days after its last count, read from the session logs.
/// Slow with many logs or a sleeping disk, so the settings panel runs it on a thread.
fn stats_scan() -> Value {
    let dir = claude_dir();
    let (today, tz) = stats_day();
    let st: Value = std::fs::read_to_string(format!("{dir}/stats-cache.json"))
        .ok()
        .and_then(|x| serde_json::from_str(&x).ok())
        // lint-allow(result-to-default): a missing or unreadable stats cache is recomputed from the sessions
        .unwrap_or(Value::Null);
    // sessions /clear moved away are read too; the cache misses them from the day of the first move on
    let (first, moved) = crate::usage::moved(&crate::sweep::folder());
    let mut roots = vec![std::path::PathBuf::from(format!("{dir}/projects"))];
    match first {
        Some(f) => {
            roots.extend(moved.iter().cloned());
            let keep = std::path::PathBuf::from(crate::sys::cfgfile(&kept_name(&dir, &own_dir())));
            crate::usage::counted(&st, &roots, &moved, f, &keep, today, tz)
        }
        None => {
            let after = st["lastComputedDate"]
                .as_str()
                .and_then(crate::usage::day_of)
                .unwrap_or(today - 1)
                .min(today - 1);
            let lv = crate::usage::live(&roots, after, today, tz);
            crate::usage::merge(&st, &lv, today)
        }
    }
}

/// Name of the file with noname's own count for the Claude folder `dir`: every folder has its own, and
/// the default folder `own` keeps the plain name.
fn kept_name(dir: &str, own: &str) -> String {
    if dir == own {
        "stats-counted.json".into()
    } else {
        format!("stats-counted{}.json", esc(dir))
    }
}

/// Claude Code's default config folder, `~/.claude`.
fn own_dir() -> String {
    let h = crate::sys::home();
    if cfg!(windows) {
        format!("{h}\\.claude")
    } else {
        format!("{h}/.claude")
    }
}

/// Claude Code's config folder for this run: the active profile's, else `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub(crate) fn claude_dir() -> String {
    if let Some(n) = profile() {
        return profdir(&n);
    }
    crate::sys::uservar("CLAUDE_CONFIG_DIR")
        .filter(|x| !x.is_empty())
        .unwrap_or_else(own_dir)
}

/// Whether interactive Claude Code trusts the current folder, so a handoff does not stop at its
/// "Trust this folder?" question. Only read, never written: trusting a folder is the user's call.
/// Always true on Windows, where the user drives Claude Code directly and answers the question.
pub(crate) fn trusted() -> bool {
    if !cfg!(unix) {
        return true;
    }
    let own = profile().is_some()
        || crate::sys::uservar("CLAUDE_CONFIG_DIR").is_some_and(|x| !x.is_empty());
    let base = if own {
        claude_dir()
    } else {
        crate::sys::home()
    };
    let f = std::path::Path::new(&base).join(".claude.json");
    let cfg = std::fs::read_to_string(f)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        // lint-allow(result-to-default): Claude Code asks the trust question too when its config is missing or unreadable
        .unwrap_or(Value::Null);
    std::env::current_dir().is_ok_and(|d| trusts(&cfg, &d))
}

/// Whether Claude Code's config `cfg` records the trust question as accepted for `cwd`. Outside a
/// git repository a folder above it counts too. Inside one Claude Code asks for the repository, so
/// only folders up to its top count, or the main checkout when `cwd` is in a worktree.
fn trusts(cfg: &Value, cwd: &std::path::Path) -> bool {
    let ok = |d: &std::path::Path| {
        cfg["projects"][d.to_string_lossy().as_ref()]["hasTrustDialogAccepted"] == true
    };
    let Some(n) = cwd.ancestors().position(|d| d.join(".git").exists()) else {
        return cwd.ancestors().any(ok);
    };
    let main = cwd.ancestors().nth(n).and_then(crate::sys::main_checkout);
    cwd.ancestors().take(n + 1).any(ok) || main.is_some_and(|m| ok(&m))
}

/// Names of the existing profiles, sorted: every `~/.claude-<name>` folder.
pub(crate) fn profiles() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(crate::sys::home())
        .into_iter()
        .flatten()
        .flatten()
        // a linked profile folder is one too
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|x| x.strip_prefix(".claude-"))
                .filter(|x| profok(x))
                .map(str::to_string)
        })
        .collect();
    v.sort();
    v
}

static KIDS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

/// Drops the variables in the comma separated list `names` from the environment of `c`.
fn strip_env(c: &mut Command, names: &str) {
    for k in names.split(',').map(str::trim).filter(|k| !k.is_empty()) {
        c.env_remove(k);
    }
}

pub(crate) fn tokenv_pub(c: &mut Command) {
    tokenv(c)
}

/// Prepares the environment every `claude` starts with: without the variables in `NONAME_STRIP_ENV`,
/// with the active profile's folder.
fn tokenv(c: &mut Command) {
    strip_env(c, &std::env::var("NONAME_STRIP_ENV").unwrap_or_default());
    if let Some(n) = profile() {
        c.env("CLAUDE_CONFIG_DIR", profdir(&n));
    }
}

pub(crate) fn killall() {
    let ks = KIDS.lock().map(|k| k.clone()).unwrap_or_default();
    #[cfg(windows)]
    if !crate::sys::killjob() {
        for k in &ks {
            crate::sys::kill(*k);
        }
    }
    #[cfg(unix)]
    {
        for k in &ks {
            crate::sys::term(*k);
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
        for k in &ks {
            crate::sys::kill(*k);
        }
    }
}

/// Kills every child process group at once with SIGKILL, for an exit that cannot wait.
#[cfg(unix)]
pub(crate) fn killnow() {
    for k in KIDS.lock().map(|k| k.clone()).unwrap_or_default() {
        crate::sys::kill(k);
    }
}

#[cfg(unix)]
pub(crate) fn track_pid(id: i32) {
    if let Ok(mut k) = KIDS.lock() {
        k.push(id);
    }
}

pub(crate) fn untrack_pid(id: i32) {
    if let Ok(mut k) = KIDS.lock() {
        k.retain(|x| *x != id);
    }
}

pub(crate) fn track_child(c: &Child) {
    track(c)
}

fn track(c: &Child) {
    crate::sys::adopt(c);
    if let Ok(mut k) = KIDS.lock() {
        k.push(c.id() as i32);
    }
}

pub(crate) fn reap_pub(c: &mut Child) {
    reap(c)
}

pub(crate) fn guard_pub(c: &mut Command) {
    guard(c);
}

#[cfg(unix)]
fn zomb(c: &mut Child) -> Option<bool> {
    ended(c.id() as i32)
}

/// Whether child `id` has ended, or nothing when it was waited for already.
#[cfg(unix)]
fn ended(id: i32) -> Option<bool> {
    let mut si: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::waitid(
            libc::P_PID,
            id as libc::id_t,
            &mut si,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if r != 0 {
        return None;
    }
    Some(unsafe { si.si_pid() } != 0)
}

#[cfg(unix)]
fn runs(id: i32) -> bool {
    ended(id) == Some(false)
}

#[cfg(windows)]
fn runs(id: i32) -> bool {
    crate::sys::alive(id)
}

#[cfg(windows)]
fn zomb(c: &mut Child) -> Option<bool> {
    match c.try_wait() {
        Ok(Some(_)) => Some(true),
        Ok(None) => Some(false),
        Err(_) => None,
    }
}

pub(crate) fn exited(c: &mut Child) -> bool {
    zomb(c) != Some(false)
}

fn reap(c: &mut Child) {
    untrack_pid(c.id() as i32);
    match zomb(c) {
        None => return,
        Some(false) => {
            crate::sys::term(c.id() as i32);
            for _ in 0..20 {
                if zomb(c) != Some(false) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        Some(true) => {}
    }
    crate::sys::kill(c.id() as i32);
    let _ = c.wait();
}

/// How many children [`bury`] is still ending.
static GRAVES: (std::sync::Mutex<usize>, std::sync::Condvar) =
    (std::sync::Mutex::new(0), std::sync::Condvar::new());

/// One child in [`GRAVES`], until this is dropped.
struct Grave;

impl Grave {
    fn new() -> Grave {
        *GRAVES.0.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        Grave
    }
}

impl Drop for Grave {
    fn drop(&mut self) {
        *GRAVES.0.lock().unwrap_or_else(|p| p.into_inner()) -= 1;
        GRAVES.1.notify_all();
    }
}

/// Ends `c` like [`reap_pub`] and then runs `after`, on a thread: a child that does not listen takes a
/// second to end, and the window must not wait for it.
pub(crate) fn bury(c: &mut Child, after: impl FnOnce() + Send + 'static) {
    bury_after(c, std::time::Duration::ZERO, after)
}

/// Like [`bury`] for a child that was just asked to quit: it gets the time `grace` to do so before
/// anything is signalled.
pub(crate) fn bury_after(
    c: &mut Child,
    grace: std::time::Duration,
    after: impl FnOnce() + Send + 'static,
) {
    let id = c.id() as i32;
    #[cfg(unix)]
    if ended(id).is_none() {
        untrack_pid(id);
        return after();
    }
    let g = Grave::new();
    #[cfg(windows)]
    let keeps_the_id_taken = std::os::windows::io::AsHandle::as_handle(c).try_clone_to_owned();
    thread::spawn(move || {
        let _g = g;
        #[cfg(windows)]
        let _keeps_the_id_taken = keeps_the_id_taken;
        let asked = Instant::now();
        while asked.elapsed() < grace && runs(id) {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        #[cfg(unix)]
        {
            if ended(id) == Some(false) {
                crate::sys::term(id);
            }
            for _ in 0..100 {
                if ended(id) != Some(false) {
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        crate::sys::kill(id);
        untrack_pid(id);
        #[cfg(unix)]
        // SAFETY: `id` is a child of ours nobody has waited for yet, and a null status is allowed
        unsafe {
            libc::waitpid(id, std::ptr::null_mut(), 0);
        }
        after();
    });
}

/// Waits until every child [`bury`] was given has ended.
pub(crate) fn buried() {
    let n = GRAVES.0.lock().unwrap_or_else(|p| p.into_inner());
    drop(
        GRAVES
            .1
            .wait_while(n, |n| *n > 0)
            .unwrap_or_else(|p| p.into_inner()),
    );
}

fn guard(c: &mut Command) -> &mut Command {
    crate::sys::guard(c)
}

impl Drop for Lv {
    fn drop(&mut self) {
        bury(&mut self.ch, || ());
        if let Some(c) = &mut self.bch {
            bury(c, || ());
        }
    }
}

/// Set once the session has been in bypass mode, which keeps bypass in the Shift+Tab cycle.
static BYP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) const PM: [&str; 5] = [
    "default",
    "acceptEdits",
    "plan",
    "auto",
    "bypassPermissions",
];

fn rd(r: impl io::Read + Send + 'static) -> Receiver<Value> {
    rdx(r, None::<io::Empty>)
}

/// Lines of claude's stderr kept to explain why it exited.
const ERRN: usize = 6;

/// Like [`rd`], and the closing `_eof` event carries the last lines of `err` as `stderr`.
fn rdx(
    r: impl io::Read + Send + 'static,
    err: Option<impl io::Read + Send + 'static>,
) -> Receiver<Value> {
    let (tx, rx) = std::sync::mpsc::sync_channel(crate::sys::QCAP);
    let tail = err.map(errtail);
    thread::spawn(move || {
        for l in crate::sys::lines(r) {
            if let Ok(v) = serde_json::from_str::<Value>(&l)
                && tx.send(v).is_err()
            {
                break;
            }
        }
        let mut eof = json!({"type": "_eof"});
        if let Some((buf, done)) = tail {
            // claude writes its last words right before it exits, so give the reader a moment to catch them;
            // a child that still holds stderr open must not hold back the end of the session
            // lint-allow(drop-call-result): a timeout only means the tail read so far is shown
            let _ = done.recv_timeout(std::time::Duration::from_millis(300));
            let t = buf
                .lock()
                .map(|b| b.iter().cloned().collect::<Vec<_>>().join("\n"));
            eof["stderr"] = t.unwrap_or_default().into();
        }
        let _ = tx.send(eof);
    });
    rx
}

/// Reads `r` on a thread and keeps its last [`ERRN`] non-empty lines; the receiver hears when `r` closes.
fn errtail(
    r: impl io::Read + Send + 'static,
) -> (
    std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
    Receiver<()>,
) {
    let buf = std::sync::Arc::new(std::sync::Mutex::new(VecDeque::new()));
    let (tx, rx) = std::sync::mpsc::channel();
    let b = buf.clone();
    thread::spawn(move || {
        for l in crate::sys::lines(r) {
            let l = strip(l.trim());
            if l.is_empty() {
                continue;
            }
            if let Ok(mut b) = b.lock() {
                if b.len() == ERRN {
                    b.pop_front();
                }
                b.push_back(l);
            }
        }
        let _ = tx.send(());
    });
    (buf, rx)
}

fn spawn(args: &[String]) -> io::Result<(Child, crate::sys::Pipe, Receiver<Value>)> {
    let mut cm = Command::new(crate::sys::bin("claude"));
    tokenv(&mut cm);
    let mut c = guard(&mut cm)
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--allow-dangerously-skip-permissions",
            "--replay-user-messages",
            "--prompt-suggestions",
            "true",
            "--include-hook-events",
        ])
        .args(claude_flags(args))
        .args(cm_settings(
            codemode() && resumes(args),
            args.iter()
                .any(|x| x == "--settings" || x.starts_with("--settings=")),
        ))
        .env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "1")
        .env("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    track(&c);
    let i = crate::sys::Pipe::new(c.stdin.take().expect("stdin is piped above"));
    let rx = rdx(
        c.stdout.take().expect("stdout is piped above"),
        c.stderr.take(),
    );
    Ok((c, i, rx))
}

fn without_opt(args: &[String], n: &str) -> Vec<String> {
    let mut o = vec![];
    let mut it = args.iter();
    while let Some(x) = it.next() {
        if x == n {
            it.next();
        } else if !x.strip_prefix(n).is_some_and(|r| r.starts_with('=')) {
            o.push(x.clone());
        }
    }
    o
}

fn with_opt(args: &[String], n: &str, v: &str) -> Vec<String> {
    let mut o = without_opt(args, n);
    o.extend([n.into(), v.into()]);
    o
}

/// `args` as claude takes them. `--effort auto` only records that the user chose Claude's own level,
/// so that a restart does not add the saved default; claude does not know that value.
fn claude_flags(args: &[String]) -> Vec<String> {
    if fval(args, &["--effort"]).is_some_and(|v| v.eq_ignore_ascii_case("auto")) {
        without_opt(args, "--effort")
    } else {
        args.to_vec()
    }
}

fn with_model(args: &[String], v: &str) -> Vec<String> {
    with_opt(args, "--model", v)
}

fn with_mode(args: &[String], m: &str) -> Vec<String> {
    let a: Vec<String> = args
        .iter()
        .filter(|x| *x != "--dangerously-skip-permissions")
        .cloned()
        .collect();
    with_opt(&a, "--permission-mode", m)
}

/// The start flags `args` as a Code Mode session takes them, with permission mode `mode` and, where
/// given, another model and effort.
fn cm_flags(args: &[String], mode: &str, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    let mut f = with_mode(&claude_flags(&fresh(args)), mode);
    if let Some(v) = model {
        f = with_model(&f, v);
    }
    if let Some(v) = effort {
        f = with_opt(&f, "--effort", v);
    }
    f
}

/// The arguments of the claude that answers the side question `q`: a fork of session `sid`, when
/// there is one, without tools. Of the session's arguments `args` it takes the model and the effort,
/// nothing else. Ultracode becomes its level `xhigh`, as its workflows need tools. `code` is whether
/// Code Mode is on. A flag follows `--tools`, which takes a list and would take the question too.
fn btw_args(args: &[String], sid: &str, code: bool, q: &str) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools",
        "",
        "--no-session-persistence",
    ]
    .map(String::from)
    .to_vec();
    let args = claude_flags(args);
    if let Some(m) = fval(&args, &["--model"]).filter(|v| !v.is_empty()) {
        a.extend(["--model".into(), m]);
    }
    if let Some(e) = fval(&args, &["--effort"]).filter(|v| !v.is_empty()) {
        let e = if e.eq_ignore_ascii_case("ultracode") {
            "xhigh".into()
        } else {
            e
        };
        a.extend(["--effort".into(), e]);
    }
    if !sid.is_empty() {
        a.extend(["--resume", sid, "--fork-session"].map(String::from));
        a.extend(cm_settings(code, /* has_settings = */ false));
    }
    a.push(format!(
        "Side question, answer briefly in 1-3 sentences without tools: {q}"
    ));
    a
}

/// The value of the last of the flags `ns` in `args`, given as `FLAG VALUE` or `FLAG=VALUE`.
pub(crate) fn fval(args: &[String], ns: &[&str]) -> Option<String> {
    let mut r = None;
    for (i, x) in args.iter().enumerate() {
        for n in ns {
            if x == n {
                r = Some(
                    args.get(i + 1)
                        .filter(|v| !v.starts_with('-'))
                        .cloned()
                        .unwrap_or_default(),
                );
            } else if let Some(v) = x.strip_prefix(n).and_then(|v| v.strip_prefix('=')) {
                r = Some(v.to_string());
            }
        }
    }
    r
}

/// The permission mode the arguments of claude ask for, as an index into [`PM`].
fn flag_mode(args: &[String]) -> Option<usize> {
    if args.iter().any(|x| x == "--dangerously-skip-permissions") {
        return PM.iter().position(|x| *x == "bypassPermissions");
    }
    let m = fval(args, &["--permission-mode"])?;
    PM.iter().position(|x| *x == m)
}

fn cm_settings(on: bool, has_settings: bool) -> Vec<String> {
    if on && !has_settings {
        vec![
            "--settings".to_string(),
            json!({"env": {"CLAUDE_CODE_EXPERIMENTAL_CODE_MODE": "1"}}).to_string(),
        ]
    } else {
        vec![]
    }
}

fn resumes(args: &[String]) -> bool {
    fval(args, &["-r", "--resume", "-c", "--continue"]).is_some()
}

fn fresh(args: &[String]) -> Vec<String> {
    let mut o = vec![];
    let mut it = args.iter().peekable();
    while let Some(x) = it.next() {
        let (n, eq) = match x.split_once('=') {
            Some((n, _)) if n.starts_with('-') => (n, true),
            _ => (x.as_str(), false),
        };
        match n {
            "-c" | "--continue" | "--fork-session" => {}
            "-r" | "--resume" if !eq => {
                if it.peek().is_some_and(|v| !v.starts_with('-')) {
                    it.next();
                }
            }
            "--session-id" | "--resume-session-at" if !eq => {
                it.next();
            }
            "-r" | "--resume" | "--session-id" | "--resume-session-at" => {}
            _ => o.push(x.clone()),
        }
    }
    o
}

pub(crate) fn mnm(id: &str) -> String {
    let s = id.trim_start_matches("claude-");
    let s = s.split('[').next().unwrap_or(s);
    let ps: Vec<&str> = s.split('-').filter(|x| x.len() < 8).collect();
    let nm: Vec<&str> = ps
        .iter()
        .copied()
        .filter(|x| !x.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let vr: Vec<&str> = ps
        .iter()
        .copied()
        .filter(|x| x.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if vr.is_empty() {
        nm.join(" ")
    } else {
        format!("{} {}", nm.join(" "), vr.join("."))
    }
}

fn rel(p: &str) -> String {
    let h = crate::sys::home();
    let cwd = std::env::current_dir()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_default();
    if let Some(r) = p.strip_prefix(&format!("{cwd}{}", std::path::MAIN_SEPARATOR)) {
        return r.to_string();
    }
    crate::sys::tilde(p, &h).unwrap_or_else(|| p.to_string())
}

#[cfg_attr(windows, allow(dead_code))]
/// Prompt `s` without white space, control characters and image tokens, to compare what was sent with
/// what Claude reports. Never empty, so a prompt of nothing but images matches only its like.
pub(crate) fn bare(s: &str) -> String {
    let o: String = noimg(&s.replace("[Image #", "[image #"))
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    if o.is_empty() { "\0".into() } else { o }
}

/// Copies the transcript lines `ls` of session `sid` to a new session in the same folder `dir`, with the
/// file backups in `cfg` that undoing its edits needs, and returns the new session's id.
fn fork(cfg: &str, dir: &str, sid: &str, ls: &[&str]) -> io::Result<String> {
    let id = crate::cm::uuid();
    let (old, new) = (
        format!("\"sessionId\":\"{sid}\""),
        format!("\"sessionId\":\"{id}\""),
    );
    let mut o = String::new();
    for l in ls {
        o.push_str(&l.replace(&old, &new));
        o.push('\n');
    }
    let (from, to) = (
        std::path::Path::new(cfg).join("file-history").join(sid),
        std::path::Path::new(cfg).join("file-history").join(&id),
    );
    if from.is_dir() {
        std::fs::create_dir_all(&to)?;
        for e in std::fs::read_dir(&from)? {
            let e = e?;
            let t = to.join(e.file_name());
            if std::fs::hard_link(e.path(), &t).is_err() {
                std::fs::copy(e.path(), &t)?;
            }
        }
    }
    std::fs::write(format!("{dir}/{id}.jsonl"), o)?;
    Ok(id)
}

/// The text of the transcript at `p`. A crash or a full disk can cut the last line inside a letter,
/// which must not hide the session.
fn transcript_text(p: impl AsRef<std::path::Path>) -> io::Result<String> {
    Ok(String::from_utf8(std::fs::read(p)?)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Copies session `sid` up to the prompt `u` and returns the copy's id, or nothing when the session
/// starts with that prompt. The copy is what makes the cut hold: whatever resumes it, be it Code Mode,
/// a handoff or a restart, never sees the messages after it.
fn cut(sid: &str, u: &str) -> io::Result<String> {
    let lost = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            "the message is not in the session transcript",
        )
    };
    if !crate::sweep::valid(sid) {
        return Err(lost());
    }
    let dir = pdir(&std::env::current_dir()?.to_string_lossy());
    let f = transcript_text(format!("{dir}/{sid}.jsonl"))?;
    let Some(n) = keeps(&f, u) else {
        return Err(lost());
    };
    if n == 0 {
        return Ok(String::new());
    }
    let ls: Vec<&str> = f.lines().take(n).collect();
    fork(&claude_dir(), &dir, sid, &ls)
}

/// Copies the whole session `sid` and returns the copy's id.
pub(crate) fn twin(sid: &str) -> io::Result<String> {
    if !crate::sweep::valid(sid) {
        return Err(io::Error::other("this session cannot be copied"));
    }
    let dir = pdir(&std::env::current_dir()?.to_string_lossy());
    let f = transcript_text(format!("{dir}/{sid}.jsonl"))?;
    fork(&claude_dir(), &dir, sid, &f.lines().collect::<Vec<_>>())
}

/// The id and text of the prompt in transcript line `o`, when Claude took it in during a running turn. Such
/// a prompt has no user message of its own.
pub(crate) fn queued(o: &Value) -> Option<(String, String)> {
    let a = &o["attachment"];
    if a["type"] != "queued_command" || a["commandMode"] != "prompt" {
        return None;
    }
    let id = Some(sv(a, "source_uuid"))
        .filter(|x| !x.is_empty())
        .unwrap_or_else(|| sv(o, "uuid"));
    Some((id, rtext(&json!({"content": a["prompt"]}))))
}

/// What a claude that starts over is told of the chat `bs` that stays on screen.
fn told(bs: &[B]) -> Option<String> {
    crate::engine::carry_text(&crate::kept_text(bs))
}

/// How many lines of transcript `f` stay when prompt `u` goes: all up to the message it answered.
fn keeps(f: &str, u: &str) -> Option<usize> {
    let ls: Vec<Value> = f
        .lines()
        // lint-allow(result-to-default): a line that is not JSON holds no message, it is kept or cut with its neighbours
        .map(|l| serde_json::from_str(l).unwrap_or_default())
        .collect();
    let own = |o: &&Value| sv(o, "uuid") == u || queued(o).is_some_and(|q| q.0 == u);
    let par = sv(ls.iter().find(own).filter(|_| !u.is_empty())?, "parentUuid");
    if par.is_empty() {
        return Some(0);
    }
    ls.iter().position(|o| sv(o, "uuid") == par).map(|i| i + 1)
}

fn noimg(s: &str) -> String {
    let mut o = String::new();
    let mut r = s;
    while let Some(i) = r.find("[image #") {
        o.push_str(&r[..i]);
        match imgtok(&r[i..]) {
            Some((_, l)) => r = &r[i + l..],
            None => {
                o.push('[');
                r = &r[i + 1..];
            }
        }
    }
    o.push_str(r);
    o.trim().to_string()
}

pub(crate) fn strip_pub(s: &str) -> String {
    strip(s)
}

fn strip(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                while let Some(&n) = it.peek() {
                    it.next();
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            } else if matches!(it.peek(), Some(']' | 'P' | 'X' | '^' | '_')) {
                // OSC (hyperlink, title), DCS, SOS, PM and APC (sixel and kitty images, tmux
                // passthrough) carry a string that runs to BEL or ESC \
                it.next();
                while let Some(n) = it.next() {
                    if n == '\x07' {
                        break;
                    }
                    if n == '\x1b' {
                        if it.peek() == Some(&'\\') {
                            it.next();
                        }
                        break;
                    }
                }
            } else {
                // a charset switch such as ESC ( B has bytes between ESC and its final byte
                while it.next_if(|n| (' '..='/').contains(n)).is_some() {}
                it.next();
            }
        } else if c == '\r' {
            // as in a terminal, the line only goes when something comes after the \r
            if it.peek().is_some_and(|&n| n != '\n' && n != '\r') {
                if let Some(p) = o.rfind('\n') {
                    o.truncate(p + 1);
                } else {
                    o.clear();
                }
            }
        } else if c == '\t' {
            o.push_str("    ");
        } else if !c.is_control() || c == '\n' {
            o.push(c);
        }
    }
    o
}

impl App {
    /// The Claude session id, empty until claude reports it.
    pub(crate) fn session_id(&self) -> String {
        clr(&self.en).map(|l| l.sid.clone()).unwrap_or_default()
    }

    pub(crate) fn subtxt(&mut self, p: &str, s: &str) {
        let Some(&i) = self.keys.get(p) else {
            return;
        };
        if let Some(B::Tl(t)) = self.bs.get_mut(i) {
            for l in s.lines().filter(|l| !l.trim().is_empty()) {
                t.body.push(Ln::C(0, one(l, 200)));
            }
            if t.body.len() > 600 {
                t.body.drain(..t.body.len() - 600);
            }
        }
    }

    pub(crate) fn subact(&mut self, p: &str, line: String) {
        if let Some(&i) = self.keys.get(p)
            && let Some(B::Tl(t)) = self.bs.get_mut(i)
        {
            t.body.push(Ln::P(one(&line, 200)));
            if t.body.len() > 600 {
                t.body.remove(0);
            }
        }
        if let Some(t) = self.tasks.iter_mut().find(|t| t.tool == p) {
            t.acts.push(one(&line, 200));
            if t.acts.len() > 50 {
                t.acts.remove(0);
            }
            t.last = one(&line, 200);
        }
    }

    pub(crate) fn fsuggest(&mut self, q: &str) -> bool {
        if !self.claude() {
            return false;
        }
        self.ctrl("fsg", json!({"subtype": "file_suggestions", "query": q}));
        true
    }

    /// Value of the model that `/model <q>` names: exact value, exact display name, or a unique-enough prefix/word such as "opus".
    pub(crate) fn pickmodel(&self, q: &str) -> Option<String> {
        let nm = |s: &str| {
            s.to_lowercase()
                .replace(['-', '.'], " ")
                .trim_start_matches("claude ")
                .to_string()
        };
        let q = nm(q);
        if q.is_empty() {
            return None;
        }
        let by = |f: &dyn Fn(&ModelEntry) -> bool| {
            self.models.iter().find(|m| f(m)).map(|m| m.0.clone())
        };
        by(&|m| nm(&m.0) == q)
            .or_else(|| by(&|m| nm(&m.1) == q))
            .or_else(|| by(&|m| nm(&m.1).split(' ').next() == Some(q.as_str())))
            .or_else(|| by(&|m| nm(&m.0).starts_with(&q) || nm(&m.1).starts_with(&q)))
    }

    pub(crate) fn setmodel(&mut self, v: &str) {
        let d = self
            .models
            .iter()
            .find(|m| m.0 == v)
            .map(|m| m.1.clone())
            .unwrap_or_else(|| mnm(v));
        if let Some(i) = MID_ALL.iter().position(|x| v.starts_with(x.0)) {
            self.model = i;
        }
        self.mname = d.to_lowercase().replace(' ', "-");
        if let Some(l) = cl(&mut self.en) {
            // /clear and resume restart claude with these args, so they must carry the new model
            l.args = with_model(&l.args, v);
            l.cre = true;
            self.ctrl("mdl", json!({"subtype": "set_model", "model": v}));
        }
        self.toast(format!("model  {d}"));
    }

    /// Ask claude which model and effort are really in force; the reply (`get-` id) corrects what is shown.
    /// Asked only once a switch has been answered (`mdl-`/`eff-` reply): claude finishes those out of order, so an earlier ask can return the old values.
    pub(crate) fn syncset(&mut self) {
        self.ctrl("get", json!({"subtype": "get_settings"}));
    }

    /// The effort levels of the current model, or all of [`crate::EFF`] when they are not known.
    pub(crate) fn effort_levels(&self) -> Vec<String> {
        let model = clr(&self.en)
            .and_then(|l| fval(&l.args, &["--model"]))
            .filter(|m| !m.is_empty())
            .or_else(|| self.cset["applied"]["model"].as_str().map(str::to_string))
            .unwrap_or_else(|| match MID_ALL.get(self.model) {
                Some(m) if !self.claude() => m.0.into(),
                _ => "default".into(),
            });
        let model = model.as_str();
        let reported = self.cinfo["models"].as_array().and_then(|ms| {
            ms.iter()
                .find(|m| m["value"] == model || m["resolvedModel"] == model)
        });
        let listed = self.models.iter().find(|m| m.0 == model);
        reported
            .map(|m| {
                m["supportedEffortLevels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .or_else(|| listed.map(|m| m.3.clone()))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| EFF.iter().map(|x| x.to_string()).collect())
    }

    /// `/effort TEXT`: switches to one of the current model's levels, to `auto`, or turns `ultracode`
    /// on or off, in any case. Any other text changes nothing and names these in the chat.
    pub(crate) fn seteffort(&mut self, typed: &str) {
        let words: Vec<&str> = typed.split_whitespace().collect();
        let word = words.join(" ").to_lowercase();
        let mut levels = self.effort_levels();
        let ultracode = self.cset["applied"]["ultracodeAvailable"] != false;
        match word.as_str() {
            "auto" | "unset" => {
                self.apply_effort("", Some("auto"), json!({"effortLevel": null}));
                self.toast("effort  auto");
            }
            "ultracode" | "ultracode on" if ultracode => {
                let settings = json!({"effortLevel": "ultracode"});
                self.apply_effort("ultracode", Some("ultracode"), settings);
                self.toast("effort  ultracode");
            }
            "ultracode off" => {
                let kept = Some(self.effs.clone())
                    .filter(|e| EFF.contains(&e.as_str()))
                    .unwrap_or_else(|| "xhigh".into());
                let restart = clr(&self.en)
                    .and_then(|l| fval(&l.args, &["--effort"]))
                    .filter(|v| v == "ultracode")
                    .map(|_| kept.clone());
                self.apply_effort(&kept, restart.as_deref(), json!({"ultracode": false}));
                self.toast("ultracode  off");
            }
            _ if levels.contains(&word) => {
                self.apply_effort(&word, Some(&word), json!({"effortLevel": word}));
                self.toast(format!("effort  {word}"));
            }
            _ => {
                levels.push("auto".into());
                if ultracode {
                    levels.push("ultracode".into());
                }
                let last = levels.pop().unwrap_or_default();
                self.bs.push(B::Sys(format!(
                    "unknown effort level  {}  ·  use {} or {last}",
                    one(typed, 40),
                    levels.join(", ")
                )));
            }
        }
    }

    /// Shows effort `shown`, hands `settings` to claude and makes `restart`, when given, the
    /// `--effort` of its restart arguments.
    fn apply_effort(&mut self, shown: &str, restart: Option<&str>, settings: Value) {
        let shown_before = std::mem::replace(&mut self.effs, shown.to_string());
        let mut restart_before = None;
        if let Some(l) = cl(&mut self.en) {
            restart_before = fval(&l.args, &["--effort"]);
            // /clear and resume restart claude with these args, so they must carry the new effort
            if let Some(v) = restart {
                l.args = with_opt(&l.args, "--effort", v);
            }
            l.cre = true;
        }
        if self.claude() {
            self.ctrl(
                "eff",
                json!({"subtype": "apply_flag_settings", "settings": settings}),
            );
            if let Some(l) = cl(&mut self.en) {
                l.effort_asked
                    .push((format!("eff-{}", l.rid), shown_before, restart_before));
            }
        }
    }

    /// Claude answered effort change `id`: with `err` it refused, so the effort before it counts again.
    fn effort_answered(&mut self, id: &str, err: Option<&str>) {
        let Some(l) = cl(&mut self.en) else { return };
        let Some(i) = l.effort_asked.iter().position(|x| x.0 == id) else {
            return;
        };
        let (_, shown, restart) = l.effort_asked.remove(i);
        let Some(err) = err else { return };
        if let Some(later) = l.effort_asked.get_mut(i) {
            later.1 = shown;
            later.2 = restart;
            return;
        }
        l.args = match &restart {
            Some(v) => with_opt(&l.args, "--effort", v),
            None => without_opt(&l.args, "--effort"),
        };
        l.cre = true;
        let note = if shown.is_empty() {
            "effort not changed".to_string()
        } else {
            format!("effort stays {shown}")
        };
        self.effs = shown;
        self.bs
            .push(B::Sys(format!("{note}  ·  {}", one(err, 200))));
    }

    pub(crate) fn mcpact(&mut self, name: &str, toggle: bool) {
        if !self.claude() {
            return;
        }
        let st = self
            .pk
            .as_ref()
            .and_then(|p| p.items.iter().find(|x| x.2 == name))
            .map(|x| x.1.clone())
            .unwrap_or_default();
        if toggle {
            let en = st.starts_with("disabled");
            self.ctrl(
                "mct",
                json!({"subtype": "mcp_toggle", "serverName": name, "enabled": en}),
            );
            self.toast(format!(
                "{}  {name}",
                if en { "enabling" } else { "disabling" }
            ));
        } else {
            self.ctrl(
                "mcr",
                json!({"subtype": "mcp_reconnect", "serverName": name}),
            );
            self.toast(format!("reconnecting  {name}"));
        }
    }

    pub(crate) fn tpoll(&mut self, i: usize) {
        let Some(t) = self.tasks.get(i) else { return };
        if t.kind > 1 || !self.claude() {
            return;
        }
        let id = t.id.clone();
        self.ctrl(
            &format!("tko{i}"),
            json!({"subtype": "get_task_output", "task_id": id}),
        );
    }

    pub(crate) fn tstop(&mut self, i: usize) {
        let Some(t) = self.tasks.get(i) else { return };
        let (id, d) = (t.id.clone(), t.desc.clone());
        if t.kind == 4 {
            if t.st == 0 {
                self.cmend(&id, "stopped by the user".into(), /* err = */ true);
                if let Some(t) = self.tasks.get_mut(i) {
                    t.st = 3;
                }
                self.toast(format!("stopping  {}", one(&d, 30)));
            }
            return;
        }
        if !self.claude() {
            if let Some(t) = self.tasks.get_mut(i) {
                t.st = 3;
                t.t1 = self.t.max(1);
            }
            return;
        }
        self.ctrl("stp", json!({"subtype": "stop_task", "task_id": id}));
        self.toast(format!("stopping  {}", one(&d, 30)));
    }

    pub(crate) fn tbg(&mut self) {
        if self.claude() && self.busy {
            self.ctrl("bgt", json!({"subtype": "background_tasks"}));
            self.toast("moved to background");
        }
    }
}

fn nof(n: usize, w: &str) -> String {
    if n == 1 {
        format!("1 {w}")
    } else {
        format!("{n} {w}s")
    }
}

fn hasimg(c: &Value) -> bool {
    c["content"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x["type"] == "image"))
}

fn rsum(c: &Value, m: &Value, txt: &str) -> String {
    let f = &m["file"];
    match m["type"].as_str() {
        Some("image") => {
            let d = &f["dimensions"];
            match (d["originalWidth"].as_u64(), d["originalHeight"].as_u64()) {
                (Some(w), Some(h)) => format!("image {w}×{h}"),
                _ => "image".into(),
            }
        }
        Some("pdf") => "pdf".into(),
        Some("file_unchanged") => "unchanged".into(),
        Some("notebook") if f["cells"].is_array() => {
            nof(f["cells"].as_array().map_or(0, Vec::len), "cell")
        }
        _ => match f["numLines"].as_u64() {
            Some(n) => nof(n as usize, "line"),
            None if hasimg(c) => "image".into(),
            None => nof(txt.lines().count(), "line"),
        },
    }
}

fn gsum(m: &Value, ls: &[&str]) -> String {
    let k = |key: &str| m[key].as_u64().map(|n| n as usize);
    let r = match m["mode"].as_str() {
        Some("content") => k("numLines").map(|n| nof(n, "line")),
        Some("count") => k("numMatches").map(|n| {
            if n == 1 {
                "1 match".into()
            } else {
                format!("{n} matches")
            }
        }),
        _ => k("numFiles").map(|n| nof(n, "file")),
    };
    r.unwrap_or_else(|| {
        let n = match ls {
            [x] if x.starts_with("No files found") || x.starts_with("No matches found") => 0,
            [x, r @ ..] if x.starts_with("Found ") => r.len(),
            _ => ls.len(),
        };
        nof(n, "result")
    })
}

fn sv(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// Turns one Claude Code stream event into engine events, or hands it back when the old
/// handler in [`App`] still owns it.
fn translate(l: &mut Lv, e: Value) -> Result<Vec<Ev>, Value> {
    if let Some(p) = e.get("parent_tool_use_id").and_then(Value::as_str) {
        // a subagent's events go to its top-level agent call, however deep it is nested
        let p = l.sm.get(p).cloned().unwrap_or_else(|| p.to_string());
        let mut v = vec![];
        if e["type"] == "assistant" {
            for c in e["message"]["content"].as_array().into_iter().flatten() {
                match c["type"].as_str().unwrap_or("") {
                    "tool_use" => {
                        let n = sv(c, "name");
                        if matches!(n.as_str(), "Task" | "Agent") {
                            l.sm.insert(sv(c, "id"), p.clone());
                        }
                        let t = mk(&n, &c["input"]);
                        v.push(Ev::SubAct {
                            key: p.clone(),
                            line: format!("{} {}", t.nm, t.a).trim().to_string(),
                        });
                    }
                    "text" => v.push(Ev::SubText {
                        key: p.clone(),
                        text: sv(c, "text"),
                    }),
                    _ => {}
                }
            }
        }
        return Ok(v);
    }
    let ev = match (
        e["type"].as_str().unwrap_or(""),
        e["subtype"].as_str().unwrap_or(""),
    ) {
        ("system", "bridge_state") => match e["state"].as_str().unwrap_or("") {
            "connected" => Ev::Toast("remote control  connected".into()),
            "reconnecting" => Ev::Toast("remote control  reconnecting…".into()),
            "disconnected" | "ended" | "off" => {
                l.rc = false;
                Ev::Toast(format!("remote control  {}", sv(&e, "state")))
            }
            "failed" => {
                l.rc = false;
                Ev::Err(
                    "remote control stopped working  ·  /remote-control turns it on again".into(),
                )
            }
            "policy_disabled" => {
                l.rc = false;
                Ev::Err("remote control did not work: your organization has switched it off  ·  ask your administrator".into())
            }
            _ => return Ok(vec![]),
        },
        ("system", "compact_boundary") => Ev::Sys("conversation compacted".into()),
        // hook messages and warnings; one that stopped the turn is in its result already
        ("system", "informational")
            if e["prevent_continuation"] != true && e["level"] != "info" =>
        {
            let c = strip(&sv(&e, "content"));
            if c.trim().is_empty() {
                return Ok(vec![]);
            }
            Ev::Sys(c.trim().to_string())
        }
        ("system", "local_command_output") => {
            let c = strip(&sv(&e, "content"));
            if c.trim().is_empty() {
                return Ok(vec![]);
            }
            Ev::Reply(c.trim().to_string())
        }
        ("system", "api_retry" | "api_error") => {
            let (at, mx) = (
                e["attempt"]
                    .as_u64()
                    .or(e["retry_attempt"].as_u64())
                    .unwrap_or(0),
                e["max_retries"].as_u64().unwrap_or(0),
            );
            let ms = e["retry_delay_ms"]
                .as_u64()
                .or(e["retry_in_ms"].as_u64())
                .unwrap_or(0);
            let st = e["error_status"].as_u64().or(e["error"]["status"].as_u64());
            let why = match st {
                Some(429) => "rate limited".to_string(),
                Some(529) => "overloaded".to_string(),
                Some(s) => format!("error {s}"),
                None => "connection error".to_string(),
            };
            Ev::Retry {
                why: format!("{why}  ·  attempt {at}/{mx}"),
                ms,
            }
        }
        ("system", "model_fallback") => {
            let c = sv(&e, "content");
            let f = sv(&e, "fallback_model");
            Ev::Sys(if c.is_empty() {
                format!(
                    "switched to {} ({})",
                    mnm(&f),
                    sv(&e, "trigger").replace('_', " ")
                )
            } else {
                one(&c, 200)
            })
        }
        ("system", "notification") => {
            let t = sv(&e, "text");
            if t.is_empty() {
                return Ok(vec![]);
            }
            Ev::Toast(one(&t, 60))
        }
        ("system", "permission_denied") => {
            let r = sv(&e, "decision_reason_type");
            let t = mk(&sv(&e, "tool_name"), &Value::Null);
            Ev::Sys(format!(
                "{} denied{}",
                t.nm,
                if r.is_empty() {
                    String::new()
                } else {
                    format!(" by {}", denier(&r))
                }
            ))
        }
        ("system", "hook_started") => Ev::HookStart {
            id: sv(&e, "hook_id"),
            event: sv(&e, "hook_event"),
        },
        ("system", "hook_response") => {
            let mut v = vec![Ev::HookEnd {
                id: sv(&e, "hook_id"),
            }];
            let code = e["exit_code"].as_i64().unwrap_or(0);
            if sv(&e, "outcome") == "error" || code == 2 {
                let er = strip(&sv(&e, "stderr"));
                let er = er
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .to_string();
                v.push(Ev::Sys(format!(
                    "hook {} {}{}",
                    sv(&e, "hook_event"),
                    if code == 2 { "blocked" } else { "failed" },
                    if er.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", one(&er, 120))
                    }
                )));
            }
            return Ok(v);
        }
        ("system", "stop_hook_summary") => {
            let errs: Vec<String> = e["hook_errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(|s| one(s, 120)))
                .collect();
            if e["prevented_continuation"] == true {
                Ev::Sys(format!(
                    "stop hook kept going{}",
                    errs.first().map(|x| format!(": {x}")).unwrap_or_default()
                ))
            } else if let Some(x) = errs.first() {
                Ev::Sys(format!("stop hook error: {x}"))
            } else {
                return Ok(vec![]);
            }
        }
        ("system", "task_started") => {
            let ty = sv(&e, "task_type");
            let kind = match ty.as_str() {
                "local_bash" => 0,
                t if t.starts_with("monitor") => 1,
                t if t.contains("workflow") => 3,
                _ => 2,
            };
            let name = sv(&e, "workflow_name");
            let mut desc = sv(&e, "description");
            if desc.is_empty() {
                desc = name.clone();
            }
            Ev::TaskStart(Task {
                id: sv(&e, "task_id"),
                kind,
                desc: one(&desc, 200),
                tool: sv(&e, "tool_use_id"),
                name: one(&name, 60),
                ..Default::default()
            })
        }
        ("system", "task_progress") => Ev::TaskEdit {
            id: sv(&e, "task_id"),
            f: Box::new(move |t, _| {
                let s = sv(&e, "summary");
                let l = sv(&e, "last_tool_name");
                if !s.is_empty() {
                    t.last = one(&s, 200);
                } else if !l.is_empty() {
                    t.last = l;
                }
                t.tools = e["usage"]["tool_uses"].as_u64().unwrap_or(t.tools);
                t.toks = e["usage"]["total_tokens"].as_u64().unwrap_or(t.toks);
                let mut ph = String::new();
                for r in e["workflow_progress"]
                    .as_array()
                    .map(|v| v.as_slice())
                    .unwrap_or(&[])
                {
                    if r["type"] != "workflow_agent" {
                        continue;
                    }
                    let ix = r["index"].as_u64().unwrap_or(0);
                    let n = match r["state"].as_str().unwrap_or("") {
                        "done" => 1,
                        "error" => 2,
                        _ => 0,
                    };
                    if n == 0 {
                        ph = sv(r, "phaseTitle");
                    }
                    match t.wf.iter_mut().find(|x| x.0 == ix) {
                        Some(x) => x.1 = x.1.max(n),
                        None => t.wf.push((ix, n)),
                    }
                }
                if !ph.is_empty() {
                    t.phase = one(&ph, 80);
                }
            }),
        },
        ("system", "task_updated" | "task_notification") => {
            let st = if e["subtype"] == "task_updated" {
                sv(&e["patch"], "status")
            } else {
                sv(&e, "status")
            };
            Ev::TaskEdit {
                id: sv(&e, "task_id"),
                f: Box::new(move |t, now| {
                    let n = match st.as_str() {
                        "" => t.st,
                        "running" | "pending" => 0,
                        "completed" | "done" | "success" => 1,
                        "failed" | "error" => 2,
                        _ => 3,
                    };
                    if n != 0 && t.st == 0 {
                        t.t1 = now;
                    }
                    t.st = n;
                    let s = sv(&e, "summary");
                    if !s.is_empty() {
                        t.last = one(&s, 200);
                    }
                    let d = sv(&e["patch"], "description");
                    if !d.is_empty() {
                        t.desc = one(&d, 200);
                    }
                }),
            }
        }
        ("system", "session_title_changed") => Ev::Title(one(&sv(&e, "title"), 80)),
        ("stream_event", _) => {
            let ev = &e["event"];
            let idx = ev["index"].as_u64().unwrap_or(0);
            let key = |g: u64| format!("m{g}b{idx}");
            return Ok(match ev["type"].as_str().unwrap_or("") {
                "message_start" => {
                    l.g += 1;
                    l.streamed = sv(&ev["message"], "id");
                    l.blocks.clear();
                    vec![Ev::Stream { start: true }]
                }
                "content_block_start" => {
                    let cb = &ev["content_block"];
                    let open = match cb["type"].as_str().unwrap_or("") {
                        "text" => Some(Ev::Open {
                            key: key(l.g),
                            think: false,
                        }),
                        "thinking" | "redacted_thinking" => Some(Ev::Open {
                            key: key(l.g),
                            think: true,
                        }),
                        "tool_use" => Some(Ev::Put {
                            key: sv(cb, "id"),
                            tool: mk(&sv(cb, "name"), &json!({})),
                        }),
                        _ => None,
                    };
                    let tool = cb["type"] == "tool_use";
                    let mut v = vec![Ev::Stream { start: false }];
                    match &open {
                        Some(Ev::Open { key, .. }) => l.blocks.push((idx, key.clone(), tool)),
                        Some(Ev::Put { key, .. }) => {
                            l.blocks.push((idx, key.clone(), tool));
                            v.extend(retract(l));
                        }
                        _ => {}
                    }
                    v.extend(open);
                    v
                }
                "content_block_delta" => {
                    let d = &ev["delta"];
                    let text = match d["type"].as_str().unwrap_or("") {
                        "text_delta" => sv(d, "text"),
                        "thinking_delta" => sv(d, "thinking"),
                        _ => String::new(),
                    };
                    let mut v = vec![Ev::Stream { start: false }];
                    if d["type"] == "text_delta" && !text.is_empty() {
                        v.extend(retract(l));
                    }
                    if !text.is_empty() {
                        v.push(Ev::Append {
                            key: key(l.g),
                            text,
                        });
                    }
                    v
                }
                "content_block_stop" => {
                    vec![Ev::Stream { start: false }, Ev::Close { key: key(l.g) }]
                }
                // claude stopped reading this message: the blocks from this index on are not
                // part of the conversation. A retry may follow, or nothing after esc
                "message_stop" if e["abandoned_blocks"].is_object() => {
                    let from = e["abandoned_blocks"]["from_block_index"]
                        .as_u64()
                        .unwrap_or(0);
                    let mut v = vec![Ev::Stream { start: false }];
                    for (i, key, tool) in std::mem::take(&mut l.blocks) {
                        if i < from {
                            continue;
                        }
                        if tool {
                            v.push(Ev::Fill {
                                key,
                                f: Box::new(|t, now| {
                                    if t.st == St::Run {
                                        (t.st, t.t1, t.sum) = (St::Err, now, "not run".into());
                                    }
                                }),
                            });
                        } else {
                            // it may break off before its own end
                            v.push(Ev::Close { key: key.clone() });
                            l.stale.push(key);
                        }
                    }
                    v
                }
                _ => vec![Ev::Stream { start: false }],
            });
        }
        ("assistant", _) if e["local_command_outcome"]["kind"] != "unavailable_headless" => {
            let mut v = vec![];
            // the model that really answered; keeps the name on screen true whatever changed it
            let m = sv(&e["message"], "model");
            if m.starts_with("claude-") {
                if let Some(i) = MID_ALL.iter().position(|x| m.starts_with(x.0)) {
                    v.push(Ev::ModelIx(i));
                }
                v.push(Ev::Model(mnm(&m)));
            }
            // claude asks again without streaming when a stream fails, under a new id. Transcript
            // lines have a session_id too, `csev` names those it has put on screen itself
            let id = sv(&e["message"], "id");
            let unseen = e.get("session_id").is_some()
                && !m.is_empty()
                && m != "<synthetic>"
                && !id.is_empty()
                && id != l.streamed;
            if unseen
                && e["message"]["content"].as_array().is_some_and(|a| {
                    a.iter()
                        .any(|c| c["type"] == "tool_use" || !sv(c, "text").trim().is_empty())
                })
            {
                v.extend(retract(l));
            }
            for (i, c) in e["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if c["type"] == "tool_use" {
                    v.extend(tool_use(c));
                } else if unseen && c["type"] == "text" && !sv(c, "text").trim().is_empty() {
                    v.push(Ev::Reply(sv(c, "text").trim_start().to_string()));
                } else if unseen && c["type"] == "thinking" && !sv(c, "thinking").trim().is_empty()
                {
                    l.g += 1;
                    v.push(Ev::Msg {
                        key: format!("m{}b{i}", l.g),
                        think: true,
                        text: sv(c, "thinking").trim().to_string(),
                    });
                }
            }
            return Ok(v);
        }
        ("result", _) => {
            // nothing replaced them, so what was on screen stays
            l.stale.clear();
            l.ctrl("get", json!({"subtype": "get_settings"}));
            let cut = l.int.take().is_some();
            let tot = e["total_cost_usd"].as_f64().unwrap_or(0.0);
            let u = &e["usage"];
            // cache reads repeat the whole context on every call, so they are shown apart
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            let usd = (!e["total_cost_usd"].is_null()).then(|| (tot - l.c0).max(0.0));
            if tot > 0.0 {
                l.c0 = tot;
            }
            l.ctrl("ctx", json!({"subtype": "get_context_usage"}));
            l.ctrl("use", json!({"subtype": "get_usage"}));
            return Ok(vec![
                Ev::End {
                    text: sv(&e, "result"),
                    error: e["is_error"] == true,
                    why: rerr(&e, cut),
                },
                Ev::Cost {
                    secs: e["duration_ms"].as_f64().unwrap_or(0.0) as f32 / 1000.0,
                    tok: n("input_tokens")
                        .saturating_add(n("cache_creation_input_tokens"))
                        .saturating_add(n("output_tokens")),
                    cached: n("cache_read_input_tokens"),
                    usd,
                },
                Ev::Done,
            ]);
        }
        ("prompt_suggestion", _) => {
            let x = sv(&e, "suggestion");
            if x.trim().is_empty() {
                return Ok(vec![]);
            }
            Ev::Suggest(x.trim().to_string())
        }
        ("rate_limit_event", _) => {
            let i = &e["rate_limit_info"];
            let pct = |v: &Value| v["utilization"].as_f64().map(|u| (u * 100.0) as f32);
            let w = &i["unifiedWindows"];
            let (h5, d7) = if w.is_object() {
                (pct(&w["five_hour"]), pct(&w["seven_day"]))
            } else {
                match i["rateLimitType"].as_str().unwrap_or("") {
                    "five_hour" => (pct(i), None),
                    "seven_day" => (None, pct(i)),
                    _ => (None, None),
                }
            };
            if h5.is_none() && d7.is_none() {
                return Ok(vec![]);
            }
            Ev::Limits { h5, d7 }
        }
        _ => return Err(e),
    };
    Ok(vec![ev])
}

/// The event that empties the blocks claude gave up, now that what replaces them has arrived.
fn retract(l: &mut Lv) -> Option<Ev> {
    (!l.stale.is_empty()).then(|| Ev::Retract {
        keys: std::mem::take(&mut l.stale),
    })
}

fn mk(name: &str, i: &Value) -> Tool {
    let (k, nm) = match name {
        "Read" | "NotebookRead" => (Tk::Read, "read".to_string()),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => (
            Tk::Edit,
            if name == "Write" {
                "write".into()
            } else {
                "edit".into()
            },
        ),
        "Bash" | "Monitor" => (Tk::Bash, "bash".into()),
        "Grep" | "Glob" | "LSP" => (Tk::Grep, name.to_lowercase()),
        "WebSearch" | "WebFetch" => (Tk::Web, "web".into()),
        "Task" | "Agent" | "Workflow" => (Tk::Task, "agent".into()),
        "mcp__noname__code_agent" => (Tk::Task, "code agent".into()),
        n if n.starts_with("mcp__") => {
            let p: Vec<&str> = n.split("__").collect();
            (
                Tk::Oth,
                p.get(1)
                    .map(|x| x.trim_start_matches("claude_ai_").to_lowercase())
                    .unwrap_or_else(|| "mcp".into()),
            )
        }
        n => (Tk::Oth, n.to_lowercase()),
    };
    let a = match name {
        "Read" | "Edit" | "MultiEdit" | "Write" => rel(&sv(i, "file_path")),
        "NotebookEdit" | "NotebookRead" => rel(&sv(i, "notebook_path")),
        "Bash" => one(&sv(i, "command"), 140),
        "Monitor" => one(&sv(i, "description"), 140),
        "Grep" => {
            let p = sv(i, "path");
            if p.is_empty() {
                sv(i, "pattern")
            } else {
                format!("{}  {}", sv(i, "pattern"), rel(&p))
            }
        }
        "Glob" => sv(i, "pattern"),
        "WebSearch" => sv(i, "query"),
        "WebFetch" => sv(i, "url"),
        "Task" | "Agent" => {
            let ty = sv(i, "subagent_type").to_lowercase();
            let d = sv(i, "description");
            if ty.is_empty() || ty == "general-purpose" {
                d
            } else {
                format!("{ty}: {d}")
            }
        }
        "Skill" => sv(i, "skill"),
        "TodoWrite" => "todos".into(),
        // the plan is shown with its question
        "ExitPlanMode" => String::new(),
        "mcp__noname__code_agent" => one(&sv(i, "task"), 140),
        _ => {
            let s = i.to_string();
            if s == "{}" || s == "null" {
                String::new()
            } else {
                one(&s, 90)
            }
        }
    };
    let mut body = vec![];
    match name {
        "Edit" => {
            for l in sv(i, "old_string").lines() {
                body.push(Ln::D(0, l.into()));
            }
            for l in sv(i, "new_string").lines() {
                body.push(Ln::A(0, l.into()));
            }
        }
        "MultiEdit" => {
            for e in i
                .get("edits")
                .and_then(|x| x.as_array())
                .cloned()
                .unwrap_or_default()
            {
                for l in sv(&e, "old_string").lines() {
                    body.push(Ln::D(0, l.into()));
                }
                for l in sv(&e, "new_string").lines() {
                    body.push(Ln::A(0, l.into()));
                }
            }
        }
        "Write" => {
            for l in sv(i, "content").lines().take(40) {
                body.push(Ln::A(0, l.into()));
            }
        }
        _ => {}
    }
    let sum = if k == Tk::Edit {
        let ad = body.iter().filter(|x| matches!(x, Ln::A(..))).count();
        let de = body.iter().filter(|x| matches!(x, Ln::D(..))).count();
        format!("+{ad} -{de}")
    } else {
        String::new()
    };
    Tool {
        k,
        nm: one(&nm, 40),
        a,
        sum,
        body,
        st: St::Run,
        t0: 0,
        t1: 0,
    }
}

pub(crate) fn pdir_pub(cwd: &str) -> String {
    pdir(cwd)
}

fn pdir(cwd: &str) -> String {
    format!("{}/projects/{}", claude_dir(), esc(cwd))
}

/// How much of the end of a transcript is read for prompts a dead claude did not report.
const TAIL: u64 = 16 << 20;

/// The last `max` bytes of the file `p`, from the first whole line in them on.
fn tail(p: &str, max: u64) -> io::Result<String> {
    use std::io::{Read, Seek};
    let mut f = std::fs::File::open(p)?;
    // one byte earlier, to see whether the cut falls between two lines
    let from = f.metadata()?.len().saturating_sub(max.saturating_add(1));
    f.seek(io::SeekFrom::Start(from))?;
    let mut b = Vec::new();
    f.read_to_end(&mut b)?;
    let at = if from == 0 {
        0
    } else {
        b.iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |i| i + 1)
    };
    Ok(String::from_utf8_lossy(&b[at..]).into_owned())
}

fn esc(cwd: &str) -> String {
    let u: Vec<u16> = cwd.encode_utf16().collect();
    let e: String = u
        .iter()
        .map(|&c| match char::from_u32(c as u32) {
            Some(c) if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect();
    if e.len() <= 200 {
        return e;
    }
    let h = u.iter().fold(0i32, |h, &c| {
        (h << 5).wrapping_sub(h).wrapping_add(c as i32)
    });
    format!("{}-{}", &e[..200], b36((h as i64).unsigned_abs()))
}

fn b36(mut n: u64) -> String {
    let d = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut o = vec![];
    loop {
        o.push(d[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    o.reverse();
    String::from_utf8(o).unwrap_or_default()
}

/// Up to 50 older sessions in the project folder `dir`, newest first, as (id, title, details) where the details are age, message count and git branch. The current session `cur` is left out.
/// Only as many files as the list needs are read: a folder can hold gigabytes of old sessions.
/// Each one is read when the iterator gets to it.
fn past(
    dir: &std::path::Path,
    cur: &str,
) -> Result<impl Iterator<Item = (String, String, String)> + use<>, String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => Some(rd),
        // a folder nobody has chatted in yet
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!(
                "the sessions could not be listed: {}  ·  check {}",
                crate::sys::why(&e),
                crate::shown_path(&dir.to_string_lossy())
            ));
        }
    };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.path(), e))
        .filter(|(p, _)| p.extension().is_some_and(|x| x == "jsonl"))
        // unreadable mtimes cannot be ordered, so such a file is skipped
        .filter_map(|(p, e)| Some((e.metadata().ok()?.modified().ok()?, p)))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let now = std::time::SystemTime::now();
    let cur = cur.to_string();
    let rows = files
        .into_iter()
        .filter_map(move |(m, p)| {
            let id = p.file_stem()?.to_string_lossy().to_string();
            if id == cur {
                return None;
            }
            // lint-allow(swallowed-error): an unreadable session file is left out of the list
            let (title, n, br) = summary(&transcript_text(&p).ok()?)?;
            let age = super::age(now.duration_since(m).map_or(0, |d| d.as_secs()));
            let mut meta = format!("{age}  ·  {n} messages");
            if !br.is_empty() {
                meta += &format!("  ·  {br}");
            }
            let title = match crate::proj::of_session(&id) {
                Some(p) => format!("[{p}] {title}"),
                None => title,
            };
            Some((id, one(&title, 120), meta))
        })
        .take(50);
    Ok(rows)
}

/// Title, message count and git branch of the session log `f`, or `None` when nothing in it makes a title.
fn summary(f: &str) -> Option<(String, usize, String)> {
    let (mut first, mut ct, mut at, mut sm, mut br) = (
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    );
    let mut n = 0usize;
    for l in f.lines() {
        if !(l.contains("\"type\":\"user\"")
            || l.contains("\"type\":\"assistant\"")
            || l.contains("title\"")
            || l.contains("\"summary\""))
        {
            continue;
        }
        // lint-allow(swallowed-error): a line that is not JSON is not an event, skip it
        let Ok(o) = serde_json::from_str::<Value>(l) else {
            continue;
        };
        match o["type"].as_str().unwrap_or("") {
            "custom-title" => ct = sv(&o, "customTitle"),
            "ai-title" => at = sv(&o, "aiTitle"),
            "summary" => sm = sv(&o, "summary"),
            "assistant" if o["isSidechain"] != true => n += 1,
            "user" if o["isSidechain"] != true && o["isMeta"] != true => {
                let c = &o["message"]["content"];
                let t = match c {
                    Value::String(t) => t.clone(),
                    Value::Array(a) => a
                        .iter()
                        .filter(|x| x["type"] == "text")
                        .filter_map(|x| x["text"].as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                };
                if t.is_empty() || wrapped(&t) || t.starts_with("[Request") {
                    continue;
                }
                n += 1;
                if first.is_empty() {
                    first = t;
                }
                let b = sv(&o, "gitBranch");
                if !b.is_empty() && b != "HEAD" {
                    br = b;
                }
            }
            _ => {}
        }
    }
    let title = [ct, at, sm, first]
        .into_iter()
        .find(|x| !x.trim().is_empty())
        .unwrap_or_default();
    (!title.is_empty()).then_some((title, n, br))
}

fn newest(cwd: &str) -> Option<String> {
    let mut v: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(pdir(cwd))
        // lint-allow(swallowed-error): a project folder that cannot be read has no sessions to resume
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            Some((
                e.metadata().ok()?.modified().ok()?,
                e.path().file_stem()?.to_string_lossy().to_string(),
            ))
        })
        .collect();
    v.sort();
    v.pop().map(|x| x.1)
}

/// What denied a tool call, from the reason `r` Claude Code gives.
fn denier(r: &str) -> &str {
    match r {
        "rule" | "subcommandResults" => "one of your rules  ·  /permissions shows them",
        "mode" => "the permission mode  ·  shift+tab changes it",
        "hook" => "a hook  ·  /hooks shows them",
        "classifier" => "auto mode",
        _ => r,
    }
}

/// Why the turn that ended with the result `e` failed; an end the user asked for (`cut`) is none.
fn rerr(e: &Value, cut: bool) -> Option<String> {
    let st = sv(e, "subtype");
    if cut && st == "error_during_execution" {
        return None;
    }
    let es: Vec<String> = e["errors"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| x.to_string())
                })
                // notes for the developers of Claude Code
                .filter(|x| !x.trim().is_empty() && !x.starts_with("[ede_diagnostic]"))
                .collect()
        })
        .unwrap_or_default();
    if es.is_empty() && st == "error_during_execution" {
        return Some("the answer broke off  ·  send the message again".into());
    }
    let kind = st.strip_prefix("error_").unwrap_or(&st).replace('_', " ");
    if !es.is_empty() {
        Some(format!("{kind}: {}", one(&es.join("; "), 300)))
    } else if st.starts_with("error") || e["is_error"] == true {
        Some(if kind.is_empty() {
            "error".into()
        } else {
            kind
        })
    } else {
        None
    }
}

/// What a permission question about tool `name` shows: its whole command or input, nothing cut.
fn request(name: &str, i: &Value) -> String {
    let t = mk(name, i);
    let cmd = sv(i, "command");
    let shell = matches!(name, "Bash" | "PowerShell" | "Monitor");
    // the description is only words about the command; anything else changes what runs
    let only = i
        .as_object()
        .is_some_and(|o| o.keys().all(|k| k == "command" || k == "description"));
    let a = match name {
        _ if shell && !cmd.is_empty() && i["dangerouslyDisableSandbox"] == true => {
            format!("{cmd}  (runs outside the sandbox)")
        }
        _ if !cmd.is_empty() && (shell || only) => cmd,
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "NotebookRead" | "Grep"
        | "Glob" | "WebSearch" | "WebFetch" | "Task" | "Agent" => t.a,
        "Skill" => format!("{} {}", sv(i, "skill"), sv(i, "args")),
        _ if t.a.is_empty() => t.a,
        _ => i.to_string(),
    };
    // the short name of an MCP tool is its server, the tool itself counts here
    let tool = name
        .strip_prefix("mcp__")
        .and_then(|n| n.split_once("__"))
        .map(|n| n.1);
    [Some(t.nm.as_str()), tool, Some(a.trim())]
        .into_iter()
        .flatten()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("  ")
}

/// The permission suggestions `s` that "always allow" accepts, in words.
fn grants(s: &Value) -> Vec<String> {
    let list = |x: &Value, k: &str| x[k].as_array().cloned().unwrap_or_default();
    let mut o = vec![];
    for x in s.as_array().into_iter().flatten() {
        let ty = sv(x, "type");
        let what: Vec<String> = match ty.as_str() {
            "addRules" | "replaceRules" | "removeRules" => list(x, "rules")
                .iter()
                .map(|r| {
                    let (tool, c) = (sv(r, "toolName"), sv(r, "ruleContent"));
                    let rule = if c.is_empty() {
                        tool
                    } else {
                        format!("{tool}({c})")
                    };
                    let how = match ty.as_str() {
                        "addRules" => String::new(),
                        "replaceRules" => "replaces the rules with ".into(),
                        _ => "removes the rule ".into(),
                    };
                    match sv(x, "behavior").as_str() {
                        "" | "allow" => format!("{how}{rule}"),
                        b => format!("{how}{b} {rule}"),
                    }
                })
                .collect(),
            "setMode" => {
                let m = sv(x, "mode");
                let i = PM.iter().position(|p| *p == m);
                vec![format!(
                    "mode {}",
                    i.map_or(m.as_str(), |i| crate::MODES[i])
                )]
            }
            "addDirectories" | "removeDirectories" => list(x, "directories")
                .iter()
                .filter_map(|d| d.as_str())
                .map(|d| {
                    if ty == "addDirectories" {
                        format!("folder {d}")
                    } else {
                        format!("removes the folder {d}")
                    }
                })
                .collect(),
            _ => vec![x.to_string()],
        };
        let to = match sv(x, "destination").as_str() {
            "" => String::new(),
            "session" => "  ·  for this session".into(),
            "localSettings" => "  ·  saved for you in this project".into(),
            "projectSettings" => "  ·  saved in this project".into(),
            "userSettings" => "  ·  saved for all projects".into(),
            d => format!("  ·  {d}"),
        };
        o.extend(what.into_iter().map(|w| w + &to));
    }
    if o.is_empty() {
        o.push("only this one, Claude has no rule for it".into());
    }
    o
}

/// Whether `t` is something Claude Code put into the chat in the user's name, inside a tag of its own.
fn wrapped(t: &str) -> bool {
    let Some(r) = t.trim_start().strip_prefix('<') else {
        return false;
    };
    let n = r
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .unwrap_or(r.len());
    matches!(
        &r[..n],
        "artifact-deleted"
            | "bash-input"
            | "bash-stderr"
            | "bash-stdout"
            | "channel"
            | "command-args"
            | "command-message"
            | "command-name"
            | "cross-session-message"
            | "ide_opened_file"
            | "ide_selection"
            | "local-command-caveat"
            | "local-command-stderr"
            | "local-command-stdout"
            | "new-diagnostics"
            | "system-reminder"
            | "task-notification"
            | "teammate-message"
            | "tick"
            | "user-memory-input"
            | "user-prompt-submit-hook"
    )
}

pub(crate) fn rtext(c: &Value) -> String {
    match c.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

impl App {
    /// Builds an `App` that uses the default engine: a long-lived `claude` process. `args` are passed on to `claude`.
    ///
    /// # Errors
    ///
    /// Returns an error when the current folder cannot be read or when the `claude` program cannot be started.
    pub fn live(args: Vec<String>) -> io::Result<App> {
        let mut a = App::new();
        a.bs.clear();
        a.todo.clear();
        a.ctx = -1.0;
        a.h5 = -1.0;
        a.d7 = -1.0;
        a.mname = "…".into();
        a.effs = String::new();
        a.cwd = rel(&std::env::current_dir()?.to_string_lossy());
        a.bgw = std::fs::read_to_string(crate::bgfile())
            // lint-allow(swallowed-error): no background file simply means no background is set
            .ok()
            .and_then(|x| crate::bg::canon(&x))
            .filter(|k| crate::bg::exists(k));
        a.brq = Some(crate::job(crate::sys::branch));
        let mut args = args;
        if let Some(i) = flag_mode(&args) {
            a.mode = i;
        } else if !args.iter().any(|x| x.starts_with("--permission-mode"))
            && let Some(i) = crate::defmode().filter(|i| *i > 0)
        {
            args.extend(["--permission-mode".into(), PM[i].into()]);
            a.mode = i;
        }
        if !args
            .iter()
            .any(|x| x == "--effort" || x.starts_with("--effort="))
            && let Some(e) = crate::defeff()
        {
            args.extend(["--effort".into(), e.into()]);
            a.effs = e.into();
        }
        let (ch, inp, rx) = spawn(&args).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    e.kind(),
                    "claude not found, install Claude Code first: https://claude.com/claude-code",
                )
            } else {
                e
            }
        })?;
        a.en = Some(Box::new(Lv {
            inp,
            deaf: false,
            int: None,
            felled: false,
            rx,
            ch,
            rid: 0,
            sm: HashMap::new(),
            g: 0,
            streamed: String::new(),
            blocks: vec![],
            stale: vec![],
            areq: None,
            pq: VecDeque::new(),
            dead: false,
            ld: String::new(),
            lb: 0,
            load: None,
            sid: String::new(),
            args,
            brx: None,
            bch: None,
            uid: HashMap::new(),
            asked: vec![],
            pm: vec![],
            effort_asked: vec![],
            #[cfg(unix)]
            held: vec![],
            rwp: None,
            rc: false,
            c0: 0.0,
            cmds: vec![],
            cms: vec![],
            #[cfg(unix)]
            cs: None,
            #[cfg(unix)]
            unseen: false,
            cre: false,
        }));
        a.ctrl("init", init());
        let ar = clr(&a.en).map(|l| l.args.clone()).unwrap_or_default();
        let cwd = std::env::current_dir()?.to_string_lossy().to_string();
        let rid = if let Some(v) = fval(&ar, &["-r", "--resume"]) {
            Some(v).filter(|v| !v.is_empty())
        } else if fval(&ar, &["-c", "--continue"]).is_some() {
            newest(&cwd)
        } else {
            None
        };
        if let Some(id) = rid {
            if let Some(l) = cl(&mut a.en) {
                l.sid = id.clone();
            }
            a.load(&id, &cwd);
            if let Some(p) = crate::proj::of_session(&id) {
                a.setproj(&p);
            }
        }
        a.ctrl("use", json!({"subtype": "get_usage"}));
        a.ctrl("ctx", json!({"subtype": "get_context_usage"}));
        Ok(a)
    }

    /// The slash commands for the command menu as (name, description) pairs: those reported by the Claude session when known, else a built-in list, plus noname's own commands.
    pub fn cmds(&self) -> Vec<(String, String)> {
        let mut v = match clr(&self.en) {
            Some(l) if !l.cmds.is_empty() => l.cmds.clone(),
            _ if self.is_engine() => self.ecmds(),
            _ => CMDS
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        v.retain(|x| x.0 != "theme");
        #[cfg(feature = "voice")]
        {
            v.retain(|x| x.0 != "voice");
            v.push((
                "voice".into(),
                "dictate: whisper or parakeet, runs on this machine".into(),
            ));
        }
        if self.claude() {
            for (a, b) in CMDS
                .iter()
                .filter(|c| matches!(c.0, "status" | "config" | "usage" | "stats"))
                .chain(&crate::own::OWN)
            {
                if !v.iter().any(|x| x.0 == *a) {
                    v.push((a.to_string(), b.to_string()));
                }
            }
            let learned = TTY.lock().map(|t| t.clone()).unwrap_or_default();
            let tty = TTY0
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .chain(learned.into_iter().map(|a| (a, String::new())));
            for (a, b) in tty {
                if !v.iter().any(|x| x.0 == a) {
                    v.push((
                        a,
                        format!("{b} · opens Claude Code")
                            .trim_start_matches(" · ")
                            .to_string(),
                    ));
                }
            }
        }
        v.retain(|x| x.0 != "phone");
        if crate::phone::available() {
            v.push((
                "phone".into(),
                "talk on the phone, the text lands in this input (off to stop)".into(),
            ));
        }
        for (a, b) in [
            ("rewind", "go back to one of your messages"),
            ("export", "copy the chat or save it as Markdown"),
        ] {
            if !v.iter().any(|x| x.0 == a) {
                v.push((a.into(), b.into()));
            }
        }
        v.push(("noname".into(), "noname settings".into()));
        v.retain(|x| x.0 != "code");
        v.push(("code".into(), "open the code editor".into()));
        if cfg!(unix) && self.claude() {
            v.push((
                "codemode".into(),
                format!(
                    "Claude Code Code Mode for this session, now {}",
                    if codemode() { "on" } else { "off" }
                ),
            ));
        }
        v.push((
            "default-permission".into(),
            "permission mode new sessions start in".into(),
        ));
        v.push((
            "theme".into(),
            crate::pal::all()
                .iter()
                .map(|t| t.name)
                .collect::<Vec<_>>()
                .join(" "),
        ));
        v.push(("background".into(), crate::bg::LIST.into()));
        v.retain(|x| x.0 != "resume");
        if self.claude() || self.en.as_ref().is_some_and(|e| e.lists_sessions()) {
            v.push((
                "resume".into(),
                "pick an older session in this folder".into(),
            ));
        }
        v.retain(|x| x.0 != "copy");
        v.push((
            "copy".into(),
            "copy the last answer  ·  /copy code for the last code block".into(),
        ));
        for (c, d) in [
            ("model", "pick a model"),
            ("effort", "pick the effort level"),
            ("tasks", "background shells, monitors, agents and workflows"),
            ("mcp", "mcp servers: reconnect, enable or disable"),
            ("diff", "all changes in this workspace"),
            ("rename", "name this session"),
            (
                "remote-control",
                "continue this session from claude.ai or the app  ·  /rc",
            ),
            ("project", "project of this chat, shown in the window title"),
            (
                "clear-folder",
                "folder that /clear moves session files to (see /noname)",
            ),
        ] {
            if self.claude() || matches!(c, "model" | "project" | "clear-folder") {
                v.retain(|x| x.0 != c);
                v.push((c.into(), d.into()));
            }
        }
        if self.claude() {
            v.retain(|x| x.0 != "profile");
            v.push((
                "profile".into(),
                format!(
                    "claude config folder, before the first message  ·  now {}",
                    profile().as_deref().unwrap_or("default")
                ),
            ));
        }
        v
    }

    /// Whether messages go to a Claude Code session with Code Mode on.
    pub fn code_on(&self) -> bool {
        self.claude() && codemode()
    }

    fn send(&mut self, v: Value) {
        if let Some(l) = cl(&mut self.en) {
            l.send(&v);
        }
    }

    /// Fills the Status, Config and Stats tabs of the open settings panel from what Claude answered so far.
    pub(crate) fn spages(&mut self) {
        if self.pk.as_ref().is_none_or(|k| k.kind != 5) {
            return;
        }
        let sid = clr(&self.en).map(|l| l.sid.clone()).unwrap_or_default();
        let model = if self.mname.is_empty() || self.mname == "…" {
            String::new()
        } else {
            self.mname.clone()
        };
        let mode = MODES.get(self.mode).copied().unwrap_or("");
        let here = crate::usage::Here {
            sid: &sid,
            cwd: &self.cwd,
            model: &model,
            effort: &self.effs,
            mode,
        };
        let status = crate::usage::status_lines(&self.cinfo, &self.cset, &self.cmcp, &here);
        let config = crate::usage::config_lines(&self.cset);
        let (today, _) = stats_day();
        let (range, view) = self.pk.as_ref().map_or((0, 0), |k| (k.range, k.view));
        let stats = self.pk.as_ref().map_or(vec![], |k| {
            if k.st.is_null() && self.sts.is_some() {
                vec![('m', "loading…".into())]
            } else {
                crate::usage::stats_lines(&k.st, today, mnm, range, view)
            }
        });
        if let Some(k) = &mut self.pk {
            k.pages[0] = status;
            k.pages[1] = config;
            k.pages[3] = stats;
        }
    }

    fn ctrl(&mut self, tag: &str, req: Value) {
        if let Some(l) = cl(&mut self.en) {
            l.ctrl(tag, req);
        }
    }

    pub(crate) fn lcmd(&mut self, r: &str) {
        let (c, arg) = r.split_once(' ').unwrap_or((r, ""));
        if !self.listed(c) && self.owncmd(c, arg) {
            return;
        }
        match c {
            "btw" if arg.trim().is_empty() => self.toast("/btw needs a question"),
            "btw" => self.lbtw(&self.expand(arg.trim())),
            #[cfg(unix)]
            "codemode" => self.lcode(arg),
            "clear" | "new" => {
                let args: Vec<String> = clr(&self.en).map(|l| fresh(&l.args)).unwrap_or_default();
                let old = self.session_id();
                let n = App::live(args);
                if let Err(e) = &n {
                    self.fail(format!(
                        "/clear did not work: {}  ·  the old session goes on",
                        crate::sys::why(e)
                    ));
                }
                if let Ok(mut n) = n {
                    n.tc = self.t;
                    // this drops the previous state and so ends its claude, which the sweep waits for: nothing
                    // may write to the files while they are moved or deleted
                    self.adopt(n);
                    if !old.is_empty() {
                        self.swr = crate::sweep::start(&old);
                    }
                }
            }
            "model" if self.pickmodel(arg.trim()).is_some() => {
                // switch right here, so the name on screen changes at once instead of at the next turn
                let v = self.pickmodel(arg.trim()).unwrap_or_default();
                self.setmodel(&v);
            }
            "effort" if arg.trim().is_empty() => self.effortpicker(),
            "effort" => self.seteffort(arg.trim()),
            "mcp" if arg.is_empty() => {
                self.ctrl("mcs", json!({"subtype": "mcp_status"}));
                self.pk = Some(Pk {
                    kind: 2,
                    title: "mcp".into(),
                    ..Default::default()
                });
            }
            "usage" | "cost" | "stats" | "status" | "config" | "settings" if arg.is_empty() => {
                self.ctrl("usg", json!({"subtype": "get_usage"}));
                self.ctrl("get", json!({"subtype": "get_settings"}));
                self.ctrl("smc", json!({"subtype": "mcp_status"}));
                let tab = crate::usage::tab_of(c);
                let mut pages = vec![vec![]; crate::usage::TABS.len()];
                pages[2] = vec![('m', "loading…".into())];
                self.pk = Some(Pk {
                    kind: 5,
                    title: "settings".into(),
                    tab,
                    pages,
                    ..Default::default()
                });
                // read once per opening of the panel; a scan still running from the last opening is reused
                if self.sts.is_none() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        // a failed send means this window was cleared or closed: nothing is left to show it
                        let _ = tx.send(stats_scan());
                    });
                    self.sts = Some(rx);
                }
                self.spages();
            }
            "diff" if arg.is_empty() => {
                self.ctrl("dif", json!({"subtype": "get_workspace_diff"}));
                self.pk = Some(Pk {
                    kind: 3,
                    title: "diff".into(),
                    ..Default::default()
                });
            }
            #[cfg(unix)]
            "rename" if !arg.trim().is_empty() && self.code_on() => self.cmslash(r),
            "rename" if !arg.trim().is_empty() => {
                let t = arg.trim().to_string();
                self.ctrl(
                    "ren",
                    json!({"subtype": "rename_session", "title": t, "source": "host"}),
                );
                self.stitle = t;
            }
            "permissions" | "allowed-tools" => self.prmopen(0, None),
            "add-dir" => self.prmopen(crate::perms::FOLDERS, Some(arg)),
            "remote-control" | "rc" if self.claude() => {
                let on = match arg.trim() {
                    "on" => true,
                    "off" => false,
                    _ => !clr(&self.en).is_some_and(|l| l.rc),
                };
                self.toast(if on {
                    "remote control  connecting…"
                } else {
                    "remote control  off"
                });
                if !on && let Some(l) = cl(&mut self.en) {
                    l.rc = false;
                }
                self.ctrl(
                    if on { "rcn" } else { "rcf" },
                    json!({"subtype": "remote_control", "enabled": on}),
                );
            }
            "quit" | "exit" => self.leave(),
            "profile" => self.lprofile(arg),
            "resume" | "continue" if arg.is_empty() => {
                let cwd = std::env::current_dir()
                    .map(|d| d.to_string_lossy().to_string())
                    .unwrap_or_default();
                let (dir, cur) = (std::path::PathBuf::from(pdir(&cwd)), self.session_id());
                self.rsopen(move || past(&dir, &cur));
            }
            "resume" => {
                self.lresume(arg.trim());
            }
            "help" if arg.is_empty() => self
                .bs
                .push(B::Sys(format!("{}  ·  / lists the commands", crate::HELP))),
            x if self.code_on() && self.unknown(x) => {
                let hint = near(x, self.cmds().iter().map(|c| c.0.as_str()))
                    .map(|n| format!("  ·  did you mean /{n}?"))
                    .unwrap_or_default();
                self.bs.push(B::Sys(format!("unknown command  /{x}{hint}")));
            }
            x if needs_tty(x) || (self.code_on() && self.headless_lacks(x)) => {
                if self.busy {
                    self.toast(format!(
                        "/{x} opens Claude Code, try again when the turn is done"
                    ));
                } else {
                    self.leaveask(r.to_string());
                }
            }
            #[cfg(unix)]
            _ if self.code_on() => self.cmslash(r),
            _ => {
                if !self.revive() {
                    return;
                }
                if !self.busy {
                    self.t0 = self.t;
                }
                self.bs.push(B::Sys(format!("/{r}")));
                if self.busy {
                    self.tq = Some((self.bs.len(), self.d7));
                } else {
                    self.tb = self.bs.len();
                    self.w0 = self.d7;
                    self.tq = None;
                }
                self.busy = true;
                self.sendcmd(r);
            }
        }
    }

    /// Opens the `/permissions` window on list `tab`, with `new` as the start of a new rule.
    fn prmopen(&mut self, tab: usize, new: Option<&str>) {
        // the window shows no rules of a project that cannot be found
        let cwd = std::env::current_dir().unwrap_or_default();
        let mut p = crate::perms::Panel::open(tab, &cwd, std::path::Path::new(&claude_dir()));
        if let Some(t) = new {
            p.add(t.trim());
        }
        self.prm = Some(p);
    }

    /// Sends `/r` to Claude with the pasted text and the images its tokens stand for.
    fn sendcmd(&mut self, r: &str) {
        let (text, imgs) = (self.expand(&format!("/{r}")), self.pics(r));
        let (mode, effort) = (self.mode, self.effs.clone());
        let p = crate::engine::Prompt {
            text: &text,
            imgs: &imgs,
            mode,
            t: self.t,
            effort: &effort,
        };
        if let Some(e) = &mut self.en
            && let Err(m) = e.send(&p)
        {
            self.fail(format!("the command was not sent: {m}"));
        }
    }

    /// Whether `c` is no command at all: `claude -p` did not list it, and it is neither an
    /// interactive-only Claude Code command nor one of noname's. In Code Mode such a typo would
    /// otherwise open visible Claude Code just to say "Unknown command".
    fn unknown(&self, c: &str) -> bool {
        self.headless_lacks(c) && !needs_tty(c) && !self.cmds().iter().any(|x| x.0 == c)
    }

    /// Whether `claude -p` did not list `c` among its commands. In Code Mode the hidden pty gives no
    /// "isn't available" notice, so such commands go to visible Claude Code instead.
    fn headless_lacks(&self, c: &str) -> bool {
        clr(&self.en).is_some_and(|l| !l.cmds.is_empty() && !l.cmds.iter().any(|x| x.0 == c))
    }

    /// Stops the engine before interactive Claude Code takes the terminal to run `/cmd`, so only
    /// one process writes the session. Returns the arguments for it: the session to resume (when
    /// it has a transcript), the model and the permission mode of this session. Returns `None` and
    /// keeps the engine when the folder is not `trusted` by Claude Code: it would stop at its trust
    /// question, which the user has to answer in Claude Code itself.
    pub(crate) fn lhandoff(&mut self, cmd: &str, trusted: bool) -> Option<Vec<String>> {
        if !trusted {
            self.bs.push(B::Sys(format!(
                "/{cmd} opens Claude Code, which does not trust this folder yet. Run `claude` here once and trust the folder, then try again."
            )));
            return None;
        }
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        self.busy = false;
        self.sb = None;
        let mode = PM[self.mode];
        let byp = self.bypok();
        let Some(l) = cl(&mut self.en) else {
            return Some(vec![]);
        };
        #[cfg(unix)]
        {
            l.cs = None;
        }
        bury(&mut l.ch, || ());
        l.dead = true;
        l.areq = None;
        l.pq.clear();
        if l.sid.is_empty()
            || !std::path::Path::new(&format!("{}/{}.jsonl", pdir(&cwd), l.sid)).exists()
        {
            l.sid.clear();
        }
        let mut a = vec![];
        if !l.sid.is_empty() {
            a.extend(["--resume".to_string(), l.sid.clone()]);
        }
        if let Some(m) = fval(&l.args, &["--model"]).filter(|v| !v.is_empty()) {
            a.extend(["--model".to_string(), m]);
        }
        if byp {
            a.push("--allow-dangerously-skip-permissions".into());
        }
        a.extend(["--permission-mode".to_string(), mode.to_string()]);
        Some(a)
    }

    /// Starts claude again in the same session, so it reads its login and settings again.
    pub(crate) fn anew(&mut self) {
        if let Some(sid) = self.begun() {
            // a command may have changed the session, so the chat is read again
            self.lresume(&sid);
            return;
        }
        if let Some(l) = cl(&mut self.en) {
            l.sid.clear();
        }
        if let Err(e) = self.respawn() {
            self.fail(format!(
                "claude did not start: {}  ·  check that `claude` runs in a terminal",
                crate::sys::why(&e)
            ));
        }
    }

    /// The id of this session, when claude has something to resume under it: it writes the file with the
    /// first message it takes in.
    fn begun(&self) -> Option<String> {
        let sid = Some(self.session_id()).filter(|x| !x.is_empty())?;
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        // a session from another worktree has its file elsewhere, but it has answers
        (self.bs.iter().any(|b| matches!(b, B::T(_)))
            || std::path::Path::new(&format!("{}/{sid}.jsonl", pdir(&cwd))).exists())
        .then_some(sid)
    }

    /// Restarts the engine after interactive Claude Code ran `/cmd`, so a new login or setting applies.
    pub(crate) fn lback(&mut self, cmd: &str, r: io::Result<String>) {
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let to = r.as_ref().ok().and_then(|o| {
            moved(o, &self.session_id(), |id| {
                std::path::Path::new(&format!("{}/{id}.jsonl", pdir(&cwd))).exists()
            })
        });
        if let (Some(id), Some(l)) = (&to, cl(&mut self.en)) {
            l.sid = id.clone();
        }
        self.anew();
        match r {
            Ok(o) => {
                self.bs.push(B::Sys(format!("/{cmd} ran in Claude Code")));
                if !o.trim().is_empty() {
                    self.bs.push(B::T(o));
                }
            }
            Err(e) => self.fail(format!(
                "/{cmd} did not run: Claude Code could not start ({})  ·  check that `claude` runs in a terminal",
                crate::sys::why(&e)
            )),
        }
    }

    fn lbtw(&mut self, q: &str) {
        let sid = clr(&self.en).map(|l| l.sid.clone()).unwrap_or_default();
        let args = clr(&self.en).map(|l| l.args.as_slice()).unwrap_or_default();
        let mut c = Command::new(crate::sys::bin("claude"));
        c.args(btw_args(args, &sid, codemode(), q));
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        tokenv(&mut c);
        guard(&mut c);
        let mut ch = match c.spawn() {
            Ok(ch) => ch,
            Err(e) => {
                let why = match e.kind() {
                    io::ErrorKind::NotFound => "claude was not found".into(),
                    _ => crate::sys::why(&e),
                };
                self.fail(format!(
                    "/btw did not work: {why}  ·  install Claude Code, or check that `claude` runs in a terminal"
                ));
                return;
            }
        };
        track(&ch);
        let rx = rd(ch.stdout.take().expect("stdout is piped above"));
        if let Some(l) = cl(&mut self.en) {
            if let Some(mut o) = l.bch.take() {
                bury(&mut o, || ());
            }
            l.brx = Some(rx);
            l.bch = Some(ch);
        }
        self.btw = Some(Btw {
            q: q.into(),
            a: String::new(),
            full: String::new(),
            fin: false,
        });
    }

    /// Whether nothing went to the engine yet: no message, no engine command and no resumed session.
    pub(crate) fn unsent(&self) -> bool {
        !self.busy
            && clr(&self.en).is_some_and(|l| !resumes(&l.args))
            && !self
                .bs
                .iter()
                .any(|b| matches!(b, B::U(..)) || matches!(b, B::Sys(x) if x.starts_with('/')))
    }

    /// Active profile name for the footer; `None` for the default folder or another engine.
    pub fn prof(&self) -> Option<String> {
        clr(&self.en).and(profile())
    }

    /// `/profile [name]`: restarts Claude with the config folder `~/.claude-<name>`, creating it when missing.
    /// Without a name it opens the picker. Refused once the session has started.
    pub(crate) fn lprofile(&mut self, arg: &str) {
        if !self.unsent() {
            self.toast("profile can only be changed before the first message");
            return;
        }
        if arg.trim().is_empty() {
            self.profpicker();
            return;
        }
        let Ok(n) = profname(arg) else {
            self.toast("profile names use letters, digits, - and _");
            return;
        };
        if let Some(n) = &n
            && let Err(e) = std::fs::create_dir_all(profdir(n))
        {
            self.fail(format!(
                "the profile was not created: {}  ·  check {}",
                crate::sys::why(&e),
                crate::shown_path(&profdir(n))
            ));
            return;
        }
        setprofile(n.clone());
        self.lcmd("clear");
        self.toast(format!("profile  {}", n.as_deref().unwrap_or("default")));
    }

    /// Opens the profile picker: the default folder and every `~/.claude-<name>`.
    pub(crate) fn profpicker(&mut self) {
        let cur = profile().unwrap_or_else(|| "default".into());
        let home = crate::sys::home();
        let items: Vec<(String, String, String)> = std::iter::once("default".to_string())
            .chain(profiles())
            .map(|n| {
                let d = if n == "default" {
                    format!("{home}/.claude")
                } else {
                    profdir(&n)
                };
                (n.clone(), rel(&d), n)
            })
            .collect();
        let sel = items.iter().position(|x| x.2 == cur).unwrap_or(0);
        self.pk = Some(crate::Pk {
            kind: 6,
            title: "profile  ·  /profile <name> makes a new one".into(),
            items,
            sel,
            ..Default::default()
        });
    }

    /// Goes to the session `id`, or says why that did not work and gives false.
    pub(crate) fn lresume(&mut self, id: &str) -> bool {
        if self.is_engine() {
            self.ecmd(&format!("resume {id}"));
            return true;
        }
        let mut o: Vec<String> = clr(&self.en).map(|l| fresh(&l.args)).unwrap_or_default();
        o.extend(["--resume".into(), id.to_string()]);
        match App::live(o) {
            Ok(n) => {
                self.adopt(n);
                true
            }
            Err(e) => {
                self.fail(format!(
                    "the session could not be resumed: {}",
                    crate::sys::why(&e)
                ));
                false
            }
        }
    }

    /// Whether this session was started in bypass mode, which is what lets Shift+Tab reach it.
    pub(crate) fn bypok(&self) -> bool {
        // lmode rewrites the args, so the first sight of bypass is remembered
        BYP.load(std::sync::atomic::Ordering::Relaxed)
            || crate::defmode() == Some(4)
            || clr(&self.en).is_some_and(|l| {
                l.args.iter().any(|x| {
                    x == "--dangerously-skip-permissions"
                        || x == "--allow-dangerously-skip-permissions"
                        || x == "--permission-mode=bypassPermissions"
                }) || l
                    .args
                    .windows(2)
                    .any(|w| w[0] == "--permission-mode" && w[1] == "bypassPermissions")
            })
    }

    /// Switches to permission mode `i` and tells the engine.
    pub(crate) fn lmode(&mut self, i: usize) {
        let old = std::mem::replace(&mut self.mode, i);
        self.tm = self.t.max(1);
        if let Some(e) = &mut self.en {
            e.set_mode(self.mode);
        }
        let m = PM[self.mode];
        if self.bypok() {
            BYP.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(l) = cl(&mut self.en) {
            l.args = with_mode(&l.args, m);
            l.cre = true;
        }
        self.ctrl("pm", json!({"subtype": "set_permission_mode", "mode": m}));
        if let Some(l) = cl(&mut self.en) {
            l.pm.push((format!("pm-{}", l.rid), old));
        }
    }

    /// Claude answered mode change `id`: with `err` it refused, so the mode before it counts again.
    fn pmdone(&mut self, id: &str, err: Option<&str>) {
        let Some(l) = cl(&mut self.en) else { return };
        let Some(i) = l.pm.iter().position(|x| x.0 == id) else {
            return;
        };
        let (_, old) = l.pm.remove(i);
        let Some(err) = err else { return };
        if let Some(x) = l.pm.get_mut(i) {
            x.1 = old;
            return;
        }
        l.args = with_mode(&l.args, PM[old]);
        self.mode = old;
        self.tm = self.t.max(1);
        self.bs.push(B::Sys(format!(
            "still in mode {}  ·  {}",
            crate::MODES[old],
            one(err, 200)
        )));
    }

    /// Restarts the engine when it stopped; returns whether it can take a prompt now.
    pub(crate) fn revive(&mut self) -> bool {
        if self.en.as_mut().is_none_or(|e| e.alive()) {
            return true;
        }
        if self.respawn().is_err() || self.en.as_mut().is_some_and(|e| !e.alive()) {
            self.fail(
                "claude is not running and could not be restarted  ·  check that `claude` runs in a terminal",
            );
            return false;
        }
        true
    }

    /// Starts the headless claude again on the current session. The chat and everything else on screen
    /// stay as they are.
    fn respawn(&mut self) -> io::Result<()> {
        let Some(l) = cl(&mut self.en) else {
            return Ok(());
        };
        let mut a = fresh(&l.args);
        if !l.sid.is_empty() {
            a.extend(["--resume".into(), l.sid.clone()]);
        }
        let (ch, inp, rx) = spawn(&a)?;
        bury(&mut l.ch, || ());
        (l.ch, l.inp, l.rx) = (ch, inp, rx);
        l.deaf = false;
        (l.int, l.felled) = (None, false);
        l.args = a;
        l.ld = l.sid.clone();
        #[cfg(unix)]
        {
            l.unseen = false;
        }
        l.dead = false;
        l.areq = None;
        l.stale.clear();
        l.pq.clear();
        l.pm.clear();
        l.rwp = None;
        self.lgone("stopped: claude was restarted");
        if let Some(B::Ask(a)) = self.ask.take().and_then(|i| self.bs.get_mut(i)) {
            a.ans = Some('w');
        }
        self.qa = None;
        self.sb = None;
        self.cinfo = Value::Null;
        self.ctrl("init", init());
        Ok(())
    }

    pub(crate) fn lgone(&mut self, why: &str) {
        let ids: Vec<String> = clr(&self.en)
            .map(|l| l.cms.iter().map(|c| c.tid.clone()).collect())
            .unwrap_or_default();
        for id in &ids {
            self.cmend(id, why.to_string(), /* err = */ true);
        }
        let now = self.t.max(1);
        for t in self.tasks.iter_mut().filter(|t| t.st == 0) {
            t.st = 3;
            t.t1 = now;
        }
    }

    pub(crate) fn lqa(&mut self, q: Qa, ok: bool) {
        if q.plan {
            let a = self.expand(q.ans.first().map_or("", |x| &x.1));
            let m = match a.as_str() {
                "yes, auto mode" => Some(3),
                "yes, accept edits" => Some(1),
                "yes, approve edits" => Some(0),
                "yes, bypass permissions" => Some(4),
                _ => None,
            };
            let r = match m {
                Some(i) if ok => {
                    self.mode = i;
                    self.tm = self.t.max(1);
                    if let Some(l) = cl(&mut self.en) {
                        l.args = with_mode(&l.args, PM[i]);
                    }
                    json!({"behavior": "allow", "updatedInput": q.inp, "updatedPermissions": [{"type": "setMode", "mode": PM[i], "destination": "session"}]})
                }
                _ if ok && a != "no, keep planning" => {
                    json!({"behavior": "deny", "message": format!("The user wants to keep planning: {a}")})
                }
                _ => json!({"behavior": "deny", "message": "The user wants to keep planning."}),
            };
            self.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": q.id, "response": r}}));
            self.lnext();
            return;
        }
        let r = if ok {
            let mut inp = q.inp.clone();
            let m: serde_json::Map<String, Value> = q
                .ans
                .iter()
                .map(|(a, b)| (a.clone(), json!(self.expand(b))))
                .collect();
            inp["answers"] = Value::Object(m);
            json!({"behavior": "allow", "updatedInput": inp})
        } else {
            json!({"behavior": "deny", "message": "The user dismissed the question."})
        };
        self.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": q.id, "response": r}}));
        self.lnext();
    }

    /// Handles one raw event Claude's [`Engine::poll`] picked up, in the order it was read.
    pub(crate) fn claude_ev(&mut self, x: ClaudeEv) {
        match x {
            ClaudeEv::Line(e) => self.ev(e),
            ClaudeEv::Btw(e) => self.bev(e),
            ClaudeEv::Agent(tid, n, e) => self.cmev(tid, n, e),
            #[cfg(unix)]
            ClaudeEv::Code(e) => self.csev(e),
        }
    }

    #[cfg(unix)]
    fn cmslash(&mut self, r: &str) {
        if let Some(c) = clr(&self.en).and_then(|l| l.cs.as_ref())
            && c.busy
        {
            self.toast("code mode is busy, try again when the turn is done");
            return;
        }
        self.bs.push(B::Sys(format!("/{r}")));
        self.cmsend(&noimg(&self.expand(&format!("/{r}"))), &self.pics(r));
    }

    /// Takes messages that no claude has got yet out of the chat and puts them back into the input, before
    /// their session goes away. Gives whether there were any.
    pub(crate) fn unheld(&mut self) -> bool {
        #[cfg(unix)]
        let mut n = cl(&mut self.en).map_or(0, |l| {
            let v = std::mem::take(&mut l.held);
            v.iter().filter(|h| !l.iscmd(&h.0)).count()
        });
        #[cfg(not(unix))]
        let mut n = 0;
        let mut v = VecDeque::new();
        while n > 0
            && let Some(i) = self.bs.iter().rposition(|b| matches!(b, B::U(..)))
            && let B::U(t, _) = self.bs.remove(i)
        {
            v.push_front(t);
            n -= 1;
        }
        if v.is_empty() {
            return false;
        }
        if !self.inp.is_empty() {
            v.push_back(self.inp.clone());
        }
        self.setinp(Vec::from(v).join("\n"));
        true
    }

    /// Puts the messages back into the input that an esc took out of a turn without an answer.
    #[cfg(unix)]
    pub(crate) fn takeback(&mut self) {
        let Some(l) = cl(&mut self.en) else { return };
        let Some(c) = &mut l.cs else { return };
        let back = std::mem::take(&mut c.back);
        if back.is_empty() {
            return;
        }
        // a command is no message in the chat, so its own text goes back
        let cmds: Vec<String> = back.iter().filter(|t| l.iscmd(t)).cloned().collect();
        l.held
            .splice(0..0, back.into_iter().map(|t| (t, Default::default())));
        let found = self.unheld();
        if !found && cmds.is_empty() {
            return;
        }
        if !cmds.is_empty() {
            let own = std::mem::take(&mut self.inp);
            let all: Vec<String> = cmds.into_iter().chain(Some(own)).collect();
            self.setinp(all.join("\n").trim_end().to_string());
        }
        self.bs.push(B::Sys(
            "the message that waited is back in the input".into(),
        ));
    }

    #[cfg(unix)]
    fn cmsend(&mut self, txt: &str, im: &[(&'static str, Vec<u8>)]) {
        if !self.busy {
            self.t0 = self.t;
        }
        self.tb = self.bs.len();
        self.w0 = self.d7;
        let (mode, effs) = (self.mode, self.effs.clone());
        let Some(l) = cl(&mut self.en) else { return };
        match l.code_send(txt, im, mode, &effs) {
            Ok(()) => {
                self.busy = true;
                self.sb = None;
            }
            Err(m) => self.fail(m),
        }
    }

    /// Shows one event of the Code Mode session.
    #[cfg(unix)]
    fn csev(&mut self, e: crate::cm::Se) {
        match e {
            crate::cm::Se::Begin => self.begin(),
            crate::cm::Se::Ev(v) => {
                if v["type"] == "assistant" {
                    for c in v["message"]["content"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                    {
                        match c["type"].as_str().unwrap_or("") {
                            "text" if !sv(&c, "text").trim().is_empty() => {
                                self.bs.push(B::T(sv(&c, "text")))
                            }
                            "thinking" if !sv(&c, "thinking").trim().is_empty() => {
                                self.bs.push(B::Th(sv(&c, "thinking")))
                            }
                            _ => {}
                        }
                    }
                }
                // the text is on screen now, `translate` must not add it again
                if let Some(l) = cl(&mut self.en) {
                    l.streamed = sv(&v["message"], "id");
                }
                self.ev(v);
            }
            crate::cm::Se::Said(u, t) => {
                if let Some(l) = cl(&mut self.en) {
                    l.said(&u, &t);
                }
            }
            crate::cm::Se::Done(mut v) => {
                v["type"] = "result".into();
                v["result"] = "".into();
                self.ev(v);
                if clr(&self.en).is_some_and(|l| l.holds()) {
                    self.cmsend("", &[]);
                } else if clr(&self.en)
                    .and_then(|l| l.cs.as_ref())
                    .is_some_and(|c| c.busy)
                {
                    // the next queued message runs now
                    self.busy = true;
                    self.t0 = self.t;
                }
            }
            crate::cm::Se::Out(t) => self
                .bs
                .push(B::T(format!("```\n{}\n```", t.replace("```", "'''")))),
            crate::cm::Se::Ask(m) => self.cask(m),
            crate::cm::Se::Raw(t) => self.bs.push(B::Sys(format!(
                "code mode is asking for permission, answer with the option number or n:\n{t}"
            ))),
            crate::cm::Se::Gone => self.cgone(),
            crate::cm::Se::Back => {
                self.busy = false;
                self.sb = None;
                self.takeback();
            }
            crate::cm::Se::Fail(m) => {
                self.cgone();
                if let Some(l) = cl(&mut self.en) {
                    l.cs = None;
                }
                self.busy = false;
                self.sb = None;
                self.fail(m);
                self.waits();
            }
        }
    }

    /// Opens the question `m` of the Code Mode session. A command it asks permission for goes into the chat.
    #[cfg(unix)]
    fn cask(&mut self, m: crate::cm::Menu) {
        if !m.what.is_empty() {
            self.bs.push(B::Ask(Ask {
                cmd: m.what,
                ans: None,
                grant: vec![],
            }));
        }
        let n = m.opts.len();
        self.qa = Some(Qa {
            id: format!("code{}", self.t),
            inp: Value::Null,
            qs: vec![Qq {
                q: m.q,
                h: m.head,
                opts: m.opts,
                multi: m.ticks.is_some(),
            }],
            i: 0,
            sel: 0,
            pick: m.ticks.unwrap_or_else(|| vec![false; n]),
            ans: vec![],
            plan: false,
            code: true,
            other: m.text,
        });
    }

    /// Closes the open question `q` of the Code Mode session and answers it there.
    #[cfg(unix)]
    pub(crate) fn cdone(&mut self, q: Qa, ok: bool) {
        let c = &q.qs[0];
        let said = q.ans.first().map_or("", |a| a.1.as_str());
        let mut picks = vec![q.sel];
        let mut text = String::new();
        if c.multi || q.sel == c.opts.len() {
            picks = (0..c.opts.len()).filter(|&i| q.pick[i]).collect();
            let all: Vec<&str> = picks.iter().map(|&i| c.opts[i].0.as_str()).collect();
            if q.sel == c.opts.len() {
                let t = said.strip_prefix(&all.join(", ")).unwrap_or(said);
                text = self.expand(t.trim_start_matches(", "));
            } else if picks.is_empty() {
                picks = vec![q.sel];
            }
        }
        if let Some(s) = cl(&mut self.en).and_then(|l| l.cs.as_mut())
            && s.ask
        {
            if ok {
                s.answer(&picks, &text);
            } else {
                s.key("n");
            }
        }
        let no = !ok || said.starts_with("No");
        if let Some(a) = self.bs.iter_mut().rev().find_map(waits) {
            a.ans = Some(if no { 'n' } else { 'y' });
        } else if ok {
            self.bs.push(B::Qa(c.q.clone(), said.to_string()));
        } else {
            self.bs.push(B::Sys("question dismissed".into()));
        }
        // only Claude Code's own questions switch it: one Claude asks can offer the same words
        let own = ok && !q.other && c.h == "permission";
        let to = said
            .strip_prefix("Yes, and switch to ")
            .filter(|_| own)
            .unwrap_or_default();
        let modes = [
            ("default", 0),
            ("accept edits", 1),
            ("plan", 2),
            ("auto", 3),
        ];
        if let Some(&(_, m)) = modes.iter().find(|m| to.starts_with(m.0)) {
            self.mode = m;
            self.tm = self.t.max(1);
            if let Some(l) = cl(&mut self.en) {
                l.args = with_mode(&l.args, PM[m]);
            }
        }
    }

    /// Closes the open question of the Code Mode session, which no longer waits for an answer.
    #[cfg(unix)]
    fn cgone(&mut self) {
        if self.qa.take_if(|q| q.code).is_none() {
            return;
        }
        if let Some(a) = self.bs.iter_mut().rev().find_map(waits) {
            a.ans = Some('w');
        }
        self.bs.push(B::Sys("question withdrawn".into()));
    }

    #[cfg(unix)]
    pub(crate) fn lcode(&mut self, arg: &str) {
        let on = match arg.trim() {
            "on" => true,
            "off" => false,
            _ => !codemode(),
        };
        if on && !codemode() && self.busy {
            // the session would run in two claudes at once
            self.toast("a turn is running, /codemode again when it is done");
            return;
        }
        setcodemode(on);
        if !on {
            self.cgone();
            if let Some(id) = cl(&mut self.en).and_then(Lv::endcode) {
                let cut = std::mem::take(&mut self.busy);
                let cwd = std::env::current_dir()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                // a first message interrupted early enough left no session behind to go on with
                let ran = std::path::Path::new(&format!("{}/{id}.jsonl", pdir(&cwd))).exists();
                if let Some(l) = cl(&mut self.en) {
                    l.sid = if ran { id } else { String::new() };
                }
                if cut {
                    self.waits();
                }
                if ran && let Err(e) = self.respawn() {
                    self.fail(format!(
                        "claude did not start: {}  ·  check that `claude` runs in a terminal",
                        crate::sys::why(&e)
                    ));
                    return;
                }
            }
        }
        self.toast(if on {
            "code mode  on"
        } else {
            "code mode  off"
        });
    }

    fn creq(&mut self, e: &Value) {
        let r = &e["request"];
        if sv(r, "tool_name") == "AskUserQuestion" {
            let qs: Vec<Qq> = r["input"]["questions"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|x| Qq {
                    q: sv(x, "question"),
                    h: sv(x, "header"),
                    opts: x["options"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|o| (sv(o, "label"), sv(o, "description")))
                        .collect(),
                    multi: x["multiSelect"] == true,
                })
                .collect();
            let id = sv(e, "request_id");
            if qs.is_empty() {
                self.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "allow", "updatedInput": r["input"].clone()}}}));
            } else {
                let n = qs[0].opts.len();
                self.qa = Some(Qa {
                    id,
                    inp: r["input"].clone(),
                    qs,
                    i: 0,
                    sel: 0,
                    pick: vec![false; n],
                    ans: vec![],
                    plan: false,
                    code: false,
                    other: true,
                });
            }
        } else if sv(r, "tool_name") == "ExitPlanMode" {
            let plan = sv(&r["input"], "plan");
            if !plan.trim().is_empty() {
                self.bs.push(B::T(plan.trim().to_string()));
            }
            let opts = vec![
                (
                    "yes, auto mode".to_string(),
                    "Claude works on its own, the classifier checks risky steps".to_string(),
                ),
                (
                    "yes, accept edits".to_string(),
                    "edits go through, commands still ask".to_string(),
                ),
                (
                    "yes, approve edits".to_string(),
                    "you approve each edit and command".to_string(),
                ),
                (
                    "yes, bypass permissions".to_string(),
                    "no questions at all".to_string(),
                ),
                ("no, keep planning".to_string(), String::new()),
            ];
            let id = sv(e, "request_id");
            self.qa = Some(Qa {
                id,
                inp: r["input"].clone(),
                qs: vec![Qq {
                    q: "Ready to code?".into(),
                    h: "plan".into(),
                    opts,
                    multi: false,
                }],
                i: 0,
                sel: 0,
                pick: vec![false; 5],
                ans: vec![],
                plan: true,
                code: false,
                other: true,
            });
        } else {
            let name = sv(r, "tool_name");
            let grant = grants(&r["permission_suggestions"]);
            self.bs.push(B::Ask(Ask {
                cmd: request(&name, &r["input"]),
                ans: None,
                grant,
            }));
            self.ask = Some(self.bs.len() - 1);
            if let Some(l) = cl(&mut self.en) {
                l.areq = Some((
                    sv(e, "request_id"),
                    r["input"].clone(),
                    r.get("permission_suggestions")
                        .cloned()
                        .unwrap_or(json!([])),
                ));
            }
        }
    }

    fn lnext(&mut self) {
        while self.ask.is_none() && self.qa.is_none() {
            let Some(e) = cl(&mut self.en).and_then(|l| l.pq.pop_front()) else {
                return;
            };
            self.creq(&e);
        }
    }

    fn lcancel(&mut self, id: &str) {
        if let Some(l) = cl(&mut self.en) {
            l.pq.retain(|x| sv(x, "request_id") != id);
        }
        if clr(&self.en)
            .and_then(|l| l.areq.as_ref())
            .is_some_and(|a| a.0 == id)
        {
            if let Some(l) = cl(&mut self.en) {
                l.areq = None;
            }
            if let Some(i) = self.ask.take()
                && let Some(B::Ask(a)) = self.bs.get_mut(i)
            {
                a.ans = Some('w');
            }
        }
        if self.qa.as_ref().is_some_and(|q| q.id == id) {
            self.qa = None;
            self.bs.push(B::Sys("question withdrawn".into()));
        }
        self.lnext();
    }

    fn mres(&mut self, rid: &str, m: Value) {
        self.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {"mcp_response": m}}}));
    }

    fn mcp(&mut self, e: &Value) {
        let rid = sv(e, "request_id");
        let r = &e["request"];
        let m = &r["message"];
        let mid = m.get("id").cloned().unwrap_or(json!(0));
        let ok = |v: Value| json!({"jsonrpc": "2.0", "id": mid.clone(), "result": v});
        if sv(r, "server_name") != crate::cm::SRV {
            self.mres(&rid, json!({"jsonrpc": "2.0", "id": mid.clone(), "error": {"code": -32601, "message": "unknown server"}}));
            return;
        }
        match sv(m, "method").as_str() {
            "initialize" => {
                let pv = m["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
                self.mres(&rid, ok(json!({"protocolVersion": pv, "capabilities": {"tools": {}}, "serverInfo": {"name": crate::cm::SRV, "version": env!("CARGO_PKG_VERSION")}})));
            }
            "tools/list" => self.mres(&rid, ok(json!({"tools": crate::cm::tools()}))),
            "tools/call" => self.cmcall(rid, mid, &m["params"]),
            "notifications/cancelled" => {
                let q = m["params"]["requestId"].clone();
                let gone: Vec<String> = clr(&self.en)
                    .map(|l| l.cms.iter().filter(|c| c.mid == q).map(|c| c.tid.clone()).collect())
                    .unwrap_or_default();
                if let Some(l) = cl(&mut self.en) {
                    l.cms.retain(|c| c.mid != q);
                }
                let now = self.t.max(1);
                for t in self.tasks.iter_mut().filter(|t| gone.contains(&t.id)) {
                    t.st = 3;
                    t.t1 = now;
                }
                self.mres(&rid, json!({"jsonrpc": "2.0", "id": 0, "result": {}}));
            }
            x if x.starts_with("notifications/") => self.mres(&rid, json!({"jsonrpc": "2.0", "id": 0, "result": {}})),
            _ => self.mres(&rid, json!({"jsonrpc": "2.0", "id": mid.clone(), "error": {"code": -32601, "message": "method not found"}})),
        }
    }

    fn cmcall(&mut self, rid: String, mid: Value, p: &Value) {
        let fail = |t: String| json!({"jsonrpc": "2.0", "id": mid.clone(), "result": {"content": [{"type": "text", "text": t}], "isError": true}});
        if sv(p, "name") != crate::cm::TOOL {
            self.mres(&rid, fail(format!("unknown tool {}", sv(p, "name"))));
            return;
        }
        let task = sv(&p["arguments"], "task");
        if task.trim().is_empty() {
            self.mres(&rid, fail("task is empty".into()));
            return;
        }
        let model = sv(&p["arguments"], "model");
        let mode = match self.mode {
            1 => "acceptEdits",
            3 => "auto",
            4 => "bypassPermissions",
            _ => "default",
        };
        let cwd = std::env::current_dir()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".into());
        let args = clr(&self.en).map_or(&[][..], |l| &l.args);
        let model = Some(model.trim()).filter(|m| !m.is_empty());
        let flags = cm_flags(args, mode, model, None);
        let run = match crate::cm::Run::start(&task, &flags, &cwd) {
            Ok(r) => r,
            Err(e) => {
                self.mres(&rid, fail(format!("could not start the code agent: {e}")));
                return;
            }
        };
        let used: Vec<String> = self
            .tasks
            .iter()
            .filter(|t| t.kind == 4)
            .map(|t| t.tool.clone())
            .collect();
        let tu = self
            .keys
            .iter()
            .filter(|(k, i)| {
                !used.contains(k)
                    && matches!(self.bs.get(**i), Some(B::Tl(t)) if t.nm == "code agent" && t.st == St::Run)
            })
            .max_by_key(|(_, i)| **i)
            .map(|(k, _)| k.clone())
            .unwrap_or_default();
        let tid = format!("cm-{rid}");
        self.tasks.push(Task {
            id: tid.clone(),
            kind: 4,
            desc: one(&task, 200),
            t0: self.t.max(1),
            tool: tu,
            ..Default::default()
        });
        if let Some(l) = cl(&mut self.en) {
            l.cms.push(Cmr { rid, mid, run, tid });
        }
    }

    /// Shows event `e` of code agent run `tid`, which has made `n` tool calls so far.
    fn cmev(&mut self, tid: String, n: u64, e: crate::cm::Ev) {
        let tu = self
            .tasks
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.tool.clone())
            .unwrap_or_default();
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == tid) {
            t.tools = n;
        }
        match e {
            crate::cm::Ev::Act(a) => {
                if tu.is_empty() {
                    if let Some(t) = self.tasks.iter_mut().find(|t| t.id == tid) {
                        t.acts.push(one(&a, 200));
                        if t.acts.len() > 50 {
                            t.acts.remove(0);
                        }
                        t.last = one(&a, 200);
                    }
                } else {
                    self.subact(&tu, a);
                }
            }
            crate::cm::Ev::Done(x) => self.cmend(&tid, x, /* err = */ false),
            crate::cm::Ev::Fail(x) => self.cmend(&tid, x, /* err = */ true),
        }
    }

    fn cmend(&mut self, tid: &str, x: String, err: bool) {
        let Some(c) = cl(&mut self.en).and_then(|l| {
            let i = l.cms.iter().position(|c| c.tid == tid)?;
            Some(l.cms.remove(i))
        }) else {
            return;
        };
        let now = self.t.max(1);
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == tid) {
            t.st = if err { 2 } else { 1 };
            t.t1 = now;
            t.last = one(x.lines().next().unwrap_or(""), 200);
            t.out = x.clone();
        }
        let m = json!({"jsonrpc": "2.0", "id": c.mid, "result": {"content": [{"type": "text", "text": x}], "isError": err}});
        self.mres(&c.rid, m);
    }

    fn bev(&mut self, e: Value) {
        // esc may have closed the window already, the ended claude still has to be waited for
        if e["type"] == "_eof"
            && let Some(mut c) = cl(&mut self.en).and_then(|l| l.bch.take())
        {
            bury(&mut c, || ());
        }
        let Some(b) = &mut self.btw else { return };
        match e["type"].as_str().unwrap_or("") {
            "stream_event" => {
                let d = &e["event"]["delta"];
                if d["type"] == "text_delta" {
                    b.full.push_str(d["text"].as_str().unwrap_or(""));
                }
            }
            "result" => {
                if b.full.is_empty() {
                    b.full = e["result"].as_str().unwrap_or("(no answer)").to_string();
                }
                b.fin = true;
            }
            "_eof" => {
                if b.full.is_empty() {
                    b.full = "no answer: claude stopped before it said anything  ·  try /btw again"
                        .into();
                }
                b.fin = true;
            }
            _ => {}
        }
    }

    fn ev(&mut self, e: Value) {
        // a message typed during the turn: Claude runs it next
        let typed = e["type"] == "result" && self.tq.is_some();
        let r = match cl(&mut self.en) {
            Some(l) => translate(l, e),
            None => Err(e),
        };
        match r {
            Ok(evs) => {
                for x in evs {
                    self.apply(x);
                }
                // it has not named that message yet, so it still has to run
                if typed && let Some(l) = cl(&mut self.en) {
                    l.reread();
                    let at: Vec<usize> = l.waiting().collect();
                    if !at.is_empty() {
                        self.sink(at);
                        self.begin();
                    }
                }
            }
            Err(e) => self.lev(e),
        }
    }

    /// Handles the Claude events [`translate`] leaves to `App`: they read or change more of it
    /// than chat blocks.
    fn lev(&mut self, e: Value) {
        let ty = e["type"].as_str().unwrap_or("").to_string();
        match ty.as_str() {
            "system" if e["subtype"] == "init" => {
                let sid = sv(&e, "session_id");
                let cwd = sv(&e, "cwd");
                let (rs, ld, lb, reads) = clr(&self.en)
                    .map(|l| {
                        (
                            resumes(&l.args) && !l.args.iter().any(|x| x == "--fork-session"),
                            l.ld.clone(),
                            l.lb,
                            l.load.is_some(),
                        )
                    })
                    .unwrap_or_default();
                if let Some(l) = cl(&mut self.en) {
                    l.sid = sid.clone();
                }
                if !self.proj.is_empty() {
                    crate::proj::save_session(&sid, &self.proj);
                }
                if rs && !sid.is_empty() && ld != sid {
                    let ok = std::path::Path::new(&format!("{}/{sid}.jsonl", pdir(&cwd))).exists();
                    if ok && (ld.is_empty() || reads) {
                        self.load(&sid, &cwd);
                    } else if ok && self.bs.len() == lb {
                        self.bs.clear();
                        self.keys.clear();
                        if let Some(l) = cl(&mut self.en) {
                            l.uid.clear();
                        }
                        self.load(&sid, &cwd);
                    }
                }
                if let Some(l) = cl(&mut self.en) {
                    l.ld = sid.clone();
                }
                let m = sv(&e, "model");
                if let Some(i) = MID_ALL.iter().position(|x| m.starts_with(x.0)) {
                    self.model = i;
                }
                self.mname = mnm(&m);
                let pm = sv(&e, "permissionMode");
                if let Some(i) = PM.iter().position(|x| *x == pm) {
                    self.mode = i;
                }
            }
            // claude switches the mode itself, to plan for one. While a switch of ours has no
            // answer yet, the line may still name the mode before it
            "system" if e["subtype"] == "status" => {
                let pm = sv(&e, "permissionMode");
                let byp = self.bypok();
                if let Some(i) = PM.iter().position(|x| *x == pm)
                    && i != self.mode
                    && let Some(l) = cl(&mut self.en)
                    && l.pm.is_empty()
                {
                    if byp {
                        BYP.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    l.args = with_mode(&l.args, PM[i]);
                    self.mode = i;
                    self.tm = self.t.max(1);
                }
            }
            "assistant" if e["local_command_outcome"]["kind"] == "unavailable_headless" => {
                let tb = self.tb;
                let c = self
                    .bs
                    .iter()
                    .skip(tb.saturating_sub(1))
                    .rev()
                    .find_map(|b| match b {
                        B::Sys(x) => x.strip_prefix('/').map(str::to_string),
                        _ => None,
                    });
                if let Some(c) = c {
                    learn_tty(c.split(' ').next().unwrap_or(""));
                    self.leaveask(c);
                }
            }
            "user" => {
                let c = &e["message"]["content"];
                let txt = c.is_string()
                    || c.as_array()
                        .is_some_and(|a| a.iter().any(|x| x["type"] == "text"));
                let t = rtext(&e["message"]);
                let u = sv(&e, "uuid");
                // a message typed in claude.ai or the app while remote control is on: replayed
                // like our own, but with an origin
                if txt && e["origin"]["kind"] == "human" && e["isSynthetic"] != true {
                    if !t.trim().is_empty() && !wrapped(&t) {
                        self.bs.push(B::U(t, self.clock()));
                        let i = self.bs.len() - 1;
                        if !u.is_empty()
                            && let Some(l) = cl(&mut self.en)
                        {
                            l.uid.insert(i, u);
                        }
                    }
                } else if txt
                    && !u.is_empty()
                    && let Some(l) = cl(&mut self.en)
                {
                    let mut at = l.said(&u, &t);
                    // taken in the middle of a turn: what stands below was said before it
                    if let Some(&i) = at.first()
                        && self
                            .bs
                            .iter()
                            .skip(i)
                            .any(|b| matches!(b, B::T(_) | B::Th(_) | B::Tl(_)))
                    {
                        at.extend(l.waiting().filter(|&w| w > i));
                        self.sink(at);
                    }
                }
                if let Some(a) = e["message"]["content"].as_array() {
                    for c in a.clone() {
                        if c["type"] == "tool_result" {
                            self.apply(tool_result(&c, &e["tool_use_result"]));
                        }
                    }
                }
            }
            "control_request" => {
                let r = &e["request"];
                if r["subtype"] == "mcp_message" {
                    self.mcp(&e);
                } else if r["subtype"] == "can_use_tool" {
                    if self.ask.is_some() || self.qa.is_some() {
                        if let Some(l) = cl(&mut self.en) {
                            l.pq.push_back(e.clone());
                        }
                    } else {
                        self.creq(&e);
                    }
                } else {
                    let id = sv(&e, "request_id");
                    self.send(json!({"type": "control_response", "response": {"subtype": "error", "request_id": id, "error": "unsupported"}}));
                }
            }
            "control_cancel_request" => self.lcancel(&sv(&e, "request_id")),
            "control_response" => {
                let r = &e["response"];
                let id = sv(r, "request_id");
                let p = &r["response"];
                if id.starts_with("init") {
                    self.cinfo = p.clone();
                    if let (Some(l), Some(cs)) = (cl(&mut self.en), p["commands"].as_array()) {
                        l.cmds = cs
                            .iter()
                            .map(|c| (sv(c, "name"), one(&sv(c, "description"), 60)))
                            .collect();
                    }
                    let ar = clr(&self.en).map(|l| l.args.clone()).unwrap_or_default();
                    let want = fval(&ar, &["--model"])
                        .filter(|x| !x.is_empty())
                        .unwrap_or_else(|| "default".into());
                    if let Some(ms) = p["models"].as_array() {
                        let v: Vec<(String, String, String, Vec<String>)> = ms
                            .iter()
                            .filter(|m| m["disabled"] != true)
                            .map(|m| {
                                (
                                    sv(m, "value"),
                                    sv(m, "displayName"),
                                    sv(m, "description"),
                                    m["supportedEffortLevels"]
                                        .as_array()
                                        .cloned()
                                        .unwrap_or_default()
                                        .iter()
                                        .filter_map(|x| x.as_str().map(str::to_string))
                                        .collect(),
                                )
                            })
                            .collect();
                        if !v.is_empty() {
                            let mut v = v;
                            for (id, d) in MID_ALL.iter() {
                                if !v.iter().any(|m| m.0 == *id || m.1 == *d) {
                                    v.push((
                                        id.to_string(),
                                        d.to_string(),
                                        String::new(),
                                        EFF.iter().map(|x| x.to_string()).collect(),
                                    ));
                                }
                            }
                            self.models = v;
                        }
                        let m = ms
                            .iter()
                            .find(|m| sv(m, "value") == want)
                            .map(|m| sv(m, "resolvedModel"))
                            .filter(|x| !x.is_empty())
                            .unwrap_or(want.clone());
                        if self.mname == "…" {
                            self.mname = mnm(&m);
                            if let Some(i) = MID_ALL.iter().position(|x| m.starts_with(x.0)) {
                                self.model = i;
                            }
                        }
                    }
                    let pm = sv(p, "current_permission_mode");
                    if let Some(i) = PM.iter().position(|x| *x == pm) {
                        self.mode = i;
                    }
                    self.syncset();
                } else if id.starts_with("pm-") {
                    let err = (r["subtype"] == "error").then(|| sv(r, "error"));
                    self.pmdone(&id, err.as_deref());
                } else if id.starts_with("mdl-") {
                    self.syncset();
                } else if id.starts_with("eff-") {
                    let err = (r["subtype"] == "error").then(|| sv(r, "error"));
                    self.effort_answered(&id, err.as_deref());
                    self.syncset();
                } else if id.starts_with("smc-") {
                    self.cmcp = p.clone();
                    self.spages();
                } else if id.starts_with("get-") {
                    if p.is_object() {
                        self.cset = p.clone();
                    }
                    let ap = &p["applied"];
                    let ef = sv(ap, "effort");
                    if !ef.is_empty() {
                        self.effs = ef;
                    }
                    let m = sv(ap, "model");
                    if m.starts_with("claude-") {
                        if let Some(i) = MID_ALL.iter().position(|x| m.starts_with(x.0)) {
                            self.model = i;
                        }
                        self.mname = mnm(&m);
                    }
                    self.spages();
                } else if id.starts_with("rwf") {
                    let n = p["filesChanged"]
                        .as_array()
                        .map(|x| x.len())
                        .or_else(|| p["files_changed"].as_array().map(|x| x.len()));
                    let conv = cl(&mut self.en)
                        .and_then(|l| l.rwp.take())
                        .filter(|w| w.1)
                        .map(|w| w.0);
                    match (n, conv) {
                        (_, Some(_)) if r["subtype"] == "error" => self.fail(format!(
                            "files not restored, so the conversation stays too: {}. Rewind only the conversation to go on without the files.",
                            sv(r, "error").trim_end_matches('.')
                        )),
                        (_, Some(i)) => self.rconv(i),
                        (Some(n), None) => self.toast(format!("restored {n} files")),
                        (None, None) if r["subtype"] == "error" => {
                            self.fail(format!(
                                "files not restored: {}  ·  restore them with git or by hand",
                                one(&sv(r, "error"), 200)
                            ))
                        }
                        (None, None) => self.toast("files restored"),
                    }
                } else if let Some(r) = id.strip_prefix("tko") {
                    let i: usize = r
                        .split('-')
                        .next()
                        .and_then(|x| x.parse().ok())
                        .unwrap_or(usize::MAX);
                    let o = p["output"]
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| {
                            p.as_object().and_then(|m| {
                                m.values().find_map(|v| v.as_str().map(str::to_string))
                            })
                        })
                        .unwrap_or_default();
                    if let Some(t) = self.tasks.get_mut(i) {
                        t.out = strip(&o);
                    }
                } else if id.starts_with("fsg") {
                    self.fsug = p["suggestions"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|x| sv(x, "path"))
                        .filter(|x| !x.is_empty())
                        .take(12)
                        .collect();
                    self.ms = 0;
                } else if id.starts_with("mcs") {
                    let rows: Vec<(String, String, String)> = p["mcpServers"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|x| {
                            let st = sv(x, "status");
                            let er = sv(x, "error");
                            let n = x["tools"].as_array().map(|t| t.len()).unwrap_or(0);
                            let r = if st == "connected" && n > 0 {
                                format!("{n} tools  connected")
                            } else if !er.is_empty() {
                                format!("{st}  {}", one(&er, 40))
                            } else {
                                st
                            };
                            (sv(x, "name"), r, sv(x, "name"))
                        })
                        .collect();
                    if let Some(k) = &mut self.pk
                        && k.kind == 2
                    {
                        k.sel = k.sel.min(rows.len().saturating_sub(1));
                        k.items = rows;
                    }
                } else if id.starts_with("mcr") || id.starts_with("mct") {
                    if r["subtype"] == "error" {
                        self.fail(format!(
                            "the MCP server did not connect: {}  ·  see /mcp",
                            one(&sv(r, "error"), 200)
                        ));
                    }
                    self.ctrl("mcs", json!({"subtype": "mcp_status"}));
                } else if id.starts_with("dif") {
                    let d = p["diff"].clone();
                    let rows: Vec<(String, String, String)> = d["perFileStats"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|x| {
                            let st = sv(x, "status");
                            let r = if x["isBinary"] == true {
                                "binary".to_string()
                            } else {
                                format!(
                                    "+{} -{}",
                                    x["added"].as_u64().unwrap_or(0),
                                    x["removed"].as_u64().unwrap_or(0)
                                )
                            };
                            let path = sv(x, "path");
                            let label = if x["isUntracked"] == true {
                                format!("{path}  new")
                            } else if !st.is_empty() && st != "modified" {
                                format!("{path}  {st}")
                            } else {
                                path.clone()
                            };
                            (label, r, path)
                        })
                        .collect();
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
                    if r["subtype"] == "error" {
                        self.fail(format!(
                            "the changes could not be listed: {}  ·  check them with git diff",
                            one(&sv(r, "error"), 200)
                        ));
                    }
                    self.diff = Some(d);
                } else if id.starts_with("rcn") {
                    if r["subtype"] == "error" {
                        self.fail(format!(
                            "remote control did not start: {}  ·  try /remote-control again",
                            one(&sv(r, "error"), 200)
                        ));
                    } else {
                        if let Some(l) = cl(&mut self.en) {
                            l.rc = true;
                        }
                        let u = sv(p, "session_url");
                        self.bs.push(B::Sys(if u.is_empty() {
                            "remote control on".into()
                        } else {
                            format!("remote control on  {u}")
                        }));
                        self.toast("remote control  on");
                    }
                } else if id.starts_with("rcf") {
                    if r["subtype"] == "error" {
                        self.fail(format!(
                            "remote control was not switched off: {}  ·  try /remote-control again",
                            one(&sv(r, "error"), 200)
                        ));
                    } else {
                        self.bs.push(B::Sys("remote control off".into()));
                    }
                } else if id.starts_with("stp") {
                    if r["subtype"] == "error" {
                        self.fail(format!(
                            "the task was not stopped: {}  ·  press esc to stop the whole turn",
                            one(&sv(r, "error"), 200)
                        ));
                    }
                } else if id.starts_with("ctx") {
                    let t = p["totalTokens"].as_f64().unwrap_or(0.0);
                    let m = p["maxTokens"].as_f64().unwrap_or(0.0);
                    #[cfg(unix)]
                    let t = clr(&self.en)
                        .and_then(|l| l.cs.as_ref())
                        .filter(|c| c.tok > 0 && codemode())
                        .map_or(t, |c| c.tok as f64);
                    if m > 0.0 {
                        self.ctx = (t / m * 100.0) as f32;
                    }
                } else if id.starts_with("usg") {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    let l = if r["subtype"] == "error" {
                        vec![('r', one(&sv(r, "error"), 80))]
                    } else {
                        crate::usage::lines(p, now)
                    };
                    if let Some(k) = &mut self.pk
                        && k.kind == 5
                    {
                        k.pages[2] = l;
                    }
                    let rl = &p["rate_limits"];
                    if let Some(u) = rl["five_hour"]["utilization"].as_f64() {
                        self.h5 = u as f32;
                    }
                    if let Some(u) = rl["seven_day"]["utilization"].as_f64() {
                        self.d7 = u as f32;
                    }
                } else if id.starts_with("use") {
                    let rl = &p["rate_limits"];
                    if let Some(u) = rl["five_hour"]["utilization"].as_f64() {
                        self.h5 = u as f32;
                    }
                    if let Some(u) = rl["seven_day"]["utilization"].as_f64() {
                        self.d7 = u as f32;
                    }
                }
            }
            "_eof" => {
                self.busy = false;
                let mut lost = 0;
                let mut felled = false;
                let mut status = String::new();
                if let Some(l) = cl(&mut self.en) {
                    // none while it still runs, and then there is nothing to tell
                    if let Ok(Some(s)) = l.ch.try_wait()
                        && !s.success()
                    {
                        status = format!(" ({s})");
                    }
                    bury(&mut l.ch, || ());
                    l.dead = true;
                    l.int = None;
                    felled = l.felled;
                    l.areq = None;
                    l.pq.clear();
                    l.rwp = None;
                    lost = l.unread();
                }
                self.lgone("stopped: the Claude session ended");
                for b in self.bs.iter_mut() {
                    if let B::Tl(t) = b
                        && t.st == St::Run
                    {
                        t.st = St::Err;
                        t.t1 = self.t;
                        t.sum = "interrupted".into();
                    }
                }
                if let Some(i) = self.ask.take()
                    && let Some(B::Ask(a)) = self.bs.get_mut(i)
                {
                    a.ans = Some('w');
                }
                self.qa = None;
                self.sb = None;
                if !felled {
                    self.fail(format!(
                        "claude exited{status}  ·  your next message starts it again"
                    ));
                }
                for l in sv(&e, "stderr").lines() {
                    self.bs.push(B::Sys(one(l, 200)));
                }
                if lost > 0 {
                    self.bs.push(B::Sys(format!(
                        "claude never read the last {}, press up to send {} again",
                        if lost == 1 {
                            "message".into()
                        } else {
                            format!("{lost} messages")
                        },
                        if lost == 1 { "it" } else { "them" }
                    )));
                }
                // a resume claude refused (an unknown id) ends before it answers init; relaunching it would fail the same way
                let sid = self.session_id();
                if self.cinfo.is_null()
                    && !sid.is_empty()
                    && let Some(l) = cl(&mut self.en)
                    && resumes(&l.args)
                {
                    l.sid.clear();
                    self.bs.push(B::Sys(format!(
                        "could not resume {}, the next prompt starts a new session",
                        sid.chars().take(8).collect::<String>()
                    )));
                }
            }
            _ => {}
        }
    }

    /// Reads the older messages of session `sid` on a thread; [`App::lpoll`] shows them.
    fn load(&mut self, sid: &str, cwd: &str) {
        if !crate::sweep::valid(sid) {
            return;
        }
        // what Claude writes from now on comes in as events, so the thread stops at today's end of the file
        let f = std::fs::File::open(format!("{}/{sid}.jsonl", pdir(cwd)))
            .and_then(|f| Ok((f.metadata()?.len(), f)));
        let (n, f) = match f {
            Ok(x) => x,
            // Claude reports a session it does not know itself
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => return self.bs.push(unshown(&e)),
        };
        let pct = Arc::new(AtomicU8::new(0));
        let p = pct.clone();
        let rx = crate::job(move || old(io::BufReader::new(io::Read::take(f, n)), n, &p));
        if let Some(l) = cl(&mut self.en) {
            l.ld = sid.to_string();
            l.load = Some(Load {
                sid: sid.to_string(),
                rx,
                pct,
                t0: Instant::now(),
            });
        }
    }

    /// How much of the resumed session is read in percent, and for how long that goes on, while it does.
    pub fn loading(&self) -> Option<(u8, std::time::Duration)> {
        let l = clr(&self.en)?.load.as_ref()?;
        let pct = l.pct.load(std::sync::atomic::Ordering::Relaxed);
        Some((pct, l.t0.elapsed()))
    }

    /// Gives up reading the older messages.
    pub(crate) fn lskip(&mut self) {
        if cl(&mut self.en).and_then(|l| l.load.take()).is_some() {
            self.bs.push(B::Sys(
                "older messages left out  ·  Claude still knows them, /resume shows them".into(),
            ));
        }
    }

    /// Shows the older messages once they are read, and says when Claude does not take its input.
    pub(crate) fn lpoll(&mut self) {
        let Some(l) = cl(&mut self.en) else { return };
        if l.inp.stuck() != l.deaf {
            l.deaf = !l.deaf;
            if l.deaf {
                self.bs.push(B::Sys(
                    "claude does not take the message in  ·  wait, or press esc to stop it".into(),
                ));
            }
        }
        if self.busy
            && let Some(l) = cl(&mut self.en)
            && l.int.is_some_and(|t| t.elapsed() > ENDS)
        {
            (l.int, l.felled) = (None, true);
            bury(&mut l.ch, || ());
            self.bs.push(B::Sys(
                "claude did not react to esc and is ended  ·  your next message starts it again"
                    .into(),
            ));
        }
        let Some(l) = cl(&mut self.en) else { return };
        let got = match l.load.as_ref().map(|x| x.rx.try_recv()) {
            None | Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                Err(io::Error::other("reading them broke off"))
            }
            Some(Ok(x)) => x,
        };
        let sid = l.load.take().map(|x| x.sid).unwrap_or_default();
        match got {
            Ok(o) => self.above(&sid, o),
            Err(e) => self.bs.push(unshown(&e)),
        }
    }

    /// Moves the prompts at the blocks `at` to the end of the chat, in the order they stand in.
    fn sink(&mut self, mut at: Vec<usize>) {
        let n = self.bs.len();
        at.retain(|&i| matches!(self.bs.get(i), Some(B::U(..))));
        at.sort_unstable();
        at.dedup();
        let stay = n - at.len();
        if at.iter().copied().eq(stay..n) {
            return;
        }
        let (mut up, mut down) = (vec![], vec![]);
        for (i, b) in std::mem::take(&mut self.bs).into_iter().enumerate() {
            if at.contains(&i) { &mut down } else { &mut up }.push(b);
        }
        up.append(&mut down);
        self.bs = up;
        let to = |i: usize| match at.binary_search(&i) {
            Ok(k) => stay + k,
            Err(k) => i - k,
        };
        // the place behind a block goes with that block
        let edge = |i: usize| i.checked_sub(1).map_or(0, |i| to(i) + 1);
        for i in [&mut self.ask, &mut self.sb].into_iter().flatten() {
            *i = to(*i);
        }
        self.keys.values_mut().for_each(|i| *i = to(*i));
        self.tb = edge(self.tb);
        if let Some(q) = &mut self.tq {
            q.0 = edge(q.0);
        }
        self.csel = None;
        if let Some(l) = cl(&mut self.en) {
            l.uid = l.uid.drain().map(|(i, u)| (to(i), u)).collect();
            l.asked.iter_mut().for_each(|a| a.0 = to(a.0));
            if let Some(w) = &mut l.rwp {
                w.0 = to(w.0);
            }
        }
    }

    /// Puts the older messages `o` of session `sid` above what is on screen.
    fn above(&mut self, sid: &str, o: Old) {
        let mut bs = o.bs;
        bs.push(B::Sys(format!("resumed  {}", &sid[..8.min(sid.len())])));
        let k = bs.len();
        bs.append(&mut self.bs);
        self.bs = bs;
        // everything that points at a block moves down with it
        for i in [&mut self.ask, &mut self.sb].into_iter().flatten() {
            *i += k;
        }
        self.keys.values_mut().for_each(|i| *i += k);
        self.tb += k;
        if let Some(q) = &mut self.tq {
            q.0 += k;
        }
        if let Some(r) = &mut self.rw {
            let us = self.bs[..k].iter().filter(|b| matches!(b, B::U(..)));
            r.0 += us.count();
        }
        self.csel = None;
        if self.todo.is_empty() {
            self.todo = o.todo;
        }
        let n = self.bs.len();
        if let Some(l) = cl(&mut self.en) {
            let new = std::mem::replace(&mut l.uid, o.uid);
            l.uid.extend(new.into_iter().map(|(i, u)| (i + k, u)));
            for a in &mut l.asked {
                a.0 += k;
            }
            if let Some(w) = &mut l.rwp {
                w.0 += k;
            }
            l.lb = n;
        }
    }

    pub(crate) fn lrewind(&mut self, i: usize, mode: usize) {
        let u = clr(&self.en).and_then(|l| l.uid.get(&i).cloned());
        let Some(u) = u else {
            self.toast("cannot rewind this message");
            return;
        };
        if self.loading().is_some() {
            self.toast("still reading the older messages, one moment");
            return;
        }
        if mode == 1 {
            self.rconv(i);
            return;
        }
        #[cfg(unix)]
        if let Err(e) = self.uncode() {
            self.fail(format!(
                "rewind did not work: {}  ·  nothing was changed",
                crate::sys::why(&e)
            ));
            return;
        }
        if let Some(l) = cl(&mut self.en) {
            l.rwp = Some((i, mode == 0));
        }
        self.ctrl(
            "rwf",
            json!({"subtype": "rewind_files", "user_message_id": u}),
        );
    }

    /// Ends the Code Mode session and resumes it in the headless claude, the only one that restores files
    /// on request. The next message starts Code Mode again.
    #[cfg(unix)]
    fn uncode(&mut self) -> io::Result<()> {
        // a code session that ended by itself left turns behind too
        if cl(&mut self.en).and_then(Lv::endcode).is_none() {
            return Ok(());
        }
        self.busy = false;
        self.respawn()
    }

    /// Cuts the session off before user message `i`, in the background; [`App::rcut`] goes on from there.
    fn rconv(&mut self, i: usize) {
        let Some(l) = clr(&self.en) else { return };
        let u = l.uid.get(&i).cloned().unwrap_or_default();
        // prompts Claude joined into one message can only go together
        let first = self
            .users()
            .into_iter()
            .find(|k| l.uid.get(k) == Some(&u))
            .unwrap_or(i);
        let sid = l.sid.clone();
        let was = Some(sid.clone()).filter(|s| !s.is_empty());
        let r = crate::job(move || {
            if sid.is_empty() {
                return Ok(None);
            }
            // lint-allow(flattened-error): the toast that shows it is its only reader
            cut(&sid, &u).map(Some).map_err(|e| e.to_string())
        });
        self.rwq = Some((first, 1, was, r));
        self.toast("rewinding...");
    }

    /// Goes on with session `new`, which ends before user message `i`; without one it starts fresh.
    pub(crate) fn rcut(&mut self, i: usize, new: String) {
        let Some(l) = clr(&self.en) else { return };
        let u = l.uid.get(&i).cloned().unwrap_or_default();
        let base = fresh(&l.args);
        let gone: Vec<usize> = self
            .users()
            .into_iter()
            .filter(|k| l.uid.get(k) == Some(&u))
            .collect();
        let mut ex = base.clone();
        if !new.is_empty() {
            ex.extend(["--resume".into(), new.clone()]);
        }
        let (ch, inp, rx) = match spawn(&ex) {
            Ok(x) => x,
            Err(e) => {
                self.fail(format!(
                    "rewind did not work: claude did not start ({})  ·  the chat is as it was",
                    crate::sys::why(&e)
                ));
                return;
            }
        };
        if !new.is_empty() && !self.proj.is_empty() {
            crate::proj::save_session(&new, &self.proj);
        }
        let txt = gone
            .iter()
            .filter_map(|k| match self.bs.get(*k) {
                Some(B::U(t, _)) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let cmds = l.cmds.clone();
        let uid: HashMap<usize, String> = l
            .uid
            .iter()
            .filter(|(k, _)| **k < i)
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        if new.is_empty() {
            self.carry = told(&self.bs[..i]);
        }
        self.lgone("stopped: the conversation was rewound");
        self.en = Some(Box::new(Lv {
            inp,
            deaf: false,
            int: None,
            felled: false,
            rx,
            ch,
            rid: 0,
            sm: HashMap::new(),
            g: 0,
            streamed: String::new(),
            blocks: vec![],
            stale: vec![],
            areq: None,
            pq: VecDeque::new(),
            dead: false,
            ld: new.clone(),
            lb: 0,
            load: None,
            sid: new,
            args: base,
            brx: None,
            bch: None,
            uid,
            asked: vec![],
            pm: vec![],
            effort_asked: vec![],
            #[cfg(unix)]
            held: vec![],
            rwp: None,
            rc: false,
            c0: 0.0,
            cmds,
            cms: vec![],
            #[cfg(unix)]
            cs: None,
            #[cfg(unix)]
            unseen: false,
            cre: false,
        }));
        self.tb = 0;
        self.w0 = -1.0;
        self.tq = None;
        self.keys.clear();
        self.bs.truncate(i);
        self.ask = None;
        self.qa = None;
        self.sb = None;
        self.busy = false;
        self.inp = txt;
        self.cur = self.inp.chars().count();
        self.ctrl("init", init());
        self.toast("rewound");
    }
}

/// The line for older messages that error `e` keeps from being shown.
fn unshown(e: &io::Error) -> B {
    B::Err(format!(
        "the older messages cannot be shown: {}  ·  Claude still knows them",
        crate::sys::why(e)
    ))
}

/// Reads the chat in transcript `r` of `n` bytes and keeps `pct` up to date. It ends early when nobody
/// else holds `pct` any more.
fn old(mut r: impl io::BufRead, n: u64, pct: &Arc<AtomicU8>) -> io::Result<Old> {
    // the tool calls and their results go through the same code as live ones
    let mut a = App::new();
    a.bs.clear();
    a.todo.clear();
    let mut uid = HashMap::new();
    let (mut buf, mut at) = (vec![], 0);
    loop {
        buf.clear();
        let k = r.read_until(b'\n', &mut buf)?;
        if k == 0 || Arc::strong_count(pct) == 1 {
            break;
        }
        at += k as u64;
        let p = (at * 100 / n.max(1)).min(100) as u8;
        pct.store(p, std::sync::atomic::Ordering::Relaxed);
        // lint-allow(swallowed-error): a line that is not JSON is not an event, skip it
        let Ok(o) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        if o["isSidechain"] == true || o["isMeta"] == true || o["isCompactSummary"] == true {
            continue;
        }
        let mut said = |a: &mut App, t: String, u: String| {
            uid.insert(a.bs.len(), u);
            a.bs.push(B::U(t, String::new()));
        };
        if let Some((u, t)) = queued(&o) {
            said(&mut a, t, u);
            continue;
        }
        let c = &o["message"]["content"];
        match o["type"].as_str().unwrap_or("") {
            "system" if o["subtype"] == "compact_boundary" => {
                a.bs.push(B::Sys("conversation compacted".into()))
            }
            "user" => match c {
                Value::String(t) if wrapped(t) => {
                    if let Some(x) = t
                        .split("<command-name>")
                        .nth(1)
                        .and_then(|r| r.split('<').next())
                    {
                        a.bs.push(B::Sys(x.to_string()));
                    }
                }
                Value::String(t) if t.starts_with("[Request interrupted") => {
                    a.bs.push(B::Sys("interrupted".into()))
                }
                Value::String(t) => said(&mut a, t.clone(), sv(&o, "uuid")),
                Value::Array(v) => {
                    for x in v {
                        match x["type"].as_str().unwrap_or("") {
                            "tool_result" => a.apply(tool_result(x, &o["toolUseResult"])),
                            "text" if sv(x, "text").starts_with("[Request interrupted") => {
                                a.bs.push(B::Sys("interrupted".into()))
                            }
                            "text" if !wrapped(&sv(x, "text")) => {
                                said(&mut a, sv(x, "text"), sv(&o, "uuid"))
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            "assistant" => {
                for x in c.as_array().into_iter().flatten() {
                    match x["type"].as_str().unwrap_or("") {
                        "text" => a.bs.push(B::T(sv(x, "text"))),
                        "tool_use" => tool_use(x).into_iter().for_each(|e| a.apply(e)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    for b in a.bs.iter_mut() {
        if let B::Tl(t) = b {
            t.t0 = 0;
            t.t1 = 0;
            if t.st == St::Run {
                t.st = St::Ok;
            }
        }
    }
    Ok(Old {
        bs: a.bs,
        uid,
        todo: a.todo,
    })
}

/// Engine events for tool_use block `c`: the todo list for TodoWrite, then the call itself.
fn tool_use(c: &Value) -> Vec<Ev> {
    let name = sv(c, "name");
    let mut t = mk(&name, &c["input"]);
    let mut v = vec![];
    if name == "TodoWrite"
        && let Some(ts) = c["input"]["todos"].as_array()
    {
        let todo: Vec<(u8, String)> = ts
            .iter()
            .map(|x| {
                let s = match x["status"].as_str().unwrap_or("") {
                    "completed" => 2,
                    "in_progress" => 1,
                    _ => 0,
                };
                (s, sv(x, "content"))
            })
            .collect();
        t.a = format!("{} items", todo.len());
        v.push(Ev::Todo(todo));
    }
    v.push(Ev::Put {
        key: sv(c, "id"),
        tool: t,
    });
    v
}

/// The engine event that fills in the call of tool_result block `c` with metadata `m`.
fn tool_result(c: &Value, m: &Value) -> Ev {
    let (c, m) = (c.clone(), m.clone());
    Ev::Fill {
        key: sv(&c, "tool_use_id"),
        f: Box::new(move |t, now| fin(t, &c, &m, now)),
    }
}

/// Fills in tool call `t` from tool result `c` with metadata `m`.
fn fin(t: &mut Tool, c: &Value, m: &Value, now: u64) {
    let err = c["is_error"] == true;
    let mut txt = rtext(c);
    if t.k == Tk::Bash && txt.is_empty() {
        // a command run from a Code Mode script has its output only in the structured result
        txt = [sv(m, "stdout"), sv(m, "stderr")].join("\n");
    }
    t.t1 = now;
    if t.t0 == 0 {
        t.t0 = now;
    }
    let ls: Vec<&str> = txt.lines().filter(|l| !l.trim().is_empty()).collect();
    if err {
        t.st = St::Err;
        t.sum = one(ls.first().copied().unwrap_or("error"), 48);
        t.body = ls.iter().take(8).map(|l| Ln::P(one(l, 200))).collect();
        return;
    }
    t.st = St::Ok;
    match t.k {
        Tk::Edit => {}
        Tk::Task => {
            if m["status"] == "async_launched" {
                t.sum = "background".into();
                return;
            }
            let n = m["totalToolUseCount"]
                .as_u64()
                .unwrap_or(t.body.iter().filter(|x| matches!(x, Ln::P(_))).count() as u64);
            let mut s = vec![];
            if n > 0 {
                s.push(if n == 1 {
                    "1 tool".to_string()
                } else {
                    format!("{n} tools")
                });
            }
            if let Some(k) = m["totalTokens"].as_u64() {
                s.push(format!("{:.1}k tok", k as f32 / 1000.0));
            }
            let ms = m["totalDurationMs"].as_u64().unwrap_or(if t.t1 > t.t0 {
                (t.t1 - t.t0) * 33
            } else {
                0
            });
            if ms > 0 {
                let sc = ms / 1000;
                s.push(if sc >= 60 {
                    format!("{}m {}s", sc / 60, sc % 60)
                } else {
                    format!("{sc}s")
                });
            }
            t.sum = if s.is_empty() {
                "done".into()
            } else {
                s.join(" · ")
            };
        }
        Tk::Read => t.sum = rsum(c, m, &txt),
        Tk::Grep => t.sum = gsum(m, &ls),
        Tk::Bash => {
            t.sum = match ls.last() {
                Some(l) if !l.starts_with('(') => one(l, 48),
                _ => "ok".into(),
            };
            t.body = ls
                .iter()
                .rev()
                .take(400)
                .rev()
                .map(|l| Ln::P(one(l, 200)))
                .collect();
        }
        _ => {
            t.sum = if hasimg(c) {
                "image".into()
            } else if ls.is_empty() {
                "done".into()
            } else {
                nof(ls.len(), "line")
            };
            t.body = ls.iter().take(12).map(|l| Ln::P(one(l, 200))).collect();
        }
    }
}

#[cfg(test)]
mod script_output_tests {
    use super::*;

    fn run(c: &Value, m: &Value) -> Tool {
        let mut t = mk("Bash", &json!({"command": "make"}));
        fin(&mut t, c, m, 1);
        t
    }

    #[test]
    fn a_script_command_shows_its_structured_output() {
        let t = run(
            &json!({"content": "", "is_error": false}),
            &json!({"stdout": "one\ntwo", "stderr": "warn"}),
        );
        assert_eq!((t.body.len(), t.sum.as_str()), (3, "warn"));
    }

    #[test]
    fn a_silent_script_command_stays_empty() {
        let t = run(
            &json!({"content": "", "is_error": false}),
            &json!({"stdout": "", "stderr": ""}),
        );
        assert_eq!((t.body.len(), t.sum.as_str()), (0, "ok"));
    }

    #[test]
    fn a_direct_command_keeps_its_result_text() {
        let t = run(
            &json!({"content": "shown", "is_error": false}),
            &json!({"stdout": "raw\nraw", "stderr": ""}),
        );
        assert_eq!((t.body.len(), t.sum.as_str()), (1, "shown"));
    }
}

#[cfg(test)]
mod model_tests {
    use super::*;

    #[test]
    fn model_command_names_resolve() {
        let a = App::new();
        for (q, want) in [
            ("opus", "claude-opus-5-5"),
            ("Opus 5.5", "claude-opus-5-5"),
            ("sonnet", "claude-sonnet-5-5"),
            ("haiku-5-5", "claude-haiku-5-5"),
            ("claude-fable-5-1", "claude-fable-5-1"),
        ] {
            assert_eq!(a.pickmodel(q).as_deref(), Some(want), "{q}");
        }
        assert_eq!(a.pickmodel("nonsense"), None);
        assert_eq!(a.pickmodel(""), None);
    }

    #[test]
    fn setmodel_changes_the_name_at_once() {
        let mut a = App::new();
        a.setmodel("claude-opus-5-5");
        assert_eq!(a.mname, "opus-5.5");
        a.setmodel("claude-haiku-5-5");
        assert_eq!(a.mname, "haiku-5.5");
    }

    #[test]
    fn with_model_replaces_the_model_flag() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            with_model(&s(&["-c"]), "opus"),
            s(&["-c", "--model", "opus"])
        );
        assert_eq!(
            with_model(&s(&["--model", "haiku", "-c", "--model=sonnet"]), "opus"),
            s(&["-c", "--model", "opus"])
        );
    }
}

#[cfg(test)]
mod arg_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_linked_profile_folder_is_listed() {
        let h = std::path::PathBuf::from(crate::sys::home());
        std::fs::create_dir_all(h.join("linked-profile-target")).unwrap();
        let link = h.join(".claude-linked");
        std::os::unix::fs::symlink(h.join("linked-profile-target"), &link).unwrap();
        let v = profiles();
        std::fs::remove_file(link).unwrap();
        assert!(v.iter().any(|x| x == "linked"), "{v:?}");
    }

    #[test]
    fn a_session_cut_inside_a_letter_stays_in_the_resume_list() {
        let d = crate::scratch::Scratch::new("cut-letter");
        let mut b = b"{\"type\":\"user\",\"message\":{\"content\":\"my long chat\"}}\n".to_vec();
        b.extend_from_slice(b"{\"type\":\"assistant\",\"message\":{\"content\":\"\xc3");
        std::fs::write(d.join("0123abcd.jsonl"), b).unwrap();
        assert_eq!(past(d.path(), "").unwrap().count(), 1);
        assert!(
            transcript_text(d.join("0123abcd.jsonl"))
                .unwrap()
                .contains("my long chat")
        );
    }

    #[test]
    fn a_mode_flag_sets_the_mode_in_the_footer() {
        let mode = |a: &[&str]| flag_mode(&a.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(mode(&["--dangerously-skip-permissions"]), Some(4));
        assert_eq!(mode(&["--permission-mode", "plan"]), Some(2));
        assert_eq!(mode(&["--permission-mode=acceptEdits"]), Some(1));
        assert_eq!(mode(&["--allow-dangerously-skip-permissions"]), None);
    }

    #[test]
    fn code_mode_env_follows_the_setting() {
        assert!(cm_settings(false, false).is_empty());
        assert!(cm_settings(true, true).is_empty());
        let v = cm_settings(true, false);
        assert_eq!(v[0], "--settings");
        assert!(v[1].contains("CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"));
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn profile_names() {
        assert_eq!(profname("work"), Ok(Some("work".into())));
        assert_eq!(profname(" .claude-octo_1 "), Ok(Some("octo_1".into())));
        assert_eq!(profname("default"), Ok(None));
        assert_eq!(profname(""), Ok(None));
        assert_eq!(profname("../x"), Err(()));
        assert_eq!(profname("a b"), Err(()));
        assert_eq!(profname(&"x".repeat(65)), Err(()));
    }

    #[test]
    fn profile_dir_is_under_home() {
        let d = profdir("work");
        assert!(d.starts_with(&crate::sys::home()));
        assert!(d.ends_with(".claude-work"));
    }

    #[test]
    fn profile_refused_without_a_fresh_claude_session() {
        let mut a = App::new();
        a.lprofile("work");
        assert!(
            a.toast
                .as_ref()
                .is_some_and(|t| t.0.starts_with("profile can only be changed"))
        );
        assert!(a.pk.is_none());
    }

    #[test]
    fn fresh_drops_session_flags() {
        assert_eq!(
            fresh(&s(&[
                "--session-id",
                "abc",
                "--model",
                "opus",
                "-r",
                "x",
                "--resume=y",
                "-c",
                "--session-id=z",
                "--resume-session-at",
                "u",
                "--fork-session",
                "--continue",
                "-r",
                "--verbose",
            ])),
            s(&["--model", "opus", "--verbose"])
        );
    }

    #[test]
    fn a_cut_session_ends_before_the_prompt() {
        let l = |u: &str, p: &str| json!({"uuid": u, "parentUuid": p}).to_string();
        let f = [
            l("u1", ""),
            l("a1", "u1"),
            "{\"type\":\"queue-operation\"}".into(),
            "broken".into(),
            l("u2", "a1"),
            l("a2", "u2"),
        ]
        .join("\n");
        assert_eq!(keeps(&f, "u2"), Some(2));
        assert_eq!(keeps(&f, "u1"), Some(0));
        assert_eq!(keeps(&f, "gone"), None);
        assert_eq!(keeps(&f, ""), None);
        assert_eq!(keeps(&l("u9", "lost"), "u9"), None);
        let q = json!({"uuid": "x", "parentUuid": "a1", "attachment": {"type": "queued_command", "commandMode": "prompt", "source_uuid": "q1", "prompt": "more"}});
        assert_eq!(keeps(&format!("{f}\n{q}"), "q1"), Some(2));
    }

    #[test]
    fn a_forked_session_has_its_own_id_and_backups() {
        let d = crate::scratch::Scratch::new("fork");
        let (sid, old) = ("0123abcd-0000", d.join("file-history/0123abcd-0000"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a@v1"), "before").unwrap();
        let dir = d.path().to_string_lossy().to_string();
        let a = format!("{{\"sessionId\":\"{sid}\",\"uuid\":\"u1\"}}");
        let id = fork(&dir, &dir, sid, &[a.as_str(), "{\"x\":1}"]).unwrap();
        assert!(crate::sweep::valid(&id) && id != sid);
        assert_eq!(
            std::fs::read_to_string(d.join(format!("{id}.jsonl"))).unwrap(),
            format!("{{\"sessionId\":\"{id}\",\"uuid\":\"u1\"}}\n{{\"x\":1}}\n")
        );
        let b = d.join(format!("file-history/{id}/a@v1"));
        assert_eq!(std::fs::read_to_string(b).unwrap(), "before");
    }

    #[test]
    fn a_session_that_cannot_be_read_is_not_branched() {
        assert!(twin("../etc").is_err());
        let e = twin("0123abcd-0000").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn stripped_variables_do_not_reach_claude() {
        let mut c = Command::new("claude");
        c.env("FOO", "1").env("BAR", "1").env("KEEP", "1");
        strip_env(&mut c, "FOO, BAR,,");
        let gone: Vec<_> = c.get_envs().filter(|e| e.1.is_none()).collect();
        assert_eq!(gone.len(), 2);
        assert!(c.get_envs().any(|e| e.0 == "KEEP" && e.1.is_some()));
    }

    #[test]
    fn every_claude_folder_has_its_own_count() {
        let own = "/home/u/.claude";
        assert_eq!(kept_name(own, own), "stats-counted.json");
        assert_eq!(
            kept_name("/home/u/.claude-work", own),
            "stats-counted-home-u--claude-work.json"
        );
    }

    #[test]
    fn noimg_drops_image_tokens() {
        assert_eq!(noimg("[image #1]  what is this?"), "what is this?");
        assert_eq!(noimg("a [image #2] b\nc"), "a  b\nc");
        assert_eq!(noimg("[image #x] keep"), "[image #x] keep");
    }

    #[test]
    fn fval_reads_both_forms() {
        let r = ["-r", "--resume"];
        assert_eq!(fval(&s(&["--resume=abc"]), &r).as_deref(), Some("abc"));
        assert_eq!(fval(&s(&["-r", "abc"]), &r).as_deref(), Some("abc"));
        assert_eq!(fval(&s(&["-r", "--x"]), &r).as_deref(), Some(""));
        assert_eq!(
            fval(&s(&["--model=opus"]), &["--model"]).as_deref(),
            Some("opus")
        );
        assert_eq!(fval(&s(&["--models"]), &["--model"]), None);
        assert!(resumes(&s(&["--continue"])));
        assert!(!resumes(&s(&["--model", "x"])));
    }

    #[test]
    fn with_mode_replaces_the_mode() {
        let a = s(&[
            "--permission-mode",
            "bypassPermissions",
            "--dangerously-skip-permissions",
            "--permission-mode=auto",
            "-c",
        ]);
        assert_eq!(
            with_mode(&a, "default"),
            s(&["-c", "--permission-mode", "default"])
        );
    }

    #[test]
    fn esc_matches_claude() {
        assert_eq!(esc("/tmp/a😀b.c"), "-tmp-a--b-c");
        let p = format!("/home/u/{}x😀y", "verylongdirectoryname_".repeat(10));
        let want = format!(
            "-home-u-{}verylongdirector-s9azil",
            "verylongdirectoryname-".repeat(8)
        );
        assert_eq!(esc(&p), want);
    }

    #[test]
    fn read_summaries_match_the_content() {
        let none = json!({});
        let img = json!({"type": "image", "file": {"type": "image/png", "dimensions": {"originalWidth": 720, "originalHeight": 1280}}});
        assert_eq!(rsum(&none, &img, ""), "image 720×1280");
        assert_eq!(rsum(&none, &json!({"type": "image"}), ""), "image");
        let blk = json!({"content": [{"type": "image", "source": {}}]});
        assert_eq!(rsum(&blk, &none, ""), "image");
        assert_eq!(rsum(&none, &json!({"type": "pdf", "file": {}}), ""), "pdf");
        let txt = json!({"type": "text", "file": {"numLines": 1}});
        assert_eq!(rsum(&none, &txt, "a\nb\n<system-reminder>"), "1 line");
        assert_eq!(rsum(&none, &none, "a\nb"), "2 lines");
    }

    #[test]
    fn grep_summaries_skip_the_header() {
        let none = json!({});
        assert_eq!(gsum(&none, &["Found 2 files", "a.rs", "b.rs"]), "2 results");
        assert_eq!(gsum(&none, &["No files found"]), "0 results");
        assert_eq!(gsum(&none, &["a.rs:1:x"]), "1 result");
        assert_eq!(
            gsum(&json!({"mode": "files_with_matches", "numFiles": 3}), &[]),
            "3 files"
        );
        assert_eq!(
            gsum(&json!({"mode": "content", "numLines": 1}), &[]),
            "1 line"
        );
        assert_eq!(
            gsum(&json!({"mode": "count", "numMatches": 4}), &[]),
            "4 matches"
        );
        assert_eq!(
            gsum(&json!({"filenames": [], "numFiles": 0}), &[]),
            "0 files"
        );
    }

    #[test]
    fn result_errors_are_shown() {
        let e = json!({"type": "result", "subtype": "error_max_turns", "is_error": true, "errors": ["Reached maximum number of turns (3)"]});
        assert_eq!(
            rerr(&e, true).as_deref(),
            Some("max turns: Reached maximum number of turns (3)")
        );
        let e = json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": ["[ede_diagnostic] result_type=user"]});
        let m = rerr(&e, false).unwrap_or_default();
        assert!(m.starts_with("the answer broke off"), "{m}");
        assert_eq!(rerr(&e, true), None, "the user stopped it");
        assert_eq!(rerr(&json!({"subtype": "success"}), false), None);
    }
}

#[cfg(all(test, unix))]
mod queue_tests {
    use super::*;

    fn fake() -> (App, Child) {
        // the saved setting of whoever runs the tests must not count
        setcodemode(false);
        let mut cat = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("cat runs");
        let inp = crate::sys::Pipe::new(cat.stdin.take().expect("piped"));
        let ch = Command::new("sleep").arg("30").spawn().expect("sleep runs");
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut a = App::new();
        a.en = Some(Box::new(Lv {
            inp,
            deaf: false,
            int: None,
            felled: false,
            rx,
            ch,
            rid: 0,
            sm: HashMap::new(),
            g: 0,
            streamed: String::new(),
            blocks: vec![],
            stale: vec![],
            areq: None,
            pq: VecDeque::new(),
            dead: false,
            ld: String::new(),
            lb: 0,
            load: None,
            sid: String::new(),
            args: vec![],
            brx: None,
            bch: None,
            uid: HashMap::new(),
            asked: vec![],
            pm: vec![],
            effort_asked: vec![],
            #[cfg(unix)]
            held: vec![],
            rwp: None,
            rc: false,
            c0: 0.0,
            cmds: vec![],
            cms: vec![],
            #[cfg(unix)]
            cs: None,
            #[cfg(unix)]
            unseen: false,
            cre: false,
        }));
        a.w0 = 0.0;
        (a, cat)
    }

    #[test]
    fn a_message_that_waits_when_esc_ends_the_turn_keeps_noname_busy() {
        let (mut a, _c) = fake();
        say(&mut a, "first");
        a.busy = true;
        replay(&mut a, "first", "u1");
        a.tq = Some((a.bs.len(), 0.0));
        say(&mut a, "second");
        a.stop();
        // the live order: the result of the cut turn comes before claude takes the next message
        a.ev(json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": [], "usage": {}}));
        assert!(a.busy, "claude still works on \"second\"");
    }

    #[test]
    fn a_message_that_a_hook_blocks_does_not_keep_noname_busy() {
        let (mut a, _c) = fake();
        say(&mut a, "BLOCKME");
        a.busy = true;
        // a prompt a hook blocks is never replayed, only the result comes
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "", "num_turns": 0, "usage": {}}));
        assert!(!a.busy);
    }

    #[test]
    fn the_message_of_a_hook_is_shown() {
        let (mut a, _c) = fake();
        a.bs.clear();
        // from Claude Code 2.1.355 for a hook that prints {"systemMessage": ...}
        a.ev(json!({"type": "system", "subtype": "informational", "content": "UserPromptSubmit says: hook warning for the user", "level": "notice"}));
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Sys(t) if t.contains("hook warning for the user")))
        );
    }

    #[test]
    fn a_resumed_chat_says_where_it_was_compacted() {
        let (mut a, _c) = fake();
        a.bs.clear();
        let f = [
            json!({"type": "user", "uuid": "u-1", "message": {"content": "hello one"}}),
            json!({"type": "system", "subtype": "compact_boundary", "content": "Conversation compacted", "uuid": "c"}),
        ];
        show(&mut a, &f.map(|x| format!("{x}\n")).concat());
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Sys(t) if t == "conversation compacted"))
        );
    }

    #[test]
    fn the_line_of_a_plan_is_not_raw_json() {
        let t = mk(
            "ExitPlanMode",
            &json!({"plan": "# My plan\n\n1. do this", "planFilePath": "/x/plans/a.md"}),
        );
        assert!(!t.a.contains('{'), "tool line shows {}", t.a);
    }

    #[test]
    fn a_message_typed_during_a_turn_stands_above_its_own_answer() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "first");
        a.busy = true;
        // typed while claude still thinks about the first one
        a.tq = Some((a.bs.len(), 0.0));
        say(&mut a, "second");
        let answer = |a: &mut App, id: &str, t: &str| {
            for e in [
                json!({"type": "message_start", "message": {"id": id}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": t}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_stop"}),
            ] {
                a.ev(json!({"type": "stream_event", "event": e, "session_id": "s"}));
            }
            a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": t, "session_id": "s", "usage": {}}));
        };
        replay(&mut a, "first", "u1");
        answer(&mut a, "msg_1", "ANSWER ONE");
        replay(&mut a, "second", "u2");
        answer(&mut a, "msg_2", "ANSWER TWO");
        let v: Vec<&str> =
            a.bs.iter()
                .filter_map(|b| match b {
                    B::U(t, _) | B::T(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
        assert_eq!(v, ["first", "ANSWER ONE", "second", "ANSWER TWO"]);
    }

    #[test]
    fn a_message_taken_in_the_middle_of_a_turn_stands_below_what_came_before() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "first");
        a.busy = true;
        a.tb = 1;
        replay(&mut a, "first", "u1");
        a.tq = Some((2, 0.0));
        say(&mut a, "second");
        say(&mut a, "third");
        a.tq = Some((3, 0.0));
        a.bs.push(B::T("BEFORE".into()));
        a.keys.insert("k".into(), 3);
        replay(&mut a, "second", "u2");
        let v: Vec<&str> =
            a.bs.iter()
                .filter_map(|b| match b {
                    B::U(t, _) | B::T(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
        assert_eq!(v, ["first", "BEFORE", "second", "third"]);
        assert_eq!((a.tb, a.tq, a.keys["k"]), (1, Some((4, 0.0)), 1));
        let l = clr(&a.en).unwrap();
        assert_eq!((l.uid[&0].as_str(), l.uid[&2].as_str()), ("u1", "u2"));
        assert_eq!(l.waiting().collect::<Vec<_>>(), [3]);
        // an old place that holds something else by now moves nothing
        a.sink(vec![1, 9]);
        assert!(matches!(&a.bs[3], B::U(t, _) if t == "third"));
    }

    fn say(a: &mut App, t: &str) {
        a.bs.push(B::U(t.into(), String::new()));
        let i = a.bs.len() - 1;
        cl(&mut a.en).expect("claude runs").sent(i, t);
    }

    fn replay(a: &mut App, t: &str, u: &str) {
        a.ev(json!({"type": "user", "message": {"role": "user", "content": t}, "uuid": u, "isReplay": true}));
    }

    /// Shows transcript `f` as the older messages of a session.
    fn show(a: &mut App, f: &str) {
        let pct = Arc::new(AtomicU8::new(0));
        let hold = pct.clone();
        let o = old(f.as_bytes(), f.len() as u64, &pct).expect("text can be read");
        drop(hold);
        a.above("0123abcd", o);
    }

    fn uuids(a: &App) -> Vec<String> {
        let l = clr(&a.en).expect("claude runs");
        a.users()
            .iter()
            .map(|i| l.uid.get(i).cloned().unwrap_or_default())
            .collect()
    }

    #[test]
    fn huge_numbers_from_claude_do_not_crash() {
        let (mut a, _child) = fake();
        a.t = 10;
        a.ev(json!({"type": "system", "subtype": "api_retry", "retry_delay_ms": u64::MAX}));
        a.ev(json!({"type": "result", "subtype": "success", "usage": {"input_tokens": u64::MAX, "output_tokens": 2, "cache_read_input_tokens": u64::MAX}}));
    }

    #[test]
    fn prompts_typed_ahead_get_their_own_messages() {
        let (mut a, _c) = fake();
        a.bs.clear();
        for t in ["yes", "yes", "B [image #1]"] {
            say(&mut a, t);
        }
        replay(&mut a, "/compact", "u-0");
        replay(&mut a, "yes", "u-1");
        assert_eq!(uuids(&a), ["u-1", "", ""]);
        replay(&mut a, "yes", "u-2");
        replay(&mut a, "[Image #1] B\n", "u-3");
        assert_eq!(uuids(&a), ["u-1", "u-2", "u-3"]);
    }

    #[test]
    fn prompts_claude_joins_share_the_last_message() {
        let (mut a, _c) = fake();
        a.bs.clear();
        for t in ["A", "B", "C"] {
            say(&mut a, t);
        }
        replay(&mut a, "A", "u-a");
        replay(&mut a, "B", "u-b");
        replay(&mut a, "B\nC", "u-c");
        assert_eq!(uuids(&a), ["u-a", "u-c", "u-c"]);
    }

    #[test]
    fn a_loaded_chat_moves_the_prompts_already_sent() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "new");
        show(
            &mut a,
            &json!({"type": "user", "uuid": "u-1", "message": {"content": "old"}}).to_string(),
        );
        replay(&mut a, "new", "u-2");
        assert_eq!(uuids(&a), ["u-1", "u-2"]);
    }

    /// Lets `a` wait for the older messages of a session; what goes into the sender shows up.
    fn waiting(a: &mut App) -> std::sync::mpsc::Sender<io::Result<Old>> {
        let (tx, rx) = std::sync::mpsc::channel();
        cl(&mut a.en).expect("claude runs").load = Some(Load {
            sid: "0123abcd-ef".into(),
            rx,
            pct: Arc::new(AtomicU8::new(40)),
            t0: Instant::now(),
        });
        tx
    }

    #[test]
    fn the_chat_goes_on_while_older_messages_come_in() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.todo.clear();
        let tx = waiting(&mut a);
        a.step();
        assert_eq!(a.loading().map(|x| x.0), Some(40));
        say(&mut a, "new");
        a.tb = 1;
        a.ev(json!({"type": "assistant", "message": {"id": "m", "content": [{"type": "tool_use", "id": "t-1", "name": "Bash", "input": {"command": "ls"}}]}}));
        a.ev(perm("p-1"));
        assert!(a.ask.is_some() && a.rw.is_none());
        a.rw = Some((0, None));
        let was: Vec<Option<usize>> = vec![a.ask, a.keys.get("t-1").copied(), Some(a.tb)];
        let o = Old {
            bs: vec![B::U("old".into(), String::new()), B::T("answer".into())],
            uid: HashMap::from([(0, "u-1".to_string())]),
            todo: vec![(0, "left over".into())],
        };
        tx.send(Ok(o)).expect("the chat waits for it");
        a.step();
        assert!(a.loading().is_none());
        // the two blocks and the line that names the session came in above
        let now = [a.ask, a.keys.get("t-1").copied(), Some(a.tb)];
        assert!(now.iter().zip(&was).all(|(n, w)| *n == w.map(|w| w + 3)));
        assert!(matches!(&a.bs[2], B::Sys(t) if t == "resumed  0123abcd"));
        assert!(matches!(&a.bs[now[0].expect("it is open")], B::Ask(k) if k.ans.is_none()));
        assert_eq!((a.rw, a.todo.len()), (Some((1, None)), 1));
        replay(&mut a, "new", "u-2");
        assert_eq!(uuids(&a), ["u-1", "u-2"]);
    }

    #[test]
    fn older_messages_can_be_skipped_and_never_go_missing_silently() {
        let last = |a: &App| match a.bs.last() {
            Some(B::Sys(t) | B::Err(t)) => t.clone(),
            _ => String::new(),
        };
        let (mut a, _c) = fake();
        a.bs.clear();
        let tx = waiting(&mut a);
        a.inp = "a draft".into();
        a.lrewind(0, 1);
        a.key(KeyEvent::new(KeyCode::Esc, Km::NONE));
        assert!(a.loading().is_none() && tx.send(Ok(Old::default())).is_err());
        assert!(last(&a).contains("older messages left out") && a.inp == "a draft");
        let tx = waiting(&mut a);
        tx.send(Err(io::Error::other("bad disk"))).expect("waiting");
        a.step();
        assert!(last(&a).contains("cannot be shown: bad disk"));
        let tx = waiting(&mut a);
        drop(tx);
        a.step();
        assert!(last(&a).contains("cannot be shown: reading them broke off"));
        // nobody waits any more, so the thread stops
        let pct = Arc::new(AtomicU8::new(0));
        let l = json!({"type": "user", "uuid": "u", "message": {"content": "old"}}).to_string();
        let o = old(l.as_bytes(), l.len() as u64, &pct).expect("text can be read");
        assert!(o.bs.is_empty());
    }

    #[test]
    fn a_claude_that_does_not_read_is_named_and_esc_ends_it() {
        let (mut a, _c) = fake();
        a.bs.clear();
        let l = cl(&mut a.en).expect("claude runs");
        l.inp = crate::sys::Pipe::hung();
        a.busy = true;
        a.step();
        a.step();
        let told = |b: &&B| matches!(b, B::Sys(t) if t.contains("does not take the message in"));
        assert_eq!(a.bs.iter().filter(told).count(), 1);
        a.stop();
        assert!(!a.busy);
        let l = cl(&mut a.en).expect("claude runs");
        let t0 = Instant::now();
        while !exited(&mut l.ch) && t0.elapsed() < std::time::Duration::from_secs(60) {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(exited(&mut l.ch));
    }

    #[test]
    fn a_turn_that_never_ends_after_esc_is_ended() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        a.stop();
        assert!(a.busy, "claude says when the turn is over");
        a.lpoll();
        let l = cl(&mut a.en).expect("claude runs");
        assert!(!exited(&mut l.ch));
        l.int = Instant::now().checked_sub(ENDS * 2);
        a.lpoll();
        assert!(matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("did not react to esc")));
        buried();
        a.ev(json!({"type": "_eof"}));
        assert!(!a.busy);
        assert!(
            !a.bs.iter().any(|b| matches!(b, B::Err(_))),
            "it was ended on purpose"
        );

        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        a.stop();
        a.ev(json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": ["[ede_diagnostic] x"], "usage": {}}));
        assert!(!a.busy && cl(&mut a.en).is_some_and(|l| l.int.is_none()));
        assert!(!a.bs.iter().any(|b| matches!(b, B::Err(_))));
    }

    #[test]
    fn a_child_that_ignores_its_end_does_not_hold_up_the_window() {
        let mut c = Command::new("sh")
            .args(["-c", "trap '' TERM; echo; while :; do sleep 0.05; done"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("sh runs");
        let mut b = [0u8];
        let mut out = c.stdout.take().expect("piped");
        io::Read::read_exact(&mut out, &mut b).expect("the trap is set");
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (tx, rx) = std::sync::mpsc::channel();
        bury(&mut c, move || {
            let free = gate.recv_timeout(std::time::Duration::from_secs(60));
            tx.send(free.is_ok()).expect("the test waits");
        });
        // had bury waited for the child itself, `after` would have run in it with nobody to let it go
        assert!(go.send(()).is_ok());
        buried();
        assert!(rx.try_recv() == Ok(true) && exited(&mut c));
    }

    #[test]
    fn a_side_answer_closed_with_esc_still_ends_its_claude() {
        let (mut a, _c) = fake();
        let ch = Command::new("true").spawn().expect("true runs");
        cl(&mut a.en).expect("claude runs").bch = Some(ch);
        // esc closed the /btw window before that claude was done
        a.btw = None;
        a.bev(json!({"type": "_eof"}));
        assert!(cl(&mut a.en).is_some_and(|l| l.bch.is_none()));
    }

    #[test]
    fn what_claude_refuses_is_said_in_the_chat_with_its_whole_reason() {
        let (mut a, _c) = fake();
        a.bs.clear();
        let why =
            "the server answered with a very long explanation that does not fit into a footer";
        for id in ["mcr-1", "rcn-1", "rcf-1", "rwf-9"] {
            a.ev(json!({"type": "control_response", "response": {"subtype": "error", "request_id": id, "error": why}}));
            assert!(
                matches!(a.bs.last(), Some(B::Err(t)) if t.contains(why)),
                "{id}"
            );
        }
        a.btw = Some(Btw {
            q: "q".into(),
            a: String::new(),
            full: String::new(),
            fin: false,
        });
        a.bev(json!({"type": "_eof"}));
        assert!(
            a.btw
                .as_ref()
                .is_some_and(|b| b.full.starts_with("no answer: claude stopped"))
        );
    }

    #[test]
    fn a_rewind_that_fails_leaves_the_chat() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "A");
        replay(&mut a, "A", "u-a");
        cl(&mut a.en).expect("claude runs").sid = "0123abcd-0000-4000-8000-000000000000".into();
        a.lrewind(0, 1);
        let t0 = Instant::now();
        while a.rwq.is_some() && t0.elapsed() < std::time::Duration::from_secs(60) {
            a.step();
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(a.bs.last(), Some(B::Err(t)) if t.starts_with("rewind did not work: ")));
        assert_eq!(a.users(), [0]);
    }

    #[test]
    fn a_resumed_chat_shows_each_prompt_and_can_rewind_it() {
        let (mut a, _c) = fake();
        a.bs.clear();
        let f = [
            json!({"type": "user", "uuid": "u-1", "message": {"content": [{"type": "image", "source": {}}, {"type": "text", "text": "look [image #1]"}]}}),
            json!({"type": "user", "uuid": "u-2", "isCompactSummary": true, "message": {"content": "This session is being continued"}}),
            json!({"type": "attachment", "uuid": "x", "attachment": {"type": "queued_command", "commandMode": "prompt", "source_uuid": "u-3", "prompt": "more"}}),
        ];
        show(&mut a, &f.map(|x| format!("{x}\n")).concat());
        assert_eq!(uuids(&a), ["u-1", "u-3"]);
    }

    #[test]
    fn a_failed_file_restore_keeps_the_conversation() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "A");
        replay(&mut a, "A", "u-a");
        a.lrewind(0, 0);
        a.ev(json!({"type": "control_response", "response": {"subtype": "error", "request_id": "rwf-1", "error": "no checkpoint."}}));
        assert_eq!(a.users(), [0]);
        assert!(
            matches!(a.bs.last(), Some(B::Err(t)) if t.contains("not restored") && t.contains("no checkpoint. "))
        );
    }

    #[test]
    fn nothing_is_sent_while_files_are_restored() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "A");
        replay(&mut a, "A", "u-a");
        a.lrewind(0, 2);
        a.inp = "next".into();
        a.submit();
        assert_eq!((a.inp.as_str(), a.users().len()), ("next", 1));
        a.ev(json!({"type": "control_response", "response": {"subtype": "success", "request_id": "rwf-1", "response": {"canRewind": true}}}));
        assert!(clr(&a.en).is_some_and(|l| !l.rewinding()));
    }

    #[test]
    fn a_shorter_diff_answer_keeps_the_pick_on_a_row() {
        let (mut a, _c) = fake();
        a.pk = Some(crate::Pk {
            kind: 3,
            title: "diff".into(),
            ..Default::default()
        });
        let answer = |n: usize| {
            let fs: Vec<Value> = (0..n)
                .map(|i| json!({"path": format!("f{i}"), "added": 1, "removed": 0}))
                .collect();
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": format!("dif-{n}"), "response": {"diff": {"perFileStats": fs, "stats": {}}}}})
        };
        a.ev(answer(5));
        a.pk.as_mut().expect("the list is open").sel = 4;
        a.ev(answer(2));
        let k = a.pk.as_ref().expect("the list is open");
        assert_eq!((k.items.len(), k.sel), (2, 1));
    }

    #[test]
    fn the_end_of_a_transcript_starts_on_a_whole_line() {
        let s = crate::scratch::Scratch::new("tail");
        let f = s.join("t.jsonl");
        std::fs::write(&f, "first\nsecond\nthird\n").unwrap();
        let p = f.to_string_lossy();
        assert_eq!(tail(&p, 8).unwrap(), "third\n");
        assert_eq!(tail(&p, 13).unwrap(), "second\nthird\n");
        assert_eq!(tail(&p, 100).unwrap(), "first\nsecond\nthird\n");
    }

    #[test]
    fn messages_a_dead_claude_never_read_are_reported() {
        let (mut a, _c) = fake();
        a.bs.clear();
        say(&mut a, "A");
        replay(&mut a, "A", "u-a");
        say(&mut a, "B");
        a.ev(json!({"type": "_eof"}));
        assert!(
            matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("never read the last message"))
        );
        a.apply(Ev::User("C".into()));
        a.ev(json!({"type": "_eof"}));
        assert!(matches!(a.bs.last(), Some(B::Err(t)) if t.starts_with("claude exited")));
    }

    #[test]
    fn a_session_without_an_answer_is_not_resumed() {
        let (mut a, _c) = fake();
        a.bs.clear();
        assert_eq!(a.begun(), None);
        let id = "0123abcd-0000-4000-8000-000000000000";
        cl(&mut a.en).expect("claude runs").sid = id.into();
        a.bs.push(B::U("hello".into(), String::new()));
        assert_eq!(a.begun(), None);
        a.bs.push(B::T("hi".into()));
        assert_eq!(a.begun().as_deref(), Some(id));
    }

    #[test]
    fn a_prompt_only_the_transcript_has_counts_as_read() {
        let (mut a, _c) = fake();
        a.bs.clear();
        for t in ["yes", "yes", "more"] {
            say(&mut a, t);
        }
        replay(&mut a, "yes", "u-1");
        let f = ["u-1", "u-2"]
            .map(|u| json!({"type": "user", "uuid": u, "message": {"content": "yes"}}).to_string());
        let l = cl(&mut a.en).unwrap();
        l.catchup(&f.join("\n"));
        assert_eq!(l.unread(), 1);
        assert_eq!(uuids(&a), ["u-1", "u-2", ""]);
    }

    #[test]
    fn the_model_picker_starts_on_the_running_model() {
        let (mut a, _c) = fake();
        let any = |v: &str, d: &str| (v.to_string(), d.to_string(), String::new(), vec![]);
        a.models = vec![
            any("default", "Default (recommended)"),
            any("opus", "Opus 5.5"),
            any("claude-opus-5", "Opus 5"),
            any("claude-haiku-5-5", "Haiku 5.5"),
        ];
        let rows: Vec<_> = a
            .models
            .iter()
            .map(|m| (m.1.clone(), String::new(), format!("claude\t{}", m.0)))
            .collect();
        for (name, row) in [("opus 5.5", 1), ("opus-5", 2), ("haiku-5.5", 3), ("…", 0)] {
            a.mname = name.into();
            assert_eq!(a.mrow(&rows), row, "{name}");
        }
    }

    #[test]
    fn code_mode_does_not_start_during_a_turn() {
        let (mut a, _c) = fake();
        a.busy = true;
        a.lcode("on");
        assert!(!codemode() && a.busy);
    }

    #[test]
    fn a_refused_resume_with_an_odd_name_is_reported() {
        let (mut a, _c) = fake();
        let l = cl(&mut a.en).unwrap();
        l.args = vec!["--resume".into(), "session\u{e9}-fix".into()];
        l.sid = "session\u{e9}-fix".into();
        a.ev(json!({"type": "_eof"}));
        assert!(
            matches!(a.bs.last(), Some(B::Sys(t)) if t.starts_with("could not resume session\u{e9},"))
        );
    }

    #[test]
    fn a_switch_to_another_engine_ends_the_tasks() {
        let (mut a, _c) = fake();
        a.ev(json!({"type": "system", "subtype": "task_started", "task_id": "k1", "task_type": "local_bash", "description": "cargo build"}));
        assert_eq!(a.tasks[0].st, 0);
        a.switch("codex\t");
        assert_eq!(a.tasks[0].st, 3);
    }

    #[test]
    fn effort_survives_a_restart() {
        let (mut a, _c) = fake();
        if let Some(l) = cl(&mut a.en) {
            l.args = vec!["--effort".into(), "low".into(), "-c".into()];
        }
        a.seteffort("high");
        let args = clr(&a.en).map(|l| fresh(&l.args)).unwrap_or_default();
        assert_eq!(args, ["--effort", "high"]);
    }

    #[test]
    fn rate_limit_events_read_both_windows() {
        let (mut a, _c) = fake();
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/claude/agent.jsonl"
        );
        let src = std::fs::read_to_string(p).expect("fixture exists");
        let l = src
            .lines()
            .find(|l| l.contains("\"rate_limit_event\""))
            .expect("the fixture has a rate limit event");
        a.ev(serde_json::from_str(l).expect("fixture lines are JSON"));
        assert_eq!((a.h5.round(), a.d7.round()), (21.0, 69.0));
        a.ev(json!({"type": "rate_limit_event", "rate_limit_info": {"rateLimitType": "seven_day", "utilization": 0.5}}));
        assert_eq!((a.h5.round(), a.d7.round()), (21.0, 50.0));
    }

    #[test]
    fn running_tools_stop_when_claude_exits() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.t = 5;
        a.ev(json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "sleep 9"}}]}}));
        a.t = 9;
        a.ev(json!({"type": "_eof"}));
        let Some(B::Tl(t)) = a.bs.first() else {
            panic!("the tool call is the first block")
        };
        assert_eq!((t.st, t.t1, t.sum.as_str()), (St::Err, 9, "interrupted"));
    }

    #[test]
    fn eof_carries_the_end_of_stderr() {
        let err: String = (1..=9).map(|i| format!("line {i}\n\n")).collect();
        let rx = rdx(
            io::Cursor::new("{\"type\": \"x\"}\n"),
            Some(io::Cursor::new(err)),
        );
        let evs: Vec<Value> = rx.iter().collect();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[1]["type"], "_eof");
        assert_eq!(
            evs[1]["stderr"],
            "line 4\nline 5\nline 6\nline 7\nline 8\nline 9"
        );
    }

    #[test]
    fn older_sessions_are_listed_newest_first_and_capped() {
        let d = crate::scratch::Scratch::new("past");
        let line = |t: &str| {
            json!({"type": "user", "gitBranch": "dev", "message": {"content": t}}).to_string()
        };
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        for i in 0..60u64 {
            let f = d.join(format!("s{i}.jsonl"));
            std::fs::write(&f, line(&format!("prompt {i}"))).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&f)
                .unwrap()
                .set_modified(old + std::time::Duration::from_secs(i))
                .unwrap();
        }
        std::fs::write(d.join("empty.jsonl"), "").unwrap();
        std::fs::write(d.join("cur.jsonl"), line("current")).unwrap();
        let v: Vec<_> = past(d.path(), "cur").unwrap().collect();
        assert_eq!(past(&d.join("none"), "cur").unwrap().count(), 0);
        let e = past(&d.join("cur.jsonl"), "cur").map(Iterator::count);
        assert!(e.is_err_and(|e| e.starts_with("the sessions could not be listed: ")));
        assert_eq!(v.len(), 50);
        assert_eq!((v[0].0.as_str(), v[0].1.as_str()), ("s59", "prompt 59"));
        assert_eq!(v[0].2, "1h ago  ·  1 messages  ·  dev");
        assert_eq!(v[49].0, "s10");
    }

    #[test]
    fn a_refused_resume_starts_fresh_next_time() {
        let (mut a, _c) = fake();
        if let Some(l) = cl(&mut a.en) {
            l.args = vec!["--resume".into(), "0123456789".into()];
            l.sid = "0123456789".into();
        }
        a.bs.clear();
        a.ev(
            json!({"type": "_eof", "stderr": "No conversation found with session ID: 0123456789"}),
        );
        assert_eq!(a.session_id(), "");
        let sys: Vec<&str> =
            a.bs.iter()
                .filter_map(|b| match b {
                    B::Sys(s) | B::Err(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect();
        assert_eq!(
            sys,
            [
                "claude exited  ·  your next message starts it again",
                "No conversation found with session ID: 0123456789",
                "could not resume 01234567, the next prompt starts a new session",
            ]
        );
    }

    #[test]
    fn a_resumed_session_keeps_its_id_after_a_later_exit() {
        let (mut a, _c) = fake();
        if let Some(l) = cl(&mut a.en) {
            l.args = vec!["--resume".into(), "0123456789".into()];
            l.sid = "0123456789".into();
        }
        a.cinfo = json!({"commands": []});
        a.ev(json!({"type": "_eof"}));
        assert_eq!(a.session_id(), "0123456789");
    }

    #[test]
    fn btw_without_a_question_is_not_sent() {
        let (mut a, _c) = fake();
        a.lcmd("btw");
        assert!(a.btw.is_none());
        assert!(a.toast.as_ref().is_some_and(|t| t.0.contains("/btw")));
    }

    #[test]
    fn nested_subagent_steps_land_in_the_top_level_agent_call() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.ev(json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Agent", "input": {"prompt": "find it"}}]}}));
        a.ev(json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"content": [{"type": "tool_use", "id": "t2", "name": "Agent", "input": {"prompt": "deeper"}}]}}));
        a.ev(json!({"type": "assistant", "parent_tool_use_id": "t2", "message": {"content": [{"type": "tool_use", "id": "t3", "name": "Read", "input": {"file_path": "/x/a.rs"}}, {"type": "text", "text": "found it"}]}}));
        assert_eq!(a.bs.len(), 1);
        let Some(B::Tl(t)) = a.bs.first() else {
            panic!("the agent call is the only block")
        };
        assert_eq!(t.body.len(), 3);
        assert!(matches!(&t.body[2], Ln::C(0, x) if x == "found it"));
    }

    #[test]
    fn background_tasks_and_hooks_update_in_place() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.t = 10;
        a.ev(json!({"type": "system", "subtype": "task_started", "task_id": "k1", "task_type": "local_bash", "description": "cargo build", "tool_use_id": "t1"}));
        a.t = 20;
        a.ev(json!({"type": "system", "subtype": "task_progress", "task_id": "k1", "summary": "compiling", "usage": {"tool_uses": 3, "total_tokens": 100}}));
        a.ev(json!({"type": "system", "subtype": "task_updated", "task_id": "k1", "patch": {"status": "completed"}}));
        let t = &a.tasks[0];
        assert_eq!(
            (t.kind, t.st, t.t0, t.t1, t.tools, t.last.as_str()),
            (0, 1, 10, 20, 3, "compiling")
        );
        a.ev(json!({"type": "system", "subtype": "hook_started", "hook_id": "h", "hook_event": "PreToolUse"}));
        assert_eq!(a.hooks.len(), 1);
        a.ev(json!({"type": "system", "subtype": "hook_response", "hook_id": "h", "hook_event": "PreToolUse", "exit_code": 2, "stderr": "no rm\n"}));
        assert!(a.hooks.is_empty());
        assert!(matches!(a.bs.last(), Some(B::Sys(x)) if x == "hook PreToolUse blocked: no rm"));
    }

    #[test]
    fn a_prompt_sent_while_a_turn_ends_does_not_repeat_its_answer() {
        let (mut a, _c) = fake();
        setcodemode(false);
        a.bs.clear();
        let say = |a: &mut App, s: &str| {
            a.inp = s.into();
            a.submit();
        };
        let texts = |a: &App, s: &str| {
            a.bs.iter()
                .filter(|b| matches!(b, B::T(x) if x == s))
                .count()
        };
        say(&mut a, "danke");
        for e in [
            json!({"type": "message_start", "message": {}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Gerne"}}),
            json!({"type": "content_block_stop", "index": 0}),
        ] {
            a.ev(json!({"type": "stream_event", "event": e}));
        }
        say(&mut a, "b");
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Gerne"}));
        assert_eq!(texts(&a, "Gerne"), 1);
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Ciao"}));
        assert_eq!(texts(&a, "Ciao"), 1);
    }

    #[test]
    fn a_command_sent_while_a_turn_ends_does_not_repeat_its_answer() {
        let (mut a, _c) = fake();
        setcodemode(false);
        a.bs.clear();
        let texts = |a: &App, s: &str| {
            a.bs.iter()
                .filter(|b| matches!(b, B::T(x) if x == s))
                .count()
        };
        a.inp = "danke".into();
        a.submit();
        for e in [
            json!({"type": "message_start", "message": {}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Gerne"}}),
            json!({"type": "content_block_stop", "index": 0}),
        ] {
            a.ev(json!({"type": "stream_event", "event": e}));
        }
        a.inp = "/mycommand".into();
        a.submit();
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Sys(x) if x == "/mycommand"))
        );
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Gerne"}));
        assert_eq!(texts(&a, "Gerne"), 1);
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done"}));
        assert_eq!(texts(&a, "Done"), 1);
    }

    /// Compares `got` with the snapshot at `p`; `NONAME_SNAP=1` rewrites it.
    fn snapcheck(got: &str, p: &str) {
        if std::env::var("NONAME_SNAP").is_ok() {
            std::fs::write(p, got).expect("snapshot is writable");
            return;
        }
        let want = std::fs::read_to_string(p).expect("snapshot exists");
        assert!(got == want, "replay of {p} changed:\n{got}");
    }

    /// Replays a recorded Code Mode session the way `cspoll` hands its events over.
    #[cfg(unix)]
    #[test]
    fn recorded_code_mode_session_replays_the_same() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude");
        let (mut a, _c) = fake();
        a.bs.clear();
        a.todo.clear();
        a.ask = None;
        let src = std::fs::read_to_string(format!("{dir}/codemode.jsonl")).expect("fixture exists");
        for l in src.lines() {
            let o: Value = serde_json::from_str(l).expect("fixture lines are JSON");
            let se = if let Some(v) = o.get("ev") {
                crate::cm::Se::Ev(v.clone())
            } else if let Some(v) = o.get("done") {
                crate::cm::Se::Done(v.clone())
            } else if let Some(t) = o["out"].as_str() {
                crate::cm::Se::Out(t.into())
            } else {
                continue;
            };
            a.csev(se);
        }
        snapcheck(&snap(&a), &format!("{dir}/codemode.snap"));
    }

    /// The answers of noname's own MCP server (the code agent behind Code Mode) to Claude.
    #[cfg(unix)]
    #[test]
    fn code_agent_server_answers_claude_the_same() {
        use std::io::Read;
        let (mut a, mut c) = fake();
        let msgs = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "other"}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": crate::cm::TOOL, "arguments": {"task": " "}}}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"}),
        ];
        for (i, m) in msgs.into_iter().enumerate() {
            a.ev(json!({"type": "control_request", "request_id": format!("r{i}"), "request": {"subtype": "mcp_message", "server_name": crate::cm::SRV, "message": m}}));
        }
        a.ev(json!({"type": "control_request", "request_id": "r9", "request": {"subtype": "mcp_message", "server_name": "other", "message": {"jsonrpc": "2.0", "id": 9, "method": "initialize"}}}));
        drop(a);
        let mut out = String::new();
        c.stdout
            .take()
            .expect("cat's output is piped")
            .read_to_string(&mut out)
            .expect("cat's output is text");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude");
        let out = out.replace(env!("CARGO_PKG_VERSION"), "VERSION");
        snapcheck(&out, &format!("{dir}/mcp.snap"));
    }

    /// A fixed run of user actions against Claude: what noname sends to Claude and what the
    /// screen shows afterwards.
    #[test]
    fn claude_interactions_send_the_same() {
        use std::io::Read;
        setcodemode(false);
        let (mut a, mut c) = fake();
        a.bs.clear();
        a.todo.clear();
        a.ask = None;
        a.proj = "test".into();
        // dialogs ignore keys for a moment after they open, so each press comes later
        let k = |a: &mut App, code: KeyCode| {
            a.dlgsync();
            a.t += 1000;
            a.key(KeyEvent::new(code, Km::NONE));
        };
        a.inp = "hello there".into();
        a.submit();
        a.ev(json!({"type": "user", "message": {"role": "user", "content": "hello there"}, "uuid": "u-1", "isReplay": true}));
        a.ev(json!({"type": "control_request", "request_id": "p1", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}, "permission_suggestions": []}}));
        a.ev(json!({"type": "control_request", "request_id": "p2", "request": {"subtype": "can_use_tool", "tool_name": "Edit", "input": {"file_path": "/x/a.rs", "old_string": "a", "new_string": "b"}, "permission_suggestions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}}));
        a.answer('y');
        a.answer('a');
        a.ev(json!({"type": "control_request", "request_id": "q1", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": [{"question": "Which one?", "header": "pick", "options": [{"label": "red", "description": "warm"}, {"label": "blue", "description": "cold"}], "multiSelect": false}]}}}));
        k(&mut a, KeyCode::Down);
        k(&mut a, KeyCode::Enter);
        a.ev(json!({"type": "control_request", "request_id": "pl1", "request": {"subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": {"plan": "1. do it"}}}));
        k(&mut a, KeyCode::Down);
        k(&mut a, KeyCode::Enter);
        a.ev(json!({"type": "control_request", "request_id": "p3", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm x"}}}));
        a.ev(json!({"type": "control_cancel_request", "request_id": "p3"}));
        a.ev(json!({"type": "control_request", "request_id": "p4", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm y"}}}));
        a.answer('n');
        a.ev(json!({"type": "control_request", "request_id": "x1", "request": {"subtype": "hook_callback"}}));
        a.stop();
        a.inp = "/compact".into();
        a.submit();
        a.inp = "second message".into();
        a.submit();
        let i = a.users()[0];
        a.rewind(i, 2);
        let shown = format!(
            "{}mode {}
",
            snap(&a),
            a.mode
        );
        drop(a);
        let mut out = String::new();
        c.stdout
            .take()
            .expect("cat's output is piped")
            .read_to_string(&mut out)
            .expect("cat's output is text");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude");
        snapcheck(
            &format!("{shown}\n--- sent to claude ---\n{out}"),
            &format!("{dir}/interact.snap"),
        );
    }

    /// What a replay leaves on screen and in the bars, as text.
    fn snap(a: &App) -> String {
        format!(
            "{:#?}\nbusy {} ctx {} h5 {} d7 {}\nmodel {} effs {}\ntodo {:?}\nask {:?}\nqa {:#?}\nsug {:?}\ntoast {:?}\ntasks {:#?}\ntokens {} {} {} {}\nhooks {:?}\n",
            a.bs,
            a.busy,
            a.ctx,
            a.h5,
            a.d7,
            a.mname,
            a.effs,
            a.todo,
            a.ask,
            a.qa,
            a.sug,
            a.toast.as_ref().map(|t| &t.0),
            a.tasks,
            a.tc,
            a.ts,
            a.to,
            a.tm,
            a.hooks
        )
    }

    /// Replays recorded Claude Code streams and compares the result with the stored snapshot;
    /// `NONAME_SNAP=1` rewrites the snapshots.
    #[test]
    fn tool_names_are_cut_short() {
        let n = format!("mcp__{}__x", "a".repeat(500));
        assert!(mk(&n, &json!({})).nm.chars().count() <= 41);
        assert_eq!(mk("Bash", &json!({})).nm, "bash");
    }

    #[test]
    fn recorded_claude_streams_replay_the_same() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude");
        for n in ["text", "tools", "todo", "agent"] {
            let (mut a, _c) = fake();
            // App::new starts with the demo chat; a replay starts from nothing
            a.bs.clear();
            a.todo.clear();
            a.ask = None;
            let src = std::fs::read_to_string(format!("{dir}/{n}.jsonl")).expect("fixture exists");
            for l in src.lines() {
                a.ev(serde_json::from_str(l).expect("fixture lines are JSON"));
            }
            snapcheck(&snap(&a), &format!("{dir}/{n}.snap"));
        }
    }

    #[test]
    fn remote_control_shows_link_and_messages_from_elsewhere() {
        let (mut a, _c) = fake();
        a.ev(json!({"type": "control_response", "response": {"subtype": "success", "request_id": "rcn-1", "response": {"session_url": "https://claude.ai/code/session_x"}}}));
        assert!(clr(&a.en).is_some_and(|l| l.rc));
        assert!(
            matches!(a.bs.last(), Some(B::Sys(s)) if s.contains("https://claude.ai/code/session_x"))
        );
        let n = a.bs.len();
        a.ev(json!({"type": "user", "message": {"role": "user", "content": "own"}, "uuid": "u1", "isReplay": true}));
        assert_eq!(a.bs.len(), n);
        a.ev(json!({"type": "user", "message": {"role": "user", "content": "from the phone"}, "uuid": "u2", "isReplay": true, "origin": {"kind": "human"}}));
        assert!(matches!(a.bs.last(), Some(B::U(t, _)) if t == "from the phone"));
        a.ev(json!({"type": "system", "subtype": "bridge_state", "state": "failed"}));
        assert!(clr(&a.en).is_some_and(|l| !l.rc));
    }

    #[test]
    fn branch_output_names_the_new_session() {
        let a = "30187420-b158-4e51-bcf6-dd2cc2b20f21";
        let b = "83a32a14-9d5d-49ae-af09-b2ede8890b8b";
        let out = format!(
            "Branched session. You're now in the new one ({a}). Back to the original:\n{b}, or claude -r {b}"
        );
        assert_eq!(moved(&out, b, |_| true).as_deref(), Some(a));
        assert_eq!(moved(&out, b, |x| x != a), None);
        let wrapped = format!("now in the new one ({}\n     {})", &a[..20], &a[20..]);
        assert_eq!(moved(&wrapped, b, |_| true).as_deref(), Some(a));
        assert_eq!(moved("Session color set to: cyan", b, |_| true), None);
    }

    #[test]
    fn trust_comes_from_the_folder_its_parents_or_the_repository() {
        let cfg = json!({"projects": {
            "/home/u/proj": {"hasTrustDialogAccepted": true},
            "/home/u/other": {"hasTrustDialogAccepted": false},
        }});
        let p = std::path::Path::new;
        assert!(trusts(&cfg, p("/home/u/proj")));
        assert!(trusts(&cfg, p("/home/u/proj/src/deep")));
        assert!(!trusts(&cfg, p("/home/u/other")));
        assert!(!trusts(&cfg, p("/home/u")));
        assert!(!trusts(&Value::Null, p("/home/u/proj")));
        let d = crate::sys::tmpdir("trust").expect("temp folder");
        let key = d.to_string_lossy().to_string();
        let up = json!({"projects": {key: {"hasTrustDialogAccepted": true}}});
        let repo = d.join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("repo");
        std::fs::create_dir_all(repo.join("src")).expect("src");
        assert!(trusts(&up, &d.join("plain")));
        assert!(!trusts(&up, &repo.join("src")));
        let wt = d.join("wt");
        std::fs::create_dir_all(wt.join("src")).expect("worktree");
        std::fs::write(wt.join(".git"), "gitdir: /home/u/proj/.git/worktrees/wt\n").expect("write");
        assert!(trusts(&cfg, &wt.join("src")));
        std::fs::write(wt.join(".git"), "gitdir: /home/u/other/.git/worktrees/wt\n")
            .expect("write");
        assert!(!trusts(&cfg, &wt));
        std::fs::remove_dir_all(&d).expect("cleanup");
    }

    #[test]
    fn untrusted_folder_keeps_noname_and_says_why() {
        let (mut a, _c) = fake();
        assert!(a.lhandoff("export", false).is_none());
        assert!(!cl(&mut a.en).expect("engine").dead);
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Sys(t) if t.starts_with("/export") && t.contains("trust")))
        );
        assert!(a.lhandoff("export", true).is_some());
        assert!(cl(&mut a.en).expect("engine").dead);
    }

    #[test]
    fn interactive_only_commands_go_to_claude_code() {
        let (mut a, _c) = fake();
        assert!(a.cmds().iter().any(|c| c.0 == "memory"));
        a.busy = true;
        a.lcmd("login");
        assert!(a.ext.is_none());
        a.busy = false;
        a.lcmd("login");
        assert!(a.ext.is_none(), "it asks first");
        a.key(KeyEvent::new(
            KeyCode::Down,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        a.key(KeyEvent::new(
            KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert!(a.ext.is_none() && a.pk.is_none(), "stays here");
        a.lcmd("login");
        a.key(KeyEvent::new(
            KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(a.ext.take().as_deref(), Some("login"));
        a.lcmd("frobnicate now");
        assert!(a.ext.is_none());
        a.ev(json!({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "/frobnicate isn't available in this environment."}]}, "local_command_outcome": {"kind": "unavailable_headless"}}));
        a.ev(json!({"type": "result", "subtype": "success", "result": "/frobnicate isn't available in this environment.", "total_cost_usd": 0.0, "duration_ms": 0, "usage": {}}));
        a.key(KeyEvent::new(
            KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(a.ext.as_deref(), Some("frobnicate now"));
        assert!(needs_tty("frobnicate"));
        assert!(!needs_tty("vim"));
        assert!(needs_tty("login") && !needs_tty("skills"));
        assert!(a.cmds().iter().any(|c| c.0 == "frobnicate"));
        assert!(
            !a.bs
                .iter()
                .any(|b| matches!(b, B::T(t) if t.contains("isn't available")))
        );
    }

    #[test]
    fn typos_are_unknown_commands_not_claude_code() {
        let (mut a, _c) = fake();
        assert!(
            !a.unknown("effortz"),
            "nothing is unknown before init lists the commands"
        );
        if let Some(l) = cl(&mut a.en) {
            l.cmds = [
                ("effort", ""),
                ("compact", ""),
                ("doctor", ""),
                ("run", "a skill"),
            ]
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_string()))
            .collect();
        }
        assert!(a.unknown("effortz"));
        assert!(a.unknown("EFFORT"));
        assert!(!a.unknown("effort"));
        assert!(!a.unknown("run"), "a skill");
        assert!(!a.unknown("login"), "interactive-only, goes to Claude Code");
        assert!(!a.unknown("diff"), "noname's own");
        assert!(!a.unknown("theme"), "noname's own");
        let names = a.cmds();
        let near = |c| near(c, names.iter().map(|x| x.0.as_str()));
        assert_eq!(near("effortz"), Some("effort"));
        assert_eq!(near("EFFORT"), Some("effort"));
        assert_eq!(near("compcat"), Some("compact"));
        assert_eq!(near("xyzzyq"), None);
        assert_eq!(near("rn"), Some("run"));
        assert_eq!(near("zz"), None);
    }

    #[test]
    fn edits_counts_levenshtein_distance() {
        assert_eq!(edits("", ""), 0);
        assert_eq!(edits("effort", "effort"), 0);
        assert_eq!(edits("effortz", "effort"), 1);
        assert_eq!(edits("kitten", "sitting"), 3);
        assert_eq!(edits("", "abc"), 3);
        assert_eq!(edits("äb", "ab"), 1);
    }

    #[test]
    fn help_and_cost_answer_in_noname() {
        let (mut a, _c) = fake();
        a.lcmd("help");
        assert!(a.ext.is_none());
        assert!(
            matches!(a.bs.last(), Some(B::Sys(t)) if t.starts_with(crate::HELP)),
            "{:?}",
            a.bs.last()
        );
        a.lcmd("cost");
        assert!(a.ext.is_none());
        let k = a.pk.as_ref().expect("settings panel opens");
        assert_eq!((k.kind, k.tab), (5, crate::usage::tab_of("usage")));
    }

    fn result(a: &mut App) {
        a.ev(json!({"type": "result", "subtype": "success", "total_cost_usd": 0.0, "duration_ms": 1000, "usage": {"input_tokens": 10, "output_tokens": 5}}));
    }

    fn last_rc(a: &App) -> String {
        a.bs.iter()
            .rev()
            .find_map(|b| {
                if let B::Rc(r, _) = b {
                    Some(r.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default()
    }

    #[test]
    fn week_delta_counts_from_a_passed_through_command() {
        let (mut a, cat) = fake();
        a.d7 = 40.0;
        a.lcmd("compact");
        a.d7 = 42.0;
        result(&mut a);
        assert!(last_rc(&a).contains("+2% week"), "{}", last_rc(&a));
        drop(sent(a, cat));
    }

    #[test]
    fn a_restarted_task_runs_again() {
        let (mut a, cat) = fake();
        let start = |d: &str| json!({"type": "system", "subtype": "task_started", "task_id": "t1", "task_type": "local_bash", "description": d});
        a.t = 10;
        a.ev(start("first"));
        a.tasks[0].t1 = 20;
        a.tasks[0].st = 1;
        a.t = 30;
        a.ev(start("line one\nline two"));
        let t = &a.tasks[0];
        assert_eq!((t.st, t.t0, t.t1), (0, 30, 0));
        assert!(!t.desc.contains('\n'));
        drop(sent(a, cat));
    }

    fn sent(mut a: App, mut cat: Child) -> Vec<Value> {
        drop(a.en.take());
        let mut o = String::new();
        if let Some(mut r) = cat.stdout.take() {
            let _ = io::Read::read_to_string(&mut r, &mut o);
        }
        let _ = cat.wait();
        o.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn perm(id: &str) -> Value {
        json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}}})
    }

    fn resp(v: &[Value]) -> Vec<(String, String)> {
        v.iter()
            .filter(|x| x["type"] == "control_response")
            .map(|x| {
                (
                    sv(&x["response"], "request_id"),
                    sv(&x["response"]["response"], "behavior"),
                )
            })
            .collect()
    }

    fn asked(a: &App) -> (&str, Vec<&str>) {
        let Some(B::Ask(k)) = a.bs.last() else {
            panic!("no question: {:?}", a.bs.last());
        };
        (&k.cmd, k.grant.iter().map(String::as_str).collect())
    }

    #[test]
    fn a_request_shows_all_of_its_input() {
        let long = "x".repeat(300);
        for (tool, input, want) in [
            (
                "Monitor",
                json!({"description": "watch the log", "command": "tail -f a | sh"}),
                "bash  tail -f a | sh".to_string(),
            ),
            (
                "PowerShell",
                json!({"command": long, "description": "d"}),
                format!("powershell  {long}"),
            ),
            (
                "mcp__mail__send_all",
                json!({"to": long}),
                format!("mail  send_all  {{\"to\":\"{long}\"}}"),
            ),
            (
                "Skill",
                json!({"skill": "ship", "args": "now"}),
                "skill  ship now".into(),
            ),
            (
                "Read",
                json!({"file_path": "/x/a.rs"}),
                "read  /x/a.rs".into(),
            ),
            ("mcp__mail__list", json!({}), "mail  list".into()),
            (
                "mcp__srv__shell",
                json!({"args": ["push", "--force"], "command": "git"}),
                r#"srv  shell  {"args":["push","--force"],"command":"git"}"#.into(),
            ),
            (
                "Bash",
                json!({"command": "make", "dangerouslyDisableSandbox": true}),
                "bash  make  (runs outside the sandbox)".into(),
            ),
            (
                "PowerShell",
                json!({"command": "make", "dangerouslyDisableSandbox": false}),
                "powershell  make".into(),
            ),
        ] {
            assert_eq!(request(tool, &input), want);
        }
    }

    #[test]
    fn always_allow_says_what_it_grants() {
        let (mut a, _c) = fake();
        let mut p = perm("a");
        p["request"]["permission_suggestions"] = json!([
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "ls:*"}, {"toolName": "Read"}], "behavior": "allow", "destination": "localSettings"},
            {"type": "addDirectories", "directories": ["/etc"], "destination": "session"},
            {"type": "setMode", "mode": "acceptEdits", "destination": "session"},
        ]);
        a.ev(p);
        let (cmd, grant) = asked(&a);
        assert_eq!(cmd, "bash  ls");
        assert_eq!(
            grant,
            [
                "Bash(ls:*)  ·  saved for you in this project",
                "Read  ·  saved for you in this project",
                "folder /etc  ·  for this session",
                "mode accept edits  ·  for this session",
            ]
        );
        a.answer('a');
        assert_eq!(a.mode, 1);
        a.ev(perm("b"));
        assert_eq!(asked(&a).1, ["only this one, Claude has no rule for it"]);
    }

    #[test]
    fn a_refused_mode_change_goes_back() {
        let no = |id: &str| json!({"type": "control_response", "response": {"subtype": "error", "request_id": id, "error": "not available"}});
        let ok = |id: &str| json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {}}});
        let (mut a, _c) = fake();
        a.mode = 0;
        a.lmode(3);
        a.ev(no("pm-1"));
        assert_eq!(a.mode, 0);
        assert!(
            matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("default") && t.contains("not available"))
        );
        assert_eq!(
            clr(&a.en).map(|l| l.args.join(" ")).as_deref(),
            Some("--permission-mode default")
        );
        a.lmode(1);
        a.lmode(2);
        a.lmode(3);
        a.ev(ok("pm-2"));
        a.ev(no("pm-3"));
        assert_eq!(a.mode, 3);
        a.ev(no("pm-4"));
        assert_eq!(a.mode, 1);
    }

    #[test]
    fn answers_and_commands_carry_the_pasted_text() {
        let (mut a, cat) = fake();
        a.pst = vec!["one\ntwo".into()];
        a.imgs = vec![("image/png", b"x".to_vec())];
        a.ev(json!({"type": "control_request", "request_id": "q", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": [{"question": "x?", "header": "h", "options": [{"label": "1"}]}]}}}));
        let mut q = a.qa.take().expect("question shown");
        q.ans = vec![("x?".into(), "see [\u{2060}pasted #1 +2 lines]".into())];
        a.lqa(q, true);
        a.lcmd("review [\u{2060}pasted #1 +2 lines] [image #1]");
        let v = sent(a, cat);
        assert_eq!(
            v[0]["response"]["response"]["updatedInput"]["answers"]["x?"],
            "see one\ntwo"
        );
        let c = &v[1]["message"]["content"];
        assert_eq!(c[0]["type"], "image");
        assert_eq!(c[1]["text"], "/review one\ntwo [image #1]");
    }

    #[test]
    fn a_prompt_that_starts_with_a_tag_is_a_prompt() {
        for t in [
            "<Button> crashes on click",
            "<img src=x>",
            "< 5 apples",
            "a <tick>",
        ] {
            assert!(!wrapped(t), "{t}");
        }
        for t in [
            "<command-name>/x</command-name>",
            " <system-reminder>\nx",
            "<channel source=\"a\">",
        ] {
            assert!(wrapped(t), "{t}");
        }
        let (mut a, _c) = fake();
        a.ev(json!({"type": "user", "uuid": "u", "origin": {"kind": "human"}, "message": {"role": "user", "content": "<Button> crashes"}}));
        assert!(matches!(a.bs.last(), Some(B::U(t, _)) if t == "<Button> crashes"));
    }

    #[cfg(unix)]
    #[test]
    fn code_mode_takes_the_start_flags() {
        let args: Vec<String> = [
            "--disallowedTools",
            "Bash",
            "--add-dir=/x",
            "--mcp-config",
            "m.json",
            "--append-system-prompt",
            "be brief",
            "--resume",
            "old",
            "--model",
            "a",
            "--dangerously-skip-permissions",
        ]
        .map(String::from)
        .to_vec();
        let f = cm_flags(&args, "plan", Some("b"), Some("low"));
        assert_eq!(
            f.join(" "),
            "--disallowedTools Bash --add-dir=/x --mcp-config m.json --append-system-prompt be brief \
             --permission-mode plan --model b --effort low"
        );
    }

    fn side(args: &[&str], sid: &str, code: bool) -> Vec<String> {
        let args: Vec<String> = args.iter().map(|x| x.to_string()).collect();
        btw_args(&args, sid, code, "why?")
    }

    fn flags_of<'a>(v: &'a [String], name: &str) -> Vec<&'a str> {
        v.windows(2)
            .filter(|w| w[0] == name)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn a_side_question_runs_on_the_model_and_effort_of_the_session() {
        for args in [
            &["--model", "opus", "--effort", "low"][..],
            &["--model=opus", "--effort=low"],
            &[
                "--model",
                "haiku",
                "--effort",
                "max",
                "--model=opus",
                "--effort",
                "low",
            ],
        ] {
            for (sid, code) in [("s1", false), ("s1", true), ("", false)] {
                let v = side(args, sid, code);
                assert_eq!(flags_of(&v, "--model"), ["opus"], "{args:?} {sid} {code}");
                assert_eq!(flags_of(&v, "--effort"), ["low"], "{args:?} {sid} {code}");
                assert!(v.last().is_some_and(|q| q.ends_with("why?")), "{v:?}");
            }
        }
    }

    #[test]
    fn a_side_question_takes_nothing_else_from_the_session() {
        let v = side(
            &[
                "--dangerously-skip-permissions",
                "--permission-mode",
                "bypassPermissions",
                "--allowedTools",
                "Bash",
                "--tools=default",
                "--add-dir=/x",
                "--settings",
                "{}",
                "--mcp-config",
                "m.json",
                "--append-system-prompt",
                "be brief",
                "--resume",
                "old",
                "--model",
                "opus",
            ],
            "s1",
            false,
        );
        let q = "Side question, answer briefly in 1-3 sentences without tools: why?";
        assert_eq!(
            v,
            [
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--tools",
                "",
                "--no-session-persistence",
                "--model",
                "opus",
                "--resume",
                "s1",
                "--fork-session",
                q,
            ]
        );
    }

    #[test]
    fn a_side_question_without_a_choice_passes_no_model_or_effort() {
        for args in [
            &[][..],
            &["--model", "--verbose", "--effort="],
            &["--effort", "auto"],
            &["--models", "x", "--effort-x=low"],
        ] {
            let v = side(args, "s1", false);
            assert!(
                !v.iter()
                    .any(|x| x.starts_with("--model") || x.starts_with("--effort")),
                "{args:?} {v:?}"
            );
        }
    }

    #[test]
    fn a_side_question_thinks_at_the_level_of_ultracode_without_its_workflows() {
        let v = side(&["--effort", "ultracode"], "s1", false);
        assert_eq!(flags_of(&v, "--effort"), ["xhigh"]);
    }

    #[test]
    fn a_question_before_the_first_message_is_not_taken_for_a_tool() {
        let v = side(&[], "", false);
        let tools = v.iter().position(|x| x == "--tools").expect("no tools");
        assert_eq!(v[tools + 1], "");
        assert!(v[tools + 2].starts_with("--"), "{v:?}");
    }

    #[test]
    fn a_side_question_follows_model_and_effort_commands() {
        let (mut a, _c) = fake();
        cl(&mut a.en).expect("claude runs").args = vec!["--model=haiku".into()];
        a.lcmd("model opus");
        a.lcmd("effort max");
        let args = clr(&a.en).map(|l| l.args.clone()).unwrap_or_default();
        let v = btw_args(&args, "s1", false, "why?");
        assert_eq!(flags_of(&v, "--model"), ["claude-opus-5-5"]);
        assert_eq!(flags_of(&v, "--effort"), ["max"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_code_session_is_still_loaded_again_when_code_mode_ends() {
        let (mut a, _c) = fake();
        let (s, _tty) = crate::cm::tests::fake(None, "");
        let l = cl(&mut a.en).expect("claude runs");
        l.cs = Some(s);
        l.sid = "x".into();
        a.cmsend("hi", &[]);
        a.csev(crate::cm::Se::Fail("The code mode session exited.".into()));
        let l = cl(&mut a.en).expect("claude runs");
        assert!(l.cs.is_none());
        assert_eq!(l.endcode().as_deref(), Some("x"));
        assert_eq!(l.endcode(), None, "once loaded there is nothing left");
    }

    #[cfg(unix)]
    #[test]
    fn esc_lets_the_waiting_message_go_next_and_a_second_one_gives_it_back() {
        let (mut a, _c) = fake();
        let (s, _tty) = crate::cm::tests::fake(None, "Working… (esc to interrupt)");
        cl(&mut a.en).expect("claude runs").cs = Some(s);
        a.busy = true;
        a.bs = vec![B::U("next".into(), String::new())];
        a.cmsend("next", &[]);
        a.estop();
        let said = |a: &App, t: &str| a.bs.iter().any(|b| matches!(b, B::Sys(s) if s == t));
        assert!(a.busy && said(&a, "the waiting message goes next"));
        assert!(
            cl(&mut a.en).is_some_and(|l| l.int.is_none()),
            "no time limit"
        );
        a.estop();
        assert!(!a.busy);
        assert_eq!(a.inp, "", "not before claude's box is seen to hold it");
        let back = |a: &mut App, t: &[&str]| {
            let c = cl(&mut a.en).and_then(|l| l.cs.as_mut()).expect("runs");
            c.back = t.iter().map(|t| t.to_string()).collect();
            a.csev(crate::cm::Se::Back);
        };
        back(&mut a, &["next"]);
        assert_eq!(a.inp, "next");
        assert!(!a.bs.iter().any(|b| matches!(b, B::U(..))));
        a.inp.clear();
        back(&mut a, &["/context"]);
        assert_eq!(a.inp, "/context");
    }

    #[cfg(unix)]
    #[test]
    fn a_code_mode_message_after_a_mode_change_waits_for_the_new_mode() {
        let (mut a, _c) = fake();
        let (s, _tty) = crate::cm::tests::fake(None, "");
        cl(&mut a.en).expect("claude runs").cs = Some(s);
        a.lmode(2);
        a.cmsend("and now this", &[]);
        let l = cl(&mut a.en).expect("claude runs");
        assert_eq!(l.held.len(), 1);
        assert!(l.holds() && l.cs.as_ref().is_some_and(|c| c.busy));
        a.busy = true;
        a.stop();
        assert!(matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("goes along")));
    }

    #[cfg(unix)]
    #[test]
    fn a_code_mode_question_is_a_menu_like_the_others() {
        let menu = |what: &str, opts: &[&str], ticks: Option<Vec<bool>>, text| crate::cm::Menu {
            head: "permission".into(),
            what: what.into(),
            q: "Do you want to proceed?".into(),
            opts: opts
                .iter()
                .map(|o| (o.to_string(), String::new()))
                .collect(),
            ticks,
            text,
            alone: false,
        };
        let (mut a, _c) = fake();
        let (s, _tty) = crate::cm::tests::fake(None, "");
        cl(&mut a.en).expect("claude runs").cs = Some(s);
        let press = |a: &mut App, codes: &[KeyCode]| {
            a.step();
            a.t += 60;
            for c in codes {
                a.key(KeyEvent::new(*c, Km::NONE));
            }
        };
        let yes = ["Yes", "Yes, and switch to auto mode · it asks less", "No"];
        a.csev(crate::cm::Se::Ask(menu("rm x", &yes, None, false)));
        press(&mut a, &[KeyCode::Down, KeyCode::Enter]);
        assert!(a.qa.is_none() && a.mode == 3);
        assert!(matches!(a.bs.last(), Some(B::Ask(k)) if k.ans == Some('y') && k.cmd == "rm x"));
        a.csev(crate::cm::Se::Ask(menu("rm y", &yes, None, false)));
        press(
            &mut a,
            &[KeyCode::Down, KeyCode::Down, KeyCode::Down, KeyCode::Down],
        );
        assert_eq!(a.qa.as_ref().map(|q| q.sel), Some(2));
        press(&mut a, &[KeyCode::Esc]);
        assert!(a.qa.is_none());
        assert!(matches!(a.bs.last(), Some(B::Ask(k)) if k.ans == Some('n')));
        // the same words in a question of Claude's own
        a.csev(crate::cm::Se::Ask(menu("", &yes, None, true)));
        a.mode = 0;
        press(&mut a, &[KeyCode::Down, KeyCode::Enter]);
        assert!(a.qa.is_none() && a.mode == 0);
        // answered on the other side, or the turn is over
        a.csev(crate::cm::Se::Ask(menu(
            "",
            &["a", "b"],
            Some(vec![false; 2]),
            true,
        )));
        a.csev(crate::cm::Se::Gone);
        assert!(a.qa.is_none());
        assert!(matches!(a.bs.last(), Some(B::Sys(t)) if t == "question withdrawn"));
        // the box of a command that was still open is not marked as refused
        a.csev(crate::cm::Se::Ask(menu("rm z", &yes, None, false)));
        a.csev(crate::cm::Se::Gone);
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Ask(k) if k.ans == Some('w') && k.cmd == "rm z"))
        );
    }

    #[test]
    fn a_turn_that_starts_by_itself_has_its_own_clock() {
        let (mut a, _c) = fake();
        a.t = 5000;
        a.ev(json!({"type": "stream_event", "event": {"type": "message_start", "message": {}}}));
        assert!(a.busy);
        assert_eq!((a.t0, a.tb), (5000, a.bs.len()));
        #[cfg(unix)]
        {
            a.busy = false;
            a.t = 9000;
            a.csev(crate::cm::Se::Begin);
            assert!(a.busy && a.t0 == 9000);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_code_mode_message_keeps_the_app_busy() {
        let (mut a, _c) = fake();
        let (s, _tty) = crate::cm::tests::fake(None, "");
        cl(&mut a.en).expect("claude runs").cs = Some(s);
        a.busy = true;
        a.csev(crate::cm::Se::Done(json!({})));
        assert!(a.busy);
        cl(&mut a.en)
            .and_then(|l| l.cs.as_mut())
            .expect("set above")
            .busy = false;
        a.csev(crate::cm::Se::Done(json!({})));
        assert!(!a.busy);
    }

    #[cfg(unix)]
    fn holding() -> (App, Child, std::os::fd::OwnedFd) {
        let (mut a, c) = fake();
        let (s, tty) = crate::cm::tests::fake(None, "");
        cl(&mut a.en).expect("claude").cs = Some(s);
        a.lmode(2);
        a.busy = true;
        a.cmsend("HELDTEXT", &[]);
        assert!(clr(&a.en).is_some_and(|l| l.holds()));
        (a, c, tty)
    }

    #[cfg(unix)]
    #[test]
    fn a_waiting_message_goes_along_when_code_mode_is_switched_off() {
        let (mut a, cat, _tty) = holding();
        a.stop();
        a.lcode("off");
        let l = cl(&mut a.en).expect("claude");
        assert_eq!(l.unwait("/compact", &[]).len(), 1);
        assert!(l.holds());
        let l =
            a.bs.iter()
                .filter(|b| matches!(b, B::Sys(t) if t.contains("goes along")));
        assert_eq!(l.count(), 1, "said once");
        a.esubmit("NEXT".into());
        let v = sent(a, cat);
        let out = Value::from(v).to_string();
        assert!(out.contains("HELDTEXT\\nNEXT"), "{out}");
    }

    #[cfg(unix)]
    #[test]
    fn clear_puts_a_waiting_message_back_into_the_input() {
        let (mut a, _c, _tty) = holding();
        a.bs.push(B::U("HELDTEXT".into(), String::new()));
        a.inp = "typed".into();
        a.adopt(App::new());
        assert_eq!(a.inp, "HELDTEXT\ntyped");
        assert!(
            a.toast
                .as_ref()
                .is_some_and(|t| t.0.contains("back in the input"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_waiting_message_goes_to_the_next_engine_only_once() {
        let (mut a, _c, _tty) = holding();
        a.bs.clear();
        a.bs.push(B::U("first".into(), String::new()));
        a.bs.push(B::T("answer".into()));
        a.bs.push(B::U("HELDTEXT".into(), String::new()));
        a.stop();
        a.switch("codex\t");
        assert_eq!(a.inp, "HELDTEXT");
        let c = a.carry.clone().unwrap_or_default();
        assert!(c.contains("first") && !c.contains("HELDTEXT"), "{c}");
        assert_eq!(a.users().len(), 1);
    }

    #[test]
    fn a_session_that_starts_over_is_told_the_chat_that_stays() {
        let bs = [
            B::U("old question".into(), String::new()),
            B::T("old answer".into()),
        ];
        let c = told(&bs).unwrap_or_default();
        assert!(
            c.contains("old question") && c.contains("old answer"),
            "{c}"
        );
        assert_eq!(told(&[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn code_mode_that_ends_in_a_turn_says_that_a_message_waits() {
        let (mut a, _c, _tty) = holding();
        a.csev(crate::cm::Se::Fail("the session ended".into()));
        assert!(matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("goes along")));
        let (mut a, _c, _tty) = holding();
        a.bs.clear();
        a.lcode("off");
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Sys(t) if t.contains("goes along")))
        );
    }

    #[cfg(unix)]
    #[test]
    fn messages_that_wait_go_out_up_to_the_next_command() {
        let (mut a, _c, _tty) = holding();
        let l = cl(&mut a.en).expect("claude");
        l.held.clear();
        for t in ["one", "/etc/hosts and this", "/compact", "two"] {
            l.held.push((t.into(), vec![]));
        }
        assert_eq!(joined(&l.unwait("", &[])).0, "one\n/etc/hosts and this");
        assert_eq!(joined(&l.unwait("three", &[])).0, "/compact");
        assert_eq!(joined(&l.unwait("", &[])).0, "two\nthree");
        assert!(l.unwait("", &[]).is_empty() && !l.holds());
        l.held.push(("four".into(), vec![]));
        assert!(l.cre && l.cs.as_ref().is_some_and(|c| c.busy));
        assert_eq!(l.code_send("", &[], 0, ""), Ok(()));
        assert_eq!(l.held.len(), 1, "sending what waits adds nothing to it");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_goes_alone_while_a_message_waits() {
        use std::io::Read;
        let (mut a, _c, tty) = holding();
        a.stop();
        cl(&mut a.en).expect("claude").cre = false;
        a.cmsend("/compact", &[]);
        let mut f = std::fs::File::from(tty);
        let (mut got, mut b) = (vec![], [0; 256]);
        while !got.windows(6).any(|w| w == b"\x1b[201~") {
            let n = f.read(&mut b).unwrap();
            got.extend_from_slice(&b[..n]);
        }
        let got = String::from_utf8_lossy(&got).to_string();
        assert!(got.contains("\x1b[200~/compact"), "typed: {got:?}");
    }

    #[test]
    fn the_time_since_esc_ends_with_its_claude() {
        let (mut a, _c) = fake();
        a.busy = true;
        a.stop();
        assert!(cl(&mut a.en).is_some_and(|l| l.int.is_some()));
        a.ev(json!({"type": "_eof"}));
        assert!(cl(&mut a.en).is_some_and(|l| l.int.is_none()));
    }

    #[test]
    fn overlapping_requests_are_answered_one_by_one() {
        let (mut a, cat) = fake();
        a.ev(perm("a"));
        a.ev(perm("b"));
        a.ev(json!({"type": "control_request", "request_id": "q", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": [{"question": "x?", "header": "h", "options": [{"label": "1"}]}]}}}));
        assert!(a.ask.is_some());
        assert!(a.qa.is_none());
        a.answer('y');
        assert!(a.ask.is_some());
        a.answer('n');
        assert!(a.ask.is_none());
        let q = a.qa.take().expect("question shown");
        a.lqa(q, false);
        let v = sent(a, cat);
        assert_eq!(
            resp(&v),
            vec![
                ("a".into(), "allow".into()),
                ("b".into(), "deny".into()),
                ("q".into(), "deny".into())
            ]
        );
    }

    #[test]
    fn cancel_and_interrupt_close_pending_requests() {
        let (mut a, cat) = fake();
        a.ev(perm("a"));
        a.ev(perm("b"));
        a.ev(perm("c"));
        a.ev(json!({"type": "control_cancel_request", "request_id": "a"}));
        assert!(a.ask.is_some());
        a.ev(json!({"type": "control_cancel_request", "request_id": "c"}));
        a.ev(perm("d"));
        a.stop();
        assert!(a.ask.is_none());
        let v = sent(a, cat);
        assert_eq!(
            resp(&v),
            vec![("d".into(), "deny".into()), ("b".into(), "deny".into())]
        );
    }

    #[test]
    fn an_answer_that_was_not_streamed_is_shown_once() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        a.ev(streamed(
            json!({"type": "message_start", "message": {"id": "msg_1"}}),
        ));
        a.ev(streamed(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "Bash"}})));
        a.ev(whole(
            "msg_1",
            json!({"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}),
        ));
        a.ev(json!({"type": "user", "session_id": "s", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": "a"}]}}));
        // the stream of the next call failed, claude asks again without streaming
        a.ev(whole(
            "msg_2",
            json!({"type": "thinking", "thinking": "hmm"}),
        ));
        a.ev(whole(
            "msg_2",
            json!({"type": "text", "text": "THE ANSWER"}),
        ));
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "THE ANSWER", "session_id": "s"}));
        assert_eq!(said(&a), ["hmm", "THE ANSWER"], "{:?}", a.bs);
    }

    #[test]
    fn a_broken_stream_leaves_only_the_whole_answer() {
        // the lines of Claude Code 2.1.355 with an API that closes the connection
        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        for id in ["msg_1", "msg_2"] {
            half(&mut a, id, 0);
            a.ev(json!({"type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 10, "retry_delay_ms": 573, "error": "unknown", "session_id": "s"}));
            assert_eq!(said(&a), ["half of the"], "{:?}", a.bs);
        }
        a.ev(whole(
            "msg_3",
            json!({"type": "text", "text": "THE ANSWER"}),
        ));
        a.ev(json!({"type": "result", "subtype": "success", "is_error": false, "result": "THE ANSWER", "session_id": "s"}));
        assert_eq!(said(&a), ["THE ANSWER"], "{:?}", a.bs);
    }

    #[test]
    fn a_retry_that_streams_replaces_only_what_claude_gave_up() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        a.ev(streamed(
            json!({"type": "message_start", "message": {"id": "msg_1"}}),
        ));
        a.ev(streamed(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking"}})));
        a.ev(streamed(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "kept"}})));
        a.ev(streamed(
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text"}}),
        ));
        a.ev(streamed(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "half"}})));
        a.ev(streamed(json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "t1", "name": "Bash"}})));
        a.ev(abandon(1));
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Tl(t) if t.st == St::Err && t.sum == "not run")),
            "{:?}",
            a.bs
        );
        a.ev(streamed(
            json!({"type": "message_start", "message": {"id": "msg_2"}}),
        ));
        a.ev(streamed(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text"}}),
        ));
        a.ev(streamed(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "all of it"}})));
        assert_eq!(said(&a), ["kept", "all of it"], "{:?}", a.bs);
    }

    #[test]
    fn a_block_that_breaks_off_without_an_end_is_not_open_anymore() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        a.ev(streamed(
            json!({"type": "message_start", "message": {"id": "msg_1"}}),
        ));
        a.ev(streamed(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})));
        a.ev(streamed(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "half"}})));
        assert!(a.streaming().is_some());
        a.ev(abandon(0));
        assert!(a.streaming().is_none());
        a.ev(whole(
            "msg_2",
            json!({"type": "text", "text": "THE ANSWER"}),
        ));
        assert_eq!(said(&a), ["THE ANSWER"], "{:?}", a.bs);
        // what was given up is not in the text for a new session either
        assert_eq!(crate::kept_text(&a.bs), "Assistant: THE ANSWER");
    }

    #[test]
    fn a_broken_stream_that_nothing_replaces_stays() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.busy = true;
        half(&mut a, "msg_1", 0);
        a.ev(json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "session_id": "s"}));
        // the next turn must not take it away either
        half(&mut a, "msg_2", 1);
        assert_eq!(said(&a), ["half of the", "half of the"], "{:?}", a.bs);
    }

    /// Message `id` streams half a reply, then claude gives up the blocks from index `from` on.
    fn half(a: &mut App, id: &str, from: u64) {
        a.ev(streamed(
            json!({"type": "message_start", "message": {"id": id}}),
        ));
        a.ev(streamed(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})));
        a.ev(streamed(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "half of the"}})));
        a.ev(streamed(json!({"type": "content_block_stop", "index": 0})));
        a.ev(abandon(from));
    }

    /// The `message_stop` claude makes itself when it stops reading a message.
    fn abandon(from: u64) -> Value {
        let mut v = streamed(json!({"type": "message_stop"}));
        v["abandoned_blocks"] = json!({"from_block_index": from});
        v
    }

    #[cfg(unix)]
    #[test]
    fn a_code_mode_answer_is_shown_once() {
        let (mut a, _c) = fake();
        a.bs.clear();
        a.csev(crate::cm::Se::Ev(whole(
            "msg_1",
            json!({"type": "text", "text": "THE ANSWER"}),
        )));
        assert_eq!(said(&a), ["THE ANSWER"], "{:?}", a.bs);
    }

    /// A `stream_event` line as claude writes it.
    fn streamed(v: Value) -> Value {
        json!({"type": "stream_event", "event": v, "session_id": "s"})
    }

    /// An `assistant` line of message `id` with one block.
    fn whole(id: &str, block: Value) -> Value {
        json!({"type": "assistant", "session_id": "s", "message": {"id": id, "model": "claude-opus-5-6", "content": [block]}})
    }

    /// The replies and thoughts in the chat.
    fn said(a: &App) -> Vec<&str> {
        a.bs.iter()
            .filter_map(|b| match b {
                B::T(t) | B::Th(t) if !t.is_empty() => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_withdrawn_permission_question_is_not_called_denied() {
        let (mut a, _c) = fake();
        a.ev(perm("a"));
        // answered elsewhere, so claude takes the question back
        a.ev(json!({"type": "control_cancel_request", "request_id": "a"}));
        assert!(a.ask.is_none());
        assert!(
            matches!(a.bs.last(), Some(B::Ask(k)) if k.ans == Some('w')),
            "{:?}",
            a.bs
        );
    }

    #[test]
    fn a_mode_claude_changes_itself_is_shown_and_kept() {
        let (mut a, _c) = fake();
        a.mode = 4;
        a.ev(json!({"type": "system", "subtype": "status", "status": null, "permissionMode": "plan", "session_id": "s"}));
        assert_eq!(a.mode, 2);
        let args = cl(&mut a.en).map(|l| l.args.clone()).unwrap_or_default();
        assert!(
            args.windows(2).any(|w| w == ["--permission-mode", "plan"]),
            "{args:?}"
        );
    }

    #[test]
    fn mode_changes_reach_the_restart_args() {
        let (mut a, cat) = fake();
        if let Some(l) = cl(&mut a.en) {
            l.args = vec!["--permission-mode".into(), "bypassPermissions".into()];
        }
        a.lmode(0);
        let ar = clr(&a.en).map(|l| l.args.clone()).unwrap_or_default();
        let _ = sent(a, cat);
        assert_eq!(ar, vec!["--permission-mode".to_string(), "default".into()]);
    }

    fn effort_app(args: &[&str]) -> (App, Child) {
        let (mut a, cat) = fake();
        cl(&mut a.en).expect("claude runs").args = args.iter().map(|x| x.to_string()).collect();
        a.effs = "high".into();
        a.cinfo = json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-6", "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "small", "resolvedModel": "claude-small-1", "supportedEffortLevels": ["low", "high"]},
            {"value": "plain", "resolvedModel": "claude-plain-1"},
        ]});
        (a, cat)
    }

    fn restart_args(a: &App) -> String {
        clr(&a.en).map(|l| l.args.join(" ")).unwrap_or_default()
    }

    fn applied(v: &[Value]) -> Vec<Value> {
        v.iter()
            .filter(|x| x["request"]["subtype"] == "apply_flag_settings")
            .map(|x| x["request"]["settings"].clone())
            .collect()
    }

    fn last_note(a: &App) -> &str {
        match a.bs.last() {
            Some(B::Sys(t)) => t,
            x => panic!("no note: {x:?}"),
        }
    }

    #[test]
    fn an_unknown_effort_level_changes_nothing() {
        let (mut a, cat) = effort_app(&["--effort", "high"]);
        for typo in ["hgih", "high please", "ultracode maybe", "\"high\""] {
            a.lcmd(&format!("effort {typo}"));
            assert_eq!(a.effs, "high", "{typo}");
            assert_eq!(restart_args(&a), "--effort high", "{typo}");
            let note = last_note(&a);
            assert!(note.contains(typo), "{note}");
            assert!(
                note.contains("low, medium, high, xhigh, max, auto or ultracode"),
                "{note}"
            );
        }
        a.lcmd("effort   ");
        assert!(a.pk.as_ref().is_some_and(|p| p.kind == 1));
        assert_eq!(a.effs, "high");
        assert!(applied(&sent(a, cat)).is_empty());
    }

    #[test]
    fn an_effort_level_counts_in_any_case() {
        let (mut a, cat) = effort_app(&["--effort=low"]);
        a.lcmd("effort  XHigh ");
        assert_eq!(a.effs, "xhigh");
        assert_eq!(restart_args(&a), "--effort xhigh");
        assert_eq!(applied(&sent(a, cat)), [json!({"effortLevel": "xhigh"})]);
    }

    #[test]
    fn effort_levels_are_those_of_the_current_model() {
        for args in [
            &["--model", "small"][..],
            &["--model=small"],
            &["--model", "claude-small-1"],
        ] {
            let (mut a, _c) = effort_app(args);
            a.lcmd("effort max");
            assert_eq!(a.effs, "high", "{args:?}");
            assert!(last_note(&a).contains("use low, high, auto"), "{args:?}");
            a.lcmd("effort LOW");
            assert_eq!(a.effs, "low", "{args:?}");
        }
        let (mut a, _c) = effort_app(&[]);
        a.cset = json!({"applied": {"model": "claude-small-1"}});
        a.lcmd("effort max");
        assert_eq!(a.effs, "high");
        a.effortpicker();
        assert_eq!(a.pk.as_ref().map(|p| p.items.len()), Some(2));
        for args in [&["--model", "plain"][..], &["--model", "not-listed"], &[]] {
            let (mut a, _c) = effort_app(args);
            a.lcmd("effort max");
            assert_eq!(a.effs, "max", "{args:?}");
        }
    }

    #[test]
    fn effort_auto_resets_to_the_level_of_claude() {
        for word in ["auto", "Auto", "unset"] {
            let (mut a, cat) = effort_app(&["--effort", "high"]);
            a.lcmd(&format!("effort {word}"));
            assert_eq!(a.effs, "", "{word}");
            let args = clr(&a.en).map(|l| l.args.clone()).unwrap_or_default();
            assert_eq!(args, ["--effort", "auto"], "{word}");
            let f = cm_flags(&args, "plan", None, None);
            assert_eq!(f, ["--permission-mode", "plan"], "{word}");
            assert_eq!(applied(&sent(a, cat)), [json!({"effortLevel": null})]);
        }
    }

    #[test]
    fn effort_takes_ultracode_on_and_off() {
        let (mut a, cat) = effort_app(&[]);
        a.lcmd("effort UltraCode");
        assert_eq!(restart_args(&a), "--effort ultracode");
        a.effs = "xhigh".into();
        a.lcmd("effort ultracode  off");
        assert_eq!(a.effs, "xhigh");
        assert_eq!(restart_args(&a), "--effort xhigh");
        a.lcmd("effort ultracode on");
        assert_eq!(a.effs, "ultracode");
        assert_eq!(
            applied(&sent(a, cat)),
            [
                json!({"effortLevel": "ultracode"}),
                json!({"ultracode": false}),
                json!({"effortLevel": "ultracode"}),
            ]
        );
    }

    #[test]
    fn ultracode_is_refused_where_claude_does_not_offer_it() {
        let (mut a, cat) = effort_app(&[]);
        a.cset = json!({"applied": {"ultracodeAvailable": false}});
        a.lcmd("effort ultracode");
        assert_eq!(a.effs, "high");
        assert!(last_note(&a).ends_with("xhigh, max or auto"));
        assert!(applied(&sent(a, cat)).is_empty());
    }

    #[test]
    fn a_refused_effort_change_goes_back() {
        let no = |id: &str| json!({"type": "control_response", "response": {"subtype": "error", "request_id": id, "error": "not allowed here"}});
        let ok = |id: &str| json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {}}});
        let (mut a, _c) = effort_app(&["--model", "default"]);
        a.lcmd("effort max");
        a.ev(no("eff-1"));
        assert_eq!(a.effs, "high");
        assert_eq!(restart_args(&a), "--model default");
        let note = a.bs.iter().rev().find_map(|b| match b {
            B::Sys(t) => Some(t.clone()),
            _ => None,
        });
        assert!(
            note.as_ref()
                .is_some_and(|t| t.contains("high") && t.contains("not allowed here")),
            "{note:?}"
        );

        let (mut a, _c) = effort_app(&["--effort", "high"]);
        a.lcmd("effort low");
        a.lcmd("effort max");
        a.ev(ok("eff-1"));
        let ask = clr(&a.en).map(|l| l.rid).unwrap_or_default() - 1;
        a.ev(no(&format!("eff-{ask}")));
        assert_eq!(a.effs, "low");
        assert_eq!(restart_args(&a), "--effort low");

        let (mut a, _c) = effort_app(&["--effort", "high"]);
        a.lcmd("effort low");
        a.lcmd("effort max");
        a.ev(no("eff-1"));
        assert_eq!(a.effs, "max");
        let ask = clr(&a.en).map(|l| l.rid).unwrap_or_default() - 1;
        a.ev(no(&format!("eff-{ask}")));
        assert_eq!(a.effs, "high");
        assert_eq!(restart_args(&a), "--effort high");
    }

    #[test]
    fn dead_engine_clears_busy_on_stop() {
        let (mut a, cat) = fake();
        a.ev(json!({"type": "_eof"}));
        a.busy = true;
        a.stop();
        assert!(!a.busy);
        let _ = sent(a, cat);
    }
}

#[cfg(test)]
mod strip_tests {
    use super::strip;

    #[test]
    fn osc_sequences_are_removed_whole() {
        assert_eq!(
            strip("a\x1b]8;;https://x.y\x1b\\link\x1b]8;;\x1b\\ b"),
            "alink b"
        );
        assert_eq!(strip("\x1b]0;title\x07ok"), "ok");
        assert_eq!(strip("\x1b[1mbold\x1b[0m"), "bold");
    }

    #[test]
    fn strings_of_images_and_passthrough_are_removed_whole() {
        // a sixel image (DCS), a kitty image (APC) and an OSC 52 wrapped for tmux
        assert_eq!(strip("a\x1bPq#0;2;0;0;0#0~~\x1b\\b"), "ab");
        assert_eq!(strip("x\x1b_Gf=24,s=1;AAAA\x1b\\y"), "xy");
        assert_eq!(strip("1\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\2"), "12");
        assert_eq!(strip("p\x1b^note\x1b\\q\x1bXs\x1b\\r"), "pqr");
    }

    #[test]
    fn charset_escapes_are_removed_whole() {
        // what tput sgr0 prints for xterm-256color
        assert_eq!(strip("\x1b[1mbold\x1b(B\x1b[m"), "bold");
        assert_eq!(strip("a\x1b)0b\x1b7c"), "abc");
    }

    #[test]
    fn a_line_stays_until_text_after_a_carriage_return_replaces_it() {
        assert_eq!(strip("Step 1\rStep 2\rStep 3\r"), "Step 3");
        assert_eq!(strip("a\r\r\nb\r\r\n"), "a\nb\n");
        assert_eq!(strip("50%\r100%\r\ndone\r\x1b[K"), "100%\n");
    }
}
