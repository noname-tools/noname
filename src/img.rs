//! Images for the prompt: detects the type of pasted bytes, reads the clipboard on each platform,
//! turns file paths into attachments and shrinks images that are too large.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// Largest image size in bytes that is attached as it is; bigger images go through `shrink`.
pub const MAX: usize = 3_750_000;

/// Longest `ffmpeg` may take to scale an image down once.
const SHRINK: std::time::Duration = std::time::Duration::from_secs(20);

/// What was found on the clipboard.
pub enum Clip {
    /// Image data (PNG, JPEG, GIF or WebP bytes).
    Img(Vec<u8>),
    /// Paths of image files.
    Files(Vec<PathBuf>),
    /// Plain text.
    Text(String),
    /// The clipboard holds something that is neither text nor an image noname can read (Wayland).
    NoText,
    /// Nothing usable, or the clipboard tool failed or hung.
    Empty,
}

/// The image MIME type of `b` from its first bytes, or `None` when it is not PNG, JPEG, GIF or WebP.
///
/// ```
/// assert_eq!(noname::img::mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
/// assert_eq!(noname::img::mime(b"plain text"), None);
/// ```
pub fn mime(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF8") {
        Some("image/gif")
    } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The file extension for an image MIME type; unknown types give `png`.
///
/// ```
/// assert_eq!(noname::img::ext("image/webp"), "webp");
/// assert_eq!(noname::img::ext("image/other"), "png");
/// ```
pub fn ext(m: &str) -> &'static str {
    match m {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// Standard base64 with `=` padding.
///
/// ```
/// assert_eq!(noname::img::b64(b"Man"), "TWFu");
/// assert_eq!(noname::img::b64(b"Ma"), "TWE=");
/// ```
pub fn b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        o.push(T[(n >> 18) as usize & 63] as char);
        o.push(T[(n >> 12) as usize & 63] as char);
        o.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        o.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    o
}

fn unesc(s: &str) -> String {
    unesc2(s, cfg!(windows))
}

fn unesc2(s: &str, win: bool) -> String {
    if win {
        let t = s.replace('"', "");
        return match t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
            Some(x) => x.to_string(),
            None => t,
        };
    }
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(n) = it.next() {
                o.push(n);
            }
        } else {
            o.push(c);
        }
    }
    o
}

