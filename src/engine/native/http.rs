//! HTTP through the system `curl`, like the self-updater, so noname needs no TLS stack.
//! URL and headers go to curl as a config on stdin, so API keys never show up in the process
//! list or on disk. The body goes through a file only the user can read, because curl caps a
//! config line at a few megabytes and a long session with images is bigger.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// The running request, so another thread can kill it to stop a turn.
pub(crate) type Running = Arc<Mutex<Option<Child>>>;

/// Starts the line curl writes after the answer with its HTTP status.
const MARK: &str = "noname-http-status: ";

/// A string as a double-quoted curl config value.
fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The curl config for one request; `body` is the file holding the request body.
pub(crate) fn config(
    url: &str,
    headers: &[(String, String)],
    body: Option<&std::path::Path>,
) -> String {
    let mut c = format!(
        "url = {}\nsilent\nshow-error\nno-buffer\nwrite-out = \"\\n{MARK}%{{http_code}}\\n\"\n",
        q(url)
    );
    for (k, v) in headers {
        c.push_str(&format!("header = {}\n", q(&format!("{k}: {v}"))));
    }
    if let Some(b) = body {
        c.push_str("header = \"Content-Type: application/json\"\n");
        c.push_str(&format!(
            "data-binary = {}\n",
            q(&format!("@{}", b.display()))
        ));
    }
    c
}

/// A request body on disk, readable only by the user and removed when dropped.
struct Body(PathBuf);

impl Body {
    fn new(v: &Value) -> Result<Body, String> {
        Body::new_in(&std::env::temp_dir(), v)
    }

    /// Writes the body to a new file in `dir`. The file must not exist yet, so a file or link
    /// another user placed under the expected name in a shared temp folder is never written.
    fn new_in(dir: &std::path::Path, v: &Value) -> Result<Body, String> {
        static N: AtomicU32 = AtomicU32::new(0);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        for _ in 0..1000 {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let p = dir.join(format!("noname-req-{}-{n}.json", std::process::id()));
            let mut f = match o.open(&p) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("request body {}: {e}", p.display())),
            };
            let b = Body(p);
            f.write_all(v.to_string().as_bytes())
                // lint-allow(flattened-error): the message is shown in the chat, which takes text
                .map_err(|e| format!("request body {}: {e}", b.0.display()))?;
            return Ok(b);
        }
        Err(format!(
            "request body: no free file name in {}",
            dir.display()
        ))
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        // lint-allow(drop-call-result): cleanup in drop has nowhere to report a failure
        let _ = std::fs::remove_file(&self.0);
    }
}

fn spawn(cfg: String) -> Result<Child, String> {
    let curl = crate::sys::systool("curl").ok_or("the native engine needs curl")?;
    let mut cmd = Command::new(curl);
    cmd.args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::engine::claude::guard_pub(&mut cmd);
    let mut ch = cmd
        .spawn()
        // lint-allow(flattened-error): the message is shown in the chat, which takes text
        .map_err(|e| format!("curl failed to start: {e}"))?;
    crate::engine::claude::track_child(&ch);
    let mut si = ch.stdin.take().ok_or("curl has no stdin")?;
    si.write_all(cfg.as_bytes())
        // lint-allow(flattened-error): the message is shown in the chat, which takes text
        .map_err(|e| format!("curl did not take the request: {e}"))?;
    Ok(ch)
}

/// Splits curl's output into the answer and the HTTP status written after it; 0 when the
/// status line is missing.
fn split_status(s: &str) -> (&str, u16) {
    match s.rfind(&format!("\n{MARK}")) {
        Some(i) => (
            &s[..i],
            // lint-allow(result-to-default): 0 is the documented "no status" that callers treat as no error status
            s[i + 1 + MARK.len()..].trim().parse().unwrap_or(0),
        ),
        None => (s, 0),
    }
}

fn finish(ch: &mut Child) -> Result<(), String> {
    crate::engine::claude::untrack_pid(ch.id() as i32);
    // lint-allow(flattened-error): the message is shown in the chat, which takes text
    let st = ch.wait().map_err(|e| format!("curl: {e}"))?;
    if st.success() {
        return Ok(());
    }
    let mut e = String::new();
    if let Some(er) = ch.stderr.as_mut() {
        let _ = er.read_to_string(&mut e);
    }
    Err(match e.trim() {
        "" => format!("request failed ({st})"),
        m => m.lines().last().unwrap_or(m).to_string(),
    })
}

