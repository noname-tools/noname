//! Runs an engine CLI once per message (`codex exec`, `opencode run`, `agy -p`) and turns its
//! JSON lines into [`Ev`]s through a [`Proto`].

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::thread;

use serde_json::{Value, json};

use super::{Engine, Ev, Prompt, Reply, spawn_err};
use crate::engine::claude;

/// The most bytes the engine log holds before it starts over.
const MAXLOG: u64 = 32 << 20;

/// Opens the engine log for appending, readable by the owner only; a file already over the cap starts empty.
fn openlog(p: &str) -> std::io::Result<std::fs::File> {
    let f =
        crate::sys::owner_only(std::fs::OpenOptions::new().create(true).append(true)).open(p)?;
    if f.metadata()?.len() > MAXLOG {
        f.set_len(0)?;
    }
    Ok(f)
}

/// The session state a CLI run needs to build its command line.
pub(crate) struct Req<'a> {
    /// Session to continue, if one is known.
    pub(crate) tid: Option<&'a str>,
    /// Whether to continue the latest session (`-c` on the command line, no id yet).
    pub(crate) last: bool,
    /// Arguments passed through to the CLI; `--model` is already `-m`.
    pub(crate) args: &'a [String],
    /// Text, images and permission mode of the message.
    pub(crate) p: &'a Prompt<'a>,
}

/// How one engine CLI is called and how its output reads.
pub(crate) trait Proto {
    /// Short name of the engine.
    const NAME: &'static str;
    /// Model from the engine's own config, used when no `-m` is given.
    fn cfg_model(&self) -> String;
    /// The command for one message and the text to write to its stdin, if any.
    fn build(&self, r: &Req) -> (Command, Option<String>);
    /// Whether stderr carries messages worth reading (sent to `stderr`).
    fn wants_stderr(&self) -> bool {
        false
    }
    /// Called before each message.
    fn begin(&mut self) {}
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
    fn sessions(&self, _cwd: &str) -> Result<Vec<super::Sess>, String> {
        Err(format!("{} cannot list its sessions", Self::NAME))
    }
    /// Whether the CLI cannot cut its sessions, so a rewind starts a new session that hears the
    /// kept chat with its first message instead.
    fn replays(&self) -> bool {
        false
    }
    /// Copies session `sid` without its last `back` turns and returns the copy's id, or `None`
    /// when nothing is left, so the next message starts a new session.
    fn rewind(&mut self, _sid: &str, _back: usize) -> Result<Option<String>, String> {
        Err(format!("{} cannot rewind its session", Self::NAME))
    }
}

/// Sets the `-m` model flag in `args`.
fn set_model(args: &mut Vec<String>, m: &str) {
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
    /// Whether this session's first message went out with the skills.
    primed: bool,
    /// The chat kept by a rewind, which the new session hears with its first message.
    carry: Option<String>,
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
            tid,
            last,
            args: rest,
            ch: None,
            rx: None,
            env: vec![],
            primed: false,
            carry: None,
        }
    }

    /// The command line and stdin text for prompt `p`.
    pub(crate) fn build(&self, p: &Prompt) -> (Command, Option<String>) {
        self.p.build(&Req {
            tid: self.tid.as_deref(),
            last: self.last,
            args: &self.args,
            p,
        })
    }

    fn kill(&mut self) {
        if let Some(mut ch) = self.ch.take() {
            claude::untrack_pid(ch.id() as i32);
            claude::reap_pub(&mut ch);
        }
        self.rx = None;
    }
}

