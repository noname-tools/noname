//! Codex without `app-server`: one `codex exec --json` per message, which can never ask. Rewinding
//! and the session list still go through `app-server`, which `codex exec` has no flag for.

use std::ffi::OsString;
use std::process::Command;

use serde_json::Value;

use super::super::cli::{Proto, Req};
use super::super::{Call, Ev, one, sv, tail};
use super::history;
use super::rpc::Launch;
use crate::{Ln, St, Tk};

/// `codex exec` as a [`Proto`].
#[derive(Default)]
pub(crate) struct Exec {
    /// The codex to run; the installed one when none is given.
    program: Option<OsString>,
    /// Whether this turn already showed its error; `error` and `turn.failed` repeat it.
    failed: bool,
    /// The session the last turn ran in.
    thread: String,
    /// The tokens that session used so far, `None` when it was resumed and they are not known.
    used: Option<u64>,
}

impl Exec {
    /// `codex exec` with the codex at `program`.
    pub(super) fn with(program: OsString) -> Exec {
        Exec {
            program: Some(program),
            ..Exec::default()
        }
    }
}

impl Proto for Exec {
    const NAME: &'static str = "codex";

    fn cfg_model(&self) -> String {
        cfg_model()
    }

    fn build(&self, r: &Req) -> (Command, Option<String>) {
        let program = self.program.clone();
        build(program.unwrap_or_else(|| crate::sys::bin("codex")), r)
    }

    fn begin(&mut self, fresh: bool) {
        self.failed = false;
        if fresh {
            self.thread.clear();
            self.used = Some(0);
        }
    }

    fn parse(&mut self, e: &Value, sid: &mut Option<String>) -> Vec<Ev> {
        match e["type"].as_str().unwrap_or("") {
            "thread.started" => {
                let id = sv(e, "thread_id");
                if !self.thread.is_empty() && self.thread != id {
                    self.used = None;
                }
                self.thread = id.clone();
                *sid = Some(id);
                vec![]
            }
            "item.started" | "item.updated" | "item.completed" => {
                item(&e["item"], e["type"] == "item.completed")
                    .into_iter()
                    .collect()
            }
            "turn.completed" => {
                // codex reports the whole session, and its input already holds the cached part
                let n = |k: &str| e["usage"][k].as_u64().unwrap_or(0);
                let all = n("input_tokens").saturating_add(n("output_tokens"));
                let tok = self.used.and_then(|u| all.checked_sub(u));
                self.used = Some(all);
                tok.map(|tok| Ev::Recap { tok, secs: None })
                    .into_iter()
                    .collect()
            }
            "turn.failed" | "error" => {
                let m = e["error"]["message"]
                    .as_str()
                    .map(|x| x.to_string())
                    .unwrap_or_else(|| sv(e, "message"));
                if m.to_lowercase().starts_with("reconnecting") {
                    // codex retries on its own; the turn goes on
                    vec![Ev::Sys(one(&m, 200))]
                } else if m.is_empty() || self.failed {
                    vec![]
                } else {
                    self.failed = true;
                    vec![Ev::Reply(format!("**codex:** {}", one(&m, 200)))]
                }
            }
            _ => vec![],
        }
    }

    fn limits(&self) -> bool {
        false
    }

    fn lists(&self) -> bool {
        true
    }

    fn sessions(cwd: &str) -> Result<Vec<super::super::Sess>, String> {
        history::sessions(&Launch::codex(&[]), cwd)
    }