/// POSTs `body`, calls `line` for every line of the answer as it streams in and returns the
/// HTTP status (0 when curl did not report one). `run` holds curl while it runs; killing it
/// ends the stream early, and so does `stop`.
///
/// # Errors
///
/// Returns why the request failed: no curl, no connection, a stop.
pub(crate) fn stream(
    url: &str,
    headers: &[(String, String)],
    body: &Value,
    run: &Running,
    stop: &AtomicBool,
    mut line: impl FnMut(&str),
) -> Result<u16, String> {
    let b = Body::new(body)?;
    let mut ch = spawn(config(url, headers, Some(&b.0)))?;
    let out = ch.stdout.take().ok_or("curl has no stdout")?;
    if let Ok(mut r) = run.lock() {
        *r = Some(ch);
    }
    // a stop that came while curl started found nothing to kill
    if stop.load(Ordering::Relaxed)
        && let Some(mut c) = run.lock().ok().and_then(|mut r| r.take())
    {
        crate::engine::claude::untrack_pid(c.id() as i32);
        crate::engine::claude::reap_pub(&mut c);
    }
    let mut status = 0;
    for l in crate::sys::lines(out) {
        match l.strip_prefix(MARK) {
            // lint-allow(result-to-default): 0 is the documented "no status"; the stream's own content still decides
            Some(c) => status = c.trim().parse().unwrap_or(0),
            None => line(&l),
        }
    }
    let ch = run.lock().ok().and_then(|mut r| r.take());
    match ch {
        Some(mut ch) => finish(&mut ch).map(|()| status),
        None => Err("stopped".into()),
    }
}

/// GETs `url` and returns the body.
///
/// # Errors
///
/// Returns why the request failed, an error status included.
pub(crate) fn get(url: &str, headers: &[(String, String)]) -> Result<String, String> {
    let mut ch = spawn(config(url, headers, None))?;
    let mut s = String::new();
    if let Some(o) = ch.stdout.as_mut() {
        o.read_to_string(&mut s)
            // lint-allow(flattened-error): the message is shown in the chat, which takes text
            .map_err(|e| format!("curl output: {e}"))?;
    }
    finish(&mut ch)?;
    let (b, status) = split_status(&s);
    if status >= 400 {
        return Err(format!("HTTP {status}: {}", super::super::one(b, 200)));
    }
    Ok(b.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_quotes_everything() {
        let c = config(
            "https://x/v1",
            &[("Authorization".into(), "Bearer a\"b".into())],
            Some(std::path::Path::new("/tmp/b.json")),
        );
        assert!(c.contains("url = \"https://x/v1\"\n"));
        assert!(c.contains("header = \"Authorization: Bearer a\\\"b\"\n"));
        assert!(c.contains("data-binary = \"@/tmp/b.json\"\n"));
        assert!(c.contains("write-out = \"\\nnoname-http-status: %{http_code}\\n\"\n"));
    }

    #[test]
    fn the_status_line_comes_off_the_answer() {
        assert_eq!(
            split_status("{\"data\":[]}\nnoname-http-status: 200\n"),
            ("{\"data\":[]}", 200)
        );
        assert_eq!(split_status("\nnoname-http-status: 401\n"), ("", 401));
        assert_eq!(split_status("no status"), ("no status", 0));
    }

    #[test]
    fn the_body_file_is_private_and_goes_away() {
        let b = Body::new(&serde_json::json!({"k": "secret"})).unwrap();
        let p = b.0.clone();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), r#"{"k":"secret"}"#);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(b);
        assert!(!p.exists());
    }

    #[test]
    fn the_body_file_never_reuses_an_existing_file() {
        let d = crate::scratch::Scratch::new("body");
        let pid = std::process::id();
        for n in 0..64 {
            std::fs::write(d.join(format!("noname-req-{pid}-{n}.json")), "theirs").unwrap();
        }
        let b = Body::new_in(d.path(), &serde_json::json!({"k": 1})).unwrap();
        assert_eq!(std::fs::read_to_string(&b.0).unwrap(), r#"{"k":1}"#);
        for n in 0..64 {
            let f = d.join(format!("noname-req-{pid}-{n}.json"));
            if f != b.0 {
                assert_eq!(std::fs::read_to_string(f).unwrap(), "theirs");
            }
        }
    }
}
