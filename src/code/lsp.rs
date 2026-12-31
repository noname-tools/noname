//! A small Language Server Protocol client for the code view: diagnostics, completion and
//! go to definition, with servers such as rust-analyzer, clangd, gopls or pyright found on `PATH`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

use super::buf::Pos;
use crate::sys::Pipe;

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sev {
    /// Drawn with a red underline; the code does not build.
    Error,
    /// Drawn with a yellow underline.
    Warn,
    /// Hints and information, drawn faintly.
    Info,
}

/// One diagnostic in a file, with positions as (line, character index).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diag {
    /// Start.
    pub a: Pos,
    /// End.
    pub b: Pos,
    /// Severity.
    pub sev: Sev,
    /// Message, first line only.
    pub msg: String,
}

/// One completion suggestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Text shown in the list.
    pub label: String,
    /// Short detail, such as a type.
    pub detail: String,
    /// Text that replaces the word before the cursor.
    pub text: String,
    /// Text the list is filtered by.
    pub filter: String,
    /// Key the server wants the list sorted by.
    pub sort: String,
    /// What `text` replaces instead of that word, when the server names it: the first column, and
    /// how many characters after the cursor.
    pub over: Option<(usize, usize)>,
}

/// What a server sent that the view has to act on.
#[derive(Debug)]
pub enum Event {
    /// New diagnostics for a file.
    Diags(PathBuf, Vec<Diag>),
    /// Completion suggestions for the request at this position, with that line as it was then.
    Items(PathBuf, Pos, String, Vec<Item>),
    /// Where a definition is, and the file and position that was asked about.
    Def(PathBuf, Pos, (PathBuf, Pos)),
    /// A status line message, such as the server failing.
    Note(String),
}

enum Req {
    Init,
    Complete(PathBuf, Pos, String),
    Def(PathBuf, Pos),
}

/// Command line of the language server for language `lang`, when one is installed.
pub fn server(lang: &str) -> Option<Vec<&'static str>> {
    let cands: &[&[&'static str]] = match lang {
        "rust" => &[&["rust-analyzer"]],
        "c" => &[&["clangd"]],
        "go" => &[&["gopls"]],
        "python" => &[
            &["pyright-langserver", "--stdio"],
            &["basedpyright-langserver", "--stdio"],
            &["pylsp"],
        ],
        "javascript" | "typescript" => &[&["typescript-language-server", "--stdio"]],
        "lua" => &[&["lua-language-server"]],
        "swift" => &[&["sourcekit-lsp"]],
        _ => &[],
    };
    cands
        .iter()
        .find(|c| crate::sys::which(c[0]).is_some())
        .map(|c| c.to_vec())
}

/// A file path as a `file://` URI.
pub fn uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    // the server of a network share is the host part of the URI
    let s = match s.strip_prefix("//") {
        Some(share) => share.to_string(),
        None if s.starts_with('/') => s,
        None => format!("/{s}"),
    };
    let mut o = String::from("file://");
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b) {
            o.push(char::from(b));
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// The path of a `file://` URI.
pub fn path(u: &str) -> Option<PathBuf> {
    let s = u.strip_prefix("file://")?;
    let mut b = Vec::new();
    let raw = s.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(x) = u8::from_str_radix(h, 16)
        {
            b.push(x);
            i += 3;
            continue;
        }
        b.push(raw[i]);
        i += 1;
    }
    let s = String::from_utf8(b).ok()?;
    if cfg!(windows) {
        return Some(PathBuf::from(if s.starts_with('/') {
            s.trim_start_matches('/').to_string()
        } else {
            format!("//{s}")
        }));
    }
    Some(PathBuf::from(s))
}

/// UTF-16 offset of character index `x` in `s`.
pub fn u16col(s: &str, x: usize) -> usize {
    s.chars().take(x).map(char::len_utf16).sum()
}

/// Character index of UTF-16 offset `u` in `s`.
pub fn charcol(s: &str, u: usize) -> usize {
    let mut n = 0;
    for (i, c) in s.chars().enumerate() {
        if n >= u {
            return i;
        }
        n += c.len_utf16();
    }
    s.chars().count()
}

/// A running language server.
pub struct Lsp {
    child: Child,
    inp: Pipe,
    rx: Receiver<Value>,
    id: i64,
    reqs: HashMap<i64, Req>,
    ready: bool,
    queue: Vec<Value>,
    ver: HashMap<PathBuf, i64>,
    /// Lines of each open file as last sent, to turn UTF-16 positions back into character indexes.
    lines: HashMap<PathBuf, Vec<String>>,
    err: std::sync::Arc<std::sync::Mutex<String>>,
}

