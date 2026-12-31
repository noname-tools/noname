//! A server noname runs itself: one JSON message per line on its stdin and stdout, its stderr
//! for the panel.

use std::collections::HashMap;
use std::io::Write;
use std::process::{Child, Command, Stdio as Pipes};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use super::client::{Fail, Inbox, Until};
use crate::proc;
use crate::sys::Pipe;

/// How long a server has to quit after its stdin closed, before it is signalled.
const GRACE: Duration = Duration::from_millis(500);
/// How long the last lines of a server that quit are waited for, to say why it did.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// The requests that wait for an answer.
#[derive(Default)]
struct Waiting {
    by_id: HashMap<u64, Sender<Value>>,
    /// The server closed its stdout, no answer comes any more.
    gone: bool,
}

type Writer = Arc<Mutex<Option<Pipe>>>;

/// The process of one server.
pub(super) struct Stdio {
    writer: Writer,
    waiting: Arc<Mutex<Waiting>>,
    child: Mutex<Child>,
    inbox: Arc<Inbox>,
    /// Closed stderr, which comes after its last line.
    drained: Mutex<Receiver<()>>,
    /// Keeps the thread that started the server alive, as Linux ends a child with that thread.
    keeper: Sender<()>,
}

fn write(writer: &Writer, v: &Value) {
    let mut w = writer.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(p) = w.as_mut()
        && p.write_all(format!("{v}\n").as_bytes()).is_err()
    {
        *w = None;
    }
}

/// Hands out what the server writes until it closes its stdout.
fn listen(out: impl std::io::Read, writer: &Writer, waiting: &Mutex<Waiting>, inbox: &Inbox) {
    for line in crate::sys::lines(out) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            inbox.note(&format!("not a message: {line}"));
            continue;
        };
        let all = match v {
            Value::Array(a) => a,
            v => vec![v],
        };
        for v in all {
            if v.get("method").is_some() {
                if let Some(answer) = inbox.take(&v) {
                    write(writer, &answer);
                }
            } else if let Some(id) = v["id"].as_u64() {
                let to = waiting
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .by_id
                    .remove(&id);
                if let Some(to) = to
                    && to.send(v).is_err()
                {
                    inbox.note("an answer came after noname stopped waiting");
                }
            }
        }
    }
    let mut w = waiting.lock().unwrap_or_else(PoisonError::into_inner);
    w.gone = true;
    w.by_id.clear();
}

impl Stdio {
    pub(super) fn start(
        command: &str,
        args: &[String],
        env: &[(String, String)],
        inbox: Arc<Inbox>,
    ) -> Result<Stdio, Fail> {
        let mut cmd = Command::new(crate::sys::bin(command));
        cmd.args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Pipes::piped())
            .stdout(Pipes::piped())
            .stderr(Pipes::piped());
        proc::guard(&mut cmd);
        let (made, child) = channel();
        let (keeper, kept) = channel::<()>();
        let (drain, drained) = channel();
        let log = inbox.clone();
        thread::spawn(move || {
            let mut spawned = cmd.spawn();
            let err = match &mut spawned {
                Ok(c) => {
                    proc::track_child(c);
                    c.stderr.take()
                }
                Err(_) => None,
            };
            if made.send(spawned).is_err() {
                return;
            }
            if let Some(err) = err {
                for l in crate::sys::lines(err) {
                    log.complaint(&l);
                }
            }
            if drain.send(()).is_ok() {
                while kept.recv().is_ok() {}
            }
        });
        let failed =
            |why: String| Fail::Gone(inbox.redact(&format!("{command} cannot be started: {why}")));
        let mut child = child
            .recv()
            // lint-allow(flattened-error): the reason is shown to the user as text
            .map_err(|e| failed(e.to_string()))?
            .map_err(|e| failed(crate::sys::why(&e)))?;
        let (Some(inp), Some(out)) = (child.stdin.take(), child.stdout.take()) else {
            proc::reap(&mut child);
            return Err(failed("it has no pipes".into()));
        };
        let writer: Writer = Arc::new(Mutex::new(Some(Pipe::new(inp))));
        let waiting = Arc::new(Mutex::new(Waiting::default()));
        let (w, p, i) = (writer.clone(), waiting.clone(), inbox.clone());
        thread::spawn(move || listen(out, &w, &p, &i));
        Ok(Stdio {
            writer,
            waiting,
            child: Mutex::new(child),
            inbox,
            drained: Mutex::new(drained),
            keeper,
        })
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why no answer comes any more.
    fn gone(&self) -> Fail {
        let drained = self.drained.lock().unwrap_or_else(PoisonError::into_inner);
        if drained.recv_timeout(LAST_WORDS) == Err(RecvTimeoutError::Timeout) {
            self.inbox.note("it closed its output");
        }
        Fail::Gone(match self.inbox.last_words() {
            Some(l) => format!("it quit: {l}"),
            None => "it quit".into(),
        })
    }

    pub(super) fn notify(&self, v: &Value) {
        write(&self.writer, v);
    }

    /// Sends the request `v`, whose answer arrives at `to`, and returns its id.
    pub(super) fn start_request(&self, v: &Value, to: &Sender<Value>) -> Result<u64, Fail> {
        let id = v["id"].as_u64().unwrap_or(0);
        {
            let mut w = self.waiting();
            if w.gone {
                drop(w);
                return Err(self.gone());
            }
            w.by_id.insert(id, to.clone());
        }
        write(&self.writer, v);
        Ok(id)
    }

    /// The next answer that arrives at `from`.
    pub(super) fn wait(&self, from: &Receiver<Value>, until: Until) -> Result<Value, Fail> {
        loop {
            let slice = until.slice()?;
            let gone = self.waiting().gone;
            match from.recv_timeout(slice) {
                Ok(v) => return Ok(v),
                Err(RecvTimeoutError::Timeout) if !gone => {}
                Err(_) => return Err(self.gone()),
            }
        }
    }

    /// Sends the request `v` and waits for its answer.
    pub(super) fn send(&self, v: &Value, until: Until) -> Result<Value, Fail> {
        let (tx, rx) = channel();
        let id = self.start_request(v, &tx)?;
        let r = self.wait(&rx, until);
        self.waiting().by_id.remove(&id);
        r
    }

    pub(super) fn alive(&self) -> bool {
        let mut c = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        !self.waiting().gone && !proc::exited(&mut c)
    }
}

impl Drop for Stdio {
    fn drop(&mut self) {
        *self.writer.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let keeper = self.keeper.clone();
        let c = self.child.get_mut().unwrap_or_else(PoisonError::into_inner);
        proc::bury_after(c, GRACE, move || drop(keeper));
    }
}
