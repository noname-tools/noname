//! Platform glue: home folder, binary lookup, process tracking and cleanup, clipboard access and
//! local time, with one implementation per operating system.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Writes `b` to a new file `name` in the temp folder that only this user can read (the
/// shared /tmp would make it 0644). A file of that name that is in the way is removed first;
/// when that fails (someone else's file or link), nothing is written.
pub fn tmp_write(name: &str, b: &[u8]) -> Option<PathBuf> {
    use std::io::Write;
    let f = std::env::temp_dir().join(name);
    // lint-allow(drop-call-result): when the removal fails, create_new below fails and returns None
    let _ = std::fs::remove_file(&f);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&f).and_then(|mut x| x.write_all(b)).ok()?;
    Some(f)
}

/// Makes files that `o` creates readable by their owner only (Unix; nothing elsewhere).
pub(crate) fn owner_only(o: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(o, 0o600);
    o
}

/// Creates `d` and any missing parents; on Unix the new folders are readable by their owner only.
pub(crate) fn private_dir(d: &std::path::Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(d)
}

/// Removes the folders of Code Mode sessions that this process made in temp folder `dir`, for an exit that
/// leaves nothing time to clean up.
pub(crate) fn rmtmp(dir: &std::path::Path) {
    let own = ["cs", "cm"].map(|t| format!("noname-{t}-{}-", std::process::id()));
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if own.iter().any(|o| name.starts_with(o)) {
            // lint-allow(drop-call-result): noname is ending, nobody is left to tell
            let _ = std::fs::remove_dir_all(f.path());
        }
    }
}

/// Makes a new, empty temp folder with an unpredictable name that only the owner can enter (Unix).
pub(crate) fn tmpdir(tag: &str) -> std::io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..8 {
        let r = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let d = std::env::temp_dir().join(format!("noname-{tag}-{}-{r:016x}", std::process::id()));
        let b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let b = {
            let mut b = b;
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b
        };
        match b.create(&d) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            r => return r.map(|()| d),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free temp folder name",
    ))
}

/// `p` without the `\\?\` prefix `canonicalize` puts on Windows paths, which breaks file URIs,
/// `cmd` working folders and the comparison with paths other programs name. Paths that only exist
/// with the prefix, such as a volume by its id, keep it.
pub(crate) fn unverbatim(p: PathBuf) -> PathBuf {
    let Some(r) = p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) else {
        return p;
    };
    if let Some(share) = r.strip_prefix(r"UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match r.as_bytes() {
        [d, b':', b'\\', ..] if d.is_ascii_alphabetic() => PathBuf::from(r),
        _ => p,
    }
}

/// The file that saving to `p` replaces: `p` itself or, when `p` is a link, the file it points to,
/// even one that is not there yet.
fn target(p: &std::path::Path) -> std::io::Result<PathBuf> {
    if !p.is_symlink() {
        return Ok(p.to_path_buf());
    }
    match std::fs::canonicalize(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let t = std::fs::read_link(p)?;
            Ok(p.parent().map_or_else(|| t.clone(), |d| d.join(&t)))
        }
        r => r,
    }
}

/// Replaces the file `p` with `b` in one step, so it is never seen half written. A link stays a link.
pub(crate) fn save(p: impl AsRef<std::path::Path>, b: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write;
    let p = &target(p.as_ref())?;
    let mut n = p.as_os_str().to_owned();
    n.push(format!(".{}.tmp", std::process::id()));
    let t = PathBuf::from(n);
    let r = owner_only(
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true),
    )
    .open(&t)
    .and_then(|mut f| f.write_all(b.as_ref()).and_then(|_| f.sync_all()))
    .and_then(|_| std::fs::rename(&t, p));
    if r.is_err() {
        // lint-allow(drop-call-result): the write error in r is returned, a leftover temp file matters less
        let _ = std::fs::remove_file(&t);
    }
    r
}

/// Shortens `p` to `~…` when it is the home folder `h` or inside it (never at a partial name such as `/home/al` in `/home/alice`).
pub fn tilde(p: &str, h: &str) -> Option<String> {
    let r = if cfg!(windows) {
        p.get(..h.len())
            .filter(|x| x.eq_ignore_ascii_case(h))
            .map(|_| &p[h.len()..])
    } else {
        p.strip_prefix(h)
    }
    .filter(|_| !h.is_empty())?;
    (r.is_empty() || r.starts_with(['/', '\\'])).then(|| format!("~{r}"))
}

