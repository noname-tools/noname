//! A `codex app-server` child: one JSON object per line on its stdin and stdout, JSON-RPC 2.0.
//! The engine talks to it without ever waiting; the session list, a rewind and the model list use
//! a short lived one and wait for each answer.

use std::ffi::OsString;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::cli::{Log, keep_tail};
use super::super::{one, send_line, sv};
use crate::proc;

/// How long a short lived app-server may take to answer one request.
const PATIENCE: Duration = Duration::from_secs(20);

/// What starts an app-server.
#[derive(Clone, Debug)]
pub(super) struct Launch {
    pub(super) program: OsString,
    pub(super) args: Vec<String>,
    pub(super) envs: Vec<(String, String)>,
}

impl Launch {
    /// The installed codex, as an app-server with the extra arguments `extra`.
    pub(super) fn codex(extra: &[String]) -> Launch {
        let mut args = vec!["app-server".to_string()];
        args.extend(extra.iter().cloned());
        Launch {
            program: crate::sys::bin("codex"),
            args,
            envs: vec![],
        }
    }
}

/// A running app-server.
pub(super) struct Conn {
    child: Option<Child>,
    out: Option<Box<dyn Write + Send>>,
    rx: Option<Receiver<Value>>,
    /// The end of what it wrote to stderr, to say why it failed.
    err: Arc<Mutex<String>>,
    id: u64,
}

impl Conn {
    /// Starts it. The end of its output arrives as `{"_eof": true}`.
    pub(super) fn start(l: &Launch) -> std::io::Result<Conn> {
        let mut cmd = Command::new(&l.program);
        cmd.args(&l.args)
            .envs(l.envs.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        proc::guard(&mut cmd);
        let mut ch = cmd.spawn()?;
        proc::track_child(&ch);
        let (Some(inp), Some(out), Some(er)) =
            (ch.stdin.take(), ch.stdout.take(), ch.stderr.take())
        else {
            proc::reap(&mut ch);
            return Err(std::io::Error::other("it has no pipes"));
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(crate::sys::QCAP);
        let err = Arc::new(Mutex::new(String::new()));
        let kept = Arc::clone(&err);
        let stderr = thread::spawn(move || {
            for l in crate::sys::lines(er) {
                if let Ok(mut e) = kept.lock() {
                    keep_tail(&mut e, &l);
                }
            }
        });
        thread::spawn(move || {
            let note = |t: String| {
                // the receiver is gone only when the engine was dropped
                let _ = tx.send(json!({"_note": t}));
            };
            let mut log = Log::from_env(&note);
            for l in crate::sys::lines(out) {
                log.line(&l, &note);
                if let Ok(v) = serde_json::from_str::<Value>(&l)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
            // why it ended is on stderr, which has to be read to its end first
            let _ = stderr.join();
            let _ = tx.send(json!({"_eof": true}));
        });
        Ok(Conn {
            child: Some(ch),
            out: Some(Box::new(crate::sys::Pipe::new(inp))),
            rx: Some(rx),
            err,
            id: 0,
        })
    }

    /// A connection without a process, whose lines go to `out`.
    #[cfg(test)]
    pub(super) fn to(out: impl Write + Send + 'static) -> Conn {
        Conn {
            child: None,
            out: Some(Box::new(out)),
            rx: None,
            err: Arc::new(Mutex::new(String::new())),
            id: 0,
        }
    }

    fn write(&mut self, v: &Value) {
        send_line(&mut self.out, v);
    }

    /// Sends a request and returns its id.
    pub(super) fn request(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        let id = self.id;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// Says that the handshake is done.
    pub(super) fn initialized(&mut self) {
        self.write(&json!({"jsonrpc": "2.0", "method": "initialized"}));
    }

    /// Answers the server's request `id`.
    pub(super) fn reply(&mut self, id: &Value, result: Value) {
        self.write(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    /// Answers the server's request `id` with an error.
    pub(super) fn refuse(&mut self, id: &Value, why: &str) {
        self.write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": why}}));
    }

    /// Everything that arrived since the last call.
    pub(super) fn received(&mut self) -> Vec<Value> {
        self.rx
            .as_ref()
            .map(|r| r.try_iter().collect())
            .unwrap_or_default()
    }

    /// Whether the process has ended.
    pub(super) fn exited(&mut self) -> bool {
        self.child.as_mut().is_some_and(proc::exited)
    }

    /// The last line it wrote to stderr, or "".
    pub(super) fn last_error(&self) -> String {
        let e = self.err.lock().map(|e| e.clone()).unwrap_or_default();
        e.lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| one(&crate::text::strip(l), 160))
            .unwrap_or_default()
    }

    /// Sends request `method` and waits for its result. Only for a thread that may wait.
    pub(super) fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.request(method, params);
        loop {
            let Some(rx) = &self.rx else {
                return Err("codex app-server has no output".into());
            };
            let v = rx
                .recv_timeout(PATIENCE)
                .map_err(|_| format!("codex app-server did not answer {method}"))?;
            if v["_eof"] == true {
                return Err(format!("codex app-server ended: {}", self.last_error()));
            }
            if v["id"] != id || v.get("method").is_some() {
                continue;
            }
            if let Some(e) = v.get("error") {
                return Err(format!("codex: {}", one(&sv(e, "message"), 200)));
            }
            return Ok(v["result"].clone());
        }
    }

    /// The handshake of a short lived app-server. Only for a thread that may wait.
    pub(super) fn handshake(&mut self) -> Result<(), String> {
        self.call("initialize", hello())?;
        self.initialized();
        Ok(())
    }
}

/// What noname says about itself.
pub(super) fn hello() -> Value {
    json!({"clientInfo": {"name": "noname", "version": env!("CARGO_PKG_VERSION")}})
}

impl Drop for Conn {
    fn drop(&mut self) {
        // closing its stdin asks it to quit
        self.out = None;
        if let Some(mut ch) = self.child.take() {
            proc::bury(&mut ch, || ());
        }
    }
}