fn undec(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            o.push(v);
            i += 3;
            continue;
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn split(s: &str) -> Vec<String> {
    split2(s, cfg!(windows))
}

fn split2(s: &str, win: bool) -> Vec<String> {
    let mut v = vec![];
    let mut cur = String::new();
    let mut q: Option<char> = None;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match (q, c) {
            (Some(x), c) if c == x => q = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => q = Some(c),
            (None, '\\') if !win => {
                if let Some(n) = it.next() {
                    cur.push('\\');
                    cur.push(n);
                }
            }
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    v.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        v.push(cur);
    }
    v
}

fn norm(t: &str) -> PathBuf {
    let t = unesc(t);
    let t = match t.strip_prefix("file://") {
        Some(r) => undec(r.strip_prefix("localhost").unwrap_or(r)),
        None => t,
    };
    let t = match t.strip_prefix("~/") {
        Some(r) => format!("{}/{r}", crate::sys::home()),
        None => t,
    };
    PathBuf::from(t)
}

fn isimg(p: &Path) -> bool {
    let e = p
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") && p.is_file()
}

/// The image files named by `s`: one path or several, in the forms a terminal pastes them.
/// Returns an empty list unless every part is an existing image file.
pub fn paths(s: &str) -> Vec<PathBuf> {
    let s = s.trim();
    if s.is_empty() || s.len() > 8192 {
        return vec![];
    }
    let whole = norm(s);
    if isimg(&whole) {
        return vec![whole];
    }
    let v: Vec<PathBuf> = split(s).iter().map(|t| norm(t)).collect();
    if !v.is_empty() && v.iter().all(|p| isimg(p)) {
        v
    } else {
        vec![]
    }
}

/// Runs a clipboard tool and returns its output. A tool that hangs (a clipboard owner
/// that never answers) is killed after a few seconds, so a paste still ends.
fn out(c: &mut Command) -> Option<Vec<u8>> {
    // lint-allow(swallowed-error): the Err only says the tool hung and was killed, so there is no clipboard
    run(c).ok().flatten()
}

/// Reports a failed cleanup of a temp file or folder; one that is already gone is fine.
fn gone(p: &Path, r: std::io::Result<()>) {
    if let Err(e) = r
        && e.kind() != std::io::ErrorKind::NotFound
    {
        crate::report(format!(
            "a temporary file could not be removed: {}  ·  delete {} by hand",
            crate::sys::why(&e),
            p.display()
        ));
    }
}

/// `out`, but Err when the tool hung and was killed, so the caller can stop there
/// instead of asking the same stuck clipboard again.
fn run(c: &mut Command) -> Result<Option<Vec<u8>>, ()> {
    use std::io::Read;
    let Ok(mut ch) = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Ok(None);
    };
    let Some(mut so) = ch.stdout.take() else {
        return Ok(None);
    };
    // read on a thread so a large image cannot fill the pipe while we wait
    let rd = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = so.read_to_end(&mut b);
        b
    });
    // PowerShell with Windows Forms can take seconds to start cold
    let end = std::time::Instant::now()
        + std::time::Duration::from_secs(if cfg!(windows) { 8 } else { 3 });
    let st = loop {
        match ch.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(5))
            }
            _ => {
                let _ = ch.kill();
                let _ = ch.wait();
                HUNG.store(true, SeqCst);
                return Err(());
            }
        }
    };
    let b = rd.join().unwrap_or_default();
    Ok((st.success() && !b.is_empty()).then_some(b))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn pick(types: &str) -> Option<&'static str> {
    ["image/png", "image/jpeg", "image/webp", "image/gif"]
        .into_iter()
        .find(|t| types.lines().any(|l| l.trim() == *t))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn uris(b: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(b)
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("file://"))
        .map(norm)
        .filter(|p| isimg(p))
        .collect()
}

/// Reads the macOS clipboard (through `osascript`) and returns an image, image files, text or nothing.
#[cfg(target_os = "macos")]
pub fn clip() -> Clip {
    HUNG.store(false, SeqCst);
    let Ok(dir) = crate::sys::tmpdir("clip") else {
        return Clip::Empty;
    };
    let tmp = dir.join("clip.png");
    let p = tmp.to_string_lossy().replace('"', "");
    let sc = format!(
        "try\nset d to (the clipboard as «class PNGf»)\non error\nreturn \"none\"\nend try\nset f to open for access (POSIX file \"{p}\") with write permission\nset eof f to 0\nwrite d to f\nclose access f\nreturn \"ok\""
    );
    if let Some(o) = out(Command::new("osascript").args(["-e", &sc]))
        && String::from_utf8_lossy(&o).trim() == "ok"
        && let Ok(b) = std::fs::read(&tmp)
    {
        gone(&dir, std::fs::remove_dir_all(&dir));
        return Clip::Img(b);
    }
    gone(&dir, std::fs::remove_dir_all(&dir));
    match out(&mut Command::new("pbpaste")) {
        Some(b) => text(b),
        None => Clip::Empty,
    }
}

/// The clipboard for a right-click paste: like `clip`, and on Windows also text (there
/// the terminal pastes text on ctrl+v itself, so `clip` leaves text out).
pub fn clip_any() -> Clip {
    #[cfg(windows)]
    return clip_win(/* txt = */ true);
    #[cfg(not(windows))]
    return clip();
}

/// Reads the Windows clipboard and returns an image, image files, text or nothing.
#[cfg(windows)]
pub fn clip() -> Clip {
    HUNG.store(false, SeqCst);
    clip_win(/* txt = */ false)
}

#[cfg(windows)]
mod wclip {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    const CF_BITMAP: u32 = 2;
    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

    /// What the clipboard holds, checked without starting PowerShell.
    pub(super) enum Has {
        Rich,
        Text(String),
        Nothing,
    }