/// Whether this process may use the folders of the user who runs it, see [`live`].
static LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets this process read and write the user's settings, sessions and caches. Only `main` calls it: in
/// everything else, above all in tests, those folders lie in a temporary one, so no test can change them.
pub fn live() {
    LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// The environment variable `k`, which names a folder of the user. Unset until [`live`].
pub(crate) fn uservar(k: &str) -> Option<String> {
    let live = LIVE.load(std::sync::atomic::Ordering::SeqCst);
    std::env::var(k).ok().filter(|_| live)
}

/// The home folder from `HOME` or `USERPROFILE`, or an empty string when neither is set. Until [`live`]
/// it is a folder in the temporary one that no other process uses.
pub fn home() -> String {
    static TEMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if LIVE.load(std::sync::atomic::Ordering::SeqCst) {
        return uservar("HOME")
            .or_else(|| uservar("USERPROFILE"))
            .unwrap_or_default();
    }
    TEMP.get_or_init(|| {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let d = std::env::temp_dir().join(format!("noname-home-{}-{t:x}", std::process::id()));
        d.to_string_lossy().into_owned()
    })
    .clone()
}

/// `v` when it is an absolute path. An empty or relative value counts as unset, as the XDG rules
/// ask: it would put noname's folders into whatever folder it was started in.
fn absdir(v: Option<String>) -> Option<String> {
    v.filter(|p| std::path::Path::new(p).is_absolute())
}

/// The folder in the environment variable `k`, when that is an absolute path.
pub(crate) fn envdir(k: &str) -> Option<String> {
    absdir(uservar(k))
}

/// The base folder in the XDG variable `k`, or `d` in the home folder when it names none.
pub(crate) fn xdg(k: &str, d: &str) -> String {
    envdir(k).unwrap_or_else(|| format!("{}/{d}", home()))
}

/// noname's config folder: `%APPDATA%\noname` on Windows, otherwise `noname` under `XDG_CONFIG_HOME` or `~/.config`.
pub fn cfgdir() -> String {
    #[cfg(windows)]
    if let Some(a) = envdir("APPDATA") {
        return format!("{a}\\noname");
    }
    format!("{}/noname", xdg("XDG_CONFIG_HOME", ".config"))
}

/// Path of the file `n` inside the config folder, written with the separator of this platform.
pub fn cfgfile(n: &str) -> String {
    let d = cfgdir();
    if cfg!(windows) {
        format!("{d}\\{n}")
    } else {
        format!("{d}/{n}")
    }
}

/// noname's cache folder: `%LOCALAPPDATA%\noname` on Windows, otherwise `noname` under `XDG_CACHE_HOME` or `~/.cache`.
pub(crate) fn cachedir() -> PathBuf {
    #[cfg(windows)]
    if let Some(a) = envdir("LOCALAPPDATA") {
        return PathBuf::from(a).join("noname");
    }
    PathBuf::from(xdg("XDG_CACHE_HOME", ".cache")).join("noname")
}

/// Path of the panic log: `panic.log` in the cache folder.
pub fn panic_log() -> PathBuf {
    cachedir().join("panic.log")
}

/// Whether `p` lies below the absolute path `own`.
fn inside(p: &std::path::Path, own: &std::path::Path) -> bool {
    use std::path::Component;
    own.is_absolute()
        && p.strip_prefix(own).is_ok_and(|r| {
            r.components().next().is_some()
                && r.components().all(|c| matches!(c, Component::Normal(_)))
        })
}

/// Best-effort removal of the file or folder `p`. A folder is only removed below `own`, one of
/// noname's own folders, so a wrong path never takes a folder of the user with it.
pub(crate) fn rm_in(p: &std::path::Path, own: &std::path::Path) {
    let _ = std::fs::remove_file(p).or_else(|e| {
        if inside(p, own) {
            std::fs::remove_dir_all(p)
        } else {
            Err(e)
        }
    });
}

/// Appends one panic report (Unix time, version, `what` and a backtrace) to the file `path`. Errors are ignored: the
/// program is already panicking and has nowhere to report them. The file is never trimmed (a panic is rare).
pub fn log_panic_to(path: &std::path::Path, what: &str) {
    use std::io::Write;
    if let Some(d) = path.parent() {
        // lint-allow(drop-call-result): already panicking with nowhere to report, the open below fails the same way
        let _ = private_dir(d);
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(mut f) = owner_only(std::fs::OpenOptions::new().create(true).append(true)).open(path)
    {
        let _ = writeln!(
            f,
            "[unix {t}] noname {}\n{}\n{}\n",
            env!("CARGO_PKG_VERSION"),
            crate::text::defang(what),
            std::backtrace::Backtrace::force_capture()
        );
    }
}

/// The program `b` as a full path when `which` finds it, otherwise `b` itself so the system searches its own path.
pub fn bin(b: &str) -> std::ffi::OsString {
    which(b)
        .map(|p| p.into_os_string())
        .unwrap_or_else(|| b.into())
}

/// A Windows system tool (`tar`, `curl`) from `System32`, so the zip-capable bsdtar is used
/// even when Git's GNU tools come first in `PATH`; elsewhere, or when it is missing, `which`.
pub fn systool(b: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    if let Ok(r) = std::env::var("SystemRoot") {
        let p = std::path::Path::new(&r)
            .join("System32")
            .join(format!("{b}.exe"));
        if p.is_file() {
            return Some(p);
        }
    }
    which(b)
}

/// Finds the executable `b`: searches `PATH` plus the usual user install folders (cargo, `~/.local/bin`, Homebrew, snap).
#[cfg(unix)]
pub fn which(b: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let h = home();
    let mut ds: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|x| !x.is_empty())
        .map(|x| x.to_string())
        .collect();
    for d in [
        format!("{h}/.cargo/bin"),
        format!("{h}/.local/bin"),
        format!("{h}/bin"),
        "/usr/local/bin".into(),
        "/usr/games".into(),
        "/usr/local/games".into(),
        "/opt/homebrew/bin".into(),
        "/home/linuxbrew/.linuxbrew/bin".into(),
        "/snap/bin".into(),
    ] {
        if !ds.contains(&d) {
            ds.push(d);
        }
    }
    ds.into_iter()
        .map(|d| std::path::Path::new(&d).join(b))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Finds the program `b`: searches `PATH` plus a few user install folders, trying the `PATHEXT` extensions.
#[cfg(windows)]
pub fn which(b: &str) -> Option<PathBuf> {
    let h = home();
    let mut ds: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(';')
        .filter(|x| !x.is_empty())
        .map(|x| x.to_string())
        .collect();
    let mut extra = vec![format!("{h}\\.local\\bin"), format!("{h}\\.cargo\\bin")];
    if let Ok(a) = std::env::var("APPDATA") {
        extra.push(format!("{a}\\npm"));
    }
    for d in extra {
        if !ds.contains(&d) {
            ds.push(d);
        }
    }
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|x| !x.is_empty())
        .map(|x| x.to_lowercase())
        .collect();
    let has_ext = std::path::Path::new(b).extension().is_some();
    for d in ds {
        let base = std::path::Path::new(&d).join(b);
        if has_ext && base.is_file() {
            return Some(base);
        }
        for e in &exts {
            let p = std::path::Path::new(&d).join(format!("{b}{e}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Prepares `c` so the child ends when noname does (parent-death signal on Linux) and runs in its own process group.
#[cfg(unix)]
pub fn guard(c: &mut Command) -> &mut Command {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before exec, so it may only call
    // async-signal-safe functions. prctl is a plain syscall and takes no locks or memory.
    unsafe {
        c.pre_exec(|| {
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    c.process_group(0)
}

/// Prepares `c` so the child gets no console window and its own process group.
#[cfg(windows)]
pub fn guard(c: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000 | 0x0000_0200)
}

/// Why something with a file or a program did not work, in plain words.
pub(crate) fn why(e: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    // an error noname wrote itself already says it
    if e.get_ref().is_some() {
        return e.to_string();
    }
    match e.kind() {
        K::NotFound => "it does not exist".into(),
        K::AlreadyExists => "something with that name is already there".into(),
        K::PermissionDenied => "no permission".into(),
        K::StorageFull | K::QuotaExceeded => "the disk is full".into(),
        K::ReadOnlyFilesystem => "the disk is read-only".into(),
        K::IsADirectory => "it is a folder".into(),
        K::NotADirectory => "part of the path is a file".into(),
        K::InvalidData => "it is not text".into(),
        _ => {
            let m = e.to_string();
            m.split(" (os error").next().unwrap_or(&m).to_string()
        }
    }
}

/// The top of the main checkout when `top` is the top of a git worktree.
pub(crate) fn main_checkout(top: &std::path::Path) -> Option<PathBuf> {
    // lint-allow(swallowed-error): a `.git` folder fails to read as a file, and only a worktree's `.git` file names a main checkout
    let g = std::fs::read_to_string(top.join(".git")).ok()?;
    let p = g.trim().strip_prefix("gitdir:")?.trim();
    p.find("/.git/worktrees/").map(|i| PathBuf::from(&p[..i]))
}

/// The git branch of the current folder, or nothing outside of a repository.
pub(crate) fn branch() -> String {
    guard(Command::new("git").args(["branch", "--show-current"]))
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        // no git, no branch to show
        .unwrap_or_default()
}

/// How long a child may leave what waits in its stdin before that counts as not reading.
const PATIENCE: Duration = Duration::from_secs(4);

/// The stdin of a child, written on a thread: a child that does not read must never hold up the window.
/// It closes once this is dropped and everything written has gone out.
pub(crate) struct Pipe {
    tx: std::sync::mpsc::Sender<Vec<u8>>,
    /// Since when the child has not taken the next piece.
    since: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
}

impl Pipe {
    pub(crate) fn new(mut w: impl Write + Send + 'static) -> Pipe {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let since = std::sync::Arc::new(std::sync::Mutex::new(None));
        let at = since.clone();
        std::thread::spawn(move || {
            let mark = |t| {
                if let Ok(mut a) = at.lock() {
                    *a = t;
                }
            };
            for b in rx {
                for p in b.chunks(4096) {
                    mark(Some(Instant::now()));
                    // the next write reports that the child is gone
                    if w.write_all(p).is_err() {
                        return mark(None);
                    }
                }
                if w.flush().is_err() {
                    return mark(None);
                }
                mark(None);
            }
        });
        Pipe { tx, since }
    }

    /// A pipe to a child that has not read for a while.
    #[cfg(test)]
    pub(crate) fn hung() -> Pipe {
        let p = Pipe::new(std::io::sink());
        *p.since.lock().expect("nobody panicked") = Instant::now().checked_sub(PATIENCE * 2);
        p
    }

    /// Whether the child has read nothing of what waits for it for a while.
    pub(crate) fn stuck(&self) -> bool {
        self.since
            .lock()
            .is_ok_and(|t| t.is_some_and(|t| t.elapsed() > PATIENCE))
    }
}

impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self.tx.send(b.to_vec()) {
            Ok(()) => Ok(b.len()),
            Err(_) => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

type Task = Box<dyn FnOnce() + Send>;

/// Runs jobs one after another on a thread, so slow ones keep their order without holding up the window.
pub(crate) struct Queue(std::sync::mpsc::Sender<Task>);

impl Queue {
    pub(crate) fn new() -> Queue {
        let (tx, rx) = std::sync::mpsc::channel::<Task>();
        std::thread::spawn(move || {
            for f in rx {
                f();
            }
        });
        Queue(tx)
    }

    pub(crate) fn run(&self, f: impl FnOnce() + Send + 'static) {
        // the thread is only gone when a job panicked, then the next ones run here
        if let Err(e) = self.0.send(Box::new(f)) {
            (e.0)();
        }
    }

    /// Waits until everything asked for so far is done, at most `d`.
    pub(crate) fn wait(&self, d: Duration) {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        // the sender is dropped when the job's turn comes, which ends the wait
        self.run(move || drop(tx));
        // lint-allow(drop-call-result): done and timed out both mean that waiting is over
        let _ = rx.recv_timeout(d);
    }
}

/// Runs `c` to its end without input or output and returns whether it succeeded. It ends early when noname quits.
pub(crate) fn ran(c: &mut Command) -> bool {
    let null = std::process::Stdio::null;
    match guard(c).stdin(null()).stdout(null()).stderr(null()).spawn() {
        Ok(mut ch) => {
            crate::engine::claude::track_child(&ch);
            let r = ch.wait().is_ok_and(|s| s.success());
            crate::engine::claude::untrack_pid(ch.id() as i32);
            r
        }
        Err(_) => false,
    }
}

/// Does nothing on Unix; `guard` already puts the child in its own process group.
#[cfg(unix)]
pub fn adopt(_: &Child) {}

/// Adds the child to noname's job object so Windows ends it when noname exits.
#[cfg(windows)]
pub fn adopt(c: &Child) {
    use std::os::windows::io::AsRawHandle;
    let j = job();
    if j != 0 {
        // SAFETY: `j` is a valid job handle kept for the whole process (see `job`) and the
        // child handle is valid while `c` is borrowed; a failed call only leaves the child out of the job.
        unsafe {
            win::AssignProcessToJobObject(j as _, c.as_raw_handle() as _);
        }
    }
}

/// How many events an engine reader queues before it waits for the interface to catch up.
pub(crate) const QCAP: usize = 8192;

/// The longest line `lines` returns; a longer one is skipped without being kept in memory.
pub(crate) const MAXLINE: usize = 32 << 20;

/// The lines of a reader, like `BufRead::lines`, but a line over `MAXLINE` is dropped and a read error ends the stream.
pub(crate) struct Lines<R>(std::io::BufReader<R>);

/// Reads `r` line by line with a cap on the length of one line.
pub(crate) fn lines<R: std::io::Read>(r: R) -> Lines<R> {
    Lines(std::io::BufReader::new(r))
}

impl<R: std::io::Read> Iterator for Lines<R> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        use std::io::{BufRead, Read};
        loop {
            let mut b = Vec::new();
            let n = (&mut self.0)
                .take(MAXLINE as u64 + 1)
                .read_until(b'\n', &mut b)
                .ok()?;
            if n == 0 {
                return None;
            }
            if b.last() != Some(&b'\n') && b.len() > MAXLINE {
                drop(b);
                loop {
                    let buf = self.0.fill_buf().ok()?;
                    if buf.is_empty() {
                        return None;
                    }
                    match buf.iter().position(|&c| c == b'\n') {
                        Some(p) => {
                            self.0.consume(p + 1);
                            break;
                        }
                        None => {
                            let k = buf.len();
                            self.0.consume(k);
                        }
                    }
                }
                continue;
            }
            while matches!(b.last(), Some(b'\n' | b'\r')) {
                b.pop();
            }
            return Some(String::from_utf8_lossy(&b).into_owned());
        }
    }
}

/// Whether process `id` is running. One that belongs to another user counts too.
#[cfg(unix)]
pub(crate) fn alive(id: i32) -> bool {
    // SAFETY: signal 0 sends nothing, kill(2) then only checks that the process exists.
    id > 0
        && (unsafe { libc::kill(id, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// Whether process `id` is running. One that belongs to another user counts too.
#[cfg(windows)]
pub(crate) fn alive(id: i32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let Ok(id) = u32::try_from(id) else {
        return false;
    };
    // SAFETY: the handle is checked before use and closed once, and `code` outlives the call
    // that writes it.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if h.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        // an exit code that cannot be read says nothing, so the process counts as running
        !ok || code == STILL_ACTIVE as u32
    }
}

/// Asks process `id` and its process group to stop (SIGTERM).
#[cfg(unix)]
pub fn term(id: i32) {
    if id <= 1 {
        return;
    }
    // SAFETY: kill(2) has no memory-safety preconditions. A negative pid signals a whole
    // process group; `id > 1` here, so this never reaches our own group, init or every process.
    unsafe {
        libc::kill(-id, libc::SIGTERM);
        libc::kill(id, libc::SIGTERM);
    }
}

/// Forcibly ends process `id` and its process group (SIGKILL).
#[cfg(unix)]
pub fn kill(id: i32) {
    if id <= 1 {
        return;
    }
    // SAFETY: same as `term`: kill(2) only sends a signal, and `id > 1`.
    unsafe {
        libc::kill(-id, libc::SIGKILL);
        libc::kill(id, libc::SIGKILL);
    }
}

/// Ends process `id` and its children; on Windows this is the same as `kill`.
#[cfg(windows)]
pub fn term(id: i32) {
    kill(id)
}

/// The secret of the generic Windows credential `target` (Credential Manager, `cmdkey /generic:`).
#[cfg(windows)]
pub fn cred(target: &str) -> Option<String> {
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
    };
    let t: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut p: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `t` is NUL-terminated and outlives the call; on success `p` points to a block the
    // system owns until CredFree, and the blob is read only within its stated size.
    let b = unsafe {
        if CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) == 0 || p.is_null() {
            return None;
        }
        let c = &*p;
        let b = if c.CredentialBlob.is_null() {
            vec![]
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        CredFree(p as _);
        b
    };
    let s = if b.len() % 2 == 0 && b.iter().skip(1).step_by(2).all(|&x| x == 0) {
        let w: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| u16::from_le_bytes(*x))
            .collect();
        String::from_utf16_lossy(&w)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    };
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Ends every child adopted into noname's job object at once; false when there is no job.
#[cfg(windows)]
pub fn killjob() -> bool {
    let j = job();
    // SAFETY: `j` is the job handle created in `job()`, open for the whole process; the call
    // only ends the processes assigned to it.
    j != 0 && unsafe { win::TerminateJobObject(j as _, 1) } != 0
}

/// Forcibly ends process `id` and its children with `taskkill`.
#[cfg(windows)]
pub fn kill(id: i32) {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("taskkill")
        .args(["/PID", &id.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

/// Ends the process at once with status 0, without running destructors. It is safe to call from signal-handling threads.
pub fn exit_now() -> ! {
    #[cfg(unix)]
    // SAFETY: _exit ends the process at once without running destructors or atexit handlers,
    // which is the point: it is also called from signal-handling threads.
    unsafe {
        libc::_exit(0)
    }
    #[cfg(windows)]
    std::process::exit(0)
}

/// Installs a handler for SIGHUP, SIGTERM and SIGINT: it runs the cleanup `f`, then exits (after two seconds at most).
#[cfg(unix)]
pub fn on_close(f: fn()) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    if let Ok(mut sg) = signal_hook::iterator::Signals::new([SIGHUP, SIGTERM, SIGINT]) {
        std::thread::spawn(move || {
            while let Some(s) = sg.forever().next() {
                if s == SIGINT && HOLD.load(std::sync::atomic::Ordering::SeqCst) {
                    continue;
                }
                std::thread::spawn(move || {
                    let _ = std::panic::catch_unwind(f);
                    exit_now();
                });
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    hard_exit();
                });
                let _ = sg.forever().next();
                hard_exit();
            }
        });
    }
}

#[cfg(unix)]
static HARD: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Sets what runs right before noname exits without finishing its cleanup (a second signal, or
/// the cleanup took two seconds). It must be quick: killing the child processes, for example.
#[cfg(unix)]
pub fn on_hard(f: fn()) {
    HARD.get_or_init(|| f);
}

#[cfg(unix)]
fn hard_exit() -> ! {
    if let Some(f) = HARD.get() {
        let _ = std::panic::catch_unwind(f);
    }
    exit_now()
}

#[cfg(unix)]
static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn hold_int(on: bool) {
    #[cfg(unix)]
    HOLD.store(on, std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(unix))]
    let _ = on;
}

/// Registers a console control handler that runs the cleanup `f` and then exits. Ctrl+C is only passed to the main loop while that is enabled.
#[cfg(windows)]
pub fn on_close(f: fn()) {
    let _ = job();
    let _ = HANDLER.set(f);
    // SAFETY (callers): Windows calls this with a control-event code on its own thread; it only
    // touches atomics, a OnceLock and `exit_now`, so it has no preconditions of its own.
    unsafe extern "system" fn h(ty: u32) -> i32 {
        // Ctrl+C does not close noname at once: the main loop picks it up through ctrlc()
        // and handles it like the key (first press interrupts, second press exits).
        if ty == win::CTRL_C_EVENT && CATCH.load(std::sync::atomic::Ordering::SeqCst) {
            CTRLC.store(true, std::sync::atomic::Ordering::SeqCst);
            return 1;
        }
        if let Some(f) = HANDLER.get() {
            f();
        }
        exit_now()
    }
    // SAFETY: `h` is a plain function that lives for the whole process, so the pointer stays valid.
    unsafe {
        win::SetConsoleCtrlHandler(Some(h), 1);
    }
}

#[cfg(windows)]
static HANDLER: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

#[cfg(windows)]
static CTRLC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
static CATCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// While on (the main loop runs), a Ctrl+C signal is passed on to ctrlc() instead of
/// closing noname. Off again while noname shuts down, so Ctrl+C there still ends it.
pub fn catch_ctrlc(on: bool) {
    #[cfg(windows)]
    CATCH.store(on, std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(windows))]
    let _ = on;
}

/// True once after the console sent a Ctrl+C signal (Windows). In raw mode Ctrl+C normally
/// comes in as a key; the signal only arrives when the console still processes it.
pub fn ctrlc() -> bool {
    #[cfg(windows)]
    return CTRLC.swap(false, std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn job() -> isize {
    static J: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    // SAFETY: both calls get a zeroed, correctly sized struct and a handle checked for null; the
    // handle is never closed, so it lives as long as the process (that is what kills the children).
    *J.get_or_init(|| unsafe {
        let j = win::CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if j.is_null() {
            return 0;
        }
        let mut info: win::JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = win::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        win::SetInformationJobObject(
            j,
            win::JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        );
        j as isize
    })
}

#[cfg(windows)]
mod win {
    pub(super) use windows_sys::Win32::System::Console::{CTRL_C_EVENT, SetConsoleCtrlHandler};
    pub(super) use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
}

/// The `NONAME_OPEN` template `v`, when its first word names a program. In a blank one, or one that
/// starts with `{}`, the opened file itself would be the program.
fn opener(v: Option<String>) -> Option<String> {
    v.filter(|t| {
        t.split_whitespace()
            .next()
            .is_some_and(|w| !w.contains("{}"))
    })
}

/// Opens `path` at `line` (may be empty) with the command in `NONAME_OPEN` (`{}` is the path, `{line}` the line) or else the system opener. The opener runs detached.
pub fn open(path: &str, line: &str) {
    let mut c = if let Some(t) = opener(std::env::var("NONAME_OPEN").ok()) {
        let mut v = open_cmd(&t, path, line).into_iter();
        let mut c = Command::new(v.next().unwrap_or_default());
        c.args(v);
        c
    } else if runs(std::path::Path::new(path)) {
        reveal(path);
        return;
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(path);
        c
    } else if cfg!(windows) {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut c = Command::new("explorer");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::raw_arg(&mut c, quoted(path));
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    detach(&mut c);
}

/// The `NONAME_OPEN` command for `path` at `line` as program + arguments. The template is
/// split at spaces first and `{}` / `{line}` are filled in after, so a path with spaces stays
/// one argument; with no `{}` the path is added as the last argument.
fn open_cmd(t: &str, path: &str, line: &str) -> Vec<String> {
    let ln = if line.is_empty() { "1" } else { line };
    let mut v: Vec<String> = t
        .split_whitespace()
        .map(|w| w.replace("{line}", ln).replace("{}", path))
        .collect();
    if !t.contains("{}") {
        v.push(path.to_string());
    }
    v
}

/// Opens a web link in the default browser (NONAME_OPEN is for files, so it is not used here).
pub fn open_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return;
    }
    let mut c = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else if cfg!(windows) {
        // not `cmd /c start`: cmd would read & | ^ in the url as its own syntax
        // (and run what follows), while the link text comes from the model
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    detach(&mut c);
}

/// `path:line` or `path:line:col` → (path, line); a path with no number gives "".
pub fn split_line(s: &str) -> (&str, &str) {
    let num = |x: &str| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit());
    match s.rsplit_once(':') {
        Some((a, b)) if num(b) => match a.rsplit_once(':') {
            Some((p, l)) if num(l) => (p, l),
            _ => (a, b),
        },
        _ => (s, ""),
    }
}

/// `p` with a leading `~` as the home folder; unchanged otherwise or when there is no home folder.
pub(crate) fn untilde(p: &str) -> String {
    let h = home();
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(r) if !h.is_empty() => format!("{h}/{r}"),
        None if p == "~" && !h.is_empty() => h,
        _ => p.to_string(),
    }
}

/// A path as typed in text made absolute: `~` is the home folder, a relative path
/// starts in the working folder.
pub fn resolve(p: &str) -> PathBuf {
    if p == "~" {
        return PathBuf::from(home());
    }
    if let Some(r) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return PathBuf::from(home()).join(r);
    }
    let q = std::path::Path::new(p);
    if q.is_absolute() {
        q.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(q)
    }
}

thread_local! {
    // path → (exists, when checked); the screen is drawn many times a second
    static SEEN: std::cell::RefCell<std::collections::HashMap<String, (bool, std::time::Instant)>> = std::cell::RefCell::new(Default::default());
}

/// Whether a path named in text exists. Answers are kept for 2 s, so a file the
/// model has just written turns into a link within that time.
pub fn exists(p: &str) -> bool {
    let now = std::time::Instant::now();
    SEEN.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(&(e, t)) = m.get(p)
            && now.duration_since(t).as_secs() < 2
        {
            return e;
        }
        if m.len() > 4096 {
            m.clear();
        }
        let e = !remote(p) && stat(resolve(p)).unwrap_or(false);
        m.insert(p.to_string(), (e, now));
        e
    })
}

const AUTO: [&str; 6] = ["/net", "/network", "/afs", "/misc", "/smb", "/nfs"];

fn norm(p: &std::path::Path) -> String {
    let mut o = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                o.pop();
            }
            std::path::Component::CurDir => {}
            c => o.push(c),
        }
    }
    o.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn share(s: &str) -> Option<String> {
    let r = s.strip_prefix("//")?;
    Some(r.split('/').take(2).collect::<Vec<_>>().join("/"))
}

fn remote(p: &str) -> bool {
    let t = p.replace('\\', "/");
    if t.starts_with("//") {
        return true;
    }
    let s = norm(&resolve(p));
    if AUTO
        .iter()
        .any(|r| s == *r || s.strip_prefix(r).is_some_and(|x| x.starts_with('/')))
    {
        return true;
    }
    let Some(h) = share(&s) else { return false };
    let own = |b: PathBuf| share(&norm(&b)).as_ref() == Some(&h);
    !(own(std::env::current_dir().unwrap_or_default()) || own(PathBuf::from(home())))
}

type Rq = (PathBuf, std::sync::mpsc::Sender<bool>);
type Sw = (
    Option<std::sync::mpsc::Sender<Rq>>,
    Option<std::sync::mpsc::Receiver<bool>>,
);

thread_local! {
    static ST: std::cell::RefCell<Sw> = Default::default();
}

fn stat(p: PathBuf) -> Option<bool> {
    use std::sync::mpsc;
    ST.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(r) = &s.1 {
            if r.try_recv() == Err(mpsc::TryRecvError::Empty) {
                return None;
            }
            s.1 = None;
        }
        if s.0.is_none() {
            let (tx, rx) = mpsc::channel::<Rq>();
            std::thread::Builder::new()
                .name("stat".into())
                .spawn(move || {
                    for (p, r) in rx {
                        let _ = r.send(p.exists());
                    }
                })
                // lint-allow(swallowed-error): no stat thread means no answer, which callers already treat as unknown
                .ok()?;
            s.0 = Some(tx);
        }
        let (tx, rx) = mpsc::channel();
        if s.0.as_ref()?.send((p, tx)).is_err() {
            s.0 = None;
            return None;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(e) => Some(e),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                s.1 = Some(rx);
                None
            }
            Err(_) => {
                s.0 = None;
                None
            }
        }
    })
}

