//! The Codex engine: one `codex exec --json` per message.

use std::process::Command;

use serde_json::Value;

use super::cli::{Proto, Req};
use super::{Call, Ev, one, sv, tail};
use crate::{Ln, St, Tk};

/// Codex as a [`Proto`].
pub(crate) struct Codex;

impl Proto for Codex {
    const NAME: &'static str = "codex";

    fn cfg_model(&self) -> String {
        cfg_model()
    }

    fn build(&self, r: &Req) -> (Command, Option<String>) {
        build(r)
    }

    fn parse(&mut self, e: &Value, sid: &mut Option<String>) -> Vec<Ev> {
        match e["type"].as_str().unwrap_or("") {
            "thread.started" => {
                *sid = Some(sv(e, "thread_id"));
                vec![]
            }
            "item.started" | "item.updated" | "item.completed" => {
                item(&e["item"], e["type"] == "item.completed")
                    .into_iter()
                    .collect()
            }
            "turn.completed" => {
                let u = &e["usage"];
                let tok = ["input_tokens", "cached_input_tokens", "output_tokens"]
                    .iter()
                    .map(|k| u[*k].as_u64().unwrap_or(0))
                    .sum::<u64>();
                vec![Ev::Recap { tok, secs: None }]
            }
            "turn.failed" | "error" => {
                let m = e["error"]["message"]
                    .as_str()
                    .map(|x| x.to_string())
                    .unwrap_or_else(|| sv(e, "message"));
                if m.is_empty() {
                    vec![]
                } else {
                    vec![Ev::Reply(format!("**codex:** {}", one(&m, 200)))]
                }
            }
            _ => vec![],
        }
    }

    fn limits(&self) -> bool {
        true
    }
}

fn item(it: &Value, done: bool) -> Option<Ev> {
    let key = sv(it, "id");
    let ty = sv(it, "type");
    match ty.as_str() {
        "agent_message" | "reasoning" => {
            let txt = sv(it, "text");
            let think = ty == "reasoning";
            Some(Ev::Msg {
                key,
                think,
                text: if think { txt.replace("**", "") } else { txt },
            })
        }
        "todo_list" => it["items"].as_array().map(|a| {
            Ev::Todo(
                a.iter()
                    .map(|x| (if x["completed"] == true { 2 } else { 0 }, sv(x, "text")))
                    .collect(),
            )
        }),
        "command_execution" | "file_change" | "mcp_tool_call" | "web_search"
        | "collab_tool_call" => {
            let (k, nm, a) = match ty.as_str() {
                "command_execution" => (
                    Tk::Bash,
                    "bash".to_string(),
                    one(&unwrap(&sv(it, "command")), 140),
                ),
                "file_change" => {
                    let ch = it["changes"].as_array().cloned().unwrap_or_default();
                    let p = ch
                        .iter()
                        .map(|c| super::base(&sv(c, "path")))
                        .collect::<Vec<_>>()
                        .join(", ");
                    (Tk::Edit, "edit".to_string(), p)
                }
                "mcp_tool_call" => (Tk::Oth, sv(it, "server"), sv(it, "tool")),
                "web_search" => (Tk::Web, "web".to_string(), sv(it, "query")),
                _ => (Tk::Task, "agent".to_string(), one(&sv(it, "prompt"), 120)),
            };
            let st = match sv(it, "status").as_str() {
                "failed" | "declined" => St::Err,
                _ if done => St::Ok,
                _ => St::Run,
            };
            let out = crate::live::strip_pub(&sv(it, "aggregated_output"));
            let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            let sum = match (ty.as_str(), st) {
                ("command_execution", St::Err) => {
                    format!("exit {}", it["exit_code"].as_i64().unwrap_or(1))
                }
                ("command_execution", St::Ok) => {
                    ls.last().map(|l| one(l, 48)).unwrap_or_else(|| "ok".into())
                }
                ("file_change", _) => {
                    let ch = it["changes"].as_array().map(|x| x.len()).unwrap_or(0);
                    format!("{ch} files")
                }
                (_, St::Err) => "failed".into(),
                (_, St::Ok) => "done".into(),
                _ => String::new(),
            };
            let body: Vec<Ln> = tail(&ls);
            Some(Ev::Call {
                key,
                call: Call {
                    k,
                    nm,
                    a,
                    st,
                    sum,
                    body,
                },
            })
        }
        "error" => Some(Ev::Sys(one(&sv(it, "message"), 200))),
        _ => None,
    }
}

