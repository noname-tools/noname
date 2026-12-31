//! The file tree of the code view, the project file list for quick open, and git status marks.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// Folders that are never listed.
const SKIP: &[&str] = &[".git", ".hg", ".svn", ".DS_Store"];
/// Most files the quick-open list collects when git cannot list them.
const MAXF: usize = 30_000;
/// How long a new listing is waited for before the view goes on with the old rows.
const NOW: Duration = Duration::from_millis(60);

/// One visible row of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Absolute path.
    pub path: PathBuf,
    /// Nesting depth below the root.
    pub depth: usize,
    /// Whether it is a folder.
    pub dir: bool,
}

/// Git state of a file, for the marks in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Git {
    /// Changed in the working tree or index.
    Mod,
    /// New file not tracked yet.
    New,
}

/// The file tree: which folders are open and the rows that are visible.
pub struct Tree {
    /// Root folder.
    pub root: PathBuf,
    /// Visible rows, top to bottom.
    pub rows: Vec<Row>,
    /// Selected row.
    pub sel: usize,
    /// First row shown.
    pub top: usize,
    open: HashSet<PathBuf>,
    rx: Option<Receiver<Vec<Row>>>,
    /// A listing nobody waits for, made to pick up what other programs changed.
    bg: Option<Receiver<Vec<Row>>>,
    /// A path to select once the listing has it, unless the selection moved from this row.
    want: Option<(PathBuf, usize)>,
}

fn list(d: &Path) -> Vec<(PathBuf, bool)> {
    let Ok(rd) = std::fs::read_dir(d) else {
        return Vec::new();
    };
    let mut v: Vec<(PathBuf, bool)> = rd
        .flatten()
        .filter(|e| !SKIP.contains(&e.file_name().to_string_lossy().as_ref()))
        .map(|e| {
            let p = e.path();
            // only a link needs another look at the disk
            let dir = match e.file_type() {
                Ok(t) if !t.is_symlink() => t.is_dir(),
                _ => p.is_dir(),
            };
            (p, dir)
        })
        .collect();
    v.sort_by_cached_key(|(p, dir)| {
        let n = p.file_name().map(|x| x.to_string_lossy().to_lowercase());
        (!dir, n)
    });
    v
}

impl Tree {
    /// A tree rooted at `root` with only the top level shown.
    pub fn new(root: &Path) -> Tree {
        let mut t = Tree {
            root: root.to_path_buf(),
            rows: Vec::new(),
            sel: 0,
            top: 0,
            open: HashSet::new(),
            rx: None,
            bg: None,
            want: None,
        };
        t.build();
        t
    }

    /// Lists the visible rows again, keeping the selected path selected when it still exists. A slow
    /// listing is left to its thread and taken in by [`Tree::poll`].
    pub fn build(&mut self) {
        // one that is still on its way says that the folder is slow to list
        let slow = self.rx.is_some();
        self.bg = None;
        let (root, open) = (self.root.clone(), self.open.clone());
        let rx = crate::job(move || flat(&root, &open));
        if !slow && let Ok(rows) = rx.recv_timeout(NOW) {
            self.show(rows);
        } else {
            self.rx = Some(rx);
        }
    }

    /// Lists the rows again without waiting, for changes other programs make.
    pub fn refresh(&mut self) {
        if self.rx.is_none() && self.bg.is_none() {
            let (root, open) = (self.root.clone(), self.open.clone());
            self.bg = Some(crate::job(move || flat(&root, &open)));
        }
    }

    /// Takes in a listing that has arrived and returns whether there was one.
    pub fn poll(&mut self) -> bool {
        let rx = self.rx.as_ref().or(self.bg.as_ref());
        let Some(Ok(rows)) = rx.map(Receiver::try_recv) else {
            return false;
        };
        self.show(rows);
        true
    }

    /// Whether the rows are still being listed.
    pub fn loading(&self) -> bool {
        self.rx.is_some()
    }