/// Opens a folder in a new file manager window (on GNOME a new Files window, even
/// when one is already open).
pub fn open_dir(path: &str) {
    let mut c = if cfg!(target_os = "macos") && runs(std::path::Path::new(path)) {
        reveal(path);
        return;
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(path);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("explorer");
        c.arg(path.replace('/', "\\"));
        c
    } else if let Some(n) = which("nautilus") {
        let mut c = Command::new(n);
        c.args(["--new-window", path]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    detach(&mut c);
}

const RUN: &[&str] = &[
    "exe",
    "com",
    "bat",
    "cmd",
    "btm",
    "ps1",
    "psm1",
    "psd1",
    "ps1xml",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "wsc",
    "msi",
    "msp",
    "mst",
    "lnk",
    "url",
    "scr",
    "pif",
    "hta",
    "cpl",
    "msc",
    "jar",
    "reg",
    "inf",
    "scf",
    "appref-ms",
    "application",
    "gadget",
    "settingcontent-ms",
    "library-ms",
    "search-ms",
    "searchconnector-ms",
    "appx",
    "appxbundle",
    "msix",
    "msixbundle",
    "appinstaller",
    "diagcab",
    "chm",
    "xll",
    "website",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "app",
    "command",
    "tool",
    "terminal",
    "workflow",
    "action",
    "pkg",
    "mpkg",
    "fileloc",
    "prefpane",
    "saver",
    "kext",
    "mobileconfig",
    "shortcut",
    "desktop",
    "appimage",
    "deb",
    "rpm",
    "flatpakref",
    "snap",
];

const SCR: &[&str] = &[
    "py", "pyw", "pyz", "pyc", "pl", "rb", "sh", "bash", "zsh", "tcl",
];

fn ext(p: &std::path::Path) -> Option<String> {
    let n = p.file_name()?.to_string_lossy().to_lowercase();
    let n = n.trim_end_matches(['.', ' ']);
    n.rsplit_once('.').map(|x| x.1.to_string())
}

fn launcher(p: &std::path::Path) -> bool {
    ext(p).is_some_and(|e| {
        RUN.contains(&e.as_str())
            || (cfg!(any(windows, target_os = "macos")) && SCR.contains(&e.as_str()))
            || (cfg!(windows)
                && std::env::var("PATHEXT").is_ok_and(|v| {
                    v.split(';')
                        .any(|x| x.trim_start_matches('.').eq_ignore_ascii_case(&e))
                }))
    })
}

fn runs(p: &std::path::Path) -> bool {
    launcher(p) || std::fs::canonicalize(p).is_ok_and(|c| launcher(&c)) || exe_bit(p)
}

#[cfg(unix)]
fn exe_bit(p: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn exe_bit(_: &std::path::Path) -> bool {
    false
}

#[cfg(not(windows))]
fn uri(b: &[u8]) -> String {
    let mut o = String::from("file://");
    for &c in b {
        if c.is_ascii_alphanumeric() || matches!(c, b'/' | b'-' | b'.' | b'_' | b'~') {
            o.push(c as char);
        } else {
            o.push_str(&format!("%{c:02X}"));
        }
    }
    o
}

fn quiet(c: &mut Command) -> &mut Command {
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
}

/// `path` as `explorer` takes it: a bare comma would separate two arguments, and Windows file names
/// cannot hold a quote.
#[cfg(any(windows, test))]
fn quoted(path: &str) -> String {
    format!("\"{}\"", path.replace('/', "\\"))
}

fn reveal(path: &str) {
    if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.args(["-R", path]);
        quiet(&mut c);
        detach(&mut c);
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer");
        c.raw_arg(format!("/select,{}", quoted(path)));
        quiet(&mut c);
        detach(&mut c);
    }
    #[cfg(not(windows))]
    {
        let p = std::path::Path::new(path);
        let up = p
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_default();
        let Some(d) = which("dbus-send") else {
            open_dir(&up);
            return;
        };
        let mut c = Command::new(d);
        c.args([
            "--session",
            "--print-reply",
            "--reply-timeout=5000",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
            &format!("array:string:{}", uri(p.as_os_str().as_encoded_bytes())),
            "string:",
        ]);
        quiet(&mut c);
        std::thread::spawn(move || {
            if !c.status().is_ok_and(|s| s.success()) {
                open_dir(&up);
            }
        });
    }
}

/// Starts an opener and waits for it on a thread, so a finished opener (xdg-open exits once
/// the app is up) is reaped instead of staying a zombie for as long as noname runs.
fn detach(c: &mut Command) {
    if let Ok(mut ch) = c.spawn() {
        std::thread::spawn(move || {
            let _ = ch.wait();
        });
    }
}

/// Seconds that local time is ahead of UTC right now (0 where it cannot be found).
pub fn utc_offset() -> i64 {
    #[cfg(unix)]
    // SAFETY: `t` and `tm` are valid for the call; an all-zero libc::tm is a valid value, and
    // localtime_r (unlike localtime) writes only into the buffer we pass.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        // c_long here, i32 on some targets
        #[allow(clippy::useless_conversion)]
        i64::from(tm.tm_gmtoff)
    }
    #[cfg(windows)]
    // SAFETY: both are valid, zeroed SYSTEMTIMEs that the calls fill in.
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
        let mut l: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        let mut u = l;
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        let clock = |t: windows_sys::Win32::Foundation::SYSTEMTIME| {
            [t.wDayOfWeek, t.wHour, t.wMinute, t.wSecond].map(i64::from)
        };
        offset(clock(l), clock(u))
    }
}

