//! The real program in a terminal of its own, with a stand-in for `claude` and all folders in a temporary one.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What came in from the program: the screen, when the last output arrived and the longest pause in it.
struct Seen {
    vt: vt100::Parser,
    last: Instant,
    pause: Duration,
}

struct Term {
    ch: Child,
    tty: File,
    seen: Arc<Mutex<Seen>>,
    dir: PathBuf,
}

fn size(rows: u16, cols: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Term {
    /// Starts noname on 40 rows of 120 columns, resuming session `sid` with transcript `log`.
    fn new(sid: &str, log: &str) -> Term {
        Term::with(sid, log, "exec cat >/dev/null")
    }

    /// As [`Term::new`], with `script` as the body of the stand-in for `claude`.
    fn with(sid: &str, log: &str, script: &str) -> Term {
        // lint-allow(fixed-temp-path): the session id in it belongs to one test only, and drop removes it
        let dir = std::env::temp_dir().join(format!("nn-term-{sid}-{}", std::process::id()));
        for d in ["work", "bin", "cfg/noname"] {
            std::fs::create_dir_all(dir.join(d)).expect("the temp folder is writable");
        }
        // the folder may be a link, and claude names a project after the real path
        let dir = dir.canonicalize().expect("it was just made");
        let work = dir.join("work");
        let name: String = work
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let proj = dir.join("claude/projects").join(name);
        std::fs::create_dir_all(&proj).expect("the temp folder is writable");
        std::fs::write(proj.join(format!("{sid}.jsonl")), log).expect("there is room for it");
        std::fs::write(dir.join("cfg/noname/background"), "stars").expect("there is room for it");
        let fake = dir.join("bin/claude");
        std::fs::write(&fake, format!("#!/bin/sh\n{script}\n")).expect("there is room for it");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))
            .expect("the file is ours");
        let (mut m, mut s) = (0, 0);
        // SAFETY: both fds are valid places to write to, and null means the defaults
        let r = unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &size(40, 120),
            )
        };
        assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: openpty just opened them and nobody else owns them
        let (m, s) = unsafe { (File::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        let io = || Stdio::from(s.try_clone().expect("an fd is free"));
        let mut c = Command::new(env!("CARGO_BIN_EXE_noname"));
        c.args(["-r", sid])
            .current_dir(&work)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", dir.join("bin").display()),
            )
            .env("TERM", "xterm-256color")
            .env("LANG", "C.UTF-8")
            .env("NONAME_NO_UPDATE", "1")
            .env("CLAUDE_CONFIG_DIR", dir.join("claude"))
            .stdin(io())
            .stdout(io())
            .stderr(io());
        for (k, d) in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "cfg"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_RUNTIME_DIR", "run"),
        ] {
            c.env(k, dir.join(d));
        }
        // SAFETY: setsid and ioctl are async-signal-safe and touch no memory of ours
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        let ch = c.spawn().expect("the program was built for this test");
        let now = Instant::now();
        let seen = Arc::new(Mutex::new(Seen {
            vt: vt100::Parser::new(40, 120, 0),
            last: now,
            pause: Duration::ZERO,
        }));
        let (to, mut from) = (seen.clone(), m.try_clone().expect("an fd is free"));
        std::thread::spawn(move || {
            let mut b = [0u8; 16384];
            while let Ok(n @ 1..) = from.read(&mut b) {
                let mut s = to.lock().expect("the test ends when it panics");
                s.pause = s.pause.max(s.last.elapsed());
                s.last = Instant::now();
                s.vt.process(&b[..n]);
            }
        });
        Term {
            ch,
            tty: m,
            seen,
            dir,
        }
    }

    fn screen(&self) -> String {
        let s = self.seen.lock().expect("the reader does not panic");
        s.vt.screen().contents()
    }

    fn resize(&self, rows: u16, cols: u16) {
        let mut s = self.seen.lock().expect("the reader does not panic");
        s.vt.set_size(rows, cols);
        // SAFETY: the fd is open and the size outlives the call
        let r = unsafe { libc::ioctl(self.tty.as_raw_fd(), libc::TIOCSWINSZ, &size(rows, cols)) };
        assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
    }

    /// Waits until the screen shows what `ok` looks for.
    fn wait(&self, what: &str, ok: impl Fn(&str) -> bool) {
        let t0 = Instant::now();
        while !ok(&self.screen()) {
            assert!(
                t0.elapsed() < Duration::from_secs(180),
                "{what} did not come:\n{}",
                self.screen()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        // it may have ended by itself
        let _ = self.ch.kill();
        let _ = self.ch.wait();
        // lint-allow(drop-call-result): cleanup in drop has nowhere to report a failure
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The width of the line above the input, which runs across the window but for its margins.
fn width(s: &str) -> usize {
    let line = |l: &str| l.chars().filter(|c| *c == '─').count();
    s.lines().map(line).max().unwrap_or(0)
}

#[test]
fn a_huge_session_loads_while_the_window_lives_on() {
    let sid = "0b0b0b0b-0000-4000-8000-000000000001";
    let mut log = String::new();
    for i in 0..60_000 {
        let text = format!("answer {i} {}", "word ".repeat(120));
        let u = serde_json::json!({"type": "user", "uuid": format!("u-{i}"), "message": {"content": format!("question {i}")}});
        let a = serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}});
        log += &format!("{u}\n{a}\n");
    }
    let t0 = Instant::now();
    let mut t = Term::new(sid, &log);
    let loads = |s: &str| s.contains("reading the older messages");
    t.wait("the loading line", loads);
    // now the pauses count
    t.seen.lock().expect("the reader does not panic").pause = Duration::ZERO;
    let wide = width(&t.screen());
    t.resize(30, 90);
    t.wait("the new size while it loads", |s| {
        (60..wide).contains(&width(s)) && loads(s)
    });
    t.tty
        .write_all(b"typed meanwhile")
        .expect("it reads its keys");
    t.wait("the typed text while it loads", |s| {
        s.contains("typed meanwhile") && loads(s)
    });
    t.wait("the older messages", |s| s.contains("resumed  0b0b0b0b"));
    let load = t0.elapsed();
    let s = t.screen();
    assert!(
        s.contains("answer 59999") && s.contains("typed meanwhile") && !loads(&s),
        "{s}"
    );
    t.resize(45, 130);
    t.wait("the last size", |s| width(s) > wide);
    let pause = t.seen.lock().expect("the reader does not panic").pause;
    // a frame is 33 ms, but this is a debug build on a machine with other work, and a slow machine
    // stretches the load as much as the pauses: a window that stood still through it would pause for most of it
    let most = Duration::from_millis(700).max(load / 4);
    assert!(pause < most, "nothing came for {pause:?} of {load:?}");
}

