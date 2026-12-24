//! Which project a chat is about, so the window title shows it and two windows on the same
//! project are noticed.
//!
//! The known projects live in the config file `projects`, one per line:
//!
//! ```text
//! BananaSplit: banana split, bananasplit.tech
//! noname
//! scan ~/project *
//! -review
//! ```
//!
//! `Name: alias, alias` names a project with other spellings, `scan DIR/PREFIX*` adds every folder in
//! DIR whose name starts with PREFIX (the rest of the folder name is the project), and `-name` leaves
//! a name out (a scanned folder with a too common name). A project set with `/project` that is not
//! known yet is added to the file, unless the file would read it as one of these rules.

use crate::sys;
use std::path::Path;

/// Path of the file with the known projects.
pub(crate) fn file() -> String {
    sys::cfgfile("projects")
}

fn mapfile() -> String {
    sys::cfgfile("session-projects")
}

/// The text of `p`; a file that is not there yet is empty, any other failure is reported. A letter
/// that is not UTF-8 is replaced, so it does not hide the rest of the file.
fn read(p: impl AsRef<Path>) -> String {
    match std::fs::read(p.as_ref()) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            crate::report(format!(
                "the project list could not be read: {}  ·  check {}",
                sys::why(&e),
                crate::shown_path(&p.as_ref().to_string_lossy())
            ));
            String::new()
        }
    }
}

/// Writes `t` to `f` (making its folder first); a failure is reported, the project hint is optional.
fn put(f: impl AsRef<Path>, t: impl AsRef<[u8]>) {
    let f = f.as_ref();
    let r = match f.parent() {
        Some(d) => std::fs::create_dir_all(d),
        None => Ok(()),
    }
    .and_then(|()| std::fs::write(f, t));
    if let Err(e) = r {
        lost(f, &e);
    }
}

fn lost(f: &Path, e: &std::io::Error) {
    crate::report(format!(
        "the project was not saved: {}  ·  check that you may write {}",
        sys::why(e),
        crate::shown_path(&f.to_string_lossy())
    ));
}

/// Adds the line `l` to the end of `f` (making its folder first) and returns whether that worked; a
/// failure is reported. The file is never written anew, so what another window adds at the same
/// time stays, and so does what noname cannot read.
fn add(f: &Path, l: &str) -> bool {
    use std::io::{Read, Seek, SeekFrom, Write};
    let r = match f.parent() {
        Some(d) => std::fs::create_dir_all(d),
        None => Ok(()),
    }
    .and_then(|()| {
        let mut o = std::fs::OpenOptions::new();
        let mut h = sys::owner_only(o.read(true).append(true).create(true)).open(f)?;
        let mut end = *b"\n";
        if h.metadata()?.len() > 0 {
            h.seek(SeekFrom::End(-1))?;
            h.read_exact(&mut end)?;
        }
        let nl = if &end == b"\n" { "" } else { "\n" };
        h.write_all(format!("{nl}{l}\n").as_bytes())
    });
    if let Err(e) = &r {
        lost(f, e);
    }
    r.is_ok()
}

/// Removes `p`; a file that is already gone is fine, any other failure is reported.
fn rm(p: impl AsRef<Path>) {
    if let Err(e) = std::fs::remove_file(p.as_ref())
        && e.kind() != std::io::ErrorKind::NotFound
    {
        crate::report(format!(
            "a file could not be removed: {}  ·  delete {} by hand",
            sys::why(&e),
            crate::shown_path(&p.as_ref().to_string_lossy())
        ));
    }
}