/// Seconds from the clock `u` to the clock `l`, each as day of the week, hour, minute and second,
/// read at about the same moment less than a day apart.
#[cfg(any(windows, test))]
fn offset(l: [i64; 4], u: [i64; 4]) -> i64 {
    let day = (l[0] - u[0] + 8).rem_euclid(7) - 1;
    let secs = |t: [i64; 4]| t[1] * 3600 + t[2] * 60 + t[3];
    // offsets are whole quarter hours, the two reads may be a moment apart
    (day * 86_400 + secs(l) - secs(u) + 450).div_euclid(900) * 900
}

/// The current local month, counted from 0 (January) to 11 (December).
pub fn month() -> i32 {
    #[cfg(unix)]
    // SAFETY: `t` and `tm` are valid for the call; an all-zero libc::tm is a valid value, and
    // localtime_r (unlike localtime) writes only into the buffer we pass.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_mon
    }
    #[cfg(windows)]
    // SAFETY: `st` is a valid, zeroed SYSTEMTIME that GetLocalTime fills in.
    unsafe {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
        st.wMonth as i32 - 1
    }
}

/// xclip goes through XWayland and needs no window focus. wl-copy/wl-paste on GNOME (no data-control
/// protocol) open a hidden window and wait for focus, which mutter does not always give: then they hang.
/// So when an X display and xclip are both there, xclip is used first.
pub fn xclip_first() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) && which("xclip").is_some()
}

