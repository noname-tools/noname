//! `/phone`: text spoken on the phone lands in this window's input.
//!
//! The phone sends a recording to this PC, the `slashphone` service turns it into text and writes it as
//! `<cache>/slashphone/text/<name>.txt`. The window where `/phone` was typed writes its process id to
//! `<cache>/slashphone/target` and picks those files up; only one window receives at a time.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the receiving window looks for new text.
const EVERY: Duration = Duration::from_millis(400);

/// The receiving side of `/phone` in this window.
pub(crate) struct Ph {
    /// When the text folder was last checked.
    at: Instant,
}

/// The shared folder: `slashphone` under `XDG_CACHE_HOME` or `~/.cache`.
pub(crate) fn dir() -> PathBuf {
    PathBuf::from(crate::sys::xdg("XDG_CACHE_HOME", ".cache")).join("slashphone")
}

pub(crate) fn available() -> bool {
    static A: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *A.get_or_init(|| {
        let cfg = crate::sys::xdg("XDG_CONFIG_HOME", ".config");
        set_up(
            &dir(),
            &[
                PathBuf::from(cfg).join("systemd/user"),
                PathBuf::from("/etc/systemd/user"),
                PathBuf::from("/usr/lib/systemd/user"),
            ],
        )
    })
}

fn set_up(shared: &std::path::Path, units: &[PathBuf]) -> bool {
    shared.is_dir() || units.iter().any(|d| d.join("slashphone.service").exists())
}

fn me() -> String {
    std::process::id().to_string()
}

/// Makes this window the receiver and starts the PC service (if it isn't running yet).
pub(crate) fn arm() -> Result<Ph, String> {
    let d = dir();
    for s in ["text", "done", "audio"] {
        std::fs::create_dir_all(d.join(s)).map_err(|e| unwritable(&d.join(s), &e))?;
    }
    std::fs::write(d.join("target"), me()).map_err(|e| unwritable(&d.join("target"), &e))?;
    #[cfg(target_os = "linux")]
    {
        let mut c = std::process::Command::new("systemctl");
        c.args(["--user", "start", "slashphone.service"]);
        start(c);
    }
    Ok(Ph {
        at: Instant::now() - EVERY,
    })
}

fn unwritable(p: &std::path::Path, e: &std::io::Error) -> String {
    format!(
        "{}  ·  check that you may write {}",
        crate::sys::why(e),
        crate::shown_path(&p.to_string_lossy())
    )
}

/// Runs the command that starts the service without holding up the window, and says when that failed.
#[cfg(target_os = "linux")]
fn start(mut c: std::process::Command) {
    let dead = || {
        crate::report(
            "/phone does not receive: its service did not start  ·  run systemctl --user status slashphone"
                .into(),
        );
    };
    let null = std::process::Stdio::null;
    match c.stdin(null()).stdout(null()).stderr(null()).spawn() {
        Ok(mut ch) => {
            std::thread::spawn(move || {
                if !ch.wait().is_ok_and(|s| s.success()) {
                    dead();
                }
            });
        }
        // without systemd another program receives, the folder both share is there already
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => dead(),
    }
}

/// Stops receiving; the target file is removed only when it still names this window.
pub(crate) fn disarm() {
    let t = dir().join("target");
    if std::fs::read_to_string(&t).is_ok_and(|s| s.trim() == me())
        && let Err(e) = std::fs::remove_file(&t)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        crate::report(format!(
            "/phone off could not remove its mark: {}  ·  delete {}",
            crate::sys::why(&e),
            crate::shown_path(&t.to_string_lossy())
        ));
    }
}

/// What a check found.
pub(crate) enum Got {
    /// Nothing new.
    None,
    /// Another window took over with `/phone`.
    Lost,
    /// A transcript for the input.
    Text(String),
}

impl Ph {
    /// Takes the oldest waiting transcript (moving it to `done/`), at most once every [`EVERY`].
    pub(crate) fn poll(&mut self) -> Got {
        if self.at.elapsed() < EVERY {
            return Got::None;
        }
        self.at = Instant::now();
        let d = dir();
        if !std::fs::read_to_string(d.join("target")).is_ok_and(|s| s.trim() == me()) {
            return Got::Lost;
        }
        take(&d)
    }
}

/// The most bytes read from one phone text file.
const MAXTEXT: u64 = 64 << 10;

