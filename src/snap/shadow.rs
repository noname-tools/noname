//! The shadow git repository that keeps the snapshots of one working folder. It lives in noname's
//! cache folder and is only ever used with `--git-dir` and `--work-tree`, so the user's own
//! repository, index, config, hooks and stash are never touched.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, SystemTime};

use super::Fail;
use super::git::{self, Budget};

/// How long snapshots are kept.
pub(crate) const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long git gets to clean up a shadow repository.
const GC: Duration = Duration::from_secs(600);
/// How often git cleans up a shadow repository.
const GC_EVERY: Duration = Duration::from_secs(24 * 3600);
/// The file that marks a folder as a shadow repository; its time says when it was last used.
const MARKER: &str = "noname-snapshots";
/// Keeps git from converting line endings or running filters, whatever the folder asks for.
const ATTRIBUTES: &str = "* -text -ident !eol !filter !working-tree-encoding\n";
const LINK: u32 = 0o120000;
const GITLINK: u32 = 0o160000;

/// The working folder, where its snapshots go and how much they may cost.
#[derive(Clone)]
pub(crate) struct Place {
    /// The working folder.
    pub(crate) cwd: PathBuf,
    /// The folder that holds all shadow repositories.
    pub(crate) base: PathBuf,
    /// The user's home folder.
    pub(crate) home: PathBuf,
    /// `XDG_CONFIG_HOME`, where the user's global excludes may be.
    pub(crate) config: Option<PathBuf>,
    /// The git program, if there is one.
    pub(crate) git: Option<PathBuf>,
    /// How long a prompt waits for its snapshot.
    pub(crate) limit: Duration,
    /// The most files that are not ignored for a folder to get snapshots.
    pub(crate) max_files: usize,
    /// The largest file that is kept.
    pub(crate) max_bytes: u64,
    /// Held while the index of a shadow repository is in use.
    pub(crate) lock: Arc<Mutex<()>>,
}

impl Place {
    /// The place for the working folder `cwd` with the usual limits.
    pub(crate) fn new(cwd: PathBuf) -> Place {
        Place {
            cwd,
            base: crate::sys::cachedir().join("snapshots"),
            home: PathBuf::from(crate::sys::home()),
            config: crate::sys::envdir("XDG_CONFIG_HOME").map(PathBuf::from),
            git: crate::sys::which("git"),
            limit: Duration::from_secs(5),
            max_files: 50_000,
            max_bytes: 5 * 1024 * 1024,
            lock: Arc::default(),
        }
    }

    /// The shadow repository of the working folder.
    pub(crate) fn dir(&self) -> PathBuf {
        self.base
            .join(super::hash(&path_bytes(&real(&self.cwd))).as_str())
    }
}

/// How many files a restore changed and left alone, and the snapshot of the state before it.
#[derive(Debug)]
pub(crate) struct Restored {
    /// Files that were written or removed.
    pub(crate) changed: usize,
    /// Files that differ but are not covered, so they stay as they are.
    pub(crate) left: usize,
    /// The snapshot of the files as they were before the restore.
    pub(crate) undo: String,
}

/// The present state of the folder as written into the shadow repository.
struct State {
    tree: String,
    protected: Vec<Vec<u8>>,
    private: Vec<(u32, Vec<u8>)>,
}

/// What a snapshot holds besides its tree.
struct Meta {
    tree: String,
    top: PathBuf,
    spec: String,
    protected: Vec<Vec<u8>>,
    private: HashMap<Vec<u8>, u32>,
}

#[derive(Clone, Debug, PartialEq)]
struct Side {
    mode: u32,
    sha: String,
}

/// One file that differs: what it is now and what it has to become.
#[derive(Debug)]
struct Change {
    path: Vec<u8>,
    now: Option<Side>,
    then: Option<Side>,
}

/// The shadow repository of one working folder.
pub(crate) struct Shadow {
    place: Place,
    git: PathBuf,
    dir: PathBuf,
    top: PathBuf,
    spec: String,
    excludes: PathBuf,
    repo_exclude: Option<PathBuf>,
}

impl Shadow {
    /// Opens the shadow repository of the working folder, and makes it when there is none.
    ///
    /// # Errors
    ///
    /// Says why this folder gets no snapshots.
    pub(crate) fn open(place: &Place, budget: &Budget) -> Result<Shadow, Fail> {
        let git = place.git.clone().ok_or(Fail::NoGit)?;
        let cwd = real(&place.cwd);
        let home = real(&place.home);
        if too_high(&cwd, &home) || cwd.starts_with(real(&place.base)) {
            return Err(Fail::Folder);
        }
        if !cwd.is_dir() {
            return Err(Fail::Other("the working folder is gone".into()));
        }
        let top = top_of(&cwd, &home);
        let spec = match cwd.strip_prefix(&top) {
            Ok(r) if !r.as_os_str().is_empty() => r.to_string_lossy().replace('\\', "/"),
            _ => ".".into(),
        };
        let mut s = Shadow {
            place: place.clone(),
            git,
            dir: place.dir(),
            top,
            spec,
            excludes: PathBuf::new(),
            repo_exclude: None,
        };
        s.init(budget)?;
        s.excludes = s.global_excludes(budget)?;
        s.repo_exclude = s.info_exclude(budget)?;
        Ok(s)
    }