/// Puts text on the system clipboard. Returns false when no clipboard tool was found or `clip` failed (Windows),
/// so the caller can say that only the terminal's own clipboard (OSC 52) was tried.
pub fn setclip(t: &str) -> bool {
    if cfg!(windows) {
        return winclip(t);
    }
    let c: Option<(&str, &[&str])> = if cfg!(target_os = "macos") {
        Some(("pbcopy", &[]))
    } else if std::env::var("WAYLAND_DISPLAY").is_ok()
        && which("wl-copy").is_some()
        && !xclip_first()
    {
        Some(("wl-copy", &[]))
    } else if which("xclip").is_some() {
        Some(("xclip", &["-selection", "clipboard"]))
    } else {
        None
    };
    let Some((p, a)) = c else {
        return false;
    };
    let Ok(ch) = Command::new(p)
        .args(a)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    pour(p, ch, t.as_bytes().to_vec());
    true
}

/// Writes `b` into `ch`, the clipboard tool `p`, on a thread: one that hangs must not hold up the window.
fn pour(p: &'static str, mut ch: Child, b: Vec<u8>) {
    std::thread::spawn(move || {
        if let Some(mut i) = ch.stdin.take() {
            // lint-allow(drop-call-result): a tool that does not read also fails, which is reported below
            let _ = i.write_all(&b);
        }
        if !ch.wait().is_ok_and(|s| s.success()) {
            crate::report(format!(
                "copying did not work: {p} failed  ·  mark the text with shift and the mouse instead"
            ));
        }
    });
}

fn u16le(t: &str) -> Vec<u8> {
    std::iter::once(0xfeff)
        .chain(t.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn winclip(t: &str) -> bool {
    use std::io::Write;
    let Ok(mut ch) = Command::new("clip")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let w = ch
        .stdin
        .take()
        .is_some_and(|mut i| i.write_all(&u16le(t)).is_ok());
    ch.wait().is_ok_and(|s| s.success()) && w
}

#[derive(Clone)]
enum Tm {
    Px(String),
    Gt(String),
    Kt(String),
    Al(String),
}

fn tm() -> Option<Tm> {
    static T: std::sync::OnceLock<Option<Tm>> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let e = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let ok = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if let Some(p) = e("PTYXIS_PROFILE").filter(|p| ok(p))
            && which("gsettings").is_some()
        {
            return Some(Tm::Px(p));
        }
        if let Some(k) = e("KITTY_WINDOW_ID").filter(|k| k.chars().all(|c| c.is_ascii_digit()))
            && (e("TMUX").is_none()
                || (e("KITTY_LISTEN_ON").is_some() && which("kitten").is_some()))
        {
            return Some(Tm::Kt(k));
        }
        if let Some(w) = e("ALACRITTY_WINDOW_ID").filter(|w| w.chars().all(|c| c.is_ascii_digit()))
            && e("ALACRITTY_SOCKET").is_some()
            && which("alacritty").is_some()
        {
            return Some(Tm::Al(w));
        }
        if e("GNOME_TERMINAL_SERVICE").is_some() && which("gsettings").is_some() {
            let id = gs(&["get", "org.gnome.Terminal.ProfilesList", "default"])?
                .trim_matches('\'')
                .to_string();
            if !id.is_empty() && ok(&id) {
                return Some(Tm::Gt(id));
            }
        }
        None
    })
    .clone()
}