/// Whether server `cmd` may run code chosen by the project, so it only starts in trusted folders.
/// Nearly all do: rust-analyzer runs `cargo metadata` (which follows the project's toolchain file and
/// cargo config) and build scripts, pyright and pylsp run the project's Python interpreter,
/// typescript-language-server loads the project's tsserver. clangd only reads files.
pub fn needs_trust(cmd: &str) -> bool {
    cmd != "clangd"
}

fn trust_file() -> String {
    crate::sys::cfgfile("trusted")
}

/// Whether the folder `root` was trusted with [`trust`].
pub fn trusted(root: &Path) -> bool {
    std::fs::read_to_string(trust_file()).is_ok_and(|s| s.lines().any(|l| names(l, root)))
}

/// Whether line `l` of the trust list is the folder `root`. Older versions wrote Windows folders
/// with the prefix of resolved paths.
fn names(l: &str, root: &Path) -> bool {
    crate::sys::unverbatim(l.into()) == root
}

/// Forgets that the folder `root` was trusted.
///
/// # Errors
///
/// Fails when the list of trusted folders cannot be read or written.
pub fn untrust(root: &Path) -> std::io::Result<()> {
    let f = trust_file();
    let s = match std::fs::read_to_string(&f) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let keep: String = s
        .lines()
        .filter(|l| !names(l, root))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(f, keep)
}

/// Remembers that language servers may run the code of the project at `root`.
///
/// # Errors
///
/// Fails when the list of trusted folders cannot be written.
pub fn trust(root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(crate::sys::cfgdir())?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(trust_file())?;
    writeln!(f, "{}", root.display())
}

fn frame(v: &Value) -> Vec<u8> {
    let b = v.to_string();
    let mut o = format!("Content-Length: {}\r\n\r\n", b.len()).into_bytes();
    o.extend_from_slice(b.as_bytes());
    o
}

const QUIT_GRACE: Duration = if cfg!(unix) {
    Duration::from_secs(1)
} else {
    Duration::ZERO
};
const MAXMSG: usize = 64 << 20;
const MAXHEAD: u64 = 8192;

/// Reads one framed message body, `None` when the stream ends, breaks or announces too much.
fn readmsg(r: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.by_ref().take(MAXHEAD).read_line(&mut h).ok()? == 0 || !h.ends_with('\n') {
            return None;
        }
        let h = h.trim();
        if h.is_empty() {
            break;
        }
        if let Some(n) = h.strip_prefix("Content-Length:") {
            len = n.trim().parse().ok().filter(|&n| n <= MAXMSG)?;
        }
    }
    let mut b = vec![0u8; len];
    r.read_exact(&mut b).ok()?;
    Some(b)
}

fn reader(out: impl Read + Send + 'static, tx: std::sync::mpsc::Sender<Value>) {
    std::thread::spawn(move || {
        let mut r = BufReader::new(out);
        while let Some(b) = readmsg(&mut r) {
            if let Ok(v) = serde_json::from_slice::<Value>(&b)
                && tx.send(v).is_err()
            {
                return;
            }
        }
    });
}

/// The command line `cmd` with its program looked up as `which` does: npm installs servers as
/// `.cmd` files on Windows, which a bare name does not find.
fn program(cmd: &[&str]) -> Command {
    let mut c = Command::new(crate::sys::bin(cmd[0]));
    c.args(&cmd[1..]);
    c
}