    fn show(&mut self, rows: Vec<Row>) {
        self.rx = None;
        // one still on its way was started before this listing and may show closed folders
        self.bg = None;
        let want = self.want.take().filter(|w| w.1 == self.sel).map(|w| w.0);
        let keep = want.or_else(|| self.rows.get(self.sel).map(|r| r.path.clone()));
        self.rows = rows;
        self.sel = keep
            .and_then(|k| self.rows.iter().position(|r| r.path == k))
            .unwrap_or(self.sel)
            .min(self.rows.len().saturating_sub(1));
    }

    /// Opens or closes the selected folder. Returns the path when the selection is a file.
    pub fn enter(&mut self) -> Option<PathBuf> {
        let r = self.rows.get(self.sel)?.clone();
        if !r.dir {
            return Some(r.path);
        }
        if !self.open.remove(&r.path) {
            self.open.insert(r.path);
        }
        self.build();
        None
    }

    /// Closes the selected folder, or moves to the parent folder when it is closed or a file.
    pub fn left(&mut self) {
        let Some(r) = self.rows.get(self.sel).cloned() else {
            return;
        };
        if r.dir && self.open.remove(&r.path) {
            self.build();
            return;
        }
        if let Some(p) = r.path.parent()
            && let Some(i) = self.rows.iter().position(|x| x.path == p)
        {
            self.sel = i;
        }
    }

    /// Folders that are open, for saving the view.
    pub fn opened(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.open.iter().cloned().collect();
        v.sort();
        v
    }

    /// Opens the folders `v` that still exist, as saved with [`Tree::opened`].
    pub fn set_opened(&mut self, v: impl IntoIterator<Item = PathBuf>) {
        let open: HashSet<PathBuf> = v
            .into_iter()
            .filter(|p| p.is_dir() && p.starts_with(&self.root))
            .collect();
        if open != self.open {
            self.open = open;
            self.build();
        }
    }

    /// Opens every folder on the way to `p` and selects it.
    pub fn reveal(&mut self, p: &Path) {
        let mut d = p.parent();
        while let Some(x) = d {
            if !x.starts_with(&self.root) || x == self.root {
                break;
            }
            self.open.insert(x.to_path_buf());
            d = x.parent();
        }
        self.build();
        if let Some(i) = self.rows.iter().position(|r| r.path == p) {
            self.sel = i;
        }
        if self.loading() {
            self.want = Some((p.to_path_buf(), self.sel));
        }
    }
}

fn flat(root: &Path, open: &HashSet<PathBuf>) -> Vec<Row> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, bool, usize)> = list(root)
        .into_iter()
        .rev()
        .map(|(p, d)| (p, d, 0))
        .collect();
    while let Some((p, dir, depth)) = stack.pop() {
        if dir && open.contains(&p) {
            for (c, cd) in list(&p).into_iter().rev() {
                stack.push((c, cd, depth + 1));
            }
        }
        out.push(Row {
            path: p,
            depth,
            dir,
        });
    }
    out
}

/// Output of a git command that only reads. The commands used here run nothing the repository names
/// in its own config, except the filters of `git status`, see [`status`].
fn git(root: &Path, args: &[impl AsRef<std::ffi::OsStr>]) -> Option<String> {
    let o = crate::sys::guard(
        Command::new("git")
            // A partial clone fetches missing objects from the remote in its config. The second
            // variable stops that in git versions that do not know the first.
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "none")
            .arg("-C")
            .arg(root)
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(args),
    )
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .output()
    .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Files under `root` for quick open, relative to it: git's tracked and untracked files