fn unwrap(c: &str) -> String {
    for p in [
        "bash -lc ",
        "/bin/bash -lc ",
        "bash -c ",
        "sh -c ",
        "zsh -lc ",
        "powershell.exe -Command ",
        "powershell -Command ",
        "pwsh -Command ",
        "pwsh.exe -Command ",
        "cmd /c ",
        "cmd.exe /c ",
    ] {
        if let Some(r) = c.strip_prefix(p) {
            let r = r.trim();
            if r.len() >= 2
                && ((r.starts_with('"') && r.ends_with('"'))
                    || (r.starts_with('\'') && r.ends_with('\'')))
            {
                return r[1..r.len() - 1].replace("\\\"", "\"");
            }
            return r.to_string();
        }
    }
    c.to_string()
}

fn cfg_model() -> String {
    let h =
        std::env::var("CODEX_HOME").unwrap_or_else(|_| format!("{}/.codex", crate::sys::home()));
    std::fs::read_to_string(format!("{h}/config.toml"))
        // lint-allow(swallowed-error): no readable config file means the engine's own default model
        .ok()
        .and_then(|f| {
            f.lines()
                .find(|l| {
                    l.trim_start().starts_with("model ") || l.trim_start().starts_with("model=")
                })
                .map(|l| {
                    l.split('=')
                        .nth(1)
                        .unwrap_or("")
                        .trim()
                        .trim_matches('"')
                        .to_string()
                })
        })
        .filter(|x| !x.is_empty())
        .unwrap_or_else(|| "codex".into())
}

fn build(r: &Req) -> (Command, Option<String>) {
    let (imgs, t) = (r.p.imgs, r.p.t);
    let mut cmd = Command::new(crate::sys::bin("codex"));
    cmd.arg("exec");
    if r.tid.is_some() || r.last {
        cmd.arg("resume");
    }
    cmd.args(["--json", "--skip-git-repo-check"]);
    match r.p.mode {
        2 => {
            cmd.args(["-s", "read-only"]);
        }
        4 => {
            cmd.arg("--dangerously-bypass-approvals-and-sandbox");
        }
        _ => {
            cmd.args(["-s", "workspace-write"]);
        }
    }
    cmd.args(r.args);
    for (k, (m, b)) in imgs.iter().enumerate() {
        let n = format!(
            "noname-{}-{t}-{k}.{}",
            std::process::id(),
            crate::img::ext(m)
        );
        if let Some(f) = crate::sys::tmp_write(&n, b) {
            cmd.arg("-i").arg(f);
        }
    }
    if r.tid.is_none() && r.last {
        cmd.arg("--last");
    }
    cmd.arg("--");
    if let Some(id) = r.tid {
        cmd.arg(id);
    }
    cmd.arg("-");
    (cmd, Some(r.p.text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::super::Prompt;
    use super::super::cli::Cli;
    use super::*;

    fn args(c: &Cli<Codex>, x: &str) -> (Vec<String>, Option<String>) {
        let p = Prompt {
            text: x,
            imgs: &[],
            mode: 0,
            t: 0,
        };
        let (cmd, i) = c.build(&p);
        let v = cmd
            .get_args()
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        (v, i)
    }

    #[test]
    fn the_prompt_goes_through_stdin() {
        let mut c = Cli::new(Codex, vec![]);
        let (v, i) = args(&c, "-x\nline two");
        assert_eq!(v[..2], ["exec", "--json"]);
        assert_eq!(v[v.len() - 2..], ["--", "-"]);
        assert_eq!(i.as_deref(), Some("-x\nline two"));
        c.last = true;
        let (v, _) = args(&c, "x");
        assert_eq!(v[1], "resume");
        assert_eq!(v[v.len() - 3..], ["--last", "--", "-"]);
        c.tid = Some("abc".into());
        let (v, _) = args(&c, "x");
        assert!(!v.contains(&"--last".to_string()));
        assert_eq!(v[v.len() - 3..], ["--", "abc", "-"]);
    }
}
