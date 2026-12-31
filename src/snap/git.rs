//! Runs git with a clean environment, a time limit and a way to give up.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::Fail;

/// How long a pipe may stay open after git has ended.
const DRAIN: Duration = Duration::from_secs(5);

/// How long a piece of work may take, and the flag that ends it early.
#[derive(Clone)]
pub(crate) struct Budget {
    until: Instant,
    cancel: Arc<AtomicBool>,
}

impl Budget {
    /// Work that has to be done within `limit` from now.
    pub(crate) fn new(limit: Duration) -> Budget {
        Budget {
            until: Instant::now() + limit,
            cancel: Arc::default(),
        }
    }

    /// The flag that ends the work early.
    pub(crate) fn cancel(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// An error once the time is up or the work was given up.
    pub(crate) fn check(&self) -> Result<(), Fail> {
        if self.cancel.load(Ordering::Relaxed) || Instant::now() > self.until {
            Err(Fail::Slow)
        } else {
            Ok(())
        }
    }
}

/// What a finished git command left behind.
pub(crate) struct Output {
    /// Whether it ended with success.
    pub(crate) ok: bool,
    /// What it wrote to stdout.
    pub(crate) out: Vec<u8>,
    /// What it wrote to stderr.
    pub(crate) err: String,
}

impl Output {
    /// The first line of what went wrong, without git's `fatal:` in front.
    pub(crate) fn why(&self) -> String {
        let l = self
            .err
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("git failed");
        let l = l.strip_prefix("fatal: ").unwrap_or(l);
        crate::text::defang(&l.chars().take(200).collect::<String>())
    }

    /// The output as one line of text.
    pub(crate) fn line(&self) -> String {
        String::from_utf8_lossy(&self.out).trim().to_string()
    }
}

/// A `git` command that no `GIT_*` variable of the environment can redirect.
pub(crate) fn clean(git: &Path) -> Command {
    let mut c = Command::new(git);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            c.env_remove(k);
        }
    }
    c.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    c
}

fn reader(mut r: impl Read + Send + 'static) -> Receiver<std::io::Result<Vec<u8>>> {
    crate::job(move || {
        let mut v = vec![];
        r.read_to_end(&mut v).map(|_| v)
    })
}

fn drained(r: &Receiver<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>, Fail> {
    match r.recv_timeout(DRAIN) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Fail::Other(format!(
            "git cannot be read: {}",
            crate::sys::why(&e)
        ))),
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
            Err(Fail::Other("git left its output open".into()))
        }
    }
}

/// Runs `c` with `input` on stdin until it ends or the budget is used up.
pub(crate) fn run(c: &mut Command, input: Vec<u8>, budget: &Budget) -> Result<Output, Fail> {
    budget.check()?;
    let io = |e: std::io::Error| Fail::Other(format!("git did not run: {}", crate::sys::why(&e)));
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = crate::proc::guard(c).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Fail::NoGit
        } else {
            io(e)
        }
    })?;
    crate::proc::track_child(&ch);
    let stdin = ch.stdin.take();
    std::thread::spawn(move || {
        if let Some(mut w) = stdin {
            // lint-allow(drop-call-result): a git that stops reading says why on stderr and by its exit
            let _ = w.write_all(&input);
        }
    });
    let out = ch.stdout.take().map(reader);
    let err = ch.stderr.take().map(reader);
    let mut nap = Duration::from_millis(1);
    let st = loop {
        if let Some(st) = ch.try_wait().map_err(io)? {
            break st;
        }
        if let Err(e) = budget.check() {
            ch.kill().map_err(io)?;
            ch.wait().map_err(io)?;
            crate::proc::untrack_pid(ch.id() as i32);
            return Err(e);
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(10));
    };
    crate::proc::untrack_pid(ch.id() as i32);
    let out = out.as_ref().map_or_else(|| Ok(vec![]), drained)?;
    let err = err.as_ref().map_or_else(|| Ok(vec![]), drained)?;
    Ok(Output {
        ok: st.success(),
        out,
        err: String::from_utf8_lossy(&err).into_owned(),
    })
}
