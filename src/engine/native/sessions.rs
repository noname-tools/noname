//! The session files: one JSON line about the session, then one per message.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::{compact, user_text};
use crate::engine::{Sess, age, one};

/// The most sessions the resume list shows.
const LISTED: usize = 100;

/// A session as its file holds it.
#[derive(Default)]
pub(super) struct Saved {
    /// The working folder it was started in.
    pub(super) cwd: String,
    /// `provider/model`.
    pub(super) model: String,
    /// The name given with `/rename`, or "".
    pub(super) title: String,
    /// The tokens its context held, where the provider counted them.
    pub(super) context: Option<u64>,
    pub(super) msgs: Vec<Value>,
}

/// Reads the session file `p`.
pub(super) fn load(p: &Path) -> Option<Saved> {
    // lint-allow(swallowed-error): the callers report a missing session themselves or skip the file
    let t = std::fs::read_to_string(p).ok()?;
    let mut ls = t.lines();
    let meta: Value = serde_json::from_str(ls.next()?).ok()?;
    let msgs = ls.filter_map(|l| serde_json::from_str(l).ok()).collect();
    let f = |k: &str| meta[k].as_str().unwrap_or("").to_string();
    Some(Saved {
        cwd: f("cwd"),
        model: f("model"),
        title: f("title"),
        context: meta["ctx"].as_u64(),
        msgs,
    })
}

/// The session files in the folder `d`, newest first.
fn newest(d: &Path) -> Vec<(SystemTime, PathBuf)> {
    let mut v: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        // a save cut short by a kill leaves its temporary file behind
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    v.sort();
    v.reverse();
    v
}

fn id_of(p: &Path) -> Option<String> {
    Some(p.file_stem()?.to_str()?.to_string())
}

/// The newest session in the folder `d` that was started in the working folder `here`.
pub(super) fn latest(d: &Path, here: &str) -> Option<String> {
    newest(d)
        .iter()
        .find(|(_, p)| load(p).is_some_and(|s| s.cwd == here))
        .and_then(|(_, p)| id_of(p))
}

/// What the resume list calls the session: its name, else the first thing the user said.
fn label(s: &Saved) -> String {
    if !s.title.is_empty() {
        return one(&s.title, 100);
    }
    let first = s
        .msgs
        .iter()
        .find(|m| m["role"] == "user" && !compact::is_summary(m))
        .map(|m| one(&user_text(&m["content"]), 100));
    first
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "untitled session".into())
}

/// The sessions of the working folder `here` in `d` as (id, title, age), newest first, without
/// `current`.
pub(super) fn list(d: &Path, here: &str, current: &str) -> Vec<Sess> {
    newest(d)
        .into_iter()
        .filter_map(|(at, p)| {
            let id = id_of(&p).filter(|id| id != current)?;
            let s = load(&p).filter(|s| s.cwd == here && !s.msgs.is_empty())?;
            let secs = at.elapsed().map_or(0, |d| d.as_secs());
            Some((id, label(&s), age(secs)))
        })
        .take(LISTED)
        .collect()
}

/// A session id that no file in `d` and not `current` has, made from the time and this process.
pub(super) fn new_id(d: &Path, now: u64, current: &str) -> String {
    let base = format!("{now:x}{:04x}", std::process::id() & 0xffff);
    let mut id = base.clone();
    let mut n = 1;
    while id == current || d.join(format!("{id}.jsonl")).exists() {
        n += 1;
        id = format!("{base}-{n}");
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    fn write(d: &Scratch, id: &str, meta: &str, msgs: &[&str]) {
        let t = format!("{meta}\n{}\n", msgs.join("\n"));
        std::fs::write(d.join(format!("{id}.jsonl")), t).expect("a session file");
    }

    #[test]
    fn the_list_names_sessions_of_this_folder_only() {
        let d = Scratch::new("list");
        let said = r#"{"role":"user","content":"fix the bug\nin the parser"}"#;
        write(&d, "a", r#"{"cwd":"/w"}"#, &[said]);
        write(&d, "b", r#"{"cwd":"/w","title":"Parser work"}"#, &[said]);
        write(&d, "c", r#"{"cwd":"/other"}"#, &[said]);
        write(&d, "empty", r#"{"cwd":"/w"}"#, &[]);
        write(&d, "now", r#"{"cwd":"/w"}"#, &[said]);
        let mut v: Vec<(String, String)> = list(d.path(), "/w", "now")
            .into_iter()
            .map(|s| (s.0, s.1))
            .collect();
        v.sort();
        assert_eq!(
            v,
            [
                ("a".into(), "fix the bug".into()),
                ("b".into(), "Parser work".into())
            ]
        );
    }

    #[test]
    fn a_new_id_never_takes_the_place_of_a_session() {
        let d = Scratch::new("ids");
        let first = new_id(d.path(), 7, "");
        write(&d, &first, "{}", &[]);
        let second = new_id(d.path(), 7, "");
        assert_eq!(second, format!("{first}-2"));
        assert_eq!(new_id(d.path(), 7, &second), format!("{first}-3"));
    }
}