fn gs(a: &[&str]) -> Option<String> {
    let o = Command::new("gsettings")
        .args(a)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn gpath(t: &Tm) -> String {
    match t {
        Tm::Px(p) => format!("org.gnome.Ptyxis.Profile:/org/gnome/Ptyxis/Profiles/{p}/"),
        Tm::Gt(p) => {
            format!("org.gnome.Terminal.Legacy.Profile:/org/gnome/terminal/legacy/profiles:/:{p}/")
        }
        _ => String::new(),
    }
}

fn gget(t: &Tm) -> Option<String> {
    let p = gpath(t);
    match t {
        Tm::Px(_) => gs(&["get", &p, "opacity"]),
        Tm::Gt(_) => Some(format!(
            "{} {}",
            gs(&["get", &p, "use-transparent-background"])?,
            gs(&["get", &p, "background-transparency-percent"])?
        )),
        _ => None,
    }
}

fn gput(t: &Tm, v: &str) -> bool {
    let p = gpath(t);
    match t {
        Tm::Px(_) => gs(&["set", &p, "opacity", v]).is_some(),
        Tm::Gt(_) => {
            let Some((on, pc)) = v.split_once(' ') else {
                return false;
            };
            gs(&["set", &p, "use-transparent-background", on]).is_some()
                && gs(&["set", &p, "background-transparency-percent", pc]).is_some()
        }
        _ => false,
    }
}

fn kt(id: &str, v: f32, tog: bool) -> bool {
    let to = std::env::var("KITTY_LISTEN_ON").unwrap_or_default();
    if !to.is_empty() && which("kitten").is_some() {
        let mut c = Command::new("kitten");
        c.args([
            "@",
            "--to",
            &to,
            "set-background-opacity",
            "-m",
            &format!("id:{id}"),
        ]);
        if tog {
            c.arg("--toggle");
        }
        c.arg(format!("{v:.2}"));
        return c
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    }
    use std::io::Write;
    let j = format!(
        r#"{{"cmd":"set-background-opacity","version":[0,14,2],"no_response":true,"payload":{{"opacity":{v:.2},"match_window":"id:{id}","toggle":{tog}}}}}"#
    );
    let mut o = std::io::stdout();
    write!(o, "\x1bP@kitty-cmd{j}\x1b\\")
        .and_then(|_| o.flush())
        .is_ok()
}

fn al(a: &[&str]) -> bool {
    Command::new("alacritty")
        .arg("msg")
        .args(a)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Held while a command changes the opacity, so quitting puts it back only after that.
static OPONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

static OPON: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn origf(id: &str) -> String {
    cfgfile(&format!("opacity-orig-{id}"))
}

fn others(want: &str) -> bool {
    let me = std::process::id();
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return false;
    };
    rd.flatten().any(|e| {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            return false;
        };
        if pid == me
            || std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .map(|c| c.trim() != "noname")
                // lint-allow(result-to-default): a process that vanished mid-scan is simply not another noname
                .unwrap_or(true)
        {
            return false;
        }
        let Ok(env) = std::fs::read(format!("/proc/{pid}/environ")) else {
            return false;
        };
        let vs: Vec<&[u8]> = env.split(|b| *b == 0).collect();
        let hit = vs.iter().any(|v| {
            *v == want.as_bytes() || (want.ends_with('=') && v.starts_with(want.as_bytes()))
        });
        hit && !vs.iter().any(|v| v.starts_with(b"NONAME_MOCK="))
    })
}

/// Says what a change of the window opacity affects in this terminal, or an empty string when the terminal is not supported.
pub fn opacity_scope() -> &'static str {
    match tm() {
        Some(Tm::Px(_)) | Some(Tm::Gt(_)) => "all tabs with this profile",
        Some(Tm::Kt(_)) if std::env::var("KITTY_LISTEN_ON").is_ok_and(|v| !v.is_empty()) => {
            "this kitty window"
        }
        Some(Tm::Kt(_)) => {
            "this kitty window, needs allow_remote_control and dynamic_background_opacity"
        }
        Some(Tm::Al(_)) => "this window",
        None => "",
    }
}

#[cfg(windows)]
static TITLE: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());

/// Remembers the console title. Windows consoles have no title stack, so the shell's title
/// is put back by hand on exit (`title_back`).
pub fn title_keep() {
    #[cfg(windows)]
    {
        let mut b = vec![0u16; 1024];
        // SAFETY: the buffer is valid for `b.len()` UTF-16 units and outlives the call.
        let n = unsafe {
            windows_sys::Win32::System::Console::GetConsoleTitleW(b.as_mut_ptr(), b.len() as u32)
        };
        if n > 0 {
            b.truncate(n as usize);
            b.push(0);
            if let Ok(mut t) = TITLE.lock() {
                *t = b;
            }
        }
    }
}

/// Sets the console title saved by `title_keep` again.
pub fn title_back() {
    #[cfg(windows)]
    if let Ok(t) = TITLE.lock()
        && !t.is_empty()
    {
        // SAFETY: `t` is a NUL-terminated UTF-16 string held by the lock for the whole call.
        unsafe { windows_sys::Win32::System::Console::SetConsoleTitleW(t.as_ptr()) };
    }
}

/// How many colours the terminal can show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    /// 24-bit colour.
    True,
    /// The xterm 256 colour palette.
    C256,
    /// The 16 ANSI colours only.
    C16,
}

/// Colour depth of the terminal: `NONAME_COLOR` (truecolor, 256, 16) wins, then what the terminal tells about itself.
pub fn depth() -> Depth {
    static D: std::sync::OnceLock<Depth> = std::sync::OnceLock::new();
    *D.get_or_init(|| depth_of(&|k| std::env::var(k).ok().filter(|v| !v.is_empty())))
}

/// `depth` for the environment `e`.
pub fn depth_of(e: &dyn Fn(&str) -> Option<String>) -> Depth {
    match e("NONAME_COLOR").map(|v| v.to_ascii_lowercase()).as_deref() {
        Some("truecolor" | "24bit" | "true") => return Depth::True,
        Some("256") => return Depth::C256,
        Some("16" | "8") => return Depth::C16,
        _ => {}
    }
    if e("COLORTERM")
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "truecolor" | "24bit"))
    {
        return Depth::True;
    }
    let term = e("TERM").unwrap_or_default();
    if term.contains("direct") || term.contains("truecolor") {
        return Depth::True;
    }
    let tp = e("TERM_PROGRAM").unwrap_or_default();
    if [
        "WT_SESSION",
        "KITTY_WINDOW_ID",
        "ALACRITTY_WINDOW_ID",
        "WEZTERM_EXECUTABLE",
        "KONSOLE_VERSION",
        "GHOSTTY_RESOURCES_DIR",
    ]
    .iter()
    .any(|k| e(k).is_some())
        || matches!(
            tp.as_str(),
            "iTerm.app"
                | "WezTerm"
                | "vscode"
                | "ghostty"
                | "Hyper"
                | "Tabby"
                | "rio"
                | "WarpTerminal"
        )
        || e("VTE_VERSION")
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v >= 3600)
    {
        return Depth::True;
    }
    if matches!(
        term.as_str(),
        "linux" | "vt100" | "vt220" | "ansi" | "cons25"
    ) {
        return Depth::C16;
    }
    if cfg!(windows) && term.is_empty() {
        return Depth::True;
    }
    Depth::C256
}

/// Whether the terminal font likely lacks symbols such as `❯` or `▰` (Linux console, the
/// classic Windows console host). `NONAME_ASCII=1` or `0` overrides.
pub fn plain() -> bool {
    static P: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *P.get_or_init(|| plain_of(&|k| std::env::var(k).ok().filter(|v| !v.is_empty())))
}

/// `plain` for the environment `e`.
pub fn plain_of(e: &dyn Fn(&str) -> Option<String>) -> bool {
    if let Some(v) = e("NONAME_ASCII") {
        return v != "0";
    }
    let term = e("TERM").unwrap_or_default();
    if matches!(
        term.as_str(),
        "linux" | "vt100" | "vt220" | "ansi" | "cons25"
    ) {
        return true;
    }
    cfg!(windows)
        && term.is_empty()
        && [
            "WT_SESSION",
            "TERM_PROGRAM",
            "ConEmuPID",
            "WEZTERM_EXECUTABLE",
            "ALACRITTY_WINDOW_ID",
        ]
        .iter()
        .all(|k| e(k).is_none())
}

/// Whether noname can change the window opacity of this terminal.
pub fn opacity_ok() -> bool {
    tm().is_some()
}

/// Whether setting the opacity runs a program, which can take a while. Otherwise it is a sequence
/// written to the terminal, which must come from the thread that draws.
pub fn opacity_runs() -> bool {
    let by_seq = |t: &Tm| {
        matches!(t, Tm::Kt(_))
            && (std::env::var("KITTY_LISTEN_ON").map_or(true, |v| v.is_empty())
                || which("kitten").is_none())
    };
    tm().is_some_and(|t| !by_seq(&t))
}

