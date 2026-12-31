//! What the tool call of an ACP permission request does, as far as its kind, title, input and
//! locations say. An allow rule only counts when that is clear; deny and ask rules look at
//! everything the request names.

use std::path::Path;

use serde_json::Value;

use super::{ABOUT, COMMAND, PATHS, files};
use crate::rules::{Act, Kind, Request};

/// Input fields that change nothing about what an action does.
const HARMLESS: [&str; 12] = [
    "background",
    "call_id",
    "description",
    "justification",
    "parsed_cmd",
    "reason",
    "run_in_background",
    "timeout",
    "timeoutMs",
    "timeout_ms",
    "title",
    "turn_id",
];

/// Input fields that may name the folder a command runs in.
const FOLDER: [&str; 4] = ["cwd", "directory", "workdir", "working_directory"];

/// Input fields of an edit that hold what gets written.
const CONTENT: [&str; 12] = [
    "all",
    "content",
    "new",
    "newString",
    "newText",
    "new_str",
    "new_string",
    "old",
    "oldString",
    "oldText",
    "old_str",
    "old_string",
];

const READING: [&str; 4] = ["limit", "line", "lines", "offset"];

const SEARCHING: [&str; 6] = ["-i", "glob", "include", "output_mode", "pattern", "query"];

const FETCHING: [&str; 4] = ["format", "maxLength", "prompt", "url"];

/// Whether the input has no field but the harmless ones and those `known` names.
fn only(input: &Value, known: &dyn Fn(&str) -> bool) -> bool {
    match input {
        Value::Null => true,
        Value::Object(o) => o
            .iter()
            .all(|(k, v)| v.is_null() || HARMLESS.contains(&k.as_str()) || known(k)),
        _ => false,
    }
}

/// The words of `a` when they are a shell and the script it runs.
fn script<'a>(a: &[&'a str]) -> Option<&'a str> {
    let [shell, flag, script] = a else {
        return None;
    };
    let shell = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    (matches!(shell, "bash" | "sh" | "zsh") && matches!(*flag, "-c" | "-lc")).then_some(script)
}

/// The command the input holds, when it is clear which, and every way to read it.
fn command(input: &Value) -> (Option<String>, Vec<String>) {
    let mut sure = vec![];
    let mut seen = vec![];
    let mut doubt = false;
    for key in COMMAND {
        match &input[key] {
            Value::Null => {}
            Value::String(s) => sure.push(s.clone()),
            Value::Array(a) => {
                let words: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                seen.push(words.join(" "));
                let plain = |w: &&str| {
                    !w.is_empty()
                        && w.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@+".contains(c))
                };
                if words.len() != a.len() {
                    doubt = true;
                } else if let Some(s) = script(&words) {
                    sure.push(s.to_string());
                } else if words.iter().all(plain) {
                    sure.push(words.join(" "));
                } else {
                    seen.extend(words.iter().map(|w| w.to_string()));
                    doubt = true;
                }
            }
            _ => doubt = true,
        }
    }
    sure.dedup();
    seen.extend(sure.iter().cloned());
    let one = (sure.len() == 1 && !doubt).then(|| sure.remove(0));
    (one, seen)
}

/// Whether every folder the input names to run in is the working folder or in it.
fn here(input: &Value) -> bool {
    let cwd = std::env::current_dir();
    FOLDER.iter().all(|k| match &input[*k] {
        Value::Null => true,
        Value::String(d) => cwd.as_ref().is_ok_and(|cwd| {
            let inside = |d: &Path| {
                !d.components().any(|c| c == std::path::Component::ParentDir) && d.starts_with(cwd)
            };
            inside(&cwd.join(d))
        }),
        _ => false,
    })
}

/// Every string under the field `key`, also in a list.
fn strings<'a>(input: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    let v = &input[key];
    v.as_array()
        .map_or(std::slice::from_ref(v), Vec::as_slice)
        .iter()
        .filter_map(Value::as_str)
}

/// Whether `s` is the name of an MCP tool and nothing else.
fn mcp(s: &str) -> bool {
    let named = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
    s.strip_prefix("mcp__")
        .and_then(|r| r.split_once("__"))
        .is_some_and(|(server, tool)| {
            !server.is_empty() && !tool.is_empty() && s.chars().all(named)
        })
}