#[test]
fn a_signal_during_a_handed_off_command_gives_the_terminal_back() {
    let sid = "0b0b0b0b-0000-4000-8000-000000000002";
    let log = serde_json::json!({"type": "user", "uuid": "u-1", "message": {"content": "hello"}});
    // the interactive claude takes over the terminal as the real one does, then stays
    let script = r#"case "$*" in
*/login) stty raw -echo; printf '\033[?1049h\033[?1000h\033[?1006hFAKE-CLAUDE'; exec sleep 60 ;;
*) exec cat >/dev/null ;;
esac"#;
    let mut t = Term::with(sid, &format!("{log}\n"), script);
    let trust = serde_json::json!({"projects": {
        t.dir.join("work").to_string_lossy(): {"hasTrustDialogAccepted": true}
    }});
    std::fs::write(t.dir.join("claude/.claude.json"), trust.to_string()).expect("it is ours");
    t.wait("the chat", |s| s.contains("hello"));
    t.tty.write_all(b"/login").expect("it reads its keys");
    t.wait("the typed command", |s| s.contains("/login"));
    t.tty.write_all(b"\r").expect("it reads its keys");
    t.wait("the question", |s| s.contains("open Claude Code"));
    t.tty.write_all(b"\r").expect("it reads its keys");
    t.wait("the handed off claude", |s| s.contains("FAKE-CLAUDE"));
    let pid = i32::try_from(t.ch.id()).expect("a pid fits");
    // SAFETY: the child is not reaped yet, so the pid is still its own
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let t0 = Instant::now();
    while t.ch.try_wait().expect("it is our child").is_none() {
        assert!(t0.elapsed() < Duration::from_secs(30), "noname did not end");
        std::thread::sleep(Duration::from_millis(10));
    }
    // the reader may still be behind
    std::thread::sleep(Duration::from_millis(300));
    // SAFETY: tcgetattr fills the zeroed struct for an fd that is open
    let mode = unsafe {
        let mut mode: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(t.tty.as_raw_fd(), &mut mode), 0);
        mode
    };
    assert_ne!(mode.c_lflag & libc::ICANON, 0, "still raw");
    assert_ne!(mode.c_lflag & libc::ECHO, 0, "no echo");
    let s = t.seen.lock().expect("the reader does not panic");
    assert!(!s.vt.screen().alternate_screen(), "alternate screen");
    assert_eq!(
        s.vt.screen().mouse_protocol_mode(),
        vt100::MouseProtocolMode::None
    );
}