/// Sets the opacity of this terminal to `pct` percent and returns whether that worked. Where needed it saves the old setting first so it can be restored.
pub fn opacity_apply(pct: u8) -> bool {
    let _one = OPONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(t) = tm() else { return false };
    let v = pct as f32 / 100.0;
    let ok = match &t {
        Tm::Px(id) | Tm::Gt(id) => {
            let f = origf(id);
            if std::fs::metadata(&f).is_err() {
                let Some(cur) = gget(&t) else { return false };
                if let Some(d) = std::path::Path::new(&f).parent() {
                    // lint-allow(drop-call-result): best effort, a failed save only means no restore later
                    let _ = std::fs::create_dir_all(d);
                }
                // lint-allow(drop-call-result): best effort, a failed save only means no restore later
                let _ = std::fs::write(&f, cur);
            }
            match t {
                Tm::Px(_) => gput(&t, &format!("{v:.2}")),
                _ => gput(&t, &format!("true {}", 100 - pct.min(100))),
            }
        }
        Tm::Kt(id) => kt(id, v, /* tog = */ false),
        Tm::Al(id) => al(&["config", "-w", id, &format!("window.opacity={v:.2}")]),
    };
    if ok {
        OPON.store(pct, std::sync::atomic::Ordering::SeqCst);
    }
    ok
}

/// Puts the terminal opacity back to what it was before `opacity_apply`.
pub fn opacity_restore() {
    let _one = OPONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(t) = tm() else { return };
    let p = OPON.swap(0, std::sync::atomic::Ordering::SeqCst);
    match &t {
        Tm::Px(id) | Tm::Gt(id) => {
            let f = origf(id);
            if let Ok(s) = std::fs::read_to_string(&f)
                && gput(&t, s.trim())
            {
                // lint-allow(drop-call-result): a leftover file is overwritten or removed by the next restore
                let _ = std::fs::remove_file(&f);
            }
        }
        Tm::Kt(id) if p > 0 => {
            kt(id, p as f32 / 100.0, /* tog = */ true);
        }
        Tm::Al(id) if p > 0 => {
            al(&["config", "-w", id, "--reset"]);
        }
        _ => {}
    }
}