    pub(super) fn probe(txt: bool) -> Option<Has> {
        let png: Vec<u16> = "PNG\0".encode_utf16().collect();
        // SAFETY: the format name is a NUL-terminated UTF-16 string that lives through the call.
        let pf = unsafe { RegisterClipboardFormatW(png.as_ptr()) };
        let rich = [CF_DIB, CF_BITMAP, CF_HDROP, pf]
            .iter()
            // SAFETY: IsClipboardFormatAvailable only reads the clipboard state.
            .any(|&f| f != 0 && unsafe { IsClipboardFormatAvailable(f) } != 0);
        if rich {
            return Some(Has::Rich);
        }
        // SAFETY: as above.
        if !txt || unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 {
            return Some(Has::Nothing);
        }
        text().map(Has::Text)
    }

    fn text() -> Option<String> {
        let mut open = false;
        for _ in 0..10 {
            // SAFETY: a null owner window is allowed; the clipboard is closed again below.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                open = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !open {
            return None;
        }
        // SAFETY: the clipboard is open; the handle belongs to it and is only locked, read up to
        // its NUL terminator but never past the end of its block, and unlocked here, never freed.
        let s = unsafe {
            let h: HANDLE = GetClipboardData(CF_UNICODETEXT);
            let p = if h.is_null() {
                std::ptr::null_mut()
            } else {
                GlobalLock(h)
            } as *const u16;
            let s = if p.is_null() {
                None
            } else {
                // the program that put the text there may have left out the NUL
                let max = GlobalSize(h) / 2;
                let mut n = 0;
                while n < max && *p.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                GlobalUnlock(h);
                Some(s)
            };
            CloseClipboard();
            s
        };
        s.map(|t| t.replace("\r\n", "\n"))
    }
}

#[cfg(windows)]
fn clip_win(txt: bool) -> Clip {
    let Ok(dir) = crate::sys::tmpdir("clip") else {
        return Clip::Empty;
    };
    let c = clip_win_in(txt, &dir);
    gone(&dir, std::fs::remove_dir_all(&dir));
    c
}

#[cfg(windows)]
fn clip_win_in(txt: bool, dir: &Path) -> Clip {
    match wclip::probe(txt) {
        Some(wclip::Has::Nothing) => return Clip::Empty,
        Some(wclip::Has::Text(t)) => return text(t.into_bytes()),
        _ => {}
    }
    let tmp = dir.join("clip.png");
    // the path goes in through the environment: in a '…' string PowerShell also ends at ‘ ’ ‚ ‛
    let sc = [
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $i=[System.Windows.Forms.Clipboard]::GetImage(); if($i){$i.Save($env:NONAME_CLIP,[System.Drawing.Imaging.ImageFormat]::Png); 'ok'} else { $f=[System.Windows.Forms.Clipboard]::GetFileDropList(); if($f.Count){$f} ",
        if txt {
            "elseif([System.Windows.Forms.Clipboard]::ContainsText()){ 'text'; [System.Windows.Forms.Clipboard]::GetText() }"
        } else {
            ""
        },
        " }",
    ]
    .concat();
    let mut c = Command::new("powershell");
    c.args(["-NoProfile", "-STA", "-Command", &sc])
        .env("NONAME_CLIP", &tmp);
    crate::sys::guard(&mut c);
    if let Some(o) = out(&mut c) {
        let s = String::from_utf8_lossy(&o).trim().to_string();
        if s == "ok"
            && let Ok(b) = std::fs::read(&tmp)
        {
            return Clip::Img(b);
        }
        if txt {
            // 'text' on the first line, then the clipboard text as it was
            let raw = String::from_utf8_lossy(&o).into_owned();
            if let Some(t) = raw
                .strip_prefix("text\r\n")
                .or_else(|| raw.strip_prefix("text\n"))
            {
                let t = t
                    .strip_suffix("\r\n")
                    .or_else(|| t.strip_suffix('\n'))
                    .unwrap_or(t);
                return text(t.as_bytes().to_vec());
            }
        }
        let v: Vec<PathBuf> = s
            .lines()
            .map(|l| PathBuf::from(l.trim()))
            .filter(|p| isimg(p))
            .collect();
        if !v.is_empty() {
            return Clip::Files(v);
        }
    }
    Clip::Empty
}

/// Reads the clipboard through `wl-paste` or `xclip` and returns an image, image files, text or nothing.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn clip() -> Clip {
    HUNG.store(false, SeqCst);
    let wl = std::env::var_os("WAYLAND_DISPLAY").is_some()
        && crate::sys::which("wl-paste").is_some()
        && !crate::sys::xclip_first();
    if wl {
        return wl_clip(&|| Command::new("wl-paste"));
    }
    if crate::sys::which("xclip").is_some() {
        let Ok(ty) =
            run(Command::new("xclip").args(["-selection", "clipboard", "-t", "TARGETS", "-o"]))
        else {
            return Clip::Empty;
        };
        let ty = ty
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        if let Some(t) = pick(&ty)
            && let Some(b) =
                out(Command::new("xclip").args(["-selection", "clipboard", "-t", t, "-o"]))
        {
            return Clip::Img(b);
        }
        if ty.lines().any(|l| l.trim() == "text/uri-list")
            && let Some(b) = out(Command::new("xclip").args([
                "-selection",
                "clipboard",
                "-t",
                "text/uri-list",
                "-o",
            ]))
        {
            let v = uris(&b);
            if !v.is_empty() {
                return Clip::Files(v);
            }
        }
        return match out(Command::new("xclip").args(["-selection", "clipboard", "-o"])) {
            Some(b) => text(b),
            None => Clip::Empty,
        };
    }
    Clip::Empty
}

