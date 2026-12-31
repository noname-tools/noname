//! The child processes noname starts: preparing, tracking and ending them, and reading the flags
//! they are started with. Every engine and tool uses these, so none is left running behind noname.

use std::process::{Child, Command};
use std::thread;
use std::time::Instant;

static KIDS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

/// Ends every tracked child process group, asking each to stop first where the system can.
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

/// Remembers process `id`, so [`killall`] ends it when noname does.
#[cfg(unix)]
pub(crate) fn track_pid(id: i32) {
    if let Ok(mut k) = KIDS.lock() {
        k.push(id);
    }
}

/// Forgets process `id`, which has ended or was waited for.
pub(crate) fn untrack_pid(id: i32) {
    if let Ok(mut k) = KIDS.lock() {
        k.retain(|x| *x != id);
    }
}

/// Remembers the child, so [`killall`] ends it when noname does.
pub(crate) fn track_child(c: &Child) {
    crate::sys::adopt(c);
    if let Ok(mut k) = KIDS.lock() {
        k.push(c.id() as i32);
    }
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

/// Whether `c` has ended, without waiting for it.
pub(crate) fn exited(c: &mut Child) -> bool {
    zomb(c) != Some(false)
}

/// Ends `c` and waits for it: asks it to stop first, then kills it and its process group.
pub(crate) fn reap(c: &mut Child) {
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

/// Ends `c` like [`reap`] and then runs `after`, on a thread: a child that does not listen takes a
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

/// Prepares `c` so the child ends with noname and has its own process group, see [`crate::sys::guard`].
pub(crate) fn guard(c: &mut Command) -> &mut Command {
    crate::sys::guard(c)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_ignores_its_end_does_not_hold_up_the_window() {
        let mut c = Command::new("sh")
            .args(["-c", "trap '' TERM; echo; while :; do sleep 0.05; done"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("sh runs");
        let mut b = [0u8];
        let mut out = c.stdout.take().expect("piped");
        std::io::Read::read_exact(&mut out, &mut b).expect("the trap is set");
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
    }
}
