//! HTTP through the system `curl`, like the self-updater, so noname needs no TLS stack.
//! URL, headers and body go to curl on stdin, so neither API keys nor the conversation ever show
//! up in the process list or on disk. The body follows the config: curl reads the config line by
//! line, and its last line makes curl take the rest of stdin as the body.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// The running request, so another thread can kill it to stop a turn.
pub(crate) type Running = Arc<Mutex<Option<Child>>>;

/// Starts the line curl writes after the answer with its HTTP status.
pub(crate) const MARK: &str = "noname-http-status: ";

/// A string as a double-quoted curl config value.
fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// What curl reads on stdin for one request: its config, then `body` if there is one.
pub(crate) fn config(url: &str, headers: &[(String, String)], body: Option<&str>) -> String {
    let mut c = format!(
        "url = {}\nsilent\nshow-error\nno-buffer\nwrite-out = \"\\n{MARK}%{{http_code}}\\n\"\n",
        q(url)
    );
    for (k, v) in headers {
        c.push_str(&format!("header = {}\n", q(&format!("{k}: {v}"))));
    }
    if let Some(b) = body {
        c.push_str("header = \"Content-Type: application/json\"\n");
        // a config line has a size limit, which a long session with images exceeds
        c.push_str("data-binary = \"@-\"\n");
        c.push_str(b);
    }
    c
}