/// What a paste says when the result is [`Clip::NoText`].
pub(crate) const NO_TEXT: &str =
    "pasting did not work: the clipboard holds no text  ·  copy text and try again";

/// The type to ask `wl-paste` for to get text out of the listed `types`: plain UTF-8 first, then
/// the other names of plain text, then any other `text/` type. `None` when no type is text.
#[cfg(all(unix, not(target_os = "macos")))]
fn text_type(types: &str) -> Option<&str> {
    let rank = |t: &str| match t {
        "UTF8_STRING" => Some(1),
        "STRING" => Some(3),
        "TEXT" => Some(4),
        _ => {
            let t = t.to_ascii_lowercase();
            match t.as_str() {
                "text/plain;charset=utf-8" => Some(0),
                "text/plain" => Some(2),
                _ if t.starts_with("text/plain;") => Some(5),
                _ if t.starts_with("text/") => Some(6),
                _ => None,
            }
        }
    };
    types
        .lines()
        .map(str::trim)
        .filter_map(|t| rank(t).map(|r| (r, t)))
        .min_by_key(|x| x.0)
        .map(|x| x.1)
}

/// The Wayland clipboard, read through the `wl-paste` command that `wl_paste` makes.
#[cfg(all(unix, not(target_os = "macos")))]
fn wl_clip(wl_paste: &dyn Fn() -> Command) -> Clip {
    let Ok(ty) = run(wl_paste().arg("--list-types")) else {
        return Clip::Empty;
    };
    let ty = ty
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let read = |t: &str| run(wl_paste().args(["--no-newline", "--type", t]));
    if let Some(t) = pick(&ty) {
        match read(t) {
            Ok(Some(b)) => return Clip::Img(b),
            Ok(None) => {}
            Err(()) => return Clip::Empty,
        }
    }
    if ty.lines().any(|l| l.trim() == "text/uri-list") {
        match read("text/uri-list") {
            Ok(b) => {
                let v = b.map(|b| uris(&b)).unwrap_or_default();
                if !v.is_empty() {
                    return Clip::Files(v);
                }
            }
            Err(()) => return Clip::Empty,
        }
    }
    let Some(t) = text_type(&ty) else {
        return if ty.trim().is_empty() {
            Clip::Empty
        } else {
            Clip::NoText
        };
    };
    match read(t) {
        Ok(Some(b)) => text(b),
        _ => Clip::Empty,
    }
}

/// Set when a clipboard tool did not answer and was stopped.
static HUNG: AtomicBool = AtomicBool::new(false);

