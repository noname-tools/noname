//! Runs an engine CLI once per message (`codex exec`, `opencode run`, `agy -p`) and turns its
//! JSON lines into [`Ev`]s through a [`Proto`].

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::thread;

use serde_json::{Value, json};

use super::{Engine, Ev, Prompt, Reply, spawn_err};
use crate::proc;

/// The most bytes the engine log holds before it starts over.
const MAXLOG: u64 = 32 << 20;

/// The most bytes of a run's stderr kept, from its end, to explain a failed run.
const ERRTAIL: usize = 4096;

/// Opens the engine log for appending, readable by the owner only; a file already over the cap starts empty.
fn openlog(p: &str) -> std::io::Result<std::fs::File> {
    let f =
        crate::sys::owner_only(std::fs::OpenOptions::new().create(true).append(true)).open(p)?;
    if f.metadata()?.len() > MAXLOG {
        f.set_len(0)?;
    }
    Ok(f)
}

/// The raw event log `NONAME_ENGINE_LOG=FILE` asks for, for bug reports about an engine.
pub(crate) struct Log {
    file: Option<std::fs::File>,
    logged: u64,
}

impl Log {
    /// Opens the log when one is asked for; `note` hears why it cannot be written.
    pub(crate) fn from_env(note: &impl Fn(String)) -> Log {
        let mut file = None;
        let asked = std::env::var("NONAME_ENGINE_LOG")
            .ok()
            .filter(|x| !x.is_empty());
        if let Some(p) = asked {
            match openlog(&p) {
                Ok(f) => file = Some(f),
                Err(e) => note(format!("NONAME_ENGINE_LOG {p}: {e}")),
            }
        }
        Log { file, logged: 0 }
    }

    /// Appends the line `l`, starting over past the cap.
    pub(crate) fn line(&mut self, l: &str, note: &impl Fn(String)) {
        if let Some(f) = &mut self.file
            && self.logged > MAXLOG
        {
            self.logged = 0;
            if let Err(e) = f.set_len(0) {
                note(format!("NONAME_ENGINE_LOG stopped: {e}"));
                self.file = None;
            }
        }
        if let Some(f) = &mut self.file {
            if let Err(e) = writeln!(f, "{l}") {
                note(format!("NONAME_ENGINE_LOG stopped: {e}"));
                self.file = None;
            }
            self.logged += l.len() as u64 + 1;
        }
    }
}

/// The session state a CLI run needs to build its command line.
pub(crate) struct Req<'a> {
    /// Session to continue, if one is known.
    pub(crate) tid: Option<&'a str>,
    /// Whether to continue the latest session (`-c` on the command line, no id yet).
    pub(crate) last: bool,
    /// Arguments passed through to the CLI; `--model` is already `-m`.
    pub(crate) args: &'a [String],
    /// Text and permission mode of the message.
    pub(crate) p: &'a Prompt<'a>,
    /// The images of the message as files.
    pub(crate) imgs: &'a [PathBuf],
}

/// How one engine CLI is called and how its output reads.
pub(crate) trait Proto: 'static {
    /// Short name of the engine.
    const NAME: &'static str;
    /// Model from the engine's own config, used when no `-m` is given.
    fn cfg_model(&self) -> String;
    /// The command for one message and the text to write to its stdin, if any.
    fn build(&self, r: &Req) -> (Command, Option<String>);
    /// Called before each message; `fresh` when it starts a new session.
    fn begin(&mut self, _fresh: bool) {}
    /// Turns one JSON line into events. `Ev::Model` and session ids are picked up by `Cli`.
    fn parse(&mut self, e: &Value, sid: &mut Option<String>) -> Vec<Ev>;
    /// Takes one stderr line.
    fn stderr(&mut self, _l: &str) {}
    /// Events for the end of the run, before `Ev::Done`.
    fn finish(&mut self) -> Vec<Ev> {
        vec![]
    }
    /// Events that arrived outside a run, such as output of a background command.
    fn pending(&mut self) -> Vec<Ev> {
        vec![]
    }
    /// Why message `s` cannot be sent, as a note for the chat.
    fn refuses(&self, _s: &str) -> Option<String> {
        None
    }
    /// Runs an engine specific slash command.
    fn command(&mut self, _c: &str, _arg: &str, _args: &mut Vec<String>) -> Reply {
        Reply::Unknown
    }
    /// The engine's own commands for the `/` menu.
    fn commands(&self) -> Vec<(String, String)> {
        vec![]
    }
    /// Whether the engine reports usage numbers.
    fn limits(&self) -> bool {
        false
    }
    /// Whether [`Proto::sessions`] works.
    fn lists(&self) -> bool {
        false
    }
    /// The sessions of folder `cwd`, newest first, as (id, title, details).
    fn sessions(_cwd: &str) -> Result<Vec<super::Sess>, String> {
        Err(format!("{} cannot list its sessions", Self::NAME))
    }
    /// Whether the agent opens an image by its path, maybe again in a later turn, so the file has
    /// to stay until the session ends. Without that it goes when the run does.
    fn reopens(&self) -> bool {
        false
    }
    /// Whether the CLI cannot cut its sessions, so a rewind starts a new session that hears the
    /// kept chat with its first message instead.
    fn replays(&self) -> bool {
        false
    }
    /// Copies session `sid` without its last `back` turns and returns the copy's id, or `None`
    /// when nothing is left, so the next message starts a new session.
    fn rewind(_sid: &str, _back: usize) -> Result<Option<String>, String> {
        Err(format!("{} cannot rewind its session", Self::NAME))
    }
}