/// The known projects as (name, other spellings), read from `text` (the projects file).
pub(crate) fn parse(text: &str) -> Vec<(String, Vec<String>)> {
    let mut v: Vec<(String, Vec<String>)> = vec![];
    let mut skip: Vec<String> = vec![];
    let add = |v: &mut Vec<(String, Vec<String>)>, n: &str, al: Vec<String>| {
        let n = n.trim();
        if n.is_empty() {
            return;
        }
        if let Some(e) = v.iter_mut().find(|e| e.0.eq_ignore_ascii_case(n)) {
            e.1.extend(al);
        } else {
            v.push((n.to_string(), al));
        }
    };
    for l in text.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some(n) = l.strip_prefix('-') {
            skip.push(n.trim().to_lowercase());
        } else if let Some(g) = l.strip_prefix("scan ") {
            let g = sys::untilde(g.trim().trim_end_matches('*'));
            let (dir, pre) = match g.rfind(['/', '\\']) {
                Some(i) => (&g[..i.max(1)], &g[i + 1..]),
                None => (".", g.as_str()),
            };
            // lint-allow(swallowed-error): a scan folder that is missing or unreadable just adds no projects
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut ns: Vec<String> = rd
                .flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().to_str().map(String::from))
                .filter_map(|n| n.strip_prefix(pre).map(|r| r.trim().to_string()))
                .filter(|n| !n.is_empty() && !n.starts_with('.'))
                .collect();
            ns.sort();
            for n in ns {
                add(&mut v, &n, vec![]);
            }
        } else {
            let (n, al) = l.split_once(':').unwrap_or((l, ""));
            let al = al
                .split(',')
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect();
            add(&mut v, n, al);
        }
    }
    v.retain(|e| !skip.contains(&e.0.to_lowercase()));
    v
}

/// The known projects from the projects file.
pub(crate) fn list() -> Vec<(String, Vec<String>)> {
    parse(&read(file()))
}