/// Why the last [`clip`] came back empty although the clipboard may hold something.
pub(crate) fn trouble() -> Option<&'static str> {
    #[cfg(all(unix, not(target_os = "macos")))]
    let tool = (std::env::var_os("WAYLAND_DISPLAY").is_some()
        && crate::sys::which("wl-paste").is_some())
        || crate::sys::which("xclip").is_some();
    #[cfg(any(windows, target_os = "macos"))]
    let tool = true;
    paste_trouble(tool, HUNG.swap(false, SeqCst))
}

fn paste_trouble(tool: bool, hung: bool) -> Option<&'static str> {
    if !tool {
        Some(
            "pasting did not work: wl-paste or xclip is not installed  ·  install wl-clipboard (Wayland) or xclip",
        )
    } else if hung {
        Some("pasting did not work: the clipboard tool did not answer  ·  try again")
    } else {
        None
    }
}

fn text(b: Vec<u8>) -> Clip {
    let s = String::from_utf8_lossy(&b).into_owned();
    if s.is_empty() {
        Clip::Empty
    } else {
        Clip::Text(s)
    }
}

/// Makes image bytes small enough to attach: returns them unchanged (with their MIME type) if they fit within `MAX`, else re-encodes them as JPEG with `ffmpeg` at smaller sizes.
///
/// # Errors
///
/// Returns `Err(0)` when the bytes are not a supported image, or `Err(size)` with the original size in bytes when `ffmpeg` is missing or no version fits.
pub fn shrink(b: Vec<u8>) -> Result<(Vec<u8>, &'static str), usize> {
    let Some(m) = mime(&b) else { return Err(0) };
    if b.len() <= MAX {
        return Ok((b, m));
    }
    let n = b.len();
    if crate::sys::which("ffmpeg").is_none() {
        return Err(n);
    }
    let Some(d) = pdir() else { return Err(n) };
    let src = d.join(format!("big.{}", ext(m)));
    if std::fs::write(&src, &b).is_err() {
        gone(&d, std::fs::remove_dir_all(&d));
        return Err(n);
    }
    let mut best = Err(n);
    for (px, q) in [(2400, "3"), (1800, "5"), (1200, "8")] {
        let dst = d.join("small.jpg");
        let vf = format!("scale='min({px},iw)':-2");
        let ok = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(&src)
            .args(["-vf", &vf, "-frames:v", "1", "-q:v", q])
            .arg(&dst)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_or(Some(false), |mut c| ended(&mut c, SHRINK));
        let Some(ok) = ok else { break };
        let r = if ok {
            match std::fs::read(&dst) {
                Ok(r) => Some(r),
                Err(e) => {
                    crate::report(format!(
                        "the image could not be made smaller: {}  ·  attach a smaller one",
                        crate::sys::why(&e)
                    ));
                    None
                }
            }
        } else {
            None
        };
        gone(&dst, std::fs::remove_file(&dst));
        if let Some(r) = r
            && r.len() <= MAX
        {
            best = Ok((r, "image/jpeg"));
            break;
        }
    }
    gone(&d, std::fs::remove_dir_all(&d));
    best
}

/// Whether `c` ended well within `wait`, or `None` when it hung and was killed.
fn ended(c: &mut std::process::Child, wait: std::time::Duration) -> Option<bool> {
    let end = std::time::Instant::now() + wait;
    loop {
        match c.try_wait() {
            Ok(Some(s)) => return Some(s.success()),
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(5))
            }
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return None;
            }
        }
    }
}