    /// Records the present state of the folder and returns the snapshot's id.
    ///
    /// # Errors
    ///
    /// Says why there is no snapshot.
    pub(crate) fn snapshot(&self, budget: &Budget) -> Result<String, Fail> {
        let _held = self.lock(budget)?;
        let s = self.state(budget)?;
        self.record(&s, budget)
    }

    /// How many files a [`Shadow::restore`] of snapshot `id` would change now.
    ///
    /// # Errors
    ///
    /// Says why they cannot be compared.
    pub(crate) fn count(&self, id: &str, budget: &Budget) -> Result<usize, Fail> {
        let (s, meta) = self.of(id)?;
        let _held = s.lock(budget)?;
        let now = s.state(budget)?;
        Ok(s.plan(&now.tree, &meta, budget)?.0.len())
    }

    /// Brings the files of the working folder back to snapshot `id`. Only files that differ are
    /// touched, and only those the present state can be restored from.
    ///
    /// # Errors
    ///
    /// Says why the files stay as they are.
    pub(crate) fn restore(&self, id: &str, budget: &Budget) -> Result<Restored, Fail> {
        let (s, meta) = self.of(id)?;
        let _held = s.lock(budget)?;
        let now = s.state(budget)?;
        let undo = s.record(&now, budget)?;
        let (changes, left) = s.plan(&now.tree, &meta, budget)?;
        s.apply(&changes, &meta.private, &now.private, budget)?;
        Ok(Restored {
            changed: changes.len(),
            left,
            undo,
        })
    }

    /// What changed since snapshot `id`, as git's raw list (`-z`) and its patch.
    ///
    /// # Errors
    ///
    /// Says why they cannot be compared.
    pub(crate) fn diff(&self, id: &str, budget: &Budget) -> Result<(Vec<u8>, Vec<u8>), Fail> {
        let (s, meta) = self.of(id)?;
        let _held = s.lock(budget)?;
        let now = s.state(budget)?;
        let big = format!("core.bigFileThreshold={}", s.place.max_bytes);
        let run = |form: &[&str]| {
            let mut a = vec!["-c", big.as_str(), "diff-tree", "-r", "--no-renames"];
            a.extend_from_slice(form);
            a.extend([meta.tree.as_str(), now.tree.as_str()]);
            s.output(&a, vec![], budget)
        };
        Ok((
            run(&["--raw", "-z"])?,
            run(&["-p", "--no-ext-diff", "--no-textconv", "--no-color"])?,
        ))
    }

    /// Removes snapshots older than [`KEEP`], shadow repositories not used for that long, and now
    /// and then lets git free the space.
    ///
    /// # Errors
    ///
    /// Says what could not be cleaned up.
    pub(crate) fn prune(&self) -> Result<(), Fail> {
        let budget = Budget::new(GC);
        self.prune_refs(&budget)?;
        self.prune_files()?;
        let stamp = self.dir.join("gc-stamp");
        if age(&stamp).is_none_or(|a| a > GC_EVERY) {
            std::fs::write(&stamp, "").map_err(|e| Fail::io("write", &stamp, &e))?;
            self.output(&["gc", "--quiet", "--prune=1.day.ago"], vec![], &budget)?;
        }
        Ok(())
    }

    fn prune_refs(&self, budget: &Budget) -> Result<(), Fail> {
        let old = crate::engine::now_secs()
            .map_err(Fail::Other)?
            .saturating_sub(KEEP.as_secs());
        let refs = self.output(
            &["for-each-ref", "--format=%(refname)", "refs/snaps"],
            vec![],
            budget,
        )?;
        let gone: Vec<String> = String::from_utf8_lossy(&refs)
            .lines()
            .filter(|r| {
                r.strip_prefix("refs/snaps/")
                    .and_then(|n| n.split('-').next())
                    .and_then(|t| t.parse::<u64>().ok())
                    .is_some_and(|t| t < old)
            })
            .map(String::from)
            .collect();
        if gone.is_empty() {
            return Ok(());
        }
        let input: String = gone.iter().map(|r| format!("delete {r}\n")).collect();
        self.output(&["update-ref", "--stdin"], input.into_bytes(), budget)?;
        for r in &gone {
            let f = self.dir.join("snaps").join(crate::engine::base(r));
            remove_if_there(&f)?;
        }
        Ok(())
    }