/// Oldest `.txt` in `text/`, claimed by renaming it into `done/` so no other window gets it too.
fn take(d: &std::path::Path) -> Got {
    let Ok(rd) = std::fs::read_dir(d.join("text")) else {
        return Got::None;
    };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    v.sort();
    for p in v {
        let to = d.join("done").join(p.file_name().unwrap_or_default());
        if std::fs::rename(&p, &to).is_err() {
            continue;
        }
        let mut b = vec![];
        if let Err(e) = std::fs::File::open(&to)
            .and_then(|f| std::io::Read::read_to_end(&mut std::io::Read::take(f, MAXTEXT), &mut b))
        {
            crate::report(format!(
                "the text from the phone could not be read: {}  ·  say it again",
                crate::sys::why(&e)
            ));
        }
        // the cap can cut a letter in two: only that half goes, not the whole text
        if let Err(e) = std::str::from_utf8(&b)
            && e.error_len().is_none()
        {
            b.truncate(e.valid_up_to());
        }
        let t = String::from_utf8_lossy(&b)
            .split_whitespace()
            .map(crate::text::untitled)
            .collect::<Vec<_>>()
            .join(" ");
        if !t.is_empty() {
            return Got::Text(t);
        }
    }
    Got::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_counts_as_set_up_only_with_its_folder_or_service() {
        let d = crate::scratch::Scratch::new("phone-avail");
        let units = vec![d.join("units")];
        assert!(!set_up(&d.join("shared"), &units));
        std::fs::create_dir_all(d.join("units")).unwrap();
        std::fs::write(d.join("units/slashphone.service"), "").unwrap();
        assert!(set_up(&d.join("shared"), &units));
    }

    #[test]
    fn text_is_capped_and_loses_escapes() {
        let d = crate::scratch::Scratch::new("phone-esc");
        std::fs::create_dir_all(d.join("text")).unwrap();
        std::fs::create_dir_all(d.join("done")).unwrap();
        let big = format!("a\x1b]52;c;QQ==\x07b {}", "x".repeat(200_000));
        std::fs::write(d.join("text/1.txt"), big).unwrap();
        let Got::Text(t) = take(d.path()) else {
            panic!("text expected");
        };
        assert!(t.starts_with("a]52;c;QQ==b "));
        assert!(t.len() <= MAXTEXT as usize);
        assert!(!t.chars().any(char::is_control));
    }

    #[test]
    fn a_long_text_cut_inside_a_letter_is_kept() {
        let d = crate::scratch::Scratch::new("phone-cut");
        std::fs::create_dir_all(d.join("text")).unwrap();
        std::fs::create_dir_all(d.join("done")).unwrap();
        // "é" takes two bytes, so the cap falls in the middle of one
        std::fs::write(d.join("text/1.txt"), format!("a{}", "é".repeat(40_000))).unwrap();
        let Got::Text(t) = take(d.path()) else {
            panic!("text expected");
        };
        assert!(t.starts_with("aéé"), "{}", &t[..8]);
        // the half letter at the cut is dropped, not shown as a replacement mark
        assert!(!t.contains('\u{fffd}') && t.len() == MAXTEXT as usize - 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_service_that_does_not_start_is_said() {
        let _g = crate::ERRS_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let said = || {
            crate::errs()
                .iter()
                .any(|m| m.starts_with("/phone does not receive: "))
        };
        start(std::process::Command::new("noname-no-such-program"));
        assert!(!said(), "no systemd is no error");
        start(std::process::Command::new("false"));
        let t0 = Instant::now();
        while !said() {
            assert!(t0.elapsed().as_secs() < 20);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn takes_oldest_and_moves_it() {
        let d = crate::scratch::Scratch::new("phone");
        std::fs::create_dir_all(d.join("text")).unwrap();
        std::fs::create_dir_all(d.join("done")).unwrap();
        std::fs::write(d.join("text/2.txt"), "second").unwrap();
        std::fs::write(d.join("text/1.txt"), " hello\n  there ").unwrap();
        std::fs::write(d.join("text/0.part"), "not yet").unwrap();
        assert!(matches!(take(d.path()), Got::Text(t) if t == "hello there"));
        assert!(d.join("done/1.txt").exists());
        assert!(matches!(take(d.path()), Got::Text(t) if t == "second"));
        assert!(matches!(take(d.path()), Got::None));
    }
}
