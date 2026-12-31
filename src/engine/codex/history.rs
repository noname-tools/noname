//! What needs an answer before it can go on: the session list, cutting a session for a rewind, the
//! model list and the MCP servers. Each starts a short lived app-server, so these belong on their
//! own threads.

use serde_json::{Value, json};

use super::super::{Sess, age, now_secs, one, sv};
use super::rpc::{Conn, Launch};
use crate::mcp::{Row, clean};

fn open(l: &Launch) -> Result<Conn, String> {
    let mut c = Conn::start(l).map_err(|e| super::super::spawn_err("codex", &e))?;
    c.handshake()?;
    Ok(c)
}

/// The params that list the sessions of folder `cwd`, newest first.
pub(super) fn list_params(cwd: &str, limit: u32) -> Value {
    json!({
        "cwd": cwd,
        "limit": limit,
        "sortKey": "updated_at",
        "sortDirection": "desc",
        "sourceKinds": ["cli", "vscode", "exec", "appServer"],
    })
}

/// The sessions of folder `cwd` as picker rows, newest first.
pub(super) fn sessions(l: &Launch, cwd: &str) -> Result<Vec<Sess>, String> {
    let r = open(l)?.call("thread/list", list_params(cwd, 50))?;
    Ok(rows(&r, now_secs()?))
}

/// The sessions in a `thread/list` result as (id, title, details), `now` being the time in seconds.
fn rows(r: &Value, now: u64) -> Vec<Sess> {
    r["data"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|t| {
            let id = sv(t, "id");
            let title = [sv(t, "name"), sv(t, "preview")]
                .into_iter()
                .map(|x| one(&x, 100))
                .find(|x| !x.is_empty())?;
            if id.is_empty() {
                return None;
            }
            let at = t["updatedAt"].as_u64().unwrap_or(0);
            let mut meta = age(now.saturating_sub(at));
            let model = sv(t, "model");
            if !model.is_empty() {
                meta += &format!("  ·  {model}");
            }
            Some((id, title, meta))
        })
        .collect()
}

/// Copies session `sid` without its last `back` turns and returns the copy's id, or `None` when
/// no turn is left.
pub(super) fn rewind(l: &Launch, sid: &str, back: usize) -> Result<Option<String>, String> {
    let mut c = open(l)?;
    let mut turns = vec![];
    let mut cursor = Value::Null;
    loop {
        let r = c.call(
            "thread/turns/list",
            json!({"threadId": sid, "sortDirection": "asc", "cursor": cursor}),
        )?;
        turns.extend(r["data"].as_array().cloned().unwrap_or_default());
        cursor = r["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    let Some(last) = kept(&turns, back)? else {
        return Ok(None);
    };
    let r = c.call(
        "thread/fork",
        json!({"threadId": sid, "lastTurnId": last, "excludeTurns": true}),
    )?;
    r["thread"]["id"]
        .as_str()
        .map(|id| Some(id.to_string()))
        .ok_or_else(|| "codex did not name the rewound session".to_string())
}

/// The id of the last turn to keep when `back` turns are dropped from `turns` (oldest first),
/// or `None` when none is left.
fn kept(turns: &[Value], back: usize) -> Result<Option<String>, String> {
    if back > turns.len() {
        return Err(format!(
            "the session has {} turns, the chat {back} to drop",
            turns.len()
        ));
    }
    Ok(turns[..turns.len() - back].last().map(|t| sv(t, "id")))
}

/// The ids of the models codex offers, in its own order.
pub(super) fn models(l: &Launch) -> Result<Vec<String>, String> {
    let mut c = open(l)?;
    let mut ids = vec![];
    let mut cursor = Value::Null;
    loop {
        let r = c.call("model/list", json!({"cursor": cursor}))?;
        ids.extend(
            r["data"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| sv(m, "model"))
                .filter(|m| !m.is_empty()),
        );
        cursor = r["nextCursor"].clone();
        if cursor.is_null() {
            return Ok(ids);
        }
    }
}

/// The MCP servers codex reports, with their state.
pub(super) fn mcp_servers(l: &Launch) -> Result<Vec<Row>, String> {
    let mut c = open(l)?;
    let mut rows = vec![];
    let mut cursor = Value::Null;
    loop {
        let r = c.call(
            "mcpServerStatus/list",
            json!({"cursor": cursor, "detail": "toolsAndAuthOnly"}),
        )?;
        rows.extend(r["data"].as_array().into_iter().flatten().map(server_row));
        cursor = r["nextCursor"].clone();
        if cursor.is_null() {
            return Ok(rows);
        }
    }
}

/// One server of a `mcpServerStatus/list` result as a row of the panel.
fn server_row(s: &Value) -> Row {
    let tools = s["tools"].as_object().map_or(0, serde_json::Map::len);
    let error = one(&clean(&sv(s, "toolsError")), 120);
    let signed_out = s["authStatus"] == "notLoggedIn";
    let state = match sv(s, "runtimeStatus").as_str() {
        "disabled" => "disabled".to_string(),
        "starting" => "starting".into(),
        "notStarted" => "not started".into(),
        "cancelled" => "cancelled".into(),
        "authenticationRequired" => "needs sign in  ·  codex mcp login".into(),
        _ if signed_out && tools == 0 => "needs sign in  ·  codex mcp login".into(),
        "failed" if error.is_empty() => "failed".into(),
        _ if !error.is_empty() => format!("failed  {error}"),
        "connected" => format!("{tools} tools  connected"),
        _ => format!("{tools} tools"),
    };
    Row {
        name: sv(s, "name"),
        state,
        log: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_list_becomes_picker_rows() {
        let r = json!({"data": [
            {"id": "t1", "preview": "open discord\nmore", "name": null, "model": "gpt-x", "updatedAt": 1000},
            {"id": "t2", "preview": "", "name": "Named", "model": null, "updatedAt": 100},
            {"id": "t3", "preview": "", "name": null, "updatedAt": 100}
        ]});
        let v = rows(&r, 1000 + 300);
        assert_eq!(v.len(), 2);
        assert_eq!(
            v[0],
            (
                "t1".into(),
                "open discord".into(),
                "5m ago  ·  gpt-x".into()
            )
        );
        assert_eq!(v[1].1, "Named");
        assert!(rows(&json!({}), 0).is_empty());
    }

    #[test]
    fn a_rewind_keeps_the_turns_before_the_dropped_ones() {
        let t: Vec<Value> = ["a", "b", "c"].iter().map(|i| json!({"id": i})).collect();
        assert_eq!(kept(&t, 0), Ok(Some("c".into())));
        assert_eq!(kept(&t, 1), Ok(Some("b".into())));
        assert_eq!(kept(&t, 3), Ok(None));
        assert!(kept(&t, 4).is_err());
    }

    #[test]
    fn a_missing_codex_says_so() {
        let l = Launch {
            program: "noname-test-no-such-program".into(),
            args: vec![],
            envs: vec![],
        };
        let e = models(&l).expect_err("it cannot start");
        assert!(e.starts_with("codex not found"), "{e}");
    }
}