/// (respecting `.gitignore`), or a walk of the folder when it is not a repository.
pub fn files(root: &Path) -> Vec<String> {
    if let Some(s) = git(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    ) {
        let mut v: Vec<String> = s
            .split('\0')
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .collect();
        v.sort();
        v.dedup();
        return v;
    }
    let mut v = Vec::new();
    let mut st = vec![root.to_path_buf()];
    while let Some(d) = st.pop() {
        for (p, dir) in list(&d) {
            if p.is_symlink() {
                continue;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if dir {
                if !matches!(
                    name.as_str(),
                    "target" | "node_modules" | ".venv" | "dist" | "build"
                ) {
                    st.push(p);
                }
            } else if let Ok(r) = p.strip_prefix(root) {
                v.push(r.to_string_lossy().replace('\\', "/"));
                if v.len() >= MAXF {
                    return v;
                }
            }
        }
    }
    v.sort();
    v
}

/// Git options that turn off every filter program configured for `root`, or `None` when one cannot be turned off.
fn no_filters(root: &Path) -> Option<Vec<String>> {
    let s = git(root, &["config", "--list", "--name-only", "-z"])?;
    let mut v = Vec::new();
    for k in s.split('\0').filter(|k| k.starts_with("filter.")) {
        // `-c` takes the name up to the first `=`, and a name that is not UTF-8 did not survive the decoding.
        if k.contains(['=', char::REPLACEMENT_CHARACTER]) {
            return None;
        }
        let off = if k.ends_with(".required") {
            "false"
        } else {
            ""
        };
        v.extend(["-c".to_string(), format!("{k}={off}")]);
    }
    Some(v)
}

/// Git marks for changed and new files under `root`, by absolute path; folders get the mark of what they contain.
/// Git compares contents through filter programs that the repository can name, so they only run when `trust` is set.
pub fn status(root: &Path, trust: bool) -> HashMap<PathBuf, Git> {
    let mut m = HashMap::new();
    let Some(top) = git(root, &["rev-parse", "--show-toplevel"]) else {
        return m;
    };
    let top = PathBuf::from(top.trim());
    let mut args = Vec::new();
    if !trust {
        let Some(off) = no_filters(root) else {
            return m;
        };
        args = off;
    }
    args.extend(["status", "--porcelain", "-z", "--untracked-files=all"].map(String::from));
    if !trust {
        // Looking into a submodule starts another git with the filters of that repository.
        args.push("--ignore-submodules=dirty".into());
    }
    let Some(s) = git(root, &args) else {
        return m;
    };
    let mut it = s.split('\0');
    while let Some(e) = it.next() {
        let Some((xy, p)) = e.split_at_checked(3) else {
            continue;
        };
        let g = if xy.starts_with("??") {
            Git::New
        } else {
            Git::Mod
        };
        // a rename or copy, in the index or in the worktree, is followed by its old path
        if xy.contains(['R', 'C']) {
            it.next();
        }
        let mut p = top.join(p);
        m.insert(p.clone(), g);
        while p.pop() && p.starts_with(root) {
            m.entry(p.clone()).or_insert(Git::Mod);
        }
    }
    m
}

/// Lines of `p` as committed in `HEAD`, or `None` when it is not tracked or not in a repository.
pub fn head(p: &Path) -> Option<Vec<String>> {
    let dir = p.parent()?;
    let name = p.file_name()?.to_str()?;
    // Unlike `show`, this never prints a commit, whose diff would go through the repository's own programs.
    let s = git(dir, &["cat-file", "blob", &format!("HEAD:./{name}")])?;
    let s = s.strip_prefix('\u{feff}').unwrap_or(&s);
    Some(s.lines().map(str::to_string).collect())
}

/// Name of the checked out branch, or the short commit when the head is detached.
pub fn branch(root: &Path) -> Option<String> {
    let s = git(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let s = s.trim();
    if s != "HEAD" {
        return Some(s.to_string());
    }
    git(root, &["rev-parse", "--short", "HEAD"]).map(|x| x.trim().to_string())
}

/// One line found by the project search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Path relative to the root.
    pub rel: String,
    /// Line number, from 0.
    pub line: usize,
    /// The line, trimmed.
    pub text: String,
}

/// Most lines the project search returns.
const MAXH: usize = 300;

/// Lines under `root` that contain `q`, ignoring case, using ripgrep or `git grep`.
///
/// # Errors
///
/// Says why it could not search, which is not the same as finding nothing.
pub fn grep(root: &Path, q: &str) -> Result<Vec<Hit>, String> {
    let rg = crate::sys::which("rg").is_some();
    grep_with(root, q, rg)
}

fn grep_with(root: &Path, q: &str, rg: bool) -> Result<Vec<Hit>, String> {
    let mut c = Command::new(if rg { "rg" } else { "git" });
    c.current_dir(root);
    if rg {
        c.args([
            // a folder that cannot be read is not a search that failed
            "--no-messages",
            "--line-number",
            "--no-heading",
            "--color=never",
            "--fixed-strings",
            "--ignore-case",
            "--max-columns=300",
            "--max-count=20",
            "--",
            q,
        ]);
    } else {
        // the message below is only known in English
        c.env("LC_ALL", "C")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "none")
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(["grep", "-n", "-I", "-F", "-i", "--untracked", "-e", q]);
    }
    let o = crate::sys::guard(&mut c)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "could not search: {}  ·  install ripgrep (rg)",
                crate::sys::why(&e)
            )
        })?;
    // both end with 1 when nothing matched; rg also ends with 2 when only some files failed
    if matches!(o.status.code(), Some(0 | 1)) || !o.stdout.is_empty() || (rg && o.stderr.is_empty())
    {
        return Ok(hits(&String::from_utf8_lossy(&o.stdout)));
    }
    let err = String::from_utf8_lossy(&o.stderr);
    if !rg && err.contains("not a git repository") {
        return Err("could not search: not a git folder  ·  install ripgrep (rg)".into());
    }
    let l = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    Err(format!("could not search: {}", l.trim()))
}