/// Starts curl on the config `cfg`, tracked so it ends with noname.
pub(crate) fn spawn(cfg: String) -> Result<Child, String> {
    let curl = crate::sys::systool("curl").ok_or("the native engine needs curl")?;
    let mut cmd = Command::new(curl);
    cmd.args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::proc::guard(&mut cmd);
    let mut ch = cmd
        .spawn()
        .map_err(|e| format!("curl failed to start: {}", crate::sys::why(&e)))?;
    crate::proc::track_child(&ch);
    let mut si = ch.stdin.take().ok_or("curl has no stdin")?;
    si.write_all(cfg.as_bytes())
        .map_err(|e| format!("curl did not take the request: {}", crate::sys::why(&e)))?;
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

/// Waits for the curl `ch` and says why it failed, when it did.
pub(crate) fn finish(ch: &mut Child) -> Result<(), String> {
    crate::proc::untrack_pid(ch.id() as i32);
    // lint-allow(flattened-error): the message is shown in the chat, which takes text
    let st = ch.wait().map_err(|e| format!("curl: {e}"))?;
    if st.success() {
        return Ok(());
    }
    let mut e = String::new();
    if let Some(er) = ch.stderr.as_mut() {
        let _ = er.read_to_string(&mut e);
    }
    Err(match st.code().and_then(unreachable) {
        Some(m) => m.into(),
        None => match e.trim() {
            "" => format!("request failed ({st})"),
            m => m.lines().last().unwrap_or(m).to_string(),
        },
    })
}

/// curl's exit codes for "no connection", in plain words.
fn unreachable(code: i32) -> Option<&'static str> {
    match code {
        6 => {
            Some("the server's address was not found  ·  check your internet and the provider url")
        }
        7 => Some("no connection to the server  ·  check that it runs and your internet works"),
        28 => Some("the server did not answer in time  ·  send the message again"),
        35 => Some("no secure connection to the server  ·  check the provider url (https)"),
        _ => None,
    }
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
    let mut ch = spawn(config(url, headers, Some(&body.to_string())))?;
    let out = ch.stdout.take().ok_or("curl has no stdout")?;
    if let Ok(mut r) = run.lock() {
        *r = Some(ch);
    }
    // a stop that came while curl started found nothing to kill
    if stop.load(Ordering::Relaxed)
        && let Some(mut c) = run.lock().ok().and_then(|mut r| r.take())
    {
        crate::proc::untrack_pid(c.id() as i32);
        crate::proc::reap(&mut c);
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
    fetch(config(url, headers, None))
}

/// Like [`get`], but gives up after `patience`.
///
/// # Errors
///
/// Returns why the request failed, an error status included.
pub(crate) fn get_within(
    url: &str,
    headers: &[(String, String)],
    patience: std::time::Duration,
) -> Result<String, String> {
    let limit = format!("max-time = {}\n", patience.as_secs().max(1));
    fetch(config(url, headers, None) + &limit)
}

fn fetch(config: String) -> Result<String, String> {
    let mut ch = spawn(config)?;
    let mut raw = Vec::new();
    if let Some(o) = ch.stdout.as_mut() {
        o.read_to_end(&mut raw)
            // lint-allow(flattened-error): the message is shown in the chat, which takes text
            .map_err(|e| format!("curl output: {e}"))?;
    }
    finish(&mut ch)?;
    // an error page in another encoding still says what went wrong
    let s = String::from_utf8_lossy(&raw);
    let (b, status) = split_status(&s);
    if status >= 400 {
        return Err(format!("HTTP {status}: {}", super::api::failure(b)));
    }
    Ok(b.to_string())
}

/// A server for tests, on this machine: gives one request after another its text of `answers`,
/// and leaves the connection open after one marked `true`. Returns its port and the bodies it got.
/// A request for the model list gets an empty one and uses up no answer.
#[cfg(test)]
pub(crate) fn serve(answers: Vec<(String, bool)>) -> (u16, std::sync::mpsc::Receiver<String>) {
    serve_models("{\"data\":[]}".into(), answers)
}

/// Like [`serve`], with `models` as the answer to a request for the model list. An answer that
/// starts with `HTTP/` brings its own status line and headers.
#[cfg(test)]
pub(crate) fn serve_models(
    models: String,
    answers: Vec<(String, bool)>,
) -> (u16, std::sync::mpsc::Receiver<String>) {
    use std::io::BufRead;
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = l.local_addr().expect("the port").port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for (text, open) in answers {
            let (mut s, len) = loop {
                let mut s = std::io::BufReader::new(l.accept().expect("a request").0);
                let (mut first, mut line, mut len) = (String::new(), String::new(), 0);
                s.read_line(&mut first).expect("the request line");
                while line != "\r\n" {
                    line.clear();
                    s.read_line(&mut line).expect("a header line");
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        len = n.trim().parse().expect("a length");
                    }
                }
                if !first.starts_with("GET ") {
                    break (s, len);
                }
                write!(
                    s.get_mut(),
                    "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{models}"
                )
                .expect("the list goes out");
            };
            let mut b = vec![0; len];
            s.read_exact(&mut b).expect("the body");
            tx.send(String::from_utf8(b).expect("UTF-8"))
                .expect("the test waits for it");
            let head = if text.starts_with("HTTP/") {
                ""
            } else {
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"
            };
            write!(s.get_mut(), "{head}{text}").expect("the answer goes out");
            // blocks until curl hangs up
            if open && let Err(e) = s.read(&mut [0]) {
                eprintln!("curl hung up: {e}");
            }
        }
    });
    (port, rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_network_is_said_in_words() {
        for c in [6, 7, 28, 35] {
            assert!(unreachable(c).is_some_and(|m| !m.contains("curl")), "{c}");
        }
        assert_eq!(unreachable(22), None);
    }

    #[test]
    fn config_quotes_everything() {
        let c = config(
            "https://x/v1",
            &[("Authorization".into(), "Bearer a\"b".into())],
            Some(r#"{"k":1}"#),
        );
        assert!(c.contains("url = \"https://x/v1\"\n"));
        assert!(c.contains("header = \"Authorization: Bearer a\\\"b\"\n"));
        assert!(c.ends_with("data-binary = \"@-\"\n{\"k\":1}"));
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
    fn a_big_body_arrives_whole() {
        let (port, got) = serve(vec![("fine\n".into(), false)]);
        let url = format!("http://127.0.0.1:{port}/v1");
        let body = serde_json::json!({"k": "a \"b\" \\ \u{1a}ü\n".repeat(300_000)});
        let mut ls = vec![];
        let run = Arc::new(Mutex::new(None));
        let stop = AtomicBool::new(false);
        let r = stream(&url, &[], &body, &run, &stop, |l| ls.push(l.to_string()));
        assert_eq!(r, Ok(200));
        assert_eq!(ls[0], "fine");
        let got = got.recv_timeout(std::time::Duration::from_secs(60));
        let sent: Value = serde_json::from_str(&got.unwrap()).unwrap();
        assert!(sent == body);
    }

    #[test]
    fn an_error_page_that_is_not_utf8_still_says_what_went_wrong() {
        use std::io::BufRead;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut s = std::io::BufReader::new(l.accept().unwrap().0);
            let mut line = String::new();
            // up to the blank line after the request's headers
            while s.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let a = b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\nnicht f\xfcr dich";
            s.get_mut().write_all(a).unwrap();
        });
        let r = get(&format!("http://127.0.0.1:{port}/v1/models"), &[]);
        assert_eq!(r, Err("HTTP 403: nicht f\u{fffd}r dich".into()));
    }
}
