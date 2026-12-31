//! The past sessions of an ACP agent for the resume picker. A second process of the agent lists
//! them, so the picker works before the first message and during a turn.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::{Sess, age, now_secs, one, spawn_err, sv};
use super::handshake;
use crate::proc;

/// The most sessions the picker gets.
const MOST: usize = 50;

/// How long the agent gets to list its sessions.
const WAIT: Duration = Duration::from_secs(20);

/// Starts the agent `cmd`, asks it for the sessions of folder `cwd` without `current`, and stops it.
pub(super) fn run(
    name: &str,
    cmd: &[String],
    vars: &[(&'static str, String)],
    cwd: &str,
    current: Option<&str>,
) -> Result<Vec<Sess>, String> {
    let Some(bin) = cmd.first() else {
        return Err("the engine needs an agent name or a command".into());
    };
    let mut c = Command::new(crate::sys::bin(bin));
    c.args(&cmd[1..])
        .envs(vars.iter().map(|(k, v)| (*k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    proc::guard(&mut c);
    let mut ch = c.spawn().map_err(|e| spawn_err(name, &e))?;
    proc::track_child(&ch);
    let (Some(mut inp), Some(out)) = (ch.stdin.take(), ch.stdout.take()) else {
        proc::reap(&mut ch);
        return Err(format!("{name} has no pipes"));
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(crate::sys::QCAP);
    std::thread::spawn(move || {
        for l in crate::sys::lines(out) {
            if let Ok(v) = serde_json::from_str::<Value>(&l)
                && tx.send(v).is_err()
            {
                return;
            }
        }
    });
    let found = ask(name, &mut inp, &rx, cwd, WAIT);
    proc::reap(&mut ch);
    let now = now_secs()?;
    Ok(rows(found?, cwd, current, now))
}

/// The sessions the agent behind `out` and `rx` names for `cwd`.
fn ask(
    name: &str,
    out: &mut impl Write,
    rx: &Receiver<Value>,
    cwd: &str,
    wait: Duration,
) -> Result<Vec<Value>, String> {
    let end = Instant::now() + wait;
    let mut call = |id: u64, method: &str, params: Value| -> Result<Value, String> {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(e) = out.write_all(format!("{line}\n").as_bytes()) {
            return Err(format!("{name} did not take the request: {e}"));
        }
        loop {
            let v = match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(v) => v,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("{name} did not list its sessions in time"));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("{name} exited before it listed its sessions"));
                }
            };
            if v["id"] != id || v.get("method").is_some() {
                continue;
            }
            if let Some(e) = v.get("error") {
                return Err(format!("{name}: {}", one(&sv(e, "message"), 160)));
            }
            return Ok(v["result"].clone());
        }
    };
    let hello = call(1, "initialize", handshake())?;
    let can = &hello["agentCapabilities"];
    if !can["sessionCapabilities"]["list"].is_object() || can["loadSession"] != true {
        return Err(format!("{name} cannot list and resume its sessions"));
    }
    let r = call(2, "session/list", json!({ "cwd": cwd }))?;
    Ok(r["sessions"].as_array().cloned().unwrap_or_default())
}

/// The picker rows of `sessions`: those of `cwd` without `current`, newest first as listed.
fn rows(sessions: Vec<Value>, cwd: &str, current: Option<&str>, now: u64) -> Vec<Sess> {
    sessions
        .iter()
        .filter(|s| {
            let id = sv(s, "sessionId");
            !id.is_empty() && Some(id.as_str()) != current && sv(s, "cwd") == cwd
        })
        .take(MOST)
        .map(|s| {
            let title = one(&sv(s, "title"), 100);
            let when = crate::usage::epoch(&sv(s, "updatedAt"))
                .map(|at| age(now.saturating_sub(u64::try_from(at).unwrap_or(0))))
                .unwrap_or_default();
            let title = if title.is_empty() {
                "untitled session".to_string()
            } else {
                title
            };
            (sv(s, "sessionId"), title, when)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(v: &[Value]) -> Receiver<Value> {
        let (tx, rx) = std::sync::mpsc::channel();
        for x in v {
            tx.send(x.clone()).unwrap();
        }
        rx
    }

    fn hello(list: bool) -> Value {
        let caps = if list { json!({"list": {}}) } else { json!({}) };
        json!({"id": 1, "result": {"agentCapabilities": {"loadSession": true, "sessionCapabilities": caps}}})
    }

    #[test]
    fn the_agent_is_asked_for_the_sessions_of_the_folder() {
        let rx = answers(&[
            json!({"method": "session/update", "params": {}}),
            hello(true),
            json!({"id": 2, "result": {"sessions": [{"sessionId": "a"}]}}),
        ]);
        let mut sent = vec![];
        let v = ask("x", &mut sent, &rx, "/w", WAIT).unwrap();
        assert_eq!(v, [json!({"sessionId": "a"})]);
        let sent = String::from_utf8(sent).unwrap();
        let second: Value = serde_json::from_str(sent.lines().nth(1).unwrap()).unwrap();
        assert_eq!(second["method"], "session/list");
        assert_eq!(second["params"]["cwd"], "/w");
    }

    #[test]
    fn an_agent_that_cannot_list_or_answer_says_so() {
        let ask = |v: &[Value], wait| ask("x", &mut vec![], &answers(v), "/w", wait);
        let e = ask(&[hello(false)], WAIT).unwrap_err();
        assert_eq!(e, "x cannot list and resume its sessions");
        let e = ask(&[json!({"id": 1, "error": {"message": "no"}})], WAIT).unwrap_err();
        assert_eq!(e, "x: no");
        let e = ask(&[], WAIT).unwrap_err();
        assert!(e.contains("exited"), "{e}");
        let (tx, rx) = std::sync::mpsc::channel::<Value>();
        let e = super::ask("x", &mut vec![], &rx, "/w", Duration::ZERO).unwrap_err();
        assert!(e.contains("in time"), "{e}");
        drop(tx);
    }

    #[test]
    fn rows_are_those_of_the_folder_without_the_current_session() {
        let s = |id: &str, cwd: &str, title: &str| {
            json!({"sessionId": id, "cwd": cwd, "title": title,
                "updatedAt": "1970-01-01T01:00:00.000Z"})
        };
        let v = rows(
            vec![
                s("a", "/w", "Fix it"),
                s("b", "/elsewhere", "no"),
                s("now", "/w", "no"),
                s("c", "/w", ""),
                json!({"cwd": "/w"}),
            ],
            "/w",
            Some("now"),
            7200,
        );
        assert_eq!(
            v,
            [
                ("a".into(), "Fix it".into(), "1h ago".into()),
                ("c".into(), "untitled session".into(), "1h ago".into()),
            ]
        );
    }
}