/// Parses `path:line:text` lines from ripgrep or `git grep`.
pub fn hits(out: &str) -> Vec<Hit> {
    out.lines()
        .filter_map(|l| {
            let (rel, rest) = l.split_once(':')?;
            let (n, text) = rest.split_once(':')?;
            Some(Hit {
                rel: rel.replace('\\', "/"),
                line: n.parse::<usize>().ok()?.saturating_sub(1),
                text: text.trim().to_string(),
            })
        })
        .take(MAXH)
        .collect()
}

/// Scores how well `q` matches path `p` for quick open: `None` when the letters of `q` do not appear in order, otherwise higher is better.
pub fn score(p: &str, q: &str) -> Option<i64> {
    if q.is_empty() {
        return Some(0);
    }
    let pl: Vec<char> = p.to_lowercase().chars().collect();
    let name = p.rsplit('/').next().unwrap_or(p).to_lowercase();
    let mut s = 0i64;
    let mut i = 0usize;
    let mut last: Option<usize> = None;
    for qc in q.to_lowercase().chars() {
        let k = pl[i..].iter().position(|&c| c == qc)?;
        let at = i + k;
        s += 10;
        if last == Some(at.wrapping_sub(1)) {
            s += 15;
        }
        if at == 0 || matches!(pl[at - 1], '/' | '_' | '-' | '.') {
            s += 10;
        }
        last = Some(at);
        i = at + 1;
    }
    if name.contains(&q.to_lowercase()) {
        s += 50;
    }
    Some(s - i64::try_from(p.len()).unwrap_or(0) / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn one_locked_folder_is_not_a_failed_search() {
        use std::os::unix::fs::PermissionsExt;
        if crate::sys::which("rg").is_none() {
            return; // lint-allow(test-cannot-fail): without ripgrep there is no such search to test
        }
        let s = crate::scratch::Scratch::new("code-lock");
        std::fs::write(s.join("a.txt"), "needle").unwrap();
        let l = s.join("locked");
        std::fs::create_dir(&l).unwrap();
        std::fs::set_permissions(&l, PermissionsExt::from_mode(0o000)).unwrap();
        let r = grep_with(s.path(), "nothing like it", true).map(|v| v.len());
        std::fs::set_permissions(&l, PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(r, Ok(0));
    }

    #[cfg(unix)]
    #[test]
    fn a_search_that_cannot_run_says_so() {
        let s = crate::scratch::Scratch::new("code-grep");
        std::fs::write(s.join("a.txt"), "needle").unwrap();
        let e = grep_with(s.path(), "needle", /* rg = */ false).unwrap_err();
        assert!(e.starts_with("could not search: not a git folder"), "{e}");
    }

    #[test]
    fn a_late_listing_selects_what_was_revealed() {
        let s = crate::scratch::Scratch::new("code-late");
        std::fs::write(s.join("a"), "").unwrap();
        std::fs::write(s.join("b"), "").unwrap();
        let mut t = Tree::new(s.path());
        t.rows.clear();
        // a listing still on its way, so the next one is not waited for
        t.rx = Some(std::sync::mpsc::channel().1);
        t.reveal(&s.join("b"));
        assert!(t.loading() && t.rows.is_empty());
        let t0 = std::time::Instant::now();
        while !t.poll() {
            assert!(t0.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(t.rows[t.sel].path, s.join("b"));
    }

    #[test]
    fn tree_opens_and_closes_folders() {
        let s = crate::scratch::Scratch::new("code-tree");
        std::fs::create_dir_all(s.join("src/inner")).unwrap();
        std::fs::write(s.join("src/main.rs"), "").unwrap();
        std::fs::write(s.join("README.md"), "").unwrap();
        let mut t = Tree::new(s.path());
        let names: Vec<_> = t
            .rows
            .iter()
            .map(|r| r.path.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["src", "README.md"]);
        assert_eq!(t.enter(), None);
        assert_eq!(t.rows.len(), 4);
        assert_eq!(t.rows[1].depth, 1);
        t.sel = 2;
        assert_eq!(t.enter(), Some(s.join("src/main.rs")));
        t.left();
        assert_eq!(t.sel, 0);
        t.left();
        assert_eq!(t.rows.len(), 2);
        t.reveal(&s.join("src/inner"));
        assert_eq!(t.rows[t.sel].path, s.join("src/inner"));
    }

    fn run(d: &Path, a: &[&str]) {
        let o = crate::snap::clean(Path::new("git"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .arg("-C")
            .arg(d)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(a)
            .output()
            .unwrap();
        assert!(o.status.success(), "{a:?}: {o:?}");
    }

    /// A repository at `d` with `a.txt` committed.
    fn repo(d: &Path) {
        std::fs::create_dir_all(d).unwrap();
        run(d, &["init", "-q"]);
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-qm", "x"]);
    }

    /// Changes `a.txt` in the repository at `d` and gives it a filter that leaves the file `ran` behind.
    fn filter(d: &Path, name: &[u8], kind: &str) {
        let add = |f: &str, parts: &[&[u8]]| {
            let p = d.join(f);
            let mut b = std::fs::read(&p).unwrap_or_default();
            b.extend(parts.concat());
            std::fs::write(p, b).unwrap();
        };
        let cmd = format!("\"]\n\t{kind} = \"touch ran; cat\"\n");
        add(".git/config", &[b"[filter \"", name, cmd.as_bytes()]);
        add(".gitattributes", &[b"*.txt filter=", name, b"\n"]);
        std::fs::write(d.join("a.txt"), "two\n").unwrap();
    }

    #[test]
    fn filters_wait_for_trust() {
        for (name, kind, marks) in [
            (&b"x"[..], "clean", true),
            (b"x", "process", true),
            (b"a=b", "clean", false),
            (b"\xff", "clean", false),
        ] {
            let s = crate::scratch::Scratch::new("code-filter");
            let d = s.path().canonicalize().unwrap();
            repo(&d);
            filter(&d, name, kind);
            let m = status(&d, /* trust = */ false);
            assert!(!d.join("ran").exists(), "{name:?} {kind}");
            assert_eq!(m.values().any(|g| *g == Git::Mod), marks, "{name:?} {kind}");
            status(&d, /* trust = */ true);
            assert!(d.join("ran").exists(), "{name:?} {kind}");
        }
    }

    #[test]
    fn filters_of_a_submodule_wait_for_trust() {
        let s = crate::scratch::Scratch::new("code-sub");
        let (d, sub) = (s.path(), s.join("sub"));
        repo(&sub);
        repo(d);
        filter(&sub, b"x", "clean");
        status(d, /* trust = */ false);
        assert!(!sub.join("ran").exists());
        status(d, /* trust = */ true);
        assert!(sub.join("ran").exists());
    }

    #[test]
    fn renames_and_copies_mark_their_new_paths() {
        let s = crate::scratch::Scratch::new("code-rename");
        // git names the top folder without Windows' \\?\ prefix, so the keys must be compared without it
        let d = crate::sys::unverbatim(s.path().canonicalize().unwrap());
        repo(&d);
        for (f, t) in [
            ("ab", "short\n"),
            ("äöx.txt", "1\n2\n3\n4\n5\n"),
            ("z.txt", "z\n"),
        ] {
            std::fs::write(d.join(f), t).unwrap();
        }
        run(&d, &["add", "."]);
        run(&d, &["commit", "-qm", "y"]);
        // git puts the old path after the new one: a short or non-ASCII old path must not be read as an entry
        run(&d, &["config", "status.renames", "copies"]);
        run(&d, &["mv", "ab", "m.txt"]);
        std::fs::rename(d.join("äöx.txt"), d.join("n.txt")).unwrap();
        run(&d, &["add", "-N", "n.txt"]);
        std::fs::copy(d.join("a.txt"), d.join("c.txt")).unwrap();
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        run(&d, &["add", "a.txt", "c.txt"]);
        std::fs::write(d.join("z.txt"), "zz\n").unwrap();
        let m = status(&d, /* trust = */ true);
        let mut got: Vec<_> = m.keys().map(|p| p.strip_prefix(&d).unwrap()).collect();
        got.sort();
        assert_eq!(
            got,
            ["", "a.txt", "c.txt", "m.txt", "n.txt", "z.txt"].map(Path::new)
        );
    }

    #[test]
    fn head_reads_files_only() {
        let s = crate::scratch::Scratch::new("code-head");
        let d = s.path();
        repo(d);
        assert_eq!(head(&d.join("a.txt")), Some(vec!["one".to_string()]));
        let c = git(d, &["rev-parse", "HEAD"]).unwrap();
        let link = format!("160000,{},a.txt", c.trim());
        run(d, &["update-index", "--cacheinfo", &link]);
        run(d, &["commit", "-qm", "y"]);
        assert_eq!(head(&d.join("a.txt")), None);
    }

    #[test]
    fn missing_objects_are_not_fetched() {
        let s = crate::scratch::Scratch::new("code-partial");
        let (a, b) = (s.join("a"), s.join("b"));
        repo(&a);
        run(&a, &["config", "uploadpack.allowFilter", "true"]);
        let args = "clone -q --no-local --no-checkout --filter=blob:none a b";
        run(s.path(), &args.split(' ').collect::<Vec<_>>());
        assert_eq!(branch(&b), branch(&a));
        assert_eq!(head(&b.join("a.txt")), None);
    }

    #[test]
    fn fuzzy_prefers_file_names() {
        let a = score("src/code/buf.rs", "buf").unwrap();
        let b = score("src/bin/util_ref.rs", "buf").unwrap();
        assert!(a > b);
        assert_eq!(score("src/lib.rs", "xyz"), None);
    }
}