/// An image as a file, removed when dropped.
struct Img(PathBuf);

impl Drop for Img {
    fn drop(&mut self) {
        // lint-allow(drop-call-result): cleanup in drop has nowhere to report a failure
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Appends line `l` to `buf`, dropping the oldest lines past [`ERRTAIL`] bytes.
pub(crate) fn keep_tail(buf: &mut String, l: &str) {
    buf.push_str(l);
    buf.push('\n');
    if buf.len() > 2 * ERRTAIL {
        let mut cut = buf.len() - ERRTAIL;
        while !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

/// Sets the `-m` model flag in `args`.
pub(crate) fn set_model(args: &mut Vec<String>, m: &str) {
    match args.iter().position(|a| a == "-m") {
        Some(i) if i + 1 < args.len() => args[i + 1] = m.to_string(),
        _ => args.extend(["-m".to_string(), m.to_string()]),
    }
}

/// An engine that runs CLI `P` once per message.
pub(crate) struct Cli<P: Proto> {
    pub(crate) p: P,
    pub(crate) tid: Option<String>,
    pub(crate) last: bool,
    pub(crate) args: Vec<String>,
    ch: Option<Child>,
    rx: Option<Receiver<Value>>,
    /// Environment folders with skills, announced in the first message of a session.
    env: Vec<std::path::PathBuf>,
    /// Whether the session knows the skills: it was told, or it is an older one.
    primed: bool,
    /// The chat a new session hears with its first message, kept until a session has it.
    carry: Option<String>,
    /// Whether the message of the current run is no command, so it brings both along.
    told: bool,
    /// The images of this session that are still needed.
    imgs: Vec<Img>,
    /// The end of the current run's stderr, at most about [`ERRTAIL`] bytes.
    err: String,
    /// Whether the current run showed any reply text.
    said: bool,
    /// Whether the CLI reported an error of this run itself.
    erred: bool,
}

/// `why` a run of the CLI `name` failed, with what the user can do about it.
pub(crate) fn advice(name: &str, why: &str) -> String {
    let l = why.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| l.contains(w));
    let num = |n: &str| {
        l.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == n)
    };
    if num("429") || has(&["rate limit", "usage limit", "quota"]) {
        format!("the usage limit is reached ({why})  ·  send the message again later")
    } else if num("401") || has(&["unauthorized", "not logged in", "please log in"]) {
        format!("you are not signed in ({why})  ·  run `{name}` once in a terminal and sign in")
    } else if has(&[
        "could not resolve",
        "network is unreachable",
        "network error",
        "connection refused",
        "connection reset",
        "connection timed out",
    ]) {
        format!("no connection ({why})  ·  check the internet and send the message again")
    } else {
        format!("{why}  ·  send the message again")
    }
}

impl<P: Proto> Cli<P> {
    /// Reads `-c`, `-r ID` and `-m`/`--model` from `args`; the rest goes to the CLI.
    pub(crate) fn new(p: P, args: Vec<String>) -> Self {
        let mut rest = vec![];
        let mut last = false;
        let mut tid = None;
        let mut it = args.into_iter();
        while let Some(x) = it.next() {
            match x.as_str() {
                "-c" | "--continue" => last = true,
                "-r" | "--resume" => tid = it.next(),
                "--model" | "-m" => {
                    if let Some(m) = it.next() {
                        rest.extend(["-m".to_string(), m]);
                    }
                }
                _ => rest.push(x),
            }
        }
        Cli {
            p,
            primed: last || tid.is_some(),
            tid,
            last,
            args: rest,
            ch: None,
            rx: None,
            env: vec![],
            carry: None,
            told: false,
            imgs: vec![],
            err: String::new(),
            said: false,
            erred: false,
        }
    }

    /// The command line and stdin text for prompt `p` with its images in the files `imgs`.
    pub(crate) fn build(&self, p: &Prompt, imgs: &[PathBuf]) -> (Command, Option<String>) {
        self.p.build(&Req {
            tid: self.tid.as_deref(),
            last: self.last,
            args: &self.args,
            p,
            imgs,
        })
    }

    /// Writes the images of `p` to files, which [`Cli::drop_imgs`] removes again.
    fn save_imgs(&mut self, p: &Prompt) -> Vec<PathBuf> {
        let v: Vec<PathBuf> = p
            .imgs
            .iter()
            .enumerate()
            .filter_map(|(k, (m, b))| {
                let (id, t, x) = (std::process::id(), p.t, crate::img::ext(m));
                let f = crate::sys::tmp_write(&format!("noname-{id}-{t}-{k}.{x}"), b);
                if f.is_none() {
                    crate::report(format!(
                        "image {} was not sent: no file could be made for it in {}",
                        k + 1,
                        crate::shown_path(&std::env::temp_dir().to_string_lossy())
                    ));
                }
                f
            })
            .collect();
        self.imgs.extend(v.iter().cloned().map(Img));
        v
    }

    /// Removes the image files the end of a run leaves without use.
    fn drop_imgs(&mut self) {
        if !self.p.reopens() {
            self.imgs.clear();
        }
    }

    /// Why a run that ended with `status` failed: the last lines of its stderr, or the status.
    fn failure(&self, status: &str) -> String {
        let ls: Vec<&str> = self
            .err
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if ls.is_empty() {
            return format!("ended with {status} and no answer");
        }
        ls[ls.len().saturating_sub(2)..]
            .iter()
            .map(|l| super::one(l, 160))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn kill(&mut self) {
        if let Some(mut ch) = self.ch.take() {
            proc::bury(&mut ch, || ());
        }
        self.rx = None;
        self.drop_imgs();
    }

    /// Leaves the session, so nothing of it goes along to the next one.
    fn leave(&mut self) {
        self.kill();
        self.imgs.clear();
        self.tid = None;
        self.last = false;
        self.primed = false;
        self.carry = None;
    }
}

impl<P: Proto> Drop for Cli<P> {
    fn drop(&mut self) {
        if let Some(c) = &mut self.ch {
            proc::bury(c, || ());
        }
    }
}

impl<P: Proto> Engine for Cli<P> {
    fn name(&self) -> &str {
        P::NAME
    }

    fn model(&self) -> String {
        self.args
            .iter()
            .position(|x| x == "-m")
            .and_then(|i| self.args.get(i + 1))
            .cloned()
            .unwrap_or_else(|| self.p.cfg_model())
    }

    fn send(&mut self, p: &Prompt) -> Result<(), String> {
        let fresh = self.tid.is_none() && !self.last;
        self.p.begin(fresh);
        self.err.clear();
        self.said = false;
        self.erred = false;
        self.told = !p.text.starts_with('/');
        let mut pre = vec![];
        if self.told {
            // the CLIs have no flag for extra skill folders, so a new session hears about them
            // first; a resumed one heard it when it began
            let sk = super::skills(&self.env);
            if !self.primed && !sk.is_empty() {
                pre.push(super::skill_text(&sk));
            }
            pre.extend(self.carry.clone());
        }
        let text;
        let p = if pre.is_empty() {
            p
        } else {
            pre.push(p.text.to_string());
            text = pre.join("\n\n---\n\n");
            &Prompt { text: &text, ..*p }
        };
        let imgs = self.save_imgs(p);
        let (mut cmd, inp) = self.build(p, &imgs);
        cmd.stdin(if inp.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        proc::guard(&mut cmd);
        let mut ch = match cmd.spawn() {
            Ok(ch) => ch,
            Err(e) => {
                self.drop_imgs();
                return Err(spawn_err(P::NAME, &e));
            }
        };
        proc::track_child(&ch);
        if let (Some(mut si), Some(p)) = (ch.stdin.take(), inp) {
            thread::spawn(move || {
                // lint-allow(drop-call-result): a child that closed stdin early explains itself on its output
                let _ = si.write_all(p.as_bytes());
            });
        }
        let out = ch.stdout.take().expect("stdout is piped above");
        let (tx, rx) = std::sync::mpsc::sync_channel(crate::sys::QCAP);
        let eh = ch.stderr.take().map(|er| {
            let tx = tx.clone();
            thread::spawn(move || {
                for l in crate::sys::lines(er) {
                    if tx.send(json!({"event": "_stderr", "text": l})).is_err() {
                        break;
                    }
                }
            })
        });
        thread::spawn(move || {
            let note = |t: String| {
                // the receiver is gone only when the engine was dropped
                let _ = tx.send(json!({"event": "_note", "text": t}));
            };
            let mut log = Log::from_env(&note);
            for l in crate::sys::lines(out) {
                log.line(&l, &note);
                if let Ok(v) = serde_json::from_str::<Value>(&l)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
            // the last stderr lines must arrive before the end marker
            if let Some(h) = eh {
                let _ = h.join();
            }
            let _ = tx.send(json!({"type": "_eof"}));
        });
        self.ch = Some(ch);
        self.rx = Some(rx);
        Ok(())
    }

    fn poll(&mut self) -> Vec<Ev> {
        let mut out = self.p.pending();
        let raw: Vec<Value> = match &self.rx {
            Some(r) => r.try_iter().collect(),
            None => return out,
        };
        for e in raw {
            out.extend(self.ingest(e));
        }
        out
    }

    fn ingest(&mut self, e: Value) -> Vec<Ev> {
        if e["type"] == "_eof" {
            let failed = self.ch.take().and_then(|mut ch| {
                proc::untrack_pid(ch.id() as i32);
                match ch.wait() {
                    Ok(s) if s.success() => None,
                    Ok(s) => Some(s.to_string()),
                    Err(e) => Some(format!("an unknown status ({e})")),
                }
            });
            self.rx = None;
            self.drop_imgs();
            let mut v = self.p.finish();
            if let Some(status) = failed {
                let own = format!("**{}:**", P::NAME);
                let told = v
                    .iter()
                    .any(|x| matches!(x, Ev::Reply(t) if t.starts_with(&own)));
                if !told && !self.erred {
                    let how = if self.said {
                        "stopped in the middle of the answer"
                    } else {
                        "did not answer"
                    };
                    v.push(Ev::Err(format!(
                        "{} {how}: {}",
                        P::NAME,
                        advice(P::NAME, &self.failure(&status))
                    )));
                }
                v.push(Ev::Failed);
            }
            v.push(Ev::Done);
            return v;
        }
        if e["event"] == "_stderr" {
            let l = e["text"].as_str().unwrap_or("");
            keep_tail(&mut self.err, l);
            self.p.stderr(l);
            return vec![];
        }
        if e["event"] == "_note" {
            return vec![Ev::Sys(e["text"].as_str().unwrap_or("").to_string())];
        }
        let mut sid = None;
        let v = self.p.parse(&e, &mut sid);
        let own = format!("**{}:**", P::NAME);
        self.erred |= v
            .iter()
            .any(|x| matches!(x, Ev::Reply(t) if t.starts_with(&own)));
        self.said |= v.iter().any(|x| {
            matches!(
                x,
                Ev::Msg { think: false, .. }
                    | Ev::Open { think: false, .. }
                    | Ev::Delta { .. }
                    | Ev::Reply(_)
                    | Ev::End { .. }
            )
        });
        if self.tid.is_none() {
            self.tid = sid.filter(|s| !s.is_empty());
        }
        // a run that failed before it had a session leaves all of this to the next one
        if self.tid.is_some() {
            self.last = false;
            if std::mem::take(&mut self.told) {
                self.primed = true;
                self.carry = None;
            }
        }
        v
    }

    fn stop(&mut self) -> bool {
        self.kill();
        true
    }

    fn reply(&mut self, s: &str) -> Option<String> {
        self.p.refuses(s)
    }

    fn reset(&mut self) {
        self.leave();
    }

    fn resume(&mut self, id: &str) {
        self.leave();
        self.tid = Some(id.to_string());
        self.primed = true;
    }

    fn carry(&mut self, c: String) -> Option<String> {
        self.carry.get_or_insert(c);
        None
    }

    fn session(&self) -> Option<String> {
        self.tid.clone()
    }

    fn command(&mut self, c: &str, arg: &str) -> Reply {
        match self.p.command(c, arg, &mut self.args) {
            Reply::Unknown if c == "model" && !arg.is_empty() => {
                set_model(&mut self.args, arg);
                Reply::Model(arg.to_string())
            }
            r => r,
        }
    }

    fn commands(&self) -> Vec<(String, String)> {
        self.p.commands()
    }

    fn limits(&self) -> bool {
        self.p.limits()
    }

    fn version(&self) -> super::Version {
        super::Version::Ask(P::NAME)
    }

    fn lists_sessions(&self) -> bool {
        self.p.lists()
    }

    fn sessions(&self) -> Result<super::List, String> {
        let cwd = match std::env::current_dir() {
            Ok(d) => d.to_string_lossy().to_string(),
            Err(e) => return Err(format!("no working folder: {e}")),
        };
        let tid = self.tid.clone();
        Ok(Box::new(move || {
            let mut v = P::sessions(&cwd)?;
            v.retain(|s| Some(&s.0) != tid.as_ref());
            Ok(v)
        }))
    }

    fn rewind(&mut self, back: usize, kept: &str) -> Result<Option<super::Cut>, String> {
        self.kill();
        if back == 0 {
            return Ok(None);
        }
        if self.p.replays() {
            self.leave();
            self.carry = super::carry_text(kept);
            return Ok(None);
        }
        let Some(sid) = self.tid.clone() else {
            return Err(format!("{} has not named its session yet", P::NAME));
        };
        Ok(Some(Box::new(move || P::rewind(&sid, back))))
    }

    fn blank(&self) -> bool {
        self.tid.is_none()
    }

    fn rewound(&mut self, sid: Option<String>) {
        self.tid = sid;
        self.last = false;
        if self.tid.is_none() {
            self.primed = false;
        }
    }

    fn set_env(&mut self, dirs: Vec<std::path::PathBuf>) {
        self.env = dirs;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn engine_log_is_private_and_reports_open_errors() {
        let d = crate::scratch::Scratch::new("elog");
        let f = d.join("log.txt");
        let l = openlog(f.to_str().unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(l.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(l);
        assert!(openlog(d.join("no/such/dir/log").to_str().unwrap()).is_err());
    }

    /// This test binary run with `args` (no test matches `--exact noname-no-such-test`), or a
    /// CLI that is never installed when `args` is empty; it remembers the prompts it was asked
    /// to send, and an event with a `sid` names its session.
    struct Fake(RefCell<Vec<String>>, Vec<&'static str>);

    impl Proto for Fake {
        const NAME: &'static str = "fake";

        fn cfg_model(&self) -> String {
            "fake".into()
        }

        fn build(&self, r: &Req) -> (Command, Option<String>) {
            self.0.borrow_mut().push(r.p.text.to_string());
            if self.1.is_empty() {
                return (Command::new("noname-test-no-such-program"), None);
            }
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args(&self.1);
            (c, None)
        }

        fn parse(&mut self, e: &Value, sid: &mut Option<String>) -> Vec<Ev> {
            *sid = e["sid"].as_str().map(String::from);
            vec![]
        }
    }

    /// Like [`Fake`], for a CLI that cuts and lists its sessions.
    struct Cutter;

    impl Proto for Cutter {
        const NAME: &'static str = "cutter";

        fn cfg_model(&self) -> String {
            "cutter".into()
        }

        fn build(&self, _r: &Req) -> (Command, Option<String>) {
            (Command::new("noname-test-no-such-program"), None)
        }

        fn parse(&mut self, _e: &Value, _sid: &mut Option<String>) -> Vec<Ev> {
            vec![]
        }

        fn lists(&self) -> bool {
            true
        }

        fn sessions(_cwd: &str) -> Result<Vec<super::super::Sess>, String> {
            let s = |id: &str| (id.to_string(), id.to_string(), String::new());
            Ok(vec![s("old"), s("other")])
        }

        fn rewind(sid: &str, back: usize) -> Result<Option<String>, String> {
            thread::sleep(std::time::Duration::from_millis(100));
            match sid {
                "bad" => Err("no".into()),
                _ => Ok(Some(format!("{sid}-{back}"))),
            }
        }
    }

    fn cutter(sid: &str) -> crate::App {
        let c = Cli::new(Cutter, vec!["-r".into(), sid.into()]);
        let mut a = crate::App::with_engine(Box::new(c)).unwrap();
        a.apply(Ev::User("one".into()));
        a.apply(Ev::User("two".into()));
        a
    }

    fn step_until(a: &mut crate::App, done: impl Fn(&crate::App) -> bool) {
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < 60 {
            a.step();
            if done(a) {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the background result did not arrive");
    }

    #[test]
    fn a_rewind_waits_for_the_cli_without_blocking() {
        let mut a = cutter("old");
        let i = a.users()[1];
        a.rewind(i, 1);
        assert_eq!(
            a.users().len(),
            2,
            "the chat stays until the session is cut"
        );
        a.inp = "too early".into();
        a.submit();
        assert_eq!(a.inp, "too early");
        step_until(&mut a, |a| a.users().len() == 1);
        assert_eq!(a.inp, "two");
        assert_eq!(a.en.as_ref().unwrap().session().as_deref(), Some("old-1"));
    }

    #[test]
    fn a_failed_rewind_keeps_the_chat() {
        let mut a = cutter("bad");
        let i = a.users()[1];
        a.rewind(i, 1);
        step_until(
            &mut a,
            |a| matches!(a.bs.last(), Some(crate::B::Err(t)) if t == "rewind did not work: no  ·  the chat is as it was"),
        );
        assert_eq!(a.users().len(), 2);
        assert_eq!(a.en.as_ref().unwrap().session().as_deref(), Some("bad"));
    }

    #[test]
    fn the_session_list_leaves_out_the_current_one() {
        let c = Cli::new(Cutter, vec!["-r".into(), "old".into()]);
        let v = c.sessions().unwrap()().unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].0, "other");
    }

    const RUNS: [&str; 2] = ["--exact", "noname-no-such-test"];

    fn prompt(text: &str) -> Prompt<'_> {
        Prompt {
            text,
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        }
    }

    /// Sends `text` and returns the prompt the CLI was given.
    fn send(c: &mut Cli<Fake>, text: &str) -> String {
        match c.send(&prompt(text)) {
            Ok(()) => c.kill(),
            Err(e) => assert!(e.contains("not found")),
        }
        c.p.0.borrow().last().cloned().unwrap_or_default()
    }

    /// Like [`Fake`], for a CLI that cannot cut its sessions.
    struct Replayer(RefCell<Vec<String>>);

    impl Proto for Replayer {
        const NAME: &'static str = "replayer";

        fn cfg_model(&self) -> String {
            "replayer".into()
        }

        fn build(&self, r: &Req) -> (Command, Option<String>) {
            self.0.borrow_mut().push(r.p.text.to_string());
            (Command::new("noname-test-no-such-program"), None)
        }

        fn parse(&mut self, _e: &Value, _sid: &mut Option<String>) -> Vec<Ev> {
            vec![]
        }

        fn replays(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_rewind_without_session_cutting_starts_over_with_the_kept_chat() {
        let mut c = Cli::new(
            Replayer(RefCell::new(vec![])),
            vec!["-r".into(), "old".into()],
        );
        c.rewind(1, "User: one\n\nAssistant: yes").unwrap();
        assert_eq!(c.session(), None);
        let p = Prompt {
            text: "two",
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        assert!(c.send(&p).is_err());
        let first = c.p.0.borrow().last().cloned().unwrap_or_default();
        assert!(first.contains("User: one\n\nAssistant: yes") && first.ends_with("\n\ntwo"));
        // nothing went out, so the next message still takes the kept chat
        assert!(c.send(&p).is_err());
        assert_eq!(c.p.0.borrow().last(), Some(&first));
    }

    #[test]
    fn the_kept_chat_goes_out_once() {
        let mut c = Cli::new(Fake(RefCell::new(vec![]), RUNS.to_vec()), vec![]);
        c.carry = Some("User: one".into());
        assert_eq!(send(&mut c, "/review"), "/review");
        c.ingest(json!({"sid": "s1"}));
        assert!(send(&mut c, "two").starts_with("User: one"));
        c.ingest(json!({"sid": "s1"}));
        assert_eq!(send(&mut c, "three"), "three");
    }

    #[test]
    fn a_run_without_a_session_leaves_the_kept_chat_for_the_next() {
        let fails = Fake(RefCell::new(vec![]), vec!["--noname-no-such-flag"]);
        let mut c = Cli::new(fails, vec![]);
        assert_eq!(c.carry("User: one".into()), None);
        c.send(&prompt("two")).unwrap();
        run(&mut c);
        // and one that was stopped
        assert!(send(&mut c, "three").starts_with("User: one"));
        assert!(send(&mut c, "four").starts_with("User: one"));
    }

    #[test]
    fn continue_lasts_until_a_session_is_there() {
        let fails = Fake(RefCell::new(vec![]), vec!["--noname-no-such-flag"]);
        let mut c = Cli::new(fails, vec!["-c".into()]);
        c.send(&prompt("one")).unwrap();
        run(&mut c);
        assert!(c.last);
        c.ingest(json!({"sid": "s1"}));
        assert!(!c.last);
    }

    #[test]
    fn image_files_go_when_the_run_ends() {
        let img = [("image/png", b"pixels".to_vec())];
        let mut c = Cli::new(Fake(RefCell::new(vec![]), RUNS.to_vec()), vec![]);
        let p = Prompt {
            imgs: &img,
            t: 94_001,
            ..prompt("look")
        };
        c.send(&p).unwrap();
        let f = c.imgs[0].0.clone();
        assert_eq!(std::fs::read(&f).unwrap(), b"pixels");
        run(&mut c);
        assert!(!f.exists());
    }

    #[test]
    fn a_new_session_hears_about_the_environment_skills_once() {
        let tmp = crate::scratch::Scratch::new("env");
        let d = tmp.path().to_path_buf();
        let s = d.join(".claude").join("skills").join("x");
        std::fs::create_dir_all(&s).unwrap();
        std::fs::write(
            s.join("SKILL.md"),
            "name: xray\ndescription: See through.\n",
        )
        .unwrap();
        let mut c = Cli::new(Fake(RefCell::new(vec![]), RUNS.to_vec()), vec![]);
        c.set_env(vec![d.clone()]);
        // a slash command goes out alone and leaves the skills for the first real message
        assert_eq!(send(&mut c, "/review"), "/review");
        let first = send(&mut c, "hi");
        assert!(first.contains("- xray: See through.") && first.ends_with("\n\nhi"));
        c.ingest(json!({"sid": "s1"}));
        assert_eq!(send(&mut c, "again"), "again");
        c.reset();
        assert!(send(&mut c, "new").contains("xray"));
        // a message that did not start leaves the skills for the next one
        let mut f = Cli::new(Fake(RefCell::new(vec![]), vec![]), vec![]);
        f.set_env(vec![d.clone()]);
        assert!(send(&mut f, "hi").contains("xray"));
        assert!(send(&mut f, "again").contains("xray"));
        let mut r = Cli::new(
            Fake(RefCell::new(vec![]), vec![]),
            vec!["-r".into(), "abc".into()],
        );
        r.set_env(vec![d.clone()]);
        assert_eq!(send(&mut r, "resumed"), "resumed");
    }

    /// Polls `c` until its run is over and returns everything it reported.
    fn run(c: &mut Cli<Fake>) -> Vec<Ev> {
        let t0 = std::time::Instant::now();
        let mut v = vec![];
        while !v.iter().any(|e| matches!(e, Ev::Done)) {
            assert!(t0.elapsed().as_secs() < 30, "the run did not end");
            v.extend(c.poll());
            thread::sleep(std::time::Duration::from_millis(10));
        }
        v
    }

    #[test]
    fn a_failed_run_shows_its_stderr_and_fails_its_tools() {
        let mut c = Cli::new(
            Fake(RefCell::new(vec![]), vec!["--noname-no-such-flag"]),
            vec![],
        );
        c.send(&prompt("hi")).unwrap();
        let v = run(&mut c);
        assert!(
            v.iter().any(
                |e| matches!(e, Ev::Err(t) if t.starts_with("fake did not answer: ") && t.contains("noname-no-such-flag"))
            )
        );
        assert!(v.iter().any(|e| matches!(e, Ev::Failed)));
        // a run that ends well reports nothing extra
        let mut c = Cli::new(Fake(RefCell::new(vec![]), RUNS.to_vec()), vec![]);
        c.send(&prompt("hi")).unwrap();
        let v = run(&mut c);
        assert!(
            !v.iter()
                .any(|e| matches!(e, Ev::Err(_) | Ev::Reply(_) | Ev::Failed))
        );
    }

    #[test]
    fn advice_is_not_picked_by_a_part_of_a_word() {
        for (why, bad) in [
            (
                "thread 'main' panicked at core/src/codex.rs:4291:14",
                "usage limit",
            ),
            ("cannot open the log in /home/u/.codex/log", "not signed in"),
            ("MCP server files: connection closed", "check the internet"),
        ] {
            let m = advice("codex", why);
            assert!(!m.contains(bad), "{m}");
        }
    }

    #[test]
    fn a_run_that_dies_in_the_middle_of_an_answer_is_not_silent() {
        let fails = Fake(RefCell::new(vec![]), vec!["--noname-no-such-flag"]);
        let mut c = Cli::new(fails, vec![]);
        c.send(&prompt("hi")).unwrap();
        c.said = true;
        let v = run(&mut c);
        assert!(
            v.iter().any(
                |e| matches!(e, Ev::Err(t) if t.starts_with("fake stopped in the middle of the answer: "))
            )
        );
        let m = advice("codex", "HTTP 429 Too Many Requests");
        assert!(
            m.starts_with("the usage limit is reached (") && m.ends_with("again later"),
            "{m}"
        );
    }

    #[test]
    fn a_failure_without_stderr_names_the_exit_status() {
        let mut c = Cli::new(Fake(RefCell::new(vec![]), vec![]), vec![]);
        assert_eq!(
            c.failure("exit status: 3"),
            "ended with exit status: 3 and no answer"
        );
        keep_tail(&mut c.err, "first");
        keep_tail(&mut c.err, "");
        keep_tail(&mut c.err, "second");
        keep_tail(&mut c.err, "third");
        assert_eq!(c.failure("exit status: 3"), "second · third");
    }

    #[test]
    fn only_the_end_of_stderr_is_kept() {
        let mut c = Cli::new(Fake(RefCell::new(vec![]), vec![]), vec![]);
        for i in 0..2000 {
            keep_tail(&mut c.err, &format!("line {i} ü"));
        }
        assert!(c.err.len() <= 2 * ERRTAIL);
        assert!(c.err.ends_with("line 1999 ü\n"));
    }

    #[test]
    fn engine_log_notes_reach_the_chat() {
        let mut c = Cli::new(Fake(RefCell::new(vec![]), vec![]), vec![]);
        let v = c.ingest(json!({"event": "_note", "text": "NONAME_ENGINE_LOG x: denied"}));
        assert!(matches!(&v[..], [Ev::Sys(t)] if t == "NONAME_ENGINE_LOG x: denied"));
    }

    #[test]
    fn flags_are_read_and_the_rest_passes_through() {
        let c = Cli::new(
            Fake(RefCell::new(vec![]), vec![]),
            ["-c", "--model", "m1", "--effort", "high"]
                .map(String::from)
                .to_vec(),
        );
        assert!(c.last && c.tid.is_none());
        assert_eq!(c.args, ["-m", "m1", "--effort", "high"]);
        assert_eq!(c.model(), "m1");
    }

    #[test]
    fn an_image_that_cannot_be_saved_is_said() {
        let _g = crate::ERRS_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let mut c = Cli::new(Fake(RefCell::new(vec![]), vec![]), vec![]);
        let t = u64::MAX - 7;
        // a folder where the image file goes makes the write fail
        // lint-allow(fixed-temp-path): it is the path tmp_write makes, and the pid in it keeps runs apart
        let f = std::env::temp_dir().join(format!("noname-{}-{t}-0.png", std::process::id()));
        std::fs::create_dir_all(&f).unwrap();
        let imgs = [("image/png", vec![1, 2, 3])];
        let p = Prompt {
            text: "hi",
            imgs: &imgs,
            mode: 0,
            t,
            effort: "",
        };
        let saved = c.save_imgs(&p);
        let said = crate::heard(|| {
            crate::errs()
                .iter()
                .any(|m| m.starts_with("image 1 was not sent: "))
                || {
                    c.save_imgs(&p);
                    false
                }
        });
        std::fs::remove_dir(&f).unwrap();
        assert!(saved.is_empty() && said);
    }
}