impl<P: Proto> Drop for Cli<P> {
    fn drop(&mut self) {
        if let Some(c) = &mut self.ch {
            claude::reap_pub(c);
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
        self.p.begin();
        // the CLIs have no flag for extra skill folders, so a new session hears about them first;
        // a resumed one heard it when it began
        let sk = super::skills(&self.env);
        let fresh = self.tid.is_none() && !self.last;
        let mut pre = vec![];
        let hint = !self.primed && fresh && !sk.is_empty() && !p.text.starts_with('/');
        if hint {
            pre.push(super::skill_text(&sk));
        }
        let carry = if p.text.starts_with('/') {
            None
        } else {
            self.carry.take()
        };
        if let Some(c) = &carry {
            pre.push(c.clone());
        }
        let text;
        let p = if pre.is_empty() {
            p
        } else {
            pre.push(p.text.to_string());
            text = pre.join("\n\n---\n\n");
            &Prompt { text: &text, ..*p }
        };
        let (mut cmd, inp) = self.build(p);
        cmd.stdin(if inp.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(if self.p.wants_stderr() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        claude::guard_pub(&mut cmd);
        let mut ch = match cmd.spawn() {
            Ok(ch) => ch,
            Err(e) => {
                // nothing went out, so the next message still takes the kept chat
                self.carry = carry;
                return Err(spawn_err(P::NAME, &e));
            }
        };
        self.primed |= hint;
        claude::track_child(&ch);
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
        // NONAME_ENGINE_LOG=FILE keeps every raw event line, for bug reports about an engine
        let log = std::env::var("NONAME_ENGINE_LOG")
            .ok()
            .filter(|x| !x.is_empty());
        thread::spawn(move || {
            let note = |t: String| {
                // the receiver is gone only when the engine was dropped
                let _ = tx.send(json!({"event": "_stderr", "text": t}));
            };
            let mut lf = None;
            let mut logged = 0;
            if let Some(p) = log {
                match openlog(&p) {
                    Ok(f) => lf = Some(f),
                    Err(e) => note(format!("NONAME_ENGINE_LOG {p}: {e}")),
                }
            }
            for l in crate::sys::lines(out) {
                if let Some(f) = &mut lf
                    && logged > MAXLOG
                {
                    logged = 0;
                    if let Err(e) = f.set_len(0) {
                        note(format!("NONAME_ENGINE_LOG stopped: {e}"));
                        lf = None;
                    }
                }
                if let Some(f) = &mut lf {
                    if let Err(e) = writeln!(f, "{l}") {
                        note(format!("NONAME_ENGINE_LOG stopped: {e}"));
                        lf = None;
                    }
                    logged += l.len() as u64 + 1;
                }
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
        self.last = false;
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
            if let Some(mut ch) = self.ch.take() {
                claude::untrack_pid(ch.id() as i32);
                let _ = ch.wait();
            }
            self.rx = None;
            let mut v = self.p.finish();
            v.push(Ev::Done);
            return v;
        }
        if e["event"] == "_stderr" {
            self.p.stderr(e["text"].as_str().unwrap_or(""));
            return vec![];
        }
        let mut sid = None;
        let v = self.p.parse(&e, &mut sid);
        if self.tid.is_none() {
            self.tid = sid.filter(|s| !s.is_empty());
        }
        v
    }

    fn stop(&mut self) -> bool {
        self.kill();
        true
    }

    fn reset(&mut self) {
        self.kill();
        self.tid = None;
        self.last = false;
        self.primed = false;
        self.carry = None;
    }

    fn resume(&mut self, id: &str) {
        self.tid = Some(id.to_string());
        self.carry = None;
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

    fn lists_sessions(&self) -> bool {
        self.p.lists()
    }

    fn sessions(&mut self) -> Result<Vec<super::Sess>, String> {
        let cwd = match std::env::current_dir() {
            Ok(d) => d.to_string_lossy().to_string(),
            Err(e) => return Err(format!("no working folder: {e}")),
        };
        let mut v = self.p.sessions(&cwd)?;
        v.retain(|s| Some(&s.0) != self.tid.as_ref());
        Ok(v)
    }

    fn rewind(&mut self, back: usize, kept: &str) -> Result<(), String> {
        self.kill();
        if back == 0 {
            return Ok(());
        }
        if self.p.replays() {
            self.tid = None;
            self.last = false;
            self.primed = false;
            self.carry = super::carry_text(kept);
            return Ok(());
        }
        let Some(sid) = self.tid.clone() else {
            return Err(format!("{} has not named its session yet", P::NAME));
        };
        self.tid = self.p.rewind(&sid, back)?;
        self.last = false;
        if self.tid.is_none() {
            self.primed = false;
        }
        Ok(())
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
    /// to send.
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

        fn parse(&mut self, _e: &Value, _sid: &mut Option<String>) -> Vec<Ev> {
            vec![]
        }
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
        assert!(send(&mut c, "two").starts_with("User: one"));
        assert_eq!(send(&mut c, "three"), "three");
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
}
