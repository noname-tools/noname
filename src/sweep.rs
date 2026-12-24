//! What happens to the files of a session when `/clear` starts a new one.
//!
//! Off by default (`clear-files` in the config folder: `off` / `move` / `delete`). Claude Code keeps
//! every session on disk: the transcript `projects/<folder>/<id>.jsonl`, its tool results and
//! subagents in `projects/<folder>/<id>/`, and `file-history/<id>`, `session-env/<id>`,
//! `tasks/<id>`, `todos/<id>*` and `plans/*<id>*`. With `move` they go to one folder per session
//! inside the folder in `clear-folder` (same layout as under `~/.claude`, so a session can be put
//! back); with `delete` they are removed. The old claude process is stopped first, and the work
//! runs on a background thread, so a slow or unplugged drive never blocks the screen. A session that
//! another window still has open is left alone. A moved or deleted session can no longer be resumed
//! from `/resume`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};

use crate::sys;

/// What `/clear` does with the files of the session it leaves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Claude keeps the files (the default).
    Off,
    /// Moved to the move folder.
    Move,
    /// Deleted for good, with no copy kept.
    Delete,
}

impl Mode {
    /// The word saved in the config file and shown in the menu.
    pub fn name(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Move => "move",
            Mode::Delete => "delete",
        }
    }

    fn parse(s: &str) -> Mode {
        match s.trim() {
            "move" => Mode::Move,
            "delete" => Mode::Delete,
            _ => Mode::Off,
        }
    }

    /// off → move → delete → off.
    pub fn next(self) -> Mode {
        match self {
            Mode::Off => Mode::Move,
            Mode::Move => Mode::Delete,
            Mode::Delete => Mode::Off,
        }
    }
}

/// Set when switching off could not be saved: this window must not move or delete anyway.
static HALT: AtomicBool = AtomicBool::new(false);

/// Whether this window keeps the files although the saved choice says otherwise.
pub(crate) fn halted() -> bool {
    HALT.load(SeqCst)
}

/// The saved choice; `off` when nothing was chosen.
pub fn mode() -> Mode {
    // lint-allow(result-to-default): no file or an unreadable one means the choice was never made, so off
    std::fs::read_to_string(sys::cfgfile("clear-files")).map_or(Mode::Off, |s| Mode::parse(&s))
}

/// Saves the choice in the `clear-files` config file.
///
/// # Errors
///
/// Says why the file could not be written. Switching off still holds in this window then.
pub fn set_mode(m: Mode) -> Result<(), String> {
    let r = crate::scfg(&sys::cfgfile("clear-files"), m.name());
    HALT.store(r.is_err() && m == Mode::Off, SeqCst);
    r
}

/// The folder sessions are moved to: the saved one, or `cleared-sessions` in the config folder.
pub fn folder() -> String {
    std::fs::read_to_string(sys::cfgfile("clear-folder"))
        // lint-allow(swallowed-error): no file or an unreadable one means no folder was chosen, so the default
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            Path::new(&sys::cfgdir())
                .join("cleared-sessions")
                .to_string_lossy()
                .into_owned()
        })
}

/// Saves the move folder; `~/` is expanded. Returns the folder as saved.
///
/// # Errors
///
/// Says why the folder was refused or could not be saved.
pub fn set_folder(f: &str) -> Result<String, String> {
    let f = f.trim();
    if f.is_empty() {
        return Err("no folder given  ·  type /clear-folder and the folder".into());
    }
    let f = match f.strip_prefix("~/") {
        Some(r) => Path::new(&sys::home())
            .join(r)
            .to_string_lossy()
            .into_owned(),
        None => f.to_string(),
    };
    if !Path::new(&f).is_absolute() {
        return Err("not a full path  ·  start it with / or ~/".into());
    }
    crate::scfg(&sys::cfgfile("clear-folder"), &f)?;
    Ok(f)
}

/// Claude's own folder for the active profile (`~/.claude-<name>`, `CLAUDE_CONFIG_DIR` or `~/.claude`).
fn base() -> PathBuf {
    PathBuf::from(crate::engine::claude::claude_dir())
}