fn pdir() -> Option<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..8 {
        let r = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let d = std::env::temp_dir().join(format!("noname-{}-{r:016x}", std::process::id()));
        let b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let b = {
            let mut b = b;
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b
        };
        if b.create(&d).is_ok() {
            return Some(d);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_that_failed_is_not_an_empty_clipboard() {
        assert_eq!(paste_trouble(true, false), None);
        assert!(paste_trouble(false, false).is_some_and(|m| m.contains("not installed")));
        assert!(paste_trouble(true, true).is_some_and(|m| m.contains("did not answer")));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn offering(types: &str) -> Clip {
        wl_clip(&|| {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                r#"if [ "$1" = --list-types ]; then printf '%s' "$TYPES"; else printf 'got %s' "$*"; fi"#,
                "wl-paste",
            ])
            .env("TYPES", types);
            c
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_clipboard_without_a_text_type_is_not_read_as_text() {
        for types in [
            "image/bmp\n",
            "image/tiff\napplication/x-qt-image\n",
            "application/octet-stream\n",
            "TARGETS\nTIMESTAMP\n",
        ] {
            assert!(matches!(offering(types), Clip::NoText), "{types:?}");
        }
        assert!(matches!(offering(""), Clip::Empty));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn text_is_asked_for_by_its_type() {
        for (types, want) in [
            ("text/html\ntext/plain\n", "text/plain"),
            (
                "TEXT\nSTRING\nUTF8_STRING\ntext/plain;charset=UTF-8\n",
                "text/plain;charset=UTF-8",
            ),
            ("image/bmp\nSTRING\n", "STRING"),
            ("TEXT\n", "TEXT"),
            ("text/html\nUTF8_STRING\n", "UTF8_STRING"),
            ("text/plain;charset=utf-16\ntext/plain\n", "text/plain"),
            ("text/rtf\n", "text/rtf"),
        ] {
            assert_eq!(text_type(types), Some(want), "{types:?}");
            let got = format!("got --no-newline --type {want}");
            assert!(
                matches!(offering(types), Clip::Text(t) if t == got),
                "{types:?}"
            );
        }
        for types in ["", "image/png\n", "application/x-text\n", "COMPOUND_TEXT\n"] {
            assert_eq!(text_type(types), None, "{types:?}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn images_and_image_files_are_still_read() {
        assert!(matches!(
            offering("image/png\ntext/plain\n"),
            Clip::Img(b) if b == b"got --no-newline --type image/png"
        ));
        assert!(matches!(offering("text/uri-list\n"), Clip::Text(_)));
        let dir = crate::scratch::Scratch::new("wl-uris");
        let png = dir.join("a.png");
        std::fs::write(&png, "x").expect("the scratch folder is writable");
        let c = wl_clip(&|| {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                r#"if [ "$1" = --list-types ]; then echo text/uri-list; else echo "file://$PNG"; fi"#,
                "wl-paste",
            ])
            .env("PNG", &png);
            c
        });
        assert!(matches!(c, Clip::Files(v) if v == [png.clone()]));
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_tool_is_killed() {
        let run = |c: &str, ms| {
            let mut c = Command::new("sh").args(["-c", c]).spawn().unwrap();
            ended(&mut c, std::time::Duration::from_millis(ms))
        };
        assert_eq!(run("exit 0", 60_000), Some(true));
        assert_eq!(run("exit 1", 60_000), Some(false));
        assert_eq!(run("exec sleep 30", 50), None);
    }

    #[test]
    fn windows_paths_keep_backslashes() {
        assert_eq!(
            unesc2(r#""C:\Users\x\a b.png""#, true),
            r"C:\Users\x\a b.png"
        );
        assert_eq!(unesc2(r"'C:\it's\a.png'", true), r"C:\it's\a.png");
        assert_eq!(unesc2(r"/home/x/a\ b.png", false), "/home/x/a b.png");
        assert_eq!(
            split2(r#"C:\a\x.png "C:\b c\y.png""#, true),
            [r"C:\a\x.png", r"C:\b c\y.png"]
        );
        assert_eq!(
            split2(r"/a/x\ y.png /b.png", false)
                .iter()
                .map(|x| unesc2(x, false))
                .collect::<Vec<_>>(),
            ["/a/x y.png", "/b.png"]
        );
    }

    #[test]
    fn private_dir_is_fresh_and_closed() {
        let a = pdir();
        let b = pdir();
        assert!(a.is_some() && a != b);
        for d in [a, b].into_iter().flatten() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let m = std::fs::metadata(&d).map(|x| x.permissions().mode() & 0o777);
                assert_eq!(m.ok(), Some(0o700));
            }
            gone(&d, std::fs::remove_dir_all(&d));
        }
    }
}