impl Lsp {
    /// Starts the server `cmd` for the project at `root` and sends `initialize`.
    ///
    /// # Errors
    ///
    /// Fails when the server cannot be started.
    pub fn start(cmd: &[&str], root: &Path) -> std::io::Result<Lsp> {
        let mut c = program(cmd);
        c.current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = crate::sys::guard(&mut c).spawn()?;
        crate::engine::claude::track_child(&child);
        let inp = child
            .stdin
            .take()
            .map(Pipe::new)
            .ok_or_else(|| std::io::Error::other("no stdin"))?;
        let out = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        let err = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        if let Some(e) = child.stderr.take() {
            let last = err.clone();
            std::thread::spawn(move || {
                for l in BufReader::new(e).lines().map_while(Result::ok) {
                    if !l.trim().is_empty()
                        && let Ok(mut g) = last.lock()
                    {
                        *g = l;
                    }
                }
            });
        }
        let (tx, rx) = channel();
        reader(out, tx);
        let mut l = Lsp {
            child,
            inp,
            rx,
            id: 0,
            reqs: HashMap::new(),
            ready: false,
            queue: Vec::new(),
            ver: HashMap::new(),
            lines: HashMap::new(),
            err,
        };
        let caps = json!({
            "general": {"positionEncodings": ["utf-16"]},
            "textDocument": {
                "synchronization": {"didSave": true},
                "publishDiagnostics": {"relatedInformation": false},
                "completion": {"completionItem": {"snippetSupport": false}},
                "definition": {"linkSupport": true}
            },
            "window": {"workDoneProgress": false}
        });
        l.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": uri(root),
                "workspaceFolders": [{"uri": uri(root), "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()}],
                "capabilities": caps,
            }),
            Req::Init,
        )?;
        Ok(l)
    }

    fn write(&mut self, v: &Value) -> std::io::Result<()> {
        self.inp.write_all(&frame(v))?;
        self.inp.flush()
    }

    fn request(&mut self, m: &str, p: Value, r: Req) -> std::io::Result<()> {
        self.id += 1;
        self.reqs.insert(self.id, r);
        let v = json!({"jsonrpc": "2.0", "id": self.id, "method": m, "params": p});
        self.write(&v)
    }

    fn notify(&mut self, m: &str, p: Value) -> std::io::Result<()> {
        let v = json!({"jsonrpc": "2.0", "method": m, "params": p});
        if self.ready {
            self.write(&v)
        } else {
            self.queue.push(v);
            Ok(())
        }
    }

    /// Tells the server about an opened file or sends its new full text.
    ///
    /// # Errors
    ///
    /// Fails when the server's input is closed.
    pub fn sync(&mut self, p: &Path, lang: &str, l: &[String]) -> std::io::Result<()> {
        let text = l.join("\n");
        self.lines.insert(p.to_path_buf(), l.to_vec());
        let id = lang_id(p, lang);
        match self.ver.get_mut(p) {
            Some(v) => {
                *v += 1;
                let v = *v;
                self.notify(
                    "textDocument/didChange",
                    json!({"textDocument": {"uri": uri(p), "version": v}, "contentChanges": [{"text": text}]}),
                )
            }
            None => {
                self.ver.insert(p.to_path_buf(), 1);
                self.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {"uri": uri(p), "languageId": id, "version": 1, "text": text}}),
                )
            }
        }
    }

    /// Tells the server a file was saved.
    ///
    /// # Errors
    ///
    /// Fails when the server's input is closed.
    pub fn saved(&mut self, p: &Path) -> std::io::Result<()> {
        if !self.ver.contains_key(p) {
            return Ok(());
        }
        self.notify(
            "textDocument/didSave",
            json!({"textDocument": {"uri": uri(p)}}),
        )
    }

    /// Tells the server a file was closed.
    ///
    /// # Errors
    ///
    /// Fails when the server's input is closed.
    pub fn close(&mut self, p: &Path) -> std::io::Result<()> {
        if self.ver.remove(p).is_none() {
            return Ok(());
        }
        self.lines.remove(p);
        self.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri(p)}}),
        )
    }

    fn pos(&self, p: &Path, at: Pos) -> Value {
        let u = self
            .lines
            .get(p)
            .and_then(|l| l.get(at.0))
            .map_or(at.1, |s| u16col(s, at.1));
        json!({"line": at.0, "character": u})
    }

    fn unpos(&self, p: &Path, v: &Value) -> Pos {
        let y = v["line"]
            .as_u64()
            .map_or(0, |x| usize::try_from(x).unwrap_or(0));
        let c = v["character"]
            .as_u64()
            .map_or(0, |x| usize::try_from(x).unwrap_or(0));
        let x = self
            .lines
            .get(p)
            .and_then(|l| l.get(y))
            .map_or(c, |s| charcol(s, c));
        (y, x)
    }

    /// Asks for completions at `at` in file `p`.
    ///
    /// # Errors
    ///
    /// Fails when the server's input is closed.
    pub fn complete(&mut self, p: &Path, at: Pos) -> std::io::Result<()> {
        if !self.ready {
            return Ok(());
        }
        // a server can only complete in a file it was sent
        let Some(line) = self.lines.get(p).and_then(|l| l.get(at.0)).cloned() else {
            return Ok(());
        };
        let ps = json!({"textDocument": {"uri": uri(p)}, "position": self.pos(p, at)});
        self.request(
            "textDocument/completion",
            ps,
            Req::Complete(p.to_path_buf(), at, line),
        )
    }

    /// Asks where the symbol at `at` in file `p` is defined.
    ///
    /// # Errors
    ///
    /// Fails when the server's input is closed.
    pub fn definition(&mut self, p: &Path, at: Pos) -> std::io::Result<()> {
        if !self.ready {
            return Ok(());
        }
        let ps = json!({"textDocument": {"uri": uri(p)}, "position": self.pos(p, at)});
        self.request("textDocument/definition", ps, Req::Def(p.to_path_buf(), at))
    }

    /// Handles everything the server sent since the last call.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut ev = Vec::new();
        while let Ok(v) = self.rx.try_recv() {
            if let Some(e) = self.handle(&v) {
                ev.push(e);
            }
        }
        if self.inp.stuck() {
            ev.push(Event::Note(
                "language server stopped: it does not read any more".into(),
            ));
        } else if crate::engine::claude::exited(&mut self.child) {
            #[cfg(unix)]
            crate::engine::claude::reap_pub(&mut self.child);
            if let Ok(Some(s)) = self.child.try_wait() {
                let why = self.err.lock().map(|g| g.clone()).unwrap_or_default();
                let why = if why.is_empty() { s.to_string() } else { why };
                ev.push(Event::Note(format!("language server stopped: {why}")));
            }
        }
        ev
    }

    /// Whether the server has exited or stopped reading, so it has to be dropped.
    pub fn dead(&mut self) -> bool {
        self.inp.stuck() || crate::engine::claude::exited(&mut self.child)
    }

    /// Sends `shutdown` and `exit`, on which a server also ends what it started outside its process
    /// group, as rust-analyzer does with `cargo check`.
    #[cfg(unix)]
    fn ask_to_quit(&mut self) {
        self.id += 1;
        for v in [
            json!({"jsonrpc": "2.0", "id": self.id, "method": "shutdown"}),
            json!({"jsonrpc": "2.0", "method": "exit"}),
        ] {
            if self.write(&v).is_err() {
                return;
            }
        }
    }

    fn handle(&mut self, v: &Value) -> Option<Event> {
        let method = v["method"].as_str();
        if let (Some(m), Some(id)) = (method, v.get("id")) {
            let result = if m == "workspace/configuration" {
                let n = v["params"]["items"].as_array().map_or(0, Vec::len);
                Value::Array(vec![Value::Null; n])
            } else {
                Value::Null
            };
            let r = json!({"jsonrpc": "2.0", "id": id, "result": result});
            if let Err(e) = self.write(&r) {
                return Some(Event::Note(format!(
                    "language server: {}",
                    crate::sys::why(&e)
                )));
            }
            return None;
        }
        if method == Some("textDocument/publishDiagnostics") {
            let p = path(v["params"]["uri"].as_str()?)?;
            let ds = v["params"]["diagnostics"]
                .as_array()?
                .iter()
                .map(|d| Diag {
                    a: self.unpos(&p, &d["range"]["start"]),
                    b: self.unpos(&p, &d["range"]["end"]),
                    sev: match d["severity"].as_u64() {
                        Some(1) => Sev::Error,
                        Some(2) => Sev::Warn,
                        _ => Sev::Info,
                    },
                    msg: d["message"]
                        .as_str()
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_string(),
                })
                .collect();
            return Some(Event::Diags(p, ds));
        }
        let id = v["id"].as_i64()?;
        let req = self.reqs.remove(&id)?;
        if let Some(e) = v.get("error") {
            if matches!(req, Req::Init) {
                return Some(Event::Note(format!(
                    "language server: {}",
                    e["message"].as_str().unwrap_or("initialize failed")
                )));
            }
            return None;
        }
        let r = &v["result"];
        match req {
            Req::Init => {
                self.ready = true;
                let init = json!({"jsonrpc": "2.0", "method": "initialized", "params": {}});
                let mut q = std::mem::take(&mut self.queue);
                q.insert(0, init);
                for m in q {
                    if let Err(e) = self.write(&m) {
                        return Some(Event::Note(format!(
                            "language server: {}",
                            crate::sys::why(&e)
                        )));
                    }
                }
                None
            }
            Req::Complete(p, at, line) => {
                let arr = r["items"].as_array().or_else(|| r.as_array())?;
                let items = arr
                    .iter()
                    .take(400)
                    .map(|it| {
                        let label = it["label"].as_str().unwrap_or("").to_string();
                        let text = it["textEdit"]["newText"]
                            .as_str()
                            .or_else(|| it["insertText"].as_str())
                            .unwrap_or(&label)
                            // the buffer keeps its own line ends
                            .replace("\r\n", "\n");
                        let r = &it["textEdit"]["range"];
                        let (a, b) = (self.unpos(&p, &r["start"]), self.unpos(&p, &r["end"]));
                        let ok = r.is_object() && (a.0, b.0) == (at.0, at.0);
                        Item {
                            over: (ok && a.1 <= at.1 && at.1 <= b.1).then(|| (a.1, b.1 - at.1)),
                            filter: it["filterText"].as_str().unwrap_or(&label).to_string(),
                            detail: it["detail"]
                                .as_str()
                                .unwrap_or("")
                                .lines()
                                .next()
                                .unwrap_or("")
                                .to_string(),
                            sort: it["sortText"].as_str().unwrap_or(&label).to_string(),
                            text,
                            label,
                        }
                    })
                    .collect();
                Some(Event::Items(p, at, line, items))
            }
            Req::Def(from, was) => {
                let loc = if r.is_array() {
                    r.get(0)
                } else {
                    Some(r).filter(|r| !r.is_null())
                };
                let Some(loc) = loc else {
                    return Some(Event::Note("no definition found".into()));
                };
                let u = loc["targetUri"].as_str().or_else(|| loc["uri"].as_str())?;
                let rng = if loc.get("targetSelectionRange").is_some() {
                    &loc["targetSelectionRange"]
                } else {
                    &loc["range"]
                };
                let p = path(u)?;
                let at = self.unpos(&p, &rng["start"]);
                Some(Event::Def(p, at, (from, was)))
            }
        }
    }
}