/// A session id as Claude writes it (hex and dashes). Anything else is refused, so an odd id can
/// never point outside the session's own files.
pub(crate) fn valid(sid: &str) -> bool {
    sid.len() >= 8 && sid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Every file and folder of session `sid` under `base`, as paths relative to `base`.
///
/// # Errors
///
/// Says which folder could not be read: it may hold some of them, so none should be touched.
fn files(base: &Path, sid: &str) -> Result<Vec<PathBuf>, String> {
    let list = |d: &str| {
        let p = base.join(d);
        match std::fs::read_dir(&p) {
            Ok(rd) => Ok(rd.flatten().collect::<Vec<_>>()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(format!(
                "{}  ·  check {}",
                sys::why(&e),
                crate::shown_path(&p.to_string_lossy())
            )),
        }
    };
    // a path that cannot be looked at may hold some of them too; a file in a folder's place holds none
    let has = |p: &Path| match std::fs::metadata(p) {
        Ok(_) => Ok(true),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(format!(
            "{}  ·  check {}",
            sys::why(&e),
            crate::shown_path(&p.to_string_lossy())
        )),
    };
    let mut v = Vec::new();
    for e in list("projects")? {
        let p = Path::new("projects").join(e.file_name());
        for n in [format!("{sid}.jsonl"), sid.to_string()] {
            if has(&base.join(&p).join(&n))? {
                v.push(p.join(n));
            }
        }
    }
    for d in ["file-history", "session-env", "tasks"] {
        let p = Path::new(d).join(sid);
        if has(&base.join(&p))? {
            v.push(p);
        }
    }
    for (d, starts) in [("todos", true), ("debug", true), ("plans", false)] {
        for e in list(d)? {
            let n = e.file_name().to_string_lossy().into_owned();
            if (starts && n.starts_with(sid)) || (!starts && n.contains(sid)) {
                v.push(Path::new(d).join(n));
            }
        }
    }
    Ok(v)
}

/// `2026-11-24` for a count of days since 1970-01-01 (UTC).
fn ymd(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Moves `from` to `to`: a rename when both are on one drive, else a copy and then a delete.
fn mv(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    cp(from, to)?;
    rm(from)
}

fn cp(from: &Path, to: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(from)?;
    if m.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            cp(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else if m.file_type().is_symlink() {
        // a link is not followed; the link itself is left out of the copy
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

fn rm(p: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(p)?.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// Whether a running claude has session `sid` open. Claude Code notes each of its processes in
/// `sessions/<pid>.json`; a version that does not is never seen as using a session.
fn in_use(base: &Path, sid: &str) -> bool {
    std::fs::read_dir(base.join("sessions"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        // lint-allow(swallowed-error): a note that is gone or half written belongs to a claude that just ended or starts
        .filter_map(|p| serde_json::from_slice::<serde_json::Value>(&std::fs::read(p).ok()?).ok())
        .filter(|v| v["sessionId"] == sid)
        .filter_map(|v| i32::try_from(v["pid"].as_i64()?).ok())
        .any(sys::alive)
}

/// Moves or deletes the files of session `sid` under `base`; `to` is the move folder. Returns the
/// line shown to the user, as an error when something could not be done.
fn run(base: &Path, sid: &str, m: Mode, to: &Path) -> Result<String, String> {
    let short = &sid[..8];
    let v = files(base, sid)
        // lint-allow(flattened-error): the error is already the line `files` wrote for the user, it has no source
        .map_err(|e| format!("the files of session {short} were not cleared: {e}"))?;
    if v.is_empty() {
        return Ok("no session files to clear".into());
    }
    // our own claude was just stopped, but one behind a wrapper script can take a moment longer to end
    let mut tries = 5;
    while in_use(base, sid) {
        if tries == 0 {
            return Ok(format!("{short} is open in another window, its files stay"));
        }
        tries -= 1;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut bad = 0;
    let mut why = String::new();
    let dest = match m {
        Mode::Off => return Ok(String::new()),
        Mode::Delete => None,
        Mode::Move => {
            let days = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64 / 86_400);
            Some(to.join(format!("{}_{sid}", ymd(days))))
        }
    };
    for r in &v {
        let done = match &dest {
            Some(d) => mv(&base.join(r), &d.join(r)),
            None => rm(&base.join(r)),
        };
        if let Err(e) = done {
            bad += 1;
            why = sys::why(&e);
        }
    }
    let n = v.len() - bad;
    let what = match &dest {
        Some(d) => format!("moved {n} items of {short} to {}", d.display()),
        None => format!("deleted {n} items of {short}"),
    };
    if bad > 0 {
        let from = match &dest {
            Some(_) => "moved away",
            None => "deleted",
        };
        Err(format!(
            "{bad} items of session {short} were not {from}: {why}  ·  they are still in {}",
            crate::shown_path(&base.to_string_lossy())
        ))
    } else {
        Ok(what)
    }
}

/// Starts the work for the session `/clear` just left, if the option is on. The result line comes
/// back on the receiver.
pub fn start(sid: &str) -> Option<Receiver<Result<String, String>>> {
    let m = mode();
    if m == Mode::Off || halted() || !valid(sid) {
        return None;
    }
    let (tx, rx) = channel();
    let sid = sid.to_string();
    let to = PathBuf::from(folder());
    std::thread::spawn(move || {
        // the claude that just left may still write its last lines
        crate::engine::claude::buried();
        let _ = tx.send(run(&base(), &sid, m, &to));
    });
    Some(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "0123abcd-0000-4000-8000-00000000beef";

    #[test]
    fn odd_ids_are_not_valid() {
        assert!(valid(SID));
        for s in [
            "",
            "x",
            "../../etc/passwd",
            "0123abcd/../x",
            "0123abcd\u{20ac}0",
            "abc",
        ] {
            assert!(!valid(s), "{s}");
        }
    }

    fn tree() -> crate::scratch::Scratch {
        let b = crate::scratch::Scratch::new("sweep");
        let w = |p: &str| {
            let p = b.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        w(&format!("projects/-home-a/{SID}.jsonl"));
        w(&format!("projects/-home-a/{SID}/tool-results/t.txt"));
        w("projects/-home-a/memory/MEMORY.md");
        w("projects/-home-a/other.jsonl");
        w(&format!("file-history/{SID}/f@v1"));
        w(&format!("session-env/{SID}/e"));
        w(&format!("plans/some-plan-of-{SID}.md"));
        w("plans/keep.md");
        b
    }

    #[test]
    fn finds_only_the_sessions_files() {
        let b = tree();
        let mut v: Vec<String> = files(b.path(), SID)
            .unwrap()
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        v.sort();
        assert_eq!(v.len(), 5, "{v:?}");
        assert!(v.iter().all(|p| p.contains(SID)));
    }

    #[test]
    fn move_keeps_the_layout_and_leaves_the_rest() {
        let b = tree();
        let to = b.join("out");
        let s = run(b.path(), SID, Mode::Move, &to).unwrap();
        assert!(s.starts_with("moved 5 items"), "{s}");
        let d = std::fs::read_dir(&to)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(d.join(format!("projects/-home-a/{SID}.jsonl")).exists());
        assert!(
            d.join(format!("projects/-home-a/{SID}/tool-results/t.txt"))
                .exists()
        );
        assert!(!b.join(format!("projects/-home-a/{SID}.jsonl")).exists());
        assert!(b.join("projects/-home-a/memory/MEMORY.md").exists());
        assert!(b.join("projects/-home-a/other.jsonl").exists());
        assert!(b.join("plans/keep.md").exists());
    }

    #[test]
    fn delete_removes_only_the_session() {
        let b = tree();
        let s = run(b.path(), SID, Mode::Delete, &b.join("unused")).unwrap();
        assert!(s.starts_with("deleted 5 items"), "{s}");
        assert!(files(b.path(), SID).unwrap().is_empty());
        assert!(b.join("projects/-home-a/memory/MEMORY.md").exists());
        assert!(!b.join("unused").exists());
    }

    #[test]
    fn a_session_open_in_another_window_stays() {
        let b = tree();
        std::fs::create_dir(b.join("sessions")).unwrap();
        let note = |sid: &str, pid: u32| {
            let t = serde_json::json!({"pid": pid, "sessionId": sid}).to_string();
            std::fs::write(b.join(format!("sessions/{pid}.json")), t).unwrap();
        };
        let me = std::process::id();
        note(SID, me);
        for m in [Mode::Delete, Mode::Move] {
            let s = run(b.path(), SID, m, &b.join("out")).unwrap();
            assert_eq!(s, "0123abcd is open in another window, its files stay");
        }
        assert_eq!(files(b.path(), SID).unwrap().len(), 5);
        // a claude that crashed leaves its note behind, and one with another session does not count
        note(SID, i32::MAX as u32);
        note("0123abcd-0000-4000-8000-00000000cafe", me);
        std::fs::write(b.join("sessions/1.json"), "{").unwrap();
        let s = run(b.path(), SID, Mode::Delete, &b.join("out")).unwrap();
        assert!(s.starts_with("deleted 5 items"), "{s}");
    }

    #[test]
    fn a_folder_that_cannot_be_read_stops_the_clear() {
        let b = tree();
        std::fs::remove_dir_all(b.join("plans")).unwrap();
        std::fs::write(b.join("plans"), "a file where the folder should be").unwrap();
        let e = run(b.path(), SID, Mode::Delete, &b.join("out")).unwrap_err();
        assert!(
            e.starts_with("the files of session 0123abcd were not cleared: ")
                && e.contains("plans"),
            "{e}"
        );
        assert!(b.join(format!("projects/-home-a/{SID}.jsonl")).exists());
        assert!(b.join(format!("file-history/{SID}/f@v1")).exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_project_folder_that_cannot_be_looked_in_stops_the_clear() {
        let b = tree();
        // a stray file next to the project folders is no folder to look in, and no reason to stop
        std::fs::write(b.join("projects/notes.txt"), "x").unwrap();
        // a link to itself cannot be looked in: it may hold the session's transcript
        std::os::unix::fs::symlink("loop", b.join("projects/loop")).unwrap();
        let e = run(b.path(), SID, Mode::Delete, &b.join("out")).unwrap_err();
        assert!(e.contains("loop"), "{e}");
        assert!(b.join(format!("file-history/{SID}/f@v1")).exists());
        std::fs::remove_file(b.join("projects/loop")).unwrap();
        let s = run(b.path(), SID, Mode::Delete, &b.join("out")).unwrap();
        assert!(s.starts_with("deleted 5 items"), "{s}");
    }

    #[test]
    fn odd_ids_are_refused() {
        assert!(!valid("../../etc"));
        assert!(!valid(""));
        assert!(!valid("abc"));
        assert!(valid(SID));
    }

    #[test]
    fn dates() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(20_416), "2025-11-24");
        assert_eq!(ymd(20_781), "2026-11-24");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_move_says_why() {
        let b = tree();
        let out = b.join("out");
        std::fs::write(&out, "a file where the folder should be").unwrap();
        let e = run(b.path(), SID, Mode::Move, &out).unwrap_err();
        assert!(
            e.starts_with("5 items of session 0123abcd were not moved away: "),
            "{e}"
        );
        assert!(!e.contains("os error"), "{e}");
    }

    #[test]
    fn a_setting_that_cannot_be_saved_is_not_shown_as_saved() {
        let f = sys::cfgfile("clear-files");
        // a folder in the way makes every write fail
        std::fs::create_dir_all(&f).unwrap();
        let e = set_mode(Mode::Move);
        let halted_by_move = halted();
        let off = set_mode(Mode::Off);
        let halt = halted();
        let started = start(SID).is_some();
        std::fs::remove_dir(&f).unwrap();
        HALT.store(false, SeqCst);
        assert!(e.unwrap_err().starts_with("setting not saved: "));
        assert!(off.is_err() && halt && !halted_by_move && !started);
    }

    #[test]
    fn modes_cycle() {
        assert_eq!(Mode::Off.next(), Mode::Move);
        assert_eq!(Mode::Move.next(), Mode::Delete);
        assert_eq!(Mode::Delete.next(), Mode::Off);
        assert_eq!(Mode::parse("junk"), Mode::Off);
    }
}
