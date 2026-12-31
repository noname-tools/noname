//! How an app-server thread item shows in the chat.

use serde_json::Value;

use super::super::{Call, one, sv, tail};
use crate::{Ln, St, Tk};

/// The most diff lines one tool block keeps.
const ROWS: usize = 200;

/// Path `p` as the chat shows it, relative to the folder `cwd` when it is in there.
pub(super) fn short<'a>(p: &'a str, cwd: &str) -> &'a str {
    p.strip_prefix(cwd)
        .and_then(|r| r.strip_prefix(['/', '\\']))
        .filter(|r| !r.is_empty())
        .unwrap_or(p)
}

/// The command `c` without the shell codex wraps it in, when the rest is exactly one quoted
/// word; anything else stays as it is, so nothing of it is ever hidden.
pub(super) fn unwrap_shell(c: &str) -> String {
    const SHELLS: [&str; 6] = [
        "/bin/bash -lc ",
        "/usr/bin/bash -lc ",
        "bash -lc ",
        "/bin/zsh -lc ",
        "zsh -lc ",
        "/bin/sh -c ",
    ];
    SHELLS
        .iter()
        .find_map(|p| c.strip_prefix(p))
        .and_then(one_word)
        .unwrap_or_else(|| c.to_string())
}

/// `s` without its quotes, when a POSIX shell reads it as exactly one word.
pub(super) fn one_word(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut cs = s.chars();
    while let Some(c) = cs.next() {
        match c {
            '\'' => loop {
                match cs.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match cs.next()? {
                    '"' => break,
                    '\\' => match cs.next()? {
                        c @ ('"' | '\\' | '$' | '`') => out.push(c),
                        '\n' => {}
                        c => out.extend(['\\', c]),
                    },
                    '$' | '`' => return None,
                    c => out.push(c),
                }
            },
            '\\' => out.push(cs.next()?),
            c if c.is_alphanumeric() || "_-./=:,+@%".contains(c) => out.push(c),
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The files a `fileChange` item touches, as (path, kind of change).
pub(super) fn changed(it: &Value) -> Vec<(String, Value)> {
    it["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| (sv(c, "path"), c["kind"].clone()))
        .collect()
}

/// The numbers a hunk header `@@ -a,b +c,d @@` starts the old and the new side at.
fn hunk(l: &str) -> Option<(usize, usize)> {
    let mut it = l.strip_prefix("@@ -")?.split(' ');
    let at = |x: &str| x.split(',').next()?.parse().ok();
    let old = at(it.next()?)?;
    let new = at(it.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// The lines of one change: codex gives a new or deleted file whole, an edited one as a diff.
fn rows(c: &Value) -> Vec<Ln> {
    let diff = sv(c, "diff");
    let text = |l: &str| one(l, 200).to_string();
    let whole = |l: &str| l.trim_end().chars().take(200).collect::<String>();
    match c["kind"]["type"].as_str() {
        Some("add") => diff
            .lines()
            .enumerate()
            .map(|(i, l)| Ln::A(i + 1, whole(l)))
            .collect(),
        Some("delete") => diff
            .lines()
            .enumerate()
            .map(|(i, l)| Ln::D(i + 1, whole(l)))
            .collect(),
        _ => {
            let (mut old, mut new) = (0, 0);
            let mut v = vec![];
            for l in diff.lines() {
                if let Some((o, n)) = hunk(l) {
                    (old, new) = (o, n);
                } else if old == 0 && new == 0 {
                    if !l.trim().is_empty() {
                        v.push(Ln::P(text(l)));
                    }
                } else if let Some(x) = l.strip_prefix('+') {
                    v.push(Ln::A(new, whole(x)));
                    new += 1;
                } else if let Some(x) = l.strip_prefix('-') {
                    v.push(Ln::D(old, whole(x)));
                    old += 1;
                } else if let Some(x) = l.strip_prefix(' ') {
                    v.push(Ln::C(new, whole(x)));
                    old += 1;
                    new += 1;
                }
            }
            v
        }
    }
}

fn status(it: &Value, done: bool) -> St {
    match sv(it, "status").as_str() {
        "failed" | "declined" => St::Err,
        "inProgress" if !done => St::Run,
        _ if done => St::Ok,
        _ => St::Run,
    }
}

/// What went wrong with an item that ended as `st`, else `ok`.
fn verdict(it: &Value, st: St, ok: impl FnOnce() -> String) -> String {
    match st {
        St::Err if sv(it, "status") == "declined" => "declined".into(),
        St::Err => "failed".into(),
        St::Ok => ok(),
        _ => String::new(),
    }
}

/// The tool block of item `it`, `done` once it has ended, with the `output` a command wrote so
/// far and `cwd` the thread's folder. `None` for an item that is no tool call.
pub(super) fn call(it: &Value, done: bool, output: &str, cwd: &str) -> Option<Call> {
    let st = status(it, done);
    let call = match sv(it, "type").as_str() {
        "commandExecution" => {
            let out = it["aggregatedOutput"].as_str().unwrap_or(output);
            let out = crate::text::strip(out);
            let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            let sum = match (st, it["exitCode"].as_i64()) {
                (St::Err, Some(n)) if sv(it, "status") != "declined" => format!("exit {n}"),
                _ => verdict(it, st, || {
                    ls.last().map(|l| one(l, 48)).unwrap_or_else(|| "ok".into())
                }),
            };
            Call {
                k: Tk::Bash,
                nm: "bash".into(),
                a: one(&unwrap_shell(&sv(it, "command")), 140),
                st,
                sum,
                body: tail(&ls),
            }
        }
        "fileChange" => {
            let changes = it["changes"].as_array().cloned().unwrap_or_default();
            let mut body = vec![];
            for c in &changes {
                if changes.len() > 1 {
                    body.push(Ln::P(short(&sv(c, "path"), cwd).to_string()));
                }
                body.extend(rows(c));
            }
            let added = body.iter().filter(|l| matches!(l, Ln::A(..))).count();
            let removed = body.iter().filter(|l| matches!(l, Ln::D(..))).count();
            body.truncate(ROWS);
            let paths: Vec<&str> = changes
                .iter()
                .filter_map(|c| c["path"].as_str())
                .map(|p| short(p, cwd))
                .collect();
            Call {
                k: Tk::Edit,
                nm: "edit".into(),
                a: one(&paths.join(", "), 140),
                st,
                sum: verdict(it, st, || format!("+{added} -{removed}")),
                body,
            }
        }
        "mcpToolCall" => {
            let args = match &it["arguments"] {
                Value::Object(o) if o.is_empty() => String::new(),
                Value::Null => String::new(),
                a => a.to_string(),
            };
            let mut out = it["error"]["message"].as_str().unwrap_or("").to_string();
            for c in it["result"]["content"].as_array().into_iter().flatten() {
                out.push('\n');
                out.push_str(c["text"].as_str().unwrap_or(""));
            }
            let out = crate::text::strip(&out);
            let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            Call {
                k: Tk::Oth,
                nm: sv(it, "server"),
                a: one(format!("{}  {args}", sv(it, "tool")).trim(), 140),
                st,
                sum: verdict(it, st, || "done".into()),
                body: tail(&ls),
            }
        }
        "webSearch" => {
            let action = &it["action"];
            let what = [sv(it, "query"), sv(action, "url"), sv(action, "pattern")]
                .into_iter()
                .find(|x| !x.is_empty())
                .unwrap_or_default();
            Call {
                k: Tk::Web,
                nm: "web".into(),
                a: one(&what, 140),
                st,
                sum: verdict(it, st, || "done".into()),
                body: vec![],
            }
        }
        "collabAgentToolCall" => Call {
            k: Tk::Task,
            nm: "agent".into(),
            a: one(&sv(it, "prompt"), 120),
            st,
            sum: verdict(it, st, || "done".into()),
            body: vec![],
        },
        "dynamicToolCall" => Call {
            k: Tk::Oth,
            nm: sv(it, "tool"),
            a: one(&it["arguments"].to_string(), 140),
            st,
            sum: verdict(it, st, || "done".into()),
            body: vec![],
        },
        "imageView" => Call {
            k: Tk::Read,
            nm: "view".into(),
            a: short(&sv(it, "path"), cwd).to_string(),
            st,
            sum: verdict(it, st, || "done".into()),
            body: vec![],
        },
        _ => return None,
    };
    Some(call)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_shell_wrapper_goes_only_around_one_quoted_word() {
        for (given, shown) in [
            (
                "/bin/bash -lc 'touch made.txt && echo ok'",
                "touch made.txt && echo ok",
            ),
            ("/bin/bash -lc ls", "ls"),
            (r#"/bin/bash -lc "echo \"a\" \\ b""#, r#"echo "a" \ b"#),
            (r#"/bin/bash -lc 'it'\''s'"#, "it's"),
            (
                "bash -lc 'a' && rm -rf x 'b'",
                "bash -lc 'a' && rm -rf x 'b'",
            ),
            (r#"bash -lc "echo $(rm x)""#, r#"bash -lc "echo $(rm x)""#),
            ("bash -lc 'unfinished", "bash -lc 'unfinished"),
            ("cargo test", "cargo test"),
        ] {
            assert_eq!(unwrap_shell(given), shown, "{given}");
        }
    }

    #[test]
    fn paths_in_the_folder_are_shown_relative() {
        assert_eq!(short("/w/repo/src/a.rs", "/w/repo"), "src/a.rs");
        assert_eq!(short("/w/repository/a", "/w/repo"), "/w/repository/a");
        assert_eq!(short("/w/repo", "/w/repo"), "/w/repo");
    }

    #[test]
    fn an_edit_shows_numbered_diff_lines_and_counts_them() {
        let it = json!({"type": "fileChange", "status": "completed", "changes": [
            {"path": "/w/a.rs", "kind": {"type": "update", "move_path": null},
             "diff": "@@ -3,2 +3,2 @@\n keep\n-old\n+new\n\\ No newline at end of file\n"},
            {"path": "/w/b.rs", "kind": {"type": "add"}, "diff": "one\ntwo\n"},
        ]});
        let c = call(&it, true, "", "/w").expect("a tool");
        assert_eq!((c.a.as_str(), c.sum.as_str()), ("a.rs, b.rs", "+3 -1"));
        let rows: Vec<String> = c
            .body
            .iter()
            .map(|l| match l {
                Ln::A(n, s) => format!("+{n} {s}"),
                Ln::D(n, s) => format!("-{n} {s}"),
                Ln::C(n, s) => format!(" {n} {s}"),
                Ln::P(s) => s.clone(),
            })
            .collect();
        assert_eq!(
            rows,
            [
                "a.rs", " 3 keep", "-4 old", "+4 new", "b.rs", "+1 one", "+2 two"
            ]
        );
    }

    #[test]
    fn a_huge_diff_is_cut_but_counted() {
        let it = json!({"type": "fileChange", "status": "completed", "changes": [
            {"path": "/w/a", "kind": {"type": "add"}, "diff": "x\n".repeat(1000)},
        ]});
        let c = call(&it, true, "", "/w").expect("a tool");
        assert_eq!((c.body.len(), c.sum.as_str()), (ROWS, "+1000 -0"));
    }

    #[test]
    fn command_states_show_their_result() {
        let cmd = |status: &str, code: Value| {
            let it = json!({"type": "commandExecution", "command": "x", "status": status,
                "exitCode": code, "aggregatedOutput": null});
            let done = status != "inProgress";
            let c = call(&it, done, "a\nlast\n", "/w").expect("a tool");
            (c.st, c.sum)
        };
        assert_eq!(cmd("inProgress", Value::Null), (St::Run, String::new()));
        assert_eq!(cmd("completed", json!(0)), (St::Ok, "last".into()));
        assert_eq!(cmd("failed", json!(3)), (St::Err, "exit 3".into()));
        assert_eq!(cmd("declined", Value::Null), (St::Err, "declined".into()));
    }

    #[test]
    fn messages_are_no_tool_calls() {
        for ty in ["agentMessage", "userMessage", "reasoning", "somethingNew"] {
            assert!(call(&json!({"type": ty}), true, "", "/w").is_none());
        }
    }
}