impl Drop for Lsp {
    fn drop(&mut self) {
        #[cfg(unix)]
        self.ask_to_quit();
        crate::engine::claude::bury_after(&mut self.child, QUIT_GRACE, || ());
    }
}

fn lang_id(p: &Path, lang: &str) -> String {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    match (lang, ext) {
        ("c", "cc" | "cpp" | "cxx" | "hpp" | "hh") => "cpp".into(),
        ("typescript", "tsx") => "typescriptreact".into(),
        ("javascript", "jsx") => "javascriptreact".into(),
        _ => lang.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let (raw, want) = if cfg!(windows) {
            (
                "C:\\me\\my project\\a#b.rs",
                "file:///C:/me/my%20project/a%23b.rs",
            )
        } else {
            (
                "/home/me/my project/a#b.rs",
                "file:///home/me/my%20project/a%23b.rs",
            )
        };
        let p = Path::new(raw);
        let u = uri(p);
        assert_eq!(u, want);
        assert_eq!(path(&u).unwrap(), p);
    }

    #[test]
    fn a_server_starts_from_the_path_which_found() {
        let sh = if cfg!(windows) { "cmd" } else { "sh" };
        let c = program(&[sh, "--stdio"]);
        assert!(Path::new(c.get_program()).is_absolute());
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["--stdio"]);
    }

    #[test]
    fn a_network_share_is_the_host_of_its_uri() {
        let u = uri(Path::new(r"\\srv\share\a b.rs"));
        assert_eq!(u, "file://srv/share/a%20b.rs");
        if cfg!(windows) {
            assert_eq!(path(&u).unwrap(), Path::new(r"\\srv\share\a b.rs"));
        }
    }

    #[test]
    fn folders_trusted_with_the_windows_prefix_stay_trusted() {
        assert!(names(r"\\?\C:\me\p", Path::new(r"C:\me\p")));
        assert!(names("/home/me/p", Path::new("/home/me/p")));
        assert!(!names("/home/me/p", Path::new("/home/me/q")));
    }

    #[test]
    fn utf16_columns() {
        assert_eq!(u16col("a😀b", 2), 3);
        assert_eq!(charcol("a😀b", 3), 2);
        assert_eq!(charcol("ab", 9), 2);
    }

    #[test]
    fn only_clangd_runs_in_untrusted_folders() {
        assert!(!needs_trust("clangd"));
        for c in [
            "rust-analyzer",
            "pyright-langserver",
            "pylsp",
            "typescript-language-server",
            "gopls",
        ] {
            assert!(needs_trust(c), "{c}");
        }
    }

    #[test]
    fn frames_messages() {
        let f = frame(&json!({"a": 1}));
        assert_eq!(f, b"Content-Length: 7\r\n\r\n{\"a\":1}");
    }

    /// A server that knows the file `x` with the line `t`, and the sender of its messages.
    fn fake(t: &str) -> (Lsp, std::sync::mpsc::Sender<Value>, PathBuf) {
        let x = PathBuf::from(if cfg!(windows) { "C:\\x.rs" } else { "/x.rs" });
        let (tx, rx) = channel();
        let mut child = Command::new(if cfg!(windows) { "cmd" } else { "cat" })
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("the program is there");
        let inp = Pipe::new(child.stdin.take().expect("its input is piped"));
        let l = Lsp {
            child,
            inp,
            rx,
            id: 0,
            reqs: HashMap::new(),
            ready: true,
            queue: Vec::new(),
            ver: HashMap::new(),
            lines: HashMap::from([(x.clone(), vec![t.into()])]),
            err: Default::default(),
        };
        (l, tx, x)
    }

    #[test]
    fn completions_name_what_they_replace() {
        let (mut l, tx, x) = fake("😀obj.ab");
        l.complete(&x, (0, 5)).unwrap();
        let item = |a: Value, b: Value| json!({"label": "x", "textEdit": {"newText": "x", "range": {"start": a, "end": b}}});
        let at = |y: u32, c: u32| json!({"line": y, "character": c});
        tx.send(json!({"id": l.id, "result": [
            item(at(0, 5), at(0, 8)),
            item(at(0, 6), at(0, 6)),
            // neither of these holds the cursor, and the last one names no range
            item(at(0, 7), at(0, 8)),
            item(at(1, 0), at(1, 2)),
            {"label": "x"},
        ]}))
        .unwrap();
        let ev = l.poll();
        let [Event::Items(p, pos, _, v)] = &ev[..] else {
            panic!("no completions: {ev:?}");
        };
        assert_eq!((p, *pos), (&x, (0, 5)));
        let over: Vec<_> = v.iter().map(|i| i.over).collect();
        assert_eq!(over, [Some((4, 2)), Some((5, 0)), None, None, None]);
    }

    #[test]
    fn completion_text_carries_no_carriage_returns() {
        let (mut l, tx, x) = fake("a");
        l.complete(&x, (0, 1)).unwrap();
        tx.send(json!({"id": l.id, "result": [{"label": "a", "insertText": "a {\r\n}"}]}))
            .unwrap();
        let ev = l.poll();
        let [Event::Items(_, _, _, v)] = &ev[..] else {
            panic!("no completions: {ev:?}");
        };
        assert_eq!(v[0].text, "a {\n}");
    }

    #[test]
    fn parses_diagnostics_and_answers_server_requests() {
        let (mut l, tx, x) = fake("a😀bad");
        tx.send(
            json!({"method": "workspace/configuration", "id": 5, "params": {"items": [{"section": "rust-analyzer"}, {}]}}),
        )
        .unwrap();
        tx.send(json!({"method": "textDocument/publishDiagnostics", "params": {"uri": uri(&x), "diagnostics": [
            {"range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}}, "severity": 1, "message": "bad thing\nmore"}
        ]}}))
        .unwrap();
        let ev = l.poll();
        assert_eq!(ev.len(), 1);
        let Event::Diags(p, d) = &ev[0] else {
            panic!("no diagnostics");
        };
        assert_eq!(p, &x);
        assert_eq!(
            d[0],
            Diag {
                a: (0, 2),
                b: (0, 5),
                sev: Sev::Error,
                msg: "bad thing".into()
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_does_not_read_holds_nothing_up() {
        let t = std::time::Instant::now();
        let mut l = Lsp::start(&["sleep", "60"], Path::new("/")).unwrap();
        l.ready = true;
        let text = vec!["x".repeat(1 << 20)];
        l.sync(Path::new("/x.rs"), "rust", &text).unwrap();
        l.sync(Path::new("/x.rs"), "rust", &text).unwrap();
        assert!(!l.dead());
        drop(l);
        assert!(t.elapsed().as_secs() < 30, "{:?}", t.elapsed());
    }

    #[test]
    fn a_stuck_server_is_ended_and_said_so() {
        let (mut l, _tx, _x) = fake("x");
        l.inp = Pipe::hung();
        let ev = l.poll();
        assert!(
            matches!(&ev[..], [Event::Note(m)] if m.contains("does not read")),
            "{ev:?}"
        );
        assert!(l.dead());
    }

    /// A server run by `sh`, and the process whose id its script wrote to the file `kid`.
    #[cfg(unix)]
    fn with_child(script: &str) -> (crate::scratch::Scratch, Lsp, i32) {
        let s = crate::scratch::Scratch::new("lsp");
        let l = Lsp::start(&["sh", "-c", script], s.path()).unwrap();
        let t = std::time::Instant::now();
        loop {
            let kid = std::fs::read_to_string(s.join("kid")).unwrap_or_default();
            if let Some(kid) = kid.strip_suffix('\n') {
                return (s, l, kid.parse().unwrap());
            }
            assert!(t.elapsed().as_secs() < 30, "the server started no child");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn ends(id: i32) -> bool {
        let t = std::time::Instant::now();
        while crate::sys::alive(id) && t.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        !crate::sys::alive(id)
    }

    #[cfg(unix)]
    fn pid(l: &Lsp) -> i32 {
        i32::try_from(l.child.id()).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_server_ends_its_group_and_waits_for_it() {
        for script in [
            "sleep 60 & echo $! > kid; wait",
            "trap '' TERM; sleep 60 & echo $! > kid; wait",
        ] {
            let (_s, l, kid) = with_child(script);
            let server = pid(&l);
            let t = std::time::Instant::now();
            drop(l);
            assert!(
                t.elapsed() < std::time::Duration::from_millis(500),
                "{script}: the window waited {:?}",
                t.elapsed()
            );
            crate::engine::claude::buried();
            assert!(ends(kid), "{script}: the child runs on");
            assert!(!crate::sys::alive(server), "{script}: nobody waited");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_exited_by_itself_leaves_no_child_behind() {
        let (_s, mut l, kid) = with_child("sleep 60 & echo $! > kid; exit 3");
        let server = pid(&l);
        let t = std::time::Instant::now();
        let mut ev = Vec::new();
        while ev.is_empty() && t.elapsed().as_secs() < 30 {
            ev = l.poll();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            matches!(&ev[..], [Event::Note(m)] if m.ends_with("exit status: 3")),
            "{ev:?}"
        );
        assert!(l.dead());
        assert!(ends(kid), "the child runs on");
        assert!(!crate::sys::alive(server), "nobody waited");
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_server_takes_its_child_with_it() {
        let (_s, mut l, kid) = with_child("sleep 60 & echo $! > kid; wait");
        let server = pid(&l);
        l.inp = Pipe::hung();
        l.poll();
        assert!(l.dead());
        drop(l);
        crate::engine::claude::buried();
        assert!(ends(kid), "the child runs on");
        assert!(!crate::sys::alive(server), "nobody waited");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_server_is_asked_to_end_so_it_can_stop_what_left_its_group() {
        let (_s, l, kid) = with_child(
            r#"setsid sleep 60 >/dev/null 2>&1 & echo $! > kid
            case $(cat) in *'"method":"shutdown"'*'"method":"exit"'*) kill $! ;; esac"#,
        );
        drop(l);
        crate::engine::claude::buried();
        let ended = ends(kid);
        crate::sys::kill(kid);
        assert!(ended, "the server was not asked to end");
    }

    #[test]
    fn odd_uris_do_not_panic() {
        let p = |s: &str| Some(PathBuf::from(if cfg!(windows) { &s[1..] } else { s }));
        assert_eq!(path("file:///%\u{20ac}"), p("/%\u{20ac}"));
        assert_eq!(path("file:///a%20b"), p("/a b"));
        assert_eq!(path("file:///a%2"), p("/a%2"));
    }

    #[test]
    fn frames_are_capped() {
        let mut ok: &[u8] = b"Content-Length: 2\r\n\r\n{}";
        assert_eq!(readmsg(&mut ok), Some(b"{}".to_vec()));
        let mut big: &[u8] = b"Content-Length: 100000000000\r\n\r\n";
        assert_eq!(readmsg(&mut big), None);
        let long = vec![b'x'; 100_000];
        assert_eq!(readmsg(&mut &long[..]), None);
    }
}