/// The tool call `t` of a permission request as the permission rules see it.
pub(super) fn request(t: &Value) -> Request {
    let kind = t["kind"].as_str().unwrap_or("");
    let title = t["title"].as_str().unwrap_or("").trim();
    let input = &t["rawInput"];
    let read = |p: &str| Act::Read {
        tool: "Read",
        path: p.to_string(),
    };
    let edit = |p: &str| Act::Edit {
        tool: "Edit",
        path: p.to_string(),
    };
    let edits = matches!(kind, "edit" | "delete" | "move");
    let looks = matches!(kind, "read" | "search");

    let mut more = vec![];
    let mut named: Vec<&str> = files(t);
    for key in PATHS.iter().chain(&ABOUT[..3]) {
        for p in strings(input, key) {
            if !named.contains(&p) {
                named.push(p);
            }
        }
    }
    for p in &named {
        if !looks {
            more.push(edit(p));
        }
        if !edits {
            more.push(read(p));
        }
    }
    let (run, seen) = command(input);
    more.extend(seen.into_iter().map(Act::Command));
    if (kind == "execute" || kind.is_empty() || kind == "other") && !title.is_empty() {
        more.push(Act::Command(title.to_string()));
    }
    if let Some(url) = input["url"].as_str() {
        more.push(Act::Fetch(url.to_string()));
    }
    if kind == "fetch" {
        more.extend(
            title
                .split_whitespace()
                .filter(|w| w.contains("://"))
                .map(|w| Act::Fetch(w.to_string())),
        );
    }
    let tools =
        [title, "tool", "toolName", "tool_name", "name"].map(|k| input[k].as_str().unwrap_or(k));
    more.extend(
        tools
            .into_iter()
            .filter(|s| mcp(s))
            .map(|s| Act::Tool(s.to_string())),
    );

    let no_command = COMMAND.iter().all(|k| input[*k].is_null());
    let (kind, acts, clear) = match kind {
        "execute" => {
            let known = |k: &str| COMMAND.contains(&k) || FOLDER.contains(&k);
            let clear = only(input, &known) && here(input);
            let acts: Vec<Act> = run.into_iter().map(Act::Command).collect();
            let clear = clear && !acts.is_empty();
            (Kind::Runs, acts, clear)
        }
        "edit" | "delete" | "move" => {
            let v = files(t);
            let known = |k: &str| {
                PATHS.contains(&k)
                    || CONTENT.contains(&k)
                    || k == "replace_all"
                    || k == "replaceAll"
            };
            let all = if kind == "move" { 2 } else { 1 };
            let clear = v.len() >= all && no_command && only(input, &known);
            (Kind::Edits, v.into_iter().map(edit).collect(), clear)
        }
        "read" => {
            let known = |k: &str| PATHS.contains(&k) || READING.contains(&k);
            let clear = !named.is_empty() && no_command && only(input, &known);
            let acts = named.iter().map(|p| read(p)).collect();
            (Kind::Reads, acts, clear)
        }
        "search" => {
            let known = |k: &str| PATHS.contains(&k) || SEARCHING.contains(&k);
            let clear = !named.is_empty() && no_command && only(input, &known);
            let acts = named
                .iter()
                .map(|p| Act::Read {
                    tool: "Grep",
                    path: p.to_string(),
                })
                .collect();
            (Kind::Reads, acts, clear)
        }
        "fetch" => {
            let known = |k: &str| FETCHING.contains(&k);
            let url = input["url"].as_str();
            let clear = url.is_some() && named.is_empty() && only(input, &known);
            let acts = url.map(|u| Act::Fetch(u.to_string())).into_iter().collect();
            (Kind::Reads, acts, clear)
        }
        "" | "other" if mcp(title) && no_command => {
            (Kind::Other, vec![Act::Tool(title.to_string())], true)
        }
        _ => (Kind::Other, vec![], false),
    };
    Request {
        kind,
        acts,
        more,
        clear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(kind: &str, title: &str, input: Value) -> Request {
        request(&json!({"kind": kind, "title": title, "rawInput": input}))
    }

    fn command_of(r: &Request) -> Option<&str> {
        match r.acts.as_slice() {
            [Act::Command(c)] if r.clear => Some(c),
            _ => None,
        }
    }

    #[test]
    fn a_command_counts_only_when_it_is_clear_which_runs() {
        for input in [
            json!({"command": "cargo test"}),
            json!({"cmd": "cargo test", "description": "run it", "timeout": 5}),
            json!({"command": "cargo test", "cwd": "src"}),
            json!({"command": ["bash", "-lc", "cargo test"]}),
            json!({"command": ["cargo", "test"]}),
        ] {
            let r = of("execute", "Run tests", input.clone());
            assert_eq!(command_of(&r), Some("cargo test"), "{input}");
            assert_eq!(r.kind, Kind::Runs);
        }
        for input in [
            json!({}),
            json!(null),
            json!("cargo test"),
            json!({"command": "cargo test", "cmd": "rm x"}),
            json!({"command": "cargo test", "args": ["x"]}),
            json!({"command": "cargo test", "env": {"PATH": "/tmp"}}),
            json!({"command": "cargo test", "cwd": "/"}),
            json!({"command": "cargo test", "cwd": "src/../.."}),
            json!({"command": ["cargo", "test; rm x"]}),
            json!({"command": ["cargo", 1]}),
            json!({"command": 7}),
        ] {
            let r = of("execute", "cargo test", input.clone());
            assert_eq!(command_of(&r), None, "{input}");
        }
    }

    #[test]
    fn everything_named_is_there_for_deny() {
        let commands = |r: &Request| -> Vec<String> {
            r.more
                .iter()
                .filter_map(|a| match a {
                    Act::Command(c) => Some(c.clone()),
                    _ => None,
                })
                .collect()
        };
        let r = of(
            "execute",
            "rm -rf a",
            json!({"command": "ls", "cmd": "rm b"}),
        );
        for c in ["rm -rf a", "ls", "rm b"] {
            assert!(commands(&r).iter().any(|x| x == c), "{c}: {r:?}");
        }
        let r = of(
            "other",
            "read",
            json!({"path": "a", "url": "http://x.test"}),
        );
        for a in [
            Act::Edit {
                tool: "Edit",
                path: "a".into(),
            },
            Act::Read {
                tool: "Read",
                path: "a".into(),
            },
            Act::Fetch("http://x.test".into()),
        ] {
            assert!(r.more.contains(&a), "{a:?}: {r:?}");
        }
        assert!(!r.clear && r.acts.is_empty());
    }

    #[test]
    fn an_edit_needs_every_file_named_and_nothing_unknown() {
        let t = |kind: &str, input: Value, at: Value| {
            request(&json!({"kind": kind, "title": "t", "rawInput": input, "locations": at}))
        };
        let at = json!([{"path": "a.rs"}]);
        assert!(
            t(
                "edit",
                json!({"file_path": "a.rs", "old_string": "x"}),
                json!([])
            )
            .clear
        );
        assert!(t("delete", json!({}), at.clone()).clear);
        assert!(!t("move", json!({}), at.clone()).clear);
        assert!(t("move", json!({"destination": "b.rs"}), at.clone()).clear);
        assert!(!t("edit", json!({}), json!([])).clear);
        assert!(!t("edit", json!({"patch": "*** other"}), at.clone()).clear);
        assert!(!t("edit", json!({"command": "rm x"}), at.clone()).clear);
        assert!(!t("edit", json!([1]), at).clear);
    }

    #[test]
    fn a_fetch_and_an_mcp_tool_are_clear_only_by_name() {
        assert!(of("fetch", "Fetch", json!({"url": "https://a.test/x"})).clear);
        assert!(!of("fetch", "https://a.test/x", json!({})).clear);
        assert!(
            !of(
                "fetch",
                "F",
                json!({"url": "https://a.test", "method": "POST"})
            )
            .clear
        );
        assert!(of("other", "mcp__srv__do", json!({"anything": 1})).clear);
        assert!(!of("other", "mcp__srv__do it", json!({})).clear);
        assert!(!of("execute", "mcp__srv__do", json!({})).clear);
        assert!(!of("switch_mode", "mcp__srv__do", json!({})).clear);
    }
}