/// Position of `w` in `t` as a whole word (both already lower case).
fn word_at(t: &str, w: &str) -> Option<usize> {
    if w.is_empty() {
        return None;
    }
    let al = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
    let mut from = 0;
    while let Some(i) = t[from..].find(w) {
        let s = from + i;
        let e = s + w.len();
        if !al(t[..s].chars().next_back()) && !al(t[e..].chars().next()) {
            return Some(s);
        }
        from = s + w.chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// The project of `ps` that `text` names first (a longer name wins at the same spot).
pub(crate) fn find_in(ps: &[(String, Vec<String>)], text: &str) -> Option<String> {
    let t = text.to_lowercase();
    let mut best: Option<(usize, usize, &str)> = None;
    for (n, al) in ps {
        for w in std::iter::once(n).chain(al) {
            let w = w.to_lowercase();
            if let Some(i) = word_at(&t, &w) {
                let k = (i, usize::MAX - w.len());
                if best.is_none_or(|b| k < (b.0, b.1)) {
                    best = Some((k.0, k.1, n));
                }
            }
        }
    }
    best.map(|b| b.2.to_string())
}

/// The known project that `text` names first.
pub(crate) fn find(text: &str) -> Option<String> {
    find_in(&list(), text)
}

/// The known spelling of `name`, or `name` itself after adding it to the projects file.
/// The bool says whether the project is new.
pub(crate) fn learn(name: &str) -> (String, bool) {
    learn_in(Path::new(&file()), name)
}

fn learn_in(f: &Path, name: &str) -> (String, bool) {
    // one line of the file per name: a pasted line break must not start another
    let name = &name.split_whitespace().collect::<Vec<_>>().join(" ");
    let ps = parse(&read(f));
    if let Some(e) = ps.iter().find(|e| {
        e.0.eq_ignore_ascii_case(name) || e.1.iter().any(|a| a.eq_ignore_ascii_case(name))
    }) {
        return (e.0.clone(), false);
    }
    // the file reads these as a skip rule, a comment, a scan rule or a name with aliases
    if name.starts_with(['-', '#']) || name.starts_with("scan ") || name.contains(':') {
        return (name.to_string(), false);
    }
    (name.to_string(), add(f, name))
}

/// The project saved for session `sid`.
pub(crate) fn of_session(sid: &str) -> Option<String> {
    of_in(&read(mapfile()), sid)
}

fn of_in(t: &str, sid: &str) -> Option<String> {
    if sid.is_empty() {
        return None;
    }
    t.lines()
        .filter_map(|l| l.split_once('\t'))
        .rfind(|(s, _)| *s == sid)
        .map(|(_, p)| p.to_string())
        .filter(|p| !p.is_empty())
}

/// Lines a full `session-projects` file is cut back to; it is full at twice as many.
const KEEP: usize = 2000;

/// Saves `p` as the project of session `sid` (empty `p` clears it).
pub(crate) fn save_session(sid: &str, p: &str) {
    save_in(Path::new(&mapfile()), sid, p);
}

fn save_in(f: &Path, sid: &str, p: &str) {
    let t = read(f);
    if sid.is_empty() || of_in(&t, sid).as_deref().unwrap_or("") == p {
        return;
    }
    let n = t.lines().count();
    // shortcut: a line another window adds right during this rare cut is lost
    if n >= 2 * KEEP {
        let t: String = t.lines().skip(n - KEEP).map(|l| format!("{l}\n")).collect();
        if let Err(e) = sys::save(f, t) {
            lost(f, &e);
        }
    }
    add(f, &format!("{sid}\t{p}"));
}

fn live_dir() -> String {
    let b = sys::envdir("XDG_RUNTIME_DIR")
        .unwrap_or_else(|| std::env::temp_dir().to_string_lossy().to_string());
    format!("{b}/noname-projects")
}

/// Whether `d` is a real folder (no symlink) that this user owns, so nobody else planted it.
fn safe(d: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(d).is_ok_and(|m| {
            // SAFETY: geteuid(2) takes no arguments and cannot fail.
            m.is_dir() && m.uid() == unsafe { libc::geteuid() }
        })
    }
    #[cfg(not(unix))]
    {
        d.is_dir()
    }
}

/// Tells the other noname windows that this one works on `p` (empty `p`: on nothing).
pub(crate) fn announce(p: &str) {
    let d = live_dir();
    if let Err(e) = crate::sys::private_dir(Path::new(&d)) {
        crate::report(format!(
            "other noname windows cannot see this project: {}  ·  check {d}",
            sys::why(&e)
        ));
        return;
    }
    if !safe(Path::new(&d)) {
        return;
    }
    let f = format!("{d}/{}", std::process::id());
    if p.is_empty() {
        rm(f);
    } else {
        put(f, p);
    }
}

/// How many other running noname windows work on `p`.
pub(crate) fn others(p: &str) -> usize {
    if p.is_empty() || !cfg!(target_os = "linux") {
        return 0;
    }
    let me = std::process::id().to_string();
    let d = live_dir();
    if !safe(Path::new(&d)) {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(d) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let pid = e.file_name().to_string_lossy().to_string();
        if pid == me {
            continue;
        }
        if !Path::new(&format!("/proc/{pid}")).exists() {
            rm(e.path());
            continue;
        }
        if std::fs::read_to_string(e.path()).is_ok_and(|x| x.trim().eq_ignore_ascii_case(p)) {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn announce_folder_must_be_ours_and_not_a_link() {
        let s = crate::scratch::Scratch::new("live");
        let real = s.join("real");
        crate::sys::private_dir(&real).unwrap();
        assert!(safe(&real));
        let link = s.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(!safe(&link));
    }

    fn ps() -> Vec<(String, Vec<String>)> {
        parse(
            "BananaSplit: banana split\nnoname\nThe Researcher: researcher\nNero\n-nero\nSolidCraft\n",
        )
    }

    #[test]
    fn finds_the_first_named_project() {
        let p = ps();
        assert_eq!(
            find_in(&p, "in noname i have an issue, like bananasplit"),
            Some("noname".into())
        );
        assert_eq!(
            find_in(&p, "the Banana Split mic hums"),
            Some("BananaSplit".into())
        );
        assert_eq!(
            find_in(&p, "open The Researcher popup"),
            Some("The Researcher".into())
        );
        assert_eq!(
            find_in(&p, "fix ~/src/noname-work/src/lib.rs"),
            Some("noname".into())
        );
    }

    #[test]
    fn needs_whole_words_and_skips_left_out_names() {
        let p = ps();
        assert_eq!(find_in(&p, "nonames and solidcrafting"), None);
        assert_eq!(find_in(&p, "the nero layout"), None);
    }

    #[test]
    fn aliases_join_one_project() {
        let p = parse("A: x\nA: y\n");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].1, vec!["x".to_string(), "y".to_string()]);
    }

    #[test]
    fn a_new_project_leaves_the_rest_of_the_file_alone() {
        let d = crate::scratch::Scratch::new("learn");
        let f = d.join("noname/projects");
        assert_eq!(learn_in(&f, " One "), ("One".into(), true));
        // written by hand as Latin-1, with no line end at the end
        let old = b"BananaSplit: banana split\nB\xfcro\nnoname";
        std::fs::write(&f, old).unwrap();
        assert_eq!(learn_in(&f, "banana split"), ("BananaSplit".into(), false));
        assert_eq!(std::fs::read(&f).unwrap(), old);
        assert_eq!(learn_in(&f, "Two"), ("Two".into(), true));
        assert_eq!(std::fs::read(&f).unwrap(), [&old[..], b"\nTwo\n"].concat());
        // a list that cannot be written is not called saved
        assert_eq!(learn_in(d.path(), "Two"), ("Two".into(), false));
        let _g = crate::ERRS_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let file = d.join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(crate::heard(|| {
            assert!(!add(&file.join("list"), "Three"));
            save_in(&file.join("map"), "0123abcd", "Three");
            let said = crate::errs().clone();
            ["file/list", "file/map"].iter().all(|f| {
                let f = f.replace('/', std::path::MAIN_SEPARATOR_STR);
                said.iter()
                    .any(|m| m.starts_with("the project was not saved: ") && m.ends_with(&f))
            })
        }));
    }

    #[test]
    fn a_name_the_file_would_misread_is_not_written_to_it() {
        let d = crate::scratch::Scratch::new("learn-odd");
        let f = d.join("projects");
        std::fs::write(&f, "foo\n").unwrap();
        for n in ["-foo", "#42", "Re: Zero", "scan ~/x"] {
            assert_eq!(learn_in(&f, n), (n.into(), false), "{n}");
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "foo\n");
        assert_eq!(parse("foo\n").len(), 1);
        // a pasted line break must not start a line of its own
        assert_eq!(learn_in(&f, "a\nscan /"), ("a scan /".into(), true));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "foo\na scan /\n");
    }

    #[test]
    fn saves_from_several_windows_lose_no_line() {
        let d = crate::scratch::Scratch::new("sess-proj");
        let f = d.join("session-projects");
        let old: String = (0..1500).map(|i| format!("old-{i}\tp\n")).collect();
        std::fs::write(&f, old).unwrap();
        let go = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for w in 0..4 {
                let (f, go) = (&f, &go);
                s.spawn(move || {
                    go.wait();
                    for i in 0..50 {
                        save_in(f, &format!("new-{w}-{i}"), "p");
                    }
                });
            }
        });
        let t = read(&f);
        assert_eq!(t.lines().count(), 1700);
        assert!((0..1500).all(|i| of_in(&t, &format!("old-{i}")).is_some()));
        assert!((0..200).all(|i| of_in(&t, &format!("new-{}-{}", i / 50, i % 50)).is_some()));
    }

    #[test]
    fn a_long_session_list_is_cut_back_to_the_newest() {
        let d = crate::scratch::Scratch::new("sess-cut");
        let f = d.join("session-projects");
        let old: String = (0..2 * KEEP).map(|i| format!("s-{i}\tp\n")).collect();
        std::fs::write(&f, old).unwrap();
        save_in(&f, "s-1", "");
        save_in(&f, "new", "q");
        let t = read(&f);
        assert_eq!(t.lines().count(), KEEP + 2);
        assert_eq!(of_in(&t, "s-1"), None);
        assert_eq!(of_in(&t, "new").as_deref(), Some("q"));
        assert_eq!(
            of_in(&t, &format!("s-{}", 2 * KEEP - 1)).as_deref(),
            Some("p")
        );
    }

    #[test]
    fn scan_adds_folders_with_the_prefix() {
        let d = crate::scratch::Scratch::new("proj");
        std::fs::create_dir_all(d.join("project Alpha")).unwrap();
        std::fs::create_dir_all(d.join("other")).unwrap();
        let p = parse(&format!("scan {}/project *\n", d.path().display()));
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].0, "Alpha");
    }
}