    fn prune_files(&self) -> Result<(), Fail> {
        let stale = |p: &Path| age(p).is_some_and(|a| a > KEEP);
        for (dir, prefix) in [(self.dir.clone(), "index-"), (self.dir.join("chats"), "")] {
            for f in entries(&dir)? {
                let named = f
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(prefix));
                if named && f.is_file() && stale(&f) {
                    remove_if_there(&f)?;
                }
            }
        }
        for d in entries(&self.place.base)? {
            if d != self.dir && stale(&d.join(MARKER)) {
                match std::fs::remove_dir_all(&d) {
                    Err(e) if !missing(&e) => return Err(Fail::io("remove", &d, &e)),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn lock(&self, budget: &Budget) -> Result<MutexGuard<'_, ()>, Fail> {
        loop {
            match self.place.lock.try_lock() {
                Ok(g) => return Ok(g),
                Err(TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
                Err(TryLockError::WouldBlock) => {
                    budget.check()?;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// The repository to work in for snapshot `id`: the one it was taken with.
    fn of(&self, id: &str) -> Result<(Shadow, Meta), Fail> {
        let meta = self.meta(id)?;
        let cwd = real(&self.place.cwd);
        let same = if meta.spec == "." {
            meta.top == cwd
        } else {
            meta.top.join(&meta.spec) == cwd
        };
        if !same {
            return Err(Fail::Other("it was taken in another folder".into()));
        }
        Ok((
            Shadow {
                place: self.place.clone(),
                git: self.git.clone(),
                dir: self.dir.clone(),
                top: meta.top.clone(),
                spec: meta.spec.clone(),
                excludes: self.excludes.clone(),
                repo_exclude: self.repo_exclude.clone(),
            },
            meta,
        ))
    }

    fn init(&self, budget: &Budget) -> Result<(), Fail> {
        for d in [&self.place.base, &self.dir] {
            private(d)?;
        }
        if !self.dir.join("HEAD").is_file() {
            let mut c = git::clean(&self.git);
            self.isolate(&mut c);
            c.args(["init", "--bare", "--quiet", "--template="])
                .arg(&self.dir);
            checked(git::run(&mut c, vec![], budget)?)?;
            let mut c = git::clean(&self.git);
            self.isolate(&mut c);
            c.arg(with("--git-dir=", &self.dir))
                .args(["config", "core.bare", "false"]);
            checked(git::run(&mut c, vec![], budget)?)?;
        }
        let info = self.dir.join("info");
        private(&info)?;
        private(&self.dir.join("snaps"))?;
        for (f, text) in [
            (info.join("attributes"), ATTRIBUTES),
            (self.dir.join(MARKER), ""),
        ] {
            std::fs::write(&f, text).map_err(|e| Fail::io("write", &f, &e))?;
        }
        Ok(())
    }

    /// Keeps the user's and the system's git config out of the shadow repository.
    fn isolate(&self, c: &mut Command) {
        c.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", &self.dir);
    }

    /// A command on the user's own repository, which only reads.
    fn users(&self) -> Command {
        let mut c = git::clean(&self.git);
        c.current_dir(&self.top)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("HOME", &self.place.home);
        match &self.place.config {
            Some(x) => c.env("XDG_CONFIG_HOME", x),
            None => c.env_remove("XDG_CONFIG_HOME"),
        };
        c
    }

    fn global_excludes(&self, budget: &Budget) -> Result<PathBuf, Fail> {
        let mut c = self.users();
        c.args(["config", "--path", "--get", "core.excludesFile"]);
        let o = git::run(&mut c, vec![], budget)?;
        let set = o.line();
        if o.ok && !set.is_empty() {
            return Ok(self.top.join(set));
        }
        let config = self
            .place
            .config
            .clone()
            .unwrap_or_else(|| self.place.home.join(".config"));
        Ok(config.join("git").join("ignore"))
    }

    fn info_exclude(&self, budget: &Budget) -> Result<Option<PathBuf>, Fail> {
        if !self.top.join(".git").exists() {
            return Ok(None);
        }
        let mut c = self.users();
        c.args(["rev-parse", "--git-path", "info/exclude"]);
        let o = git::run(&mut c, vec![], budget)?;
        Ok((o.ok && !o.line().is_empty()).then(|| self.top.join(o.line())))
    }

    fn write_excludes(&self) -> Result<(), Fail> {
        let mut t = match &self.repo_exclude {
            Some(f) => match std::fs::read(f) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
                Err(e) => return Err(Fail::io("read", f, &e)),
            },
            None => vec![],
        };
        // a cache folder inside the working folder must not be part of its own snapshots
        if let Ok(r) = real(&self.place.base).strip_prefix(&self.top) {
            t.extend(format!("\n/{}/\n", r.to_string_lossy().replace('\\', "/")).into_bytes());
        }
        let f = self.dir.join("info").join("exclude");
        std::fs::write(&f, t).map_err(|e| Fail::io("write", &f, &e))
    }

    fn index(&self) -> PathBuf {
        self.dir.join(format!(
            "index-{}-{}",
            super::hash(&path_bytes(&self.top)),
            std::process::id()
        ))
    }

    /// The index that the next noname in this folder starts from.
    fn shared_index(&self) -> PathBuf {
        self.dir
            .join(format!("index-{}", super::hash(&path_bytes(&self.top))))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = git::clean(&self.git);
        self.isolate(&mut c);
        c.current_dir(&self.top)
            .env("GIT_INDEX_FILE", self.index())
            .env("GIT_LITERAL_PATHSPECS", "1");
        for set in [
            "core.hooksPath=/dev/null",
            "core.autocrlf=false",
            "core.safecrlf=false",
            "core.fsmonitor=false",
            "core.splitIndex=false",
            "core.untrackedCache=false",
            "core.sparseCheckout=false",
            "core.longpaths=true",
            "core.quotepath=false",
            "core.compression=1",
            "commit.gpgsign=false",
            "gc.auto=0",
        ] {
            c.args(["-c", set]);
        }
        c.arg("-c")
            .arg(with("core.excludesFile=", &self.excludes))
            .arg(with("--git-dir=", &self.dir))
            .arg(with("--work-tree=", &self.top))
            .args(args);
        c
    }

    fn output(&self, args: &[&str], input: Vec<u8>, budget: &Budget) -> Result<Vec<u8>, Fail> {
        checked(git::run(&mut self.command(args), input, budget)?)
    }

    /// The NUL separated names git prints for `args` within the working folder.
    fn list(&self, args: &[&str], budget: &Budget) -> Result<Vec<Vec<u8>>, Fail> {
        let mut a = args.to_vec();
        a.extend(["--", self.spec.as_str()]);
        Ok(fields(&self.output(&a, vec![], budget)?))
    }

    fn state(&self, budget: &Budget) -> Result<State, Fail> {
        let index = self.index();
        // the lock is held, so a lock file is what a git that was stopped left behind
        remove_if_there(&index.with_extension("lock"))?;
        let shared = self.shared_index();
        if !index.exists() && shared.is_file() {
            copy_keeping_time(&shared, &index)?;
        }
        self.write_excludes()?;
        match self.scan(budget) {
            Err(Fail::Other(_)) if index.exists() => {
                // an index that names objects git has since removed is built again from the files
                remove_if_there(&index)?;
                self.scan(budget)
            }
            r => r,
        }
    }

    fn scan(&self, budget: &Budget) -> Result<State, Fail> {
        let cached = self.list(&["ls-files", "-z", "-c"], budget)?;
        let now_ignored: HashSet<Vec<u8>> = self
            .list(
                &["ls-files", "-z", "-c", "-i", "--exclude-standard"],
                budget,
            )?
            .into_iter()
            .collect();
        let others = self.list(&["ls-files", "-z", "-o", "--exclude-standard"], budget)?;
        let changed = self.list(
            &["diff-files", "-z", "--name-status", "--no-renames"],
            budget,
        )?;
        let found = cached.len() - now_ignored.len() + others.len();
        if found > self.place.max_files {
            return Err(Fail::TooMany(self.place.max_files));
        }
        let mut remove: Vec<Vec<u8>> = now_ignored.iter().cloned().collect();
        let mut add = vec![];
        for [status, path] in changed.as_chunks::<2>().0 {
            if now_ignored.contains(path) {
                continue;
            }
            if status == b"D" {
                remove.push(path.clone());
            } else {
                add.push(path.clone());
            }
        }
        let mut protected = vec![];
        for p in others {
            if p.ends_with(b"/") {
                protected.push(p);
            } else {
                add.push(p);
            }
        }
        let mut keep = vec![];
        for p in add {
            budget.check()?;
            match self.kept(&p)? {
                Kept::Yes => keep.push(p),
                Kept::No => {
                    remove.push(p.clone());
                    protected.push(p);
                }
                Kept::Gone => remove.push(p),
            }
        }
        if !remove.is_empty() {
            self.output(
                &["update-index", "-z", "--force-remove", "--stdin"],
                joined(&remove),
                budget,
            )?;
        }
        if !keep.is_empty() {
            self.output(
                &[
                    "update-index",
                    "-z",
                    "--add",
                    "--remove",
                    "--replace",
                    "--stdin",
                ],
                joined(&keep),
                budget,
            )?;
        }
        let tree = String::from_utf8_lossy(&self.output(&["write-tree"], vec![], budget)?)
            .trim()
            .to_string();
        protected.extend(self.ignored(budget)?);
        let gone: HashSet<&Vec<u8>> = remove.iter().collect();
        let held: HashSet<&Vec<u8>> = cached
            .iter()
            .filter(|p| !gone.contains(p))
            .chain(&keep)
            .collect();
        let private = self.private_modes(held, budget)?;
        Ok(State {
            tree,
            protected,
            private,
        })
    }

    fn kept(&self, path: &[u8]) -> Result<Kept, Fail> {
        let f = self.top.join(os_path(path));
        let m = match std::fs::symlink_metadata(&f) {
            Ok(m) => m,
            Err(e) if missing(&e) => return Ok(Kept::Gone),
            Err(e) => return Err(Fail::io("read", &f, &e)),
        };
        if m.is_symlink() {
            return Ok(Kept::Yes);
        }
        if !m.is_file() {
            return Ok(Kept::Gone);
        }
        // a file that cannot be opened cannot be kept either, and must not stop the others
        Ok(
            if m.len() > self.place.max_bytes || std::fs::File::open(&f).is_err() {
                Kept::No
            } else {
                Kept::Yes
            },
        )
    }

    /// What is ignored right now, ignored folders as one entry ending in `/`.
    fn ignored(&self, budget: &Budget) -> Result<Vec<Vec<u8>>, Fail> {
        let all = self.list(
            &[
                "ls-files",
                "-z",
                "-o",
                "-i",
                "--exclude-standard",
                "--directory",
            ],
            budget,
        )?;
        let (dirs, mut out): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| p.ends_with(b"/"));
        if dirs.is_empty() {
            return Ok(out);
        }
        // git also folds a folder whose files are all ignored, though new files in it are not
        let mut c = self.command(&["check-ignore", "-z", "--stdin", "--no-index"]);
        c.env_remove("GIT_LITERAL_PATHSPECS");
        let o = git::run(&mut c, joined(&dirs), budget)?;
        let real: HashSet<Vec<u8>> = fields(&o.out).into_iter().collect();
        let (whole, folded): (Vec<_>, Vec<_>) = dirs.into_iter().partition(|d| real.contains(d));
        out.extend(whole);
        for some in folded.chunks(200) {
            let mut c = self.command(&["ls-files", "-z", "-o", "-i", "--exclude-standard", "--"]);
            c.args(some.iter().map(|d| os_path(d)));
            out.extend(fields(&checked(git::run(&mut c, vec![], budget)?)?));
        }
        Ok(out)
    }

    #[cfg(unix)]
    fn private_modes(
        &self,
        paths: HashSet<&Vec<u8>>,
        budget: &Budget,
    ) -> Result<Vec<(u32, Vec<u8>)>, Fail> {
        use std::os::unix::fs::PermissionsExt;
        let mut v = vec![];
        for p in paths {
            budget.check()?;
            let f = self.top.join(os_path(p));
            match std::fs::symlink_metadata(&f) {
                Ok(m) if m.is_file() && m.permissions().mode() & 0o077 == 0 => {
                    v.push((m.permissions().mode() & 0o700, p.clone()));
                }
                Ok(_) => {}
                Err(e) if missing(&e) => {}
                Err(e) => return Err(Fail::io("read", &f, &e)),
            }
        }
        Ok(v)
    }

    #[cfg(not(unix))]
    fn private_modes(
        &self,
        _paths: HashSet<&Vec<u8>>,
        budget: &Budget,
    ) -> Result<Vec<(u32, Vec<u8>)>, Fail> {
        budget.check()?;
        Ok(vec![])
    }

    fn record(&self, s: &State, budget: &Budget) -> Result<String, Fail> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = format!(
            "{:012}-{}-{}",
            crate::engine::now_secs().map_err(Fail::Other)?,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        self.output(
            &["update-ref", &format!("refs/snaps/{id}"), &s.tree],
            vec![],
            budget,
        )?;
        let mut m = format!("t{}\0", s.tree).into_bytes();
        for (tag, value) in [
            (b'r', path_bytes(&self.top)),
            (b's', self.spec.clone().into_bytes()),
        ] {
            m.push(tag);
            m.extend(value);
            m.push(0);
        }
        for p in &s.protected {
            m.push(b'p');
            m.extend_from_slice(p);
            m.push(0);
        }
        for (mode, p) in &s.private {
            m.extend(format!("m{mode:o} ").into_bytes());
            m.extend_from_slice(p);
            m.push(0);
        }
        let f = self.dir.join("snaps").join(&id);
        std::fs::write(&f, m).map_err(|e| Fail::io("write", &f, &e))?;
        let next = self.dir.join(format!("next-index-{}", std::process::id()));
        copy_keeping_time(&self.index(), &next)?;
        let shared = self.shared_index();
        std::fs::rename(&next, &shared).map_err(|e| Fail::io("write", &shared, &e))?;
        Ok(id)
    }

    fn meta(&self, id: &str) -> Result<Meta, Fail> {
        let f = self.dir.join("snaps").join(id);
        let raw = match std::fs::read(&f) {
            Ok(r) => r,
            Err(e) if missing(&e) => return Err(Fail::Gone),
            Err(e) => return Err(Fail::io("read", &f, &e)),
        };
        let mut m = Meta {
            tree: String::new(),
            top: PathBuf::new(),
            spec: String::new(),
            protected: vec![],
            private: HashMap::new(),
        };
        for r in fields(&raw) {
            let Some((&tag, value)) = r.split_first() else {
                continue;
            };
            match tag {
                b't' => m.tree = String::from_utf8_lossy(value).into_owned(),
                b'r' => m.top = os_path(value),
                b's' => m.spec = String::from_utf8_lossy(value).into_owned(),
                b'p' => m.protected.push(value.to_vec()),
                b'm' => {
                    let mut it = value.splitn(2, |&b| b == b' ');
                    let mode = it
                        .next()
                        .and_then(|o| u32::from_str_radix(&String::from_utf8_lossy(o), 8).ok());
                    if let (Some(mode), Some(p)) = (mode, it.next()) {
                        m.private.insert(p.to_vec(), mode);
                    }
                }
                _ => {}
            }
        }
        if m.tree.is_empty() || m.spec.is_empty() {
            return Err(Fail::Other("the snapshot's notes are damaged".into()));
        }
        Ok(m)
    }

    /// The files to change to get from tree `now` to the snapshot, and how many differ but stay.
    fn plan(&self, now: &str, then: &Meta, budget: &Budget) -> Result<(Vec<Change>, usize), Fail> {
        let raw = self.output(
            &[
                "diff-tree",
                "-r",
                "-z",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                now,
                &then.tree,
            ],
            vec![],
            budget,
        )?;
        let mut all = changes(&raw)?;
        if then.spec != "." {
            let inside = format!("{}/", then.spec);
            all.retain(|c| c.path.starts_with(inside.as_bytes()));
        }
        let protected: HashSet<&[u8]> = then.protected.iter().map(Vec::as_slice).collect();
        let covered = |p: &[u8]| {
            !protected.contains(p)
                && !p
                    .iter()
                    .enumerate()
                    .any(|(i, &b)| b == b'/' && protected.contains(&p[..=i]))
        };
        let mut left = 0;
        let (creates, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|c| c.now.is_none());
        let mut plan = vec![];
        for c in others {
            let gone = c.then.is_none();
            if (gone && !covered(&c.path)) || self.way(&c.path, &HashSet::new())? != Way::Clear {
                left += 1;
            } else {
                plan.push(c);
            }
        }
        let removed: HashSet<PathBuf> = plan
            .iter()
            .filter(|c| c.then.is_none())
            .map(|c| self.top.join(os_path(&c.path)))
            .collect();
        let mut blobs = None;
        for c in creates {
            budget.check()?;
            let full = self.top.join(os_path(&c.path));
            match self.way(&c.path, &removed)? {
                Way::Clear => {}
                // nothing can be there yet, and looking would follow the link that goes
                Way::Opens => {
                    plan.push(c);
                    continue;
                }
                Way::Blocked => {
                    left += 1;
                    continue;
                }
            }
            match std::fs::symlink_metadata(&full) {
                Ok(m) if m.is_dir() => {
                    if only_removed(&full, &removed)? {
                        plan.push(c);
                    } else {
                        left += 1;
                    }
                }
                // something is there that the present snapshot does not hold, so it stays
                Ok(_) => {
                    let b = match &mut blobs {
                        Some(b) => b,
                        None => blobs.insert(Blobs::open(self)?),
                    };
                    let want = c.then.as_ref().map(|s| b.get(&s.sha)).transpose()?;
                    let have = std::fs::read(&full).map_err(|e| Fail::io("read", &full, &e))?;
                    if want != Some(have) {
                        left += 1;
                    }
                }
                Err(e) if missing(&e) => plan.push(c),
                Err(e) => return Err(Fail::io("read", &full, &e)),
            }
        }
        Ok((plan, left))
    }

    /// Whether a folder on the way to `path` is a link or a file, so writing or removing `path`
    /// could reach something else. Files in `removed` are about to go.
    fn way(&self, path: &[u8], removed: &HashSet<PathBuf>) -> Result<Way, Fail> {
        let rel = os_path(path);
        let mut at = self.top.clone();
        for part in rel.parent().into_iter().flat_map(Path::components) {
            at.push(part);
            match std::fs::symlink_metadata(&at) {
                Ok(m) if m.is_dir() => {}
                Ok(_) if removed.contains(&at) => return Ok(Way::Opens),
                Ok(_) => return Ok(Way::Blocked),
                Err(e) if missing(&e) => return Ok(Way::Clear),
                Err(e) => return Err(Fail::io("read", &at, &e)),
            }
        }
        Ok(Way::Clear)
    }

    /// Makes the changes, or none: when one fails, those made are taken back.
    fn apply(
        &self,
        changes: &[Change],
        then_private: &HashMap<Vec<u8>, u32>,
        now_private: &[(u32, Vec<u8>)],
        budget: &Budget,
    ) -> Result<(), Fail> {
        if changes.is_empty() {
            return Ok(());
        }
        let wanted: Vec<&str> = changes
            .iter()
            .flat_map(|c| c.now.iter().chain(&c.then))
            .map(|s| s.sha.as_str())
            .collect();
        let found = self.output(
            &["cat-file", "--batch-check"],
            wanted
                .iter()
                .map(|s| format!("{s}\n"))
                .collect::<String>()
                .into_bytes(),
            budget,
        )?;
        if String::from_utf8_lossy(&found)
            .lines()
            .any(|l| l.ends_with(" missing"))
        {
            return Err(Fail::Gone);
        }
        let now_private: HashMap<Vec<u8>, u32> =
            now_private.iter().map(|(m, p)| (p.clone(), *m)).collect();
        let mut blobs = Blobs::open(self)?;
        let (gone, written): (Vec<_>, Vec<_>) = changes.iter().partition(|c| c.then.is_none());
        let mut done: Vec<&Change> = vec![];
        for c in gone.into_iter().chain(written) {
            let r = match &c.then {
                None => self.remove(&c.path),
                Some(s) => self.write(&c.path, s, then_private.get(&c.path), &mut blobs),
            };
            if let Err(e) = r {
                return Err(self.take_back(&done, &now_private, &mut blobs, e));
            }
            done.push(c);
        }
        Ok(())
    }

    fn take_back(
        &self,
        done: &[&Change],
        private: &HashMap<Vec<u8>, u32>,
        blobs: &mut Blobs,
        why: Fail,
    ) -> Fail {
        let mut stuck = 0;
        for c in done.iter().rev() {
            let r = match &c.now {
                None => self.remove(&c.path),
                Some(s) => self.write(&c.path, s, private.get(&c.path), blobs),
            };
            if r.is_err() {
                stuck += 1;
            }
        }
        if stuck > 0 {
            Fail::Other(format!(
                "{}, and {stuck} files could not be put back",
                why.why()
            ))
        } else {
            why
        }
    }

    /// Removes the file or link at `path` and the folders that leaves empty.
    fn remove(&self, path: &[u8]) -> Result<(), Fail> {
        let full = self.top.join(os_path(path));
        match std::fs::symlink_metadata(&full) {
            Ok(m) if m.is_dir() => return Ok(()),
            Ok(_) => remove_file(&full).map_err(|e| Fail::io("remove", &full, &e))?,
            Err(e) if missing(&e) => return Ok(()),
            Err(e) => return Err(Fail::io("remove", &full, &e)),
        }
        let root = self.root();
        let mut at = full.parent();
        while let Some(d) = at.filter(|d| d.starts_with(&root) && *d != root) {
            // a folder with anything in it stays, and ends the way up
            if std::fs::remove_dir(d).is_err() {
                break;
            }
            at = d.parent();
        }
        Ok(())
    }

    /// The working folder below `top`.
    fn root(&self) -> PathBuf {
        if self.spec == "." {
            self.top.clone()
        } else {
            self.top.join(&self.spec)
        }
    }

    fn write(
        &self,
        path: &[u8],
        side: &Side,
        private: Option<&u32>,
        blobs: &mut Blobs,
    ) -> Result<(), Fail> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let full = self.top.join(os_path(path));
        let data = blobs.get(&side.sha)?;
        let parent = full.parent().unwrap_or(&self.top);
        std::fs::create_dir_all(parent).map_err(|e| Fail::io("write", &full, &e))?;
        let old = match std::fs::symlink_metadata(&full) {
            Ok(m) if m.is_dir() => {
                remove_empty(&full).map_err(|e| Fail::io("write", &full, &e))?;
                None
            }
            Ok(m) => Some(m),
            Err(e) if missing(&e) => None,
            Err(e) => return Err(Fail::io("write", &full, &e)),
        };
        let tmp = parent.join(format!(
            ".noname-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let old = old.filter(|m| m.is_file()).map(|m| m.permissions());
        let made = if side.mode == LINK {
            make_link(&data, &tmp)
        } else {
            make_file(&tmp, &data, side.mode, old.clone(), private.copied())
        };
        let r = made.and_then(|()| replace(&tmp, &full, old.as_ref()));
        if let Err(e) = r {
            let why = Fail::io("write", &full, &e);
            remove_if_there(&tmp)?;
            return Err(why);
        }
        Ok(())
    }
}

#[derive(PartialEq)]
enum Way {
    Clear,
    /// A link or file is in the way, and it is about to be removed.
    Opens,
    Blocked,
}

enum Kept {
    Yes,
    No,
    Gone,
}

/// A `git cat-file --batch` that is asked for one file at a time.
struct Blobs {
    child: Child,
    ask: ChildStdin,
    answers: BufReader<ChildStdout>,
}

impl Blobs {
    fn open(s: &Shadow) -> Result<Blobs, Fail> {
        let mut c = s.command(&["cat-file", "--batch"]);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let io =
            |e: std::io::Error| Fail::Other(format!("git did not run: {}", crate::sys::why(&e)));
        let mut child = crate::proc::guard(&mut c).spawn().map_err(io)?;
        crate::proc::track_child(&child);
        match (child.stdin.take(), child.stdout.take()) {
            (Some(ask), Some(answers)) => Ok(Blobs {
                child,
                ask,
                answers: BufReader::new(answers),
            }),
            _ => Err(Fail::Other("git gave no pipes".into())),
        }
    }

    fn get(&mut self, sha: &str) -> Result<Vec<u8>, Fail> {
        let io =
            |e: std::io::Error| Fail::Other(format!("git cannot be read: {}", crate::sys::why(&e)));
        writeln!(self.ask, "{sha}").map_err(io)?;
        self.ask.flush().map_err(io)?;
        let mut head = String::new();
        self.answers.read_line(&mut head).map_err(io)?;
        let size: usize = head
            .split_whitespace()
            .nth(2)
            .and_then(|n| n.parse().ok())
            .ok_or(Fail::Gone)?;
        let mut data = vec![0; size + 1];
        self.answers.read_exact(&mut data).map_err(io)?;
        data.pop();
        Ok(data)
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        crate::proc::reap(&mut self.child);
    }
}

fn checked(o: git::Output) -> Result<Vec<u8>, Fail> {
    if o.ok {
        Ok(o.out)
    } else {
        Err(Fail::Other(o.why()))
    }
}

fn changes(raw: &[u8]) -> Result<Vec<Change>, Fail> {
    let bad = || Fail::Other("git listed the changes in a form noname does not know".into());
    let mut v = vec![];
    for pair in fields(raw).chunks(2) {
        let [head, path] = pair else {
            return Err(bad());
        };
        let head = String::from_utf8_lossy(head);
        let mut it = head.trim_start_matches(':').split(' ');
        let mut mode = || {
            it.next()
                .and_then(|m| u32::from_str_radix(m, 8).ok())
                .ok_or_else(bad)
        };
        let (old, new) = (mode()?, mode()?);
        let (a, b) = (it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?);
        let side = |mode: u32, sha: &str| {
            (mode != 0).then(|| Side {
                mode,
                sha: sha.into(),
            })
        };
        let inside = os_path(path)
            .components()
            .all(|c| matches!(c, Component::Normal(n) if !n.eq_ignore_ascii_case(".git")));
        if !inside {
            return Err(Fail::Other(
                "a snapshot names a file outside the folder".into(),
            ));
        }
        if old == GITLINK || new == GITLINK {
            continue;
        }
        v.push(Change {
            path: path.clone(),
            now: side(old, a),
            then: side(new, b),
        });
    }
    Ok(v)
}

/// The NUL separated fields of `raw`.
pub(crate) fn fields(raw: &[u8]) -> Vec<Vec<u8>> {
    raw.split(|&b| b == 0)
        .filter(|f| !f.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

fn joined(paths: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![];
    for p in paths {
        v.extend_from_slice(p);
        v.push(0);
    }
    v
}

/// The path git names with the bytes `p`.
#[cfg(unix)]
pub(crate) fn os_path(p: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(p))
}

/// The path git names with the bytes `p`.
#[cfg(not(unix))]
pub(crate) fn os_path(p: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(p).into_owned())
}

fn path_bytes(p: &Path) -> Vec<u8> {
    p.as_os_str().as_encoded_bytes().to_vec()
}

fn with(flag: &str, p: &Path) -> std::ffi::OsString {
    let mut a = std::ffi::OsString::from(flag);
    a.push(p);
    a
}

/// `p` with its links resolved, or `p` itself when it cannot be.
pub(crate) fn real(p: &Path) -> PathBuf {
    // lint-allow(swallowed-error): a folder that cannot be resolved is compared as it is written
    let r = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    match r.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if s.as_bytes().get(1) == Some(&b':') => PathBuf::from(s),
        _ => r,
    }
}

/// Whether `dir` is the root, the home folder or above it.
pub(crate) fn too_high(dir: &Path, home: &Path) -> bool {
    dir.parent().is_none() || home.starts_with(dir)
}

/// The top of the git repository around `cwd`, or `cwd` when there is none below the home folder.
fn top_of(cwd: &Path, home: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|d| d.join(".git").exists())
        .filter(|d| !too_high(d, home))
        .unwrap_or(cwd)
        .to_path_buf()
}

fn missing(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn private(d: &Path) -> Result<(), Fail> {
    crate::sys::private_dir(d).map_err(|e| Fail::io("make", d, &e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| Fail::io("protect", d, &e))?;
    }
    Ok(())
}

fn entries(d: &Path) -> Result<Vec<PathBuf>, Fail> {
    let rd = match std::fs::read_dir(d) {
        Ok(rd) => rd,
        Err(e) if missing(&e) => return Ok(vec![]),
        Err(e) => return Err(Fail::io("read", d, &e)),
    };
    rd.map(|e| e.map(|e| e.path()).map_err(|e| Fail::io("read", d, &e)))
        .collect()
}

/// How long ago `p` was written, or `None` when that cannot be told.
fn age(p: &Path) -> Option<Duration> {
    let t = std::fs::metadata(p).and_then(|m| m.modified());
    SystemTime::now().duration_since(t.ok()?).ok()
}

fn remove_if_there(f: &PathBuf) -> Result<(), Fail> {
    match std::fs::remove_file(f) {
        Err(e) if !missing(&e) => Err(Fail::io("remove", f, &e)),
        _ => Ok(()),
    }
}

/// Copies an index file. git tells a changed file by its time against the index's, so a copy must keep that time.
pub(crate) fn copy_keeping_time(from: &Path, to: &Path) -> Result<(), Fail> {
    let io = |e: std::io::Error| Fail::io("copy", from, &e);
    let time = std::fs::metadata(from)
        .and_then(|m| m.modified())
        .map_err(io)?;
    std::fs::copy(from, to).map_err(io)?;
    std::fs::File::options()
        .write(true)
        .open(to)
        .and_then(|f| f.set_modified(time))
        .map_err(io)
}

/// Whether everything below the folder `d` is a file that is about to be removed or an empty folder.
fn only_removed(d: &Path, removed: &HashSet<PathBuf>) -> Result<bool, Fail> {
    for p in entries(d)? {
        let m = std::fs::symlink_metadata(&p).map_err(|e| Fail::io("read", &p, &e))?;
        let goes = if m.is_dir() {
            only_removed(&p, removed)?
        } else {
            removed.contains(&p)
        };
        if !goes {
            return Ok(false);
        }
    }
    Ok(true)
}

fn remove_empty(d: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(d)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            remove_empty(&e.path())?;
        }
    }
    std::fs::remove_dir(d)
}

#[cfg(windows)]
#[allow(
    clippy::permissions_set_readonly_false,
    reason = "on Windows this only clears the read-only attribute, which blocks removing and replacing a file"
)]
fn clear_readonly(f: &Path, p: &std::fs::Permissions) -> std::io::Result<()> {
    let mut w = p.clone();
    w.set_readonly(false);
    std::fs::set_permissions(f, w)
}

fn remove_file(f: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let p = std::fs::symlink_metadata(f)?.permissions();
        if p.readonly() {
            clear_readonly(f, &p)?;
        }
    }
    std::fs::remove_file(f)
}