/// Restores the opacity, unless another noname running in the same terminal profile still needs the changed value.
pub fn opacity_back() {
    let sh = match tm() {
        Some(Tm::Px(id)) => others(&format!("PTYXIS_PROFILE={id}")),
        Some(Tm::Gt(_)) => others("GNOME_TERMINAL_SERVICE="),
        Some(_) => false,
        None => return,
    };
    if sh {
        return;
    }
    if !opacity_runs() {
        opacity_restore();
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        opacity_restore();
        let _ = tx.send(());
    });
    // lint-allow(drop-call-result): a terminal that does not answer in time must not hold up the exit
    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_keeps_what_noname_said_and_drops_the_error_number() {
        let own = std::io::Error::new(std::io::ErrorKind::NotFound, "claude not found, install it");
        assert_eq!(why(&own), "claude not found, install it");
        let os = std::io::Error::from_raw_os_error(2);
        assert_eq!(why(&os), "it does not exist");
    }

    #[test]
    fn explorer_gets_a_path_with_commas_in_quotes() {
        assert_eq!(quoted("C:/me/a,b c.txt"), r#""C:\me\a,b c.txt""#);
    }

    #[test]
    fn the_offset_of_local_time_spans_days_and_weeks() {
        assert_eq!(offset([2, 14, 0, 0], [2, 12, 0, 0]), 7200);
        // Sunday in local time, still Saturday in UTC, and the other way round
        assert_eq!(offset([0, 1, 30, 0], [6, 23, 30, 0]), 7200);
        assert_eq!(offset([6, 20, 0, 0], [0, 3, 0, 0]), -7 * 3600);
        assert_eq!(offset([3, 1, 0, 0], [2, 11, 0, 0]), 14 * 3600);
        // Nepal, read across a second
        assert_eq!(offset([2, 17, 44, 59], [2, 12, 0, 0]), 20_700);
        assert_eq!(offset([2, 8, 29, 59], [2, 12, 0, 0]), -12_600);
    }

    #[test]
    fn unverbatim_drops_the_prefix_of_resolved_windows_paths() {
        for (p, want) in [
            (r"\\?\C:\me\a.rs", r"C:\me\a.rs"),
            (r"\\?\UNC\srv\share\a.rs", r"\\srv\share\a.rs"),
            (r"\\?\Volume{1a}\a.rs", r"\\?\Volume{1a}\a.rs"),
            (r"C:\me\a.rs", r"C:\me\a.rs"),
            ("/home/me/a.rs", "/home/me/a.rs"),
        ] {
            assert_eq!(unverbatim(PathBuf::from(p)), PathBuf::from(want), "{p}");
        }
    }

    #[cfg(unix)]
    #[test]
    // lint-allow(smoke-test): surviving the calls is the proof, a signal to pid 0 would end this test process
    fn signals_refuse_low_pids() {
        term(0);
        term(1);
        term(-5);
        kill(0);
        kill(1);
        kill(-5);
    }

    #[test]
    fn a_running_process_is_told_from_a_gone_one() {
        assert!(alive(i32::try_from(std::process::id()).unwrap()));
        for id in [i32::MAX, 0, -1] {
            assert!(!alive(id), "{id}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_run_is_guarded_and_reports_how_it_ended() {
        assert!(ran(Command::new("sh").args(["-c", "exit 0"])));
        assert!(!ran(Command::new("sh").args(["-c", "exit 3"])));
        assert!(!ran(&mut Command::new("/nonexistent/noname-test")));
        let s = crate::scratch::Scratch::new("ran");
        let f = s.join("pid");
        let p = f.clone();
        let t = std::thread::spawn(move || {
            ran(Command::new("sh")
                .args(["-c", "echo $$ > \"$0\"; exec sleep 100"])
                .arg(p))
        });
        let mut pid = 0;
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(60) {
            if let Some(n) = std::fs::read_to_string(&f)
                .ok()
                .and_then(|x| x.trim().parse::<i32>().ok())
            {
                pid = n;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // SAFETY: getpgid(2) only reads the process group of a process id.
        let own = pid > 1 && unsafe { libc::getpgid(pid) } == pid;
        kill(pid);
        assert!(!t.join().unwrap());
        assert!(own, "{pid} shares the group of noname");
    }

    #[cfg(unix)]
    #[test]
    fn saved_files_and_folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = crate::scratch::Scratch::new("save");
        let sub = d.join("a/b");
        private_dir(&sub).unwrap();
        save(sub.join("c.txt"), b"x").unwrap();
        let m = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(m(&sub), 0o700);
        assert_eq!(m(&sub.join("c.txt")), 0o600);
        let log = d.join("p/panic.log");
        log_panic_to(&log, "boom");
        assert_eq!(m(&log), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_a_linked_file_linked() {
        let s = crate::scratch::Scratch::new("save-link");
        let (cfg, dot) = (s.join("cfg"), s.join("dotfiles"));
        for d in [&cfg, &dot] {
            std::fs::create_dir(d).unwrap();
        }
        std::fs::write(dot.join("theme"), "old").unwrap();
        // the second one points to a file that is not there yet
        for n in ["theme", "model"] {
            let l = cfg.join(n);
            std::os::unix::fs::symlink(format!("../dotfiles/{n}"), &l).unwrap();
            save(&l, "new").unwrap();
            assert!(l.is_symlink(), "{n}");
            assert_eq!(std::fs::read_to_string(dot.join(n)).unwrap(), "new");
        }
        assert_eq!(std::fs::read_dir(&dot).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_clipboard_tool_that_hangs_holds_nothing_up() {
        let ch = Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = i32::try_from(ch.id()).unwrap();
        let t = Instant::now();
        pour("sleep", ch, vec![b'x'; 1 << 20]);
        assert!(t.elapsed() < Duration::from_secs(30));
        // SAFETY: kill only sends a signal to the pid of our own child
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    #[test]
    fn queued_jobs_run_in_order_without_holding_up_the_caller() {
        let q = Queue::new();
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (tx, rx) = std::sync::mpsc::channel();
        let first = tx.clone();
        q.run(move || {
            gate.recv().unwrap();
            first.send(0).unwrap();
        });
        for i in 1..3 {
            let tx = tx.clone();
            q.run(move || tx.send(i).unwrap());
        }
        q.wait(Duration::from_millis(1));
        assert!(rx.try_recv().is_err());
        go.send(()).unwrap();
        q.wait(Duration::from_secs(30));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn an_exit_removes_its_own_code_mode_folders_only() {
        let d = tmpdir("t").unwrap();
        let id = std::process::id();
        let names = ["cs", "cm", "img"].map(|t| format!("noname-{t}-{id}-1"));
        let other = format!("noname-cs-{id}0-1");
        for n in names.iter().chain([&other]) {
            std::fs::create_dir(d.join(n)).unwrap();
        }
        rmtmp(&d);
        let left = |n: &String| d.join(n).exists();
        assert_eq!(names.each_ref().map(left), [false, false, true]);
        assert!(left(&other), "of another process");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn temp_folders_are_unique_and_private() {
        let a = tmpdir("t").unwrap();
        let b = tmpdir("t").unwrap();
        assert_ne!(a, b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&a).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        std::fs::remove_dir(&a).unwrap();
        std::fs::remove_dir(&b).unwrap();
    }

    #[test]
    fn folder_variables_need_an_absolute_path() {
        let abs = std::env::temp_dir().to_string_lossy().into_owned();
        assert_eq!(absdir(Some(abs.clone())), Some(abs));
        for v in ["", " ", "cache", "./cache", "../cache", "~/.cache"] {
            assert_eq!(absdir(Some(v.into())), None, "{v:?}");
        }
        assert_eq!(absdir(None), None);
    }

    #[test]
    fn folders_are_only_removed_below_our_own() {
        let s = crate::scratch::Scratch::new("rm-in");
        let own = s.join("noname");
        for d in ["noname/src/a", "other/a"] {
            std::fs::create_dir_all(s.join(d)).unwrap();
        }
        rm_in(&s.join("other"), &own);
        rm_in(&own.join("../other"), &own);
        rm_in(&own, &own);
        assert!(s.join("other/a").is_dir() && own.join("src/a").is_dir());
        rm_in(&own.join("src"), &own);
        assert!(own.is_dir() && !own.join("src").exists());
        // an empty variable once made both of these relative
        let rel = std::path::Path::new("noname");
        assert!(!inside(&rel.join("src"), rel));
    }

    #[test]
    fn long_lines_are_skipped() {
        use std::io::Read;
        let big = std::io::repeat(b'x')
            .take(MAXLINE as u64 + 10)
            .chain(&b"\nok\r\nlast"[..]);
        let v: Vec<String> = lines(big).collect();
        assert_eq!(v, ["ok", "last"]);
        assert_eq!(lines(&b"a\nb\nrest"[..]).count(), 3);
    }

    fn env(v: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let v: Vec<(String, String)> = v
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        move |k| v.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone())
    }

    #[test]
    fn colour_depth_from_environment() {
        assert_eq!(
            depth_of(&env(&[
                ("COLORTERM", "truecolor"),
                ("TERM", "xterm-256color")
            ])),
            Depth::True
        );
        assert_eq!(
            depth_of(&env(&[
                ("TERM", "xterm-256color"),
                ("TERM_PROGRAM", "Apple_Terminal")
            ])),
            Depth::C256
        );
        assert_eq!(
            depth_of(&env(&[("TERM", "screen"), ("TMUX", "/tmp/x")])),
            Depth::C256
        );
        assert_eq!(depth_of(&env(&[("TERM", "linux")])), Depth::C16);
        assert_eq!(depth_of(&env(&[("WT_SESSION", "1")])), Depth::True);
        assert_eq!(
            depth_of(&env(&[("TERM", "xterm-kitty"), ("KITTY_WINDOW_ID", "1")])),
            Depth::True
        );
        assert_eq!(
            depth_of(&env(&[("COLORTERM", "truecolor"), ("NONAME_COLOR", "16")])),
            Depth::C16
        );
    }

    #[test]
    fn plain_symbols_only_for_basic_fonts() {
        assert!(plain_of(&env(&[("TERM", "linux")])));
        assert!(!plain_of(&env(&[("TERM", "xterm-256color")])));
        assert!(plain_of(&env(&[
            ("TERM", "xterm-256color"),
            ("NONAME_ASCII", "1")
        ])));
        assert!(!plain_of(&env(&[("TERM", "linux"), ("NONAME_ASCII", "0")])));
        assert_eq!(plain_of(&env(&[])), cfg!(windows));
        assert!(!plain_of(&env(&[("WT_SESSION", "1")])));
    }

    #[test]
    fn tilde_only_at_a_folder_boundary() {
        assert_eq!(tilde("/home/al", "/home/al").as_deref(), Some("~"));
        assert_eq!(tilde("/home/al/x", "/home/al").as_deref(), Some("~/x"));
        assert_eq!(tilde("/home/alice/x", "/home/al"), None);
        assert_eq!(tilde("/x", ""), None);
        assert_eq!(
            tilde(r"C:\Users\al\x", r"C:\Users\al").as_deref(),
            Some(r"~\x")
        );
    }

    #[test]
    fn temp_files_are_private_and_fresh() {
        let n = format!("noname-tmptest-{}", std::process::id());
        let f = tmp_write(&n, b"old").unwrap();
        let f2 = tmp_write(&n, b"new").unwrap();
        assert_eq!(std::fs::read(&f2).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(&f).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o600);
        }
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn panic_report_is_appended_not_overwritten() {
        let d = crate::scratch::Scratch::new("panic");
        let f = d.join("sub").join("panic.log");
        log_panic_to(&f, "panicked at src/a.rs:1:2");
        log_panic_to(&f, "panicked at src/b.rs:3:4");
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(s.contains("src/a.rs:1:2") && s.contains("src/b.rs:3:4"));
        assert_eq!(s.matches("] noname ").count(), 2);
    }

    #[test]
    fn an_open_command_without_a_program_counts_as_unset() {
        for t in ["", " ", "\t ", "{}", " {} --wait", "{}:{line}"] {
            assert_eq!(opener(Some(t.into())), None, "{t:?}");
        }
        assert_eq!(opener(None), None);
        for t in ["code", "code -g {}:{line}", "nvim +{line} {}"] {
            assert_eq!(opener(Some(t.into())).as_deref(), Some(t));
        }
    }

    #[test]
    fn open_command_keeps_a_path_with_spaces_whole() {
        let p = "/home/u/project Solid Craft/a.rs";
        assert_eq!(
            open_cmd("code -g {}:{line}", p, "12"),
            ["code", "-g", "/home/u/project Solid Craft/a.rs:12"]
        );
        // no `{}`: the path goes last; no line: line 1
        assert_eq!(open_cmd("nvim +{line}", p, ""), ["nvim", "+1", p]);
        // a path that holds `{line}` itself is not filled in
        assert_eq!(open_cmd("ed {}", "/t/{line}", "3"), ["ed", "/t/{line}"]);
    }

    #[test]
    fn remote_paths_are_never_stat() {
        for p in [
            "//host/share/x",
            "\\\\host\\share",
            "\\\\?\\UNC\\host\\s",
            "//?/C:/x",
        ] {
            assert!(remote(p), "{p}");
            assert!(!exists(p), "{p}");
        }
        #[cfg(unix)]
        for p in [
            "/net/host/x",
            "/Network/Servers/h",
            "/afs/cell/x",
            "/net",
            "/tmp/../net/host",
        ] {
            assert!(remote(p), "{p}");
            assert!(!exists(p), "{p}");
        }
        for p in [
            "/tmp/x",
            "src/main.rs",
            "/network-tools/a",
            "~/x",
            "/netx/a",
        ] {
            assert!(!remote(p), "{p}");
        }
        assert!(exists("src/sys.rs"));
        assert_eq!(share("//host/share/a/b").as_deref(), Some("host/share"));
        assert_eq!(share("/a"), None);
    }

    #[test]
    fn launchers_are_detected() {
        let l = |s: &str| launcher(std::path::Path::new(s));
        for p in [
            "setup.bat",
            "a/b/Run.EXE",
            "x.lnk",
            "y.url",
            "z.ps1",
            "c.cmd",
            "v.vbs",
            "w.js",
            "Foo.app",
            "go.command",
            "t.tool",
            "s.terminal",
            "n.desktop",
            "setup.exe.",
            "k.jar",
        ] {
            assert!(l(p), "{p}");
        }
        for p in [
            "src/main.rs",
            "README.md",
            "a.txt",
            "Makefile",
            "photo.png",
            "x.exe.txt",
        ] {
            assert!(!l(p), "{p}");
        }
        assert_eq!(l("tool.py"), cfg!(any(windows, target_os = "macos")));
    }

    #[cfg(unix)]
    #[test]
    fn exec_bit_counts_as_launcher() {
        use std::os::unix::fs::PermissionsExt;
        let d = crate::scratch::Scratch::new("runs");
        let f = d.join("plain");
        std::fs::write(&f, "x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!runs(&f));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(runs(&f));
        let k = d.join("notes.md");
        std::os::unix::fs::symlink(d.join("x.desktop"), &k).unwrap();
        std::fs::write(d.join("x.desktop"), "x").unwrap();
        assert!(runs(&k));
        assert!(!runs(d.path()));
    }

    #[cfg(not(windows))]
    #[test]
    fn reveal_uri_is_escaped() {
        assert_eq!(uri(b"/a b/c,d.sh"), "file:///a%20b/c%2Cd.sh");
        assert_eq!(uri("/ä".as_bytes()), "file:///%C3%A4");
    }

    #[test]
    fn clip_gets_utf16_with_bom() {
        assert_eq!(u16le("aé"), [0xff, 0xfe, b'a', 0, 0xe9, 0]);
    }
}