    fn rewind(sid: &str, back: usize) -> Result<Option<String>, String> {
        history::rewind(&Launch::codex(&[]), sid, back)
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
                        .map(|c| super::super::base(&sv(c, "path")))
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
            let out = crate::text::strip(&sv(it, "aggregated_output"));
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

/// The model in codex's config file, or "codex" when it names none.
pub(super) fn cfg_model() -> String {
    let h = crate::sys::uservar("CODEX_HOME")
        .unwrap_or_else(|| format!("{}/.codex", crate::sys::home()));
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

fn build(program: OsString, r: &Req) -> (Command, Option<String>) {
    let mut cmd = Command::new(program);
    cmd.args(["exec", "--json", "--skip-git-repo-check"]);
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
    // `codex exec resume` knows fewer options than `codex exec` (no `-s`), so they go before it
    if r.tid.is_some() || r.last {
        cmd.arg("resume");
    }
    for f in r.imgs {
        cmd.arg("-i").arg(f);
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
    use serde_json::json;

    use super::super::super::Prompt;
    use super::super::super::cli::Cli;
    use super::*;

    fn args(c: &Cli<Exec>, x: &str) -> (Vec<String>, Option<String>) {
        let p = Prompt {
            text: x,
            imgs: &[],
            mode: 0,
            t: 0,
            effort: "",
        };
        let (cmd, i) = c.build(&p, &[]);
        let v = cmd
            .get_args()
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        (v, i)
    }

    #[test]
    fn a_turn_shows_its_error_once_and_retries_as_system_lines() {
        let mut c = Exec::default();
        let mut ev = |e: Value| c.parse(&e, &mut None);
        let retry =
            ev(json!({"type": "error", "message": "Reconnecting... 1/5 (stream disconnected)"}));
        assert!(matches!(&retry[..], [Ev::Sys(t)] if t.starts_with("Reconnecting")));
        let first = ev(json!({"type": "error", "message": "stream disconnected"}));
        assert!(matches!(&first[..], [Ev::Reply(t)] if t == "**codex:** stream disconnected"));
        let again = ev(json!({"type": "turn.failed", "error": {"message": "stream disconnected"}}));
        assert!(again.is_empty());
        c.begin(false);
        let next = c.parse(
            &json!({"type": "turn.failed", "error": {"message": "x"}}),
            &mut None,
        );
        assert_eq!(next.len(), 1);
    }

    #[test]
    fn a_turn_counts_its_own_tokens_and_cached_ones_once() {
        let mut c = Exec::default();
        let mut turn = |fresh, id: &str, inp: u64, out: u64| {
            c.begin(fresh);
            c.parse(
                &json!({"type": "thread.started", "thread_id": id}),
                &mut None,
            );
            let u =
                json!({"input_tokens": inp, "cached_input_tokens": inp / 2, "output_tokens": out});
            let e = json!({"type": "turn.completed", "usage": u});
            match c.parse(&e, &mut None)[..] {
                [Ev::Recap { tok, .. }] => Some(tok),
                _ => None,
            }
        };
        assert_eq!(turn(true, "a", 1000, 50), Some(1050));
        assert_eq!(turn(false, "a", 2200, 100), Some(1250));
        assert_eq!(turn(false, "b", 9000, 100), None);
        assert_eq!(turn(false, "b", 9500, 200), Some(600));
        assert_eq!(turn(true, "c", 10, 1), Some(11));
    }

    #[test]
    fn the_prompt_goes_through_stdin() {
        let mut c = Cli::new(Exec::default(), vec![]);
        let (v, i) = args(&c, "-x\nline two");
        assert_eq!(v[..2], ["exec", "--json"]);
        assert_eq!(v[v.len() - 2..], ["--", "-"]);
        assert_eq!(i.as_deref(), Some("-x\nline two"));
        c.last = true;
        let (v, _) = args(&c, "x");
        assert_eq!(v[v.len() - 4..], ["resume", "--last", "--", "-"]);
        c.tid = Some("abc".into());
        let (v, _) = args(&c, "x");
        assert!(!v.contains(&"--last".to_string()));
        assert_eq!(v[v.len() - 4..], ["resume", "--", "abc", "-"]);
    }

    #[test]
    fn options_come_before_resume_which_does_not_know_them_all() {
        let mut c = Cli::new(Exec::default(), vec!["-m".into(), "gpt-x".into()]);
        c.tid = Some("abc".into());
        let (v, _) = args(&c, "x");
        let at = |x: &str| v.iter().position(|a| a == x).unwrap();
        assert!(at("-s") < at("resume") && at("-m") < at("resume"));
    }
}