#[cfg(unix)]
fn make_link(target: &[u8], at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(os_path(target), at)
}

#[cfg(not(unix))]
fn make_link(target: &[u8], at: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(os_path(target), at)
}

/// Writes a new file with the permissions of the one it replaces, or those of a new file.
fn make_file(
    at: &Path,
    data: &[u8],
    mode: u32,
    old: Option<std::fs::Permissions>,
    private: Option<u32>,
) -> std::io::Result<()> {
    let runs = mode & 0o111 != 0;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(match (&old, private) {
            (None, None) if runs => 0o777,
            (None, None) => 0o666,
            _ => 0o600,
        });
    }
    let mut f = o.open(at)?;
    f.write_all(data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bits = match (old, private) {
            (Some(p), _) if runs => Some(p.mode() | (p.mode() & 0o444) >> 2),
            (Some(p), _) => Some(p.mode() & !0o111),
            (None, p) => p,
        };
        if let Some(bits) = bits {
            f.set_permissions(std::fs::Permissions::from_mode(bits))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (runs, old, private);
    Ok(())
}

fn replace(from: &Path, to: &Path, old: Option<&std::fs::Permissions>) -> std::io::Result<()> {
    #[cfg(windows)]
    if let Some(p) = old.filter(|p| p.readonly()) {
        clear_readonly(to, p)?;
        std::fs::rename(from, to)?;
        return std::fs::set_permissions(to, p.clone());
    }
    #[cfg(not(windows))]
    let _ = old;
    std::fs::rename(from, to)
}
