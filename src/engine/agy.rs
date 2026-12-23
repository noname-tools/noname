//! Antigravity CLI (`agy`) as the engine: one `agy -p ... --output-format stream-json` per message.
//!
//! Event format: <https://antigravity.google/docs/cli/headless/> (`init`, `step_update`, `result`).

use std::process::Command;

use serde_json::Value;

use super::cli::{Proto, Req, keep_tail};
use super::{Call, Ev, Reply, base, one, sv, tail};
use crate::{Ln, St, Tk};

/// agy as a [`Proto`].
#[derive(Default)]
pub(crate) struct Agy {
    /// the end of the current run's stderr
    err: String,
    /// the first stderr line about a refused tool
    denied: Option<String>,
    /// whether the result event came
    fin: bool,
    /// whether reply text already streamed, so the result's copy is not shown again
    said: bool,
}

impl Proto for Agy {
    const NAME: &'static str = "agy";

    fn cfg_model(&self) -> String {
        cfg_model()
    }

    fn build(&self, r: &Req) -> (Command, Option<String>) {
        build(r)
    }

    fn begin(&mut self, _fresh: bool) {
        *self = Agy::default();
    }

    fn parse(&mut self, e: &Value, sid: &mut Option<String>) -> Vec<Ev> {
        match e["event"].as_str().unwrap_or("") {
            "init" => e["init"]["model"]
                .as_str()
                .filter(|m| !m.is_empty())
                .map(|m| Ev::Model(m.to_string()))
                .into_iter()
                .collect(),
            "step_update" => self.step(&e["step_update"], sid),
            "result" => self.result(&e["result"], sid),
            _ => vec![],
        }
    }

    fn stderr(&mut self, l: &str) {
        keep_tail(&mut self.err, l);
        let x = l.to_lowercase();
        if self.denied.is_none()
            && ["permission", "denied", "not allowed"]
                .iter()
                .any(|w| x.contains(w))
        {
            self.denied = Some(one(l, 160));
        }
    }

    fn finish(&mut self) -> Vec<Ev> {
        if !self.fin {
            // the run ended with no result event: sign-in, unknown model, crash
            let ls: Vec<&str> = self
                .err
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let why = if ls.is_empty() {
                "agy ended without an answer (is it installed and signed in? run `agy` once)"
                    .to_string()
            } else {
                ls.iter()
                    .rev()
                    .take(2)
                    .rev()
                    .map(|l| one(l, 160))
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            return vec![Ev::Reply(format!("**agy:** {why}"))];
        }
        // a denied tool is a soft failure: the run still ends well, so say it
        self.denied.take().map(Ev::Sys).into_iter().collect()
    }

    fn reopens(&self) -> bool {
        true
    }

    fn replays(&self) -> bool {
        // agy rewinds only in its own TUI (`/rewind`), not in print mode
        true
    }

    fn command(&mut self, c: &str, arg: &str, _args: &mut Vec<String>) -> Reply {
        // agy answers its own TUI commands itself, which a one-shot print run cannot do
        if matches!(
            c,
            "model"
                | "effort"
                | "usage"
                | "quota"
                | "config"
                | "settings"
                | "logout"
                | "help"
                | "mcp"
                | "permissions"
                | "plan"
                | "agents"
                | "skills"
                | "hooks"
        ) {
            return Reply::Toast(format!(
                "/{c} is an agy menu command: start noname with --model, --effort or --agent instead"
            ));
        }
        // agy knows its own commands and skills: print mode expands them
        let r = if arg.is_empty() {
            format!("/{c}")
        } else {
            format!("/{c} {arg}")
        };
        if super::opencode::split_cmd(&r).is_some() {
            return Reply::Send(r);
        }
        Reply::Unknown
    }
}

/// The model from `~/.gemini/antigravity-cli/settings.json`, or "antigravity".
/// The `init` event replaces it with the real model once a run has started.
pub(crate) fn cfg_model() -> String {
    std::fs::read_to_string(format!(
        "{}/.gemini/antigravity-cli/settings.json",
        crate::sys::home()
    ))
    .ok()
    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    .and_then(|v| {
        ["model", "defaultModel"]
            .iter()
            .find_map(|k| v[*k].as_str().filter(|m| !m.is_empty()).map(String::from))
    })
    // lint-allow(result-to-default): no settings file or an unreadable one just means the default name
    .unwrap_or_else(|| "antigravity".into())
}

/// One `agy -p` per message, like the Codex engine runs one `codex exec`.
/// Slash commands and skills need no special case: print mode expands them itself.
fn build(r: &Req) -> (Command, Option<String>) {
    let x = r.p.text;
    let mut cmd = Command::new(crate::sys::bin("agy"));
    cmd.args(["--output-format", "stream-json"]);
    match r.p.mode {
        2 => {
            cmd.args(["--mode", "plan"]);
        }
        // `--mode auto` needs the terminal sandbox and is not offered to business accounts: accept-edits works everywhere
        1 | 3 => {
            cmd.args(["--mode", "accept-edits"]);
        }
        4 => {
            cmd.arg("--dangerously-skip-permissions");
        }
        _ => {}
    }
    if let Some(id) = r.tid {
        cmd.args(["--conversation", id]);
    } else if r.last {
        cmd.arg("-c");
    }
    // App::codex turns --model into -m; agy spells it out
    cmd.args(
        r.args
            .iter()
            .map(|a| if a == "-m" { "--model" } else { a.as_str() }),
    );
    // print mode takes text only: an image goes in as a file path the agent can open
    let mut p = x.to_string();
    for f in r.imgs {
        p.push_str(&format!("\n\n(attached image: {})", f.display()));
    }
    if r.p.imgs.is_empty() && x.starts_with('/') && x.len() < 2000 && !x.contains(['\r', '\n']) {
        cmd.arg("-p").arg(p);
        return (cmd, None);
    }
    cmd.args(["--input-format", "stream-json"]);
    let l = serde_json::json!({"event": "user", "message": {"content": p}});
    (cmd, Some(format!("{l}\n")))
}

/// The first non-empty string among `keys`, whatever the capitals of the key in `p`.
fn pick(p: &Value, keys: &[&str]) -> String {
    let Some(o) = p.as_object() else {
        return String::new();
    };
    keys.iter()
        .find_map(|k| {
            o.iter()
                .find(|(n, v)| {
                    n.eq_ignore_ascii_case(k) && v.as_str().is_some_and(|s| !s.is_empty())
                })
                .and_then(|(_, v)| v.as_str())
        })
        .unwrap_or("")
        .to_string()
}

impl Agy {
    fn result(&mut self, r: &Value, sid: &mut Option<String>) -> Vec<Ev> {
        let mut v = vec![];
        self.fin = true;
        *sid = Some(sv(r, "conversation_id"));
        let resp = sv(r, "response");
        if !self.said && !resp.trim().is_empty() {
            v.push(Ev::Reply(resp.trim().to_string()));
        }
        let status = sv(r, "status");
        if !status.is_empty() && status != "SUCCESS" {
            let err = sv(r, "error");
            v.push(Ev::Reply(format!(
                "**agy:** {}",
                one(if err.is_empty() { &status } else { &err }, 200)
            )));
        }
        let tok = r["usage"]["total_tokens"].as_u64().unwrap_or(0);
        if tok > 0 {
            let secs = r["duration_seconds"]
                .as_f64()
                .filter(|s| *s > 0.0)
                .map(|s| s as f32);
            v.push(Ev::Recap { tok, secs });
        }
        v
    }

    fn step(&mut self, s: &Value, sid: &mut Option<String>) -> Vec<Ev> {
        *sid = Some(sv(s, "conversation_id"));
        let key = format!("s{}", s["step_index"].as_u64().unwrap_or(u64::MAX));
        let done = sv(s, "state") == "DONE";
        match sv(s, "step_type").as_str() {
            "agent_response" => {
                let text = sv(s, "text_delta");
                self.said |= !text.trim().is_empty();
                vec![Ev::Delta { key, text, done }]
            }
            "tool" => vec![tool(s, key, done)],
            _ => vec![],
        }
    }
}

fn tool(s: &Value, key: String, done: bool) -> Ev {
    let ti = &s["tool_info"];
    let nm = {
        let n = sv(s, "tool_name");
        if n.is_empty() { sv(ti, "name") } else { n }
    };
    let p = &ti["parameters"];
    let lc = nm.to_lowercase();
    let (k, a) = if lc == "run_command" || lc == "send_command_input" {
        (
            Tk::Bash,
            one(&pick(p, &["CommandLine", "Command", "Input"]), 140),
        )
    } else if lc.contains("replace") || lc.contains("write") || lc.contains("edit") {
        (
            Tk::Edit,
            base(&pick(
                p,
                &["TargetFile", "AbsolutePath", "FilePath", "Path", "File"],
            )),
        )
    } else if lc.starts_with("view") || lc.starts_with("list") || lc.starts_with("read_file") {
        (
            Tk::Read,
            base(&pick(
                p,
                &["AbsolutePath", "DirectoryPath", "FilePath", "Path", "File"],
            )),
        )
    } else if lc.contains("grep")
        || lc.contains("find")
        || lc.contains("search_code")
        || lc.contains("codebase")
    {
        (
            Tk::Grep,
            one(
                &pick(p, &["Query", "Pattern", "SearchPattern", "SearchPath"]),
                100,
            ),
        )
    } else if lc.contains("url") || lc.contains("web") || lc.contains("browser") {
        (
            Tk::Web,
            one(&pick(p, &["Url", "URL", "Query", "TaskName", "Task"]), 120),
        )
    } else if lc.contains("subagent") {
        (
            Tk::Task,
            one(
                &pick(p, &["TaskName", "Task", "Description", "Prompt"]),
                120,
            ),
        )
    } else {
        (Tk::Oth, one(&p.to_string(), 80))
    };
    let err = &ti["error"];
    let emsg = if err.is_null() {
        String::new()
    } else {
        err["message"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| err.to_string())
    };
    let st = if !err.is_null() {
        St::Err
    } else if done {
        St::Ok
    } else {
        St::Run
    };
    let out = match &ti["output"] {
        Value::String(o) => o.clone(),
        Value::Null => String::new(),
        o => o.to_string(),
    };
    let out = crate::engine::claude::strip_pub(&if st == St::Err { emsg } else { out });
    let ls: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    let low = out.to_lowercase();
    let sum = match (k, st) {
        (_, St::Run) => String::new(),
        (_, St::Err)
            if low.contains("permission") || low.contains("denied") || low.contains("approval") =>
        {
            "not allowed here, use auto or bypass mode".into()
        }
        (_, St::Err) => ls
            .first()
            .map(|l| one(l, 48))
            .unwrap_or_else(|| "failed".into()),
        (Tk::Bash, _) => ls.last().map(|l| one(l, 48)).unwrap_or_else(|| "ok".into()),
        _ => "done".into(),
    };
    let body: Vec<Ln> = if k == Tk::Bash { tail(&ls) } else { vec![] };
    Ev::Call {
        key,
        call: Call {
            k,
            nm,
            a,
            st,
            sum,
            body,
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::cli::Cli;
    use super::super::{Engine, Prompt};
    use super::*;
    use crate::{App, B};

    fn run(c: &Cli<Agy>, mode: usize, x: &str) -> (Command, Option<String>) {
        let p = Prompt {
            text: x,
            imgs: &[],
            mode,
            t: 0,
            effort: "",
        };
        c.build(&p, &[])
    }

    fn args(c: &Cli<Agy>, mode: usize, x: &str) -> Vec<String> {
        run(c, mode, x)
            .0
            .get_args()
            .map(|s| s.to_string_lossy().to_string())
            .collect()
    }

    fn cli(a: Vec<String>) -> Cli<Agy> {
        Cli::new(Agy::default(), a)
    }

    fn app() -> App {
        App::with_engine(Box::new(cli(vec![]))).unwrap()
    }

    #[test]
    fn a_rewind_starts_a_new_conversation_with_the_kept_chat() {
        let mut a = App::with_engine(Box::new(cli(vec!["-r".into(), "c-1".into()]))).unwrap();
        a.apply(Ev::User("one".into()));
        a.apply(Ev::User("two".into()));
        let i = a.users()[1];
        a.rewind(i, 1);
        assert_eq!(a.users().len(), 1);
        assert_eq!(a.inp, "two");
        assert_eq!(sid(&a), None);
    }

    fn sid(a: &App) -> Option<String> {
        a.en.as_ref().unwrap().session()
    }

    fn step(i: u64, ty: &str, st: &str, extra: Value) -> Value {
        let mut s =
            json!({"conversation_id": "c-1", "step_index": i, "step_type": ty, "state": st});
        for (k, v) in extra.as_object().unwrap() {
            s[k] = v.clone();
        }
        json!({"event": "step_update", "step_update": s})
    }

    fn texts(a: &App) -> Vec<String> {
        a.bs.iter()
            .filter_map(|b| {
                if let B::T(t) = b {
                    Some(t.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn builds_a_print_run() {
        let a = cli(vec![]);
        let v = args(&a, 0, "hello there");
        assert_eq!(
            v,
            [
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json"
            ]
        );
        let (_, i) = run(&a, 0, "-a\nb");
        let i = i.unwrap();
        assert!(i.ends_with('\n') && i.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(&i).unwrap();
        assert_eq!(v, json!({"event": "user", "message": {"content": "-a\nb"}}));
        let (c, i) = run(&a, 0, "/researcher rust");
        assert!(i.is_none());
        assert!(c.get_args().any(|s| s == "-p"));
        assert!(run(&a, 0, "/researcher\nrust").1.is_some());
    }

    #[test]
    fn modes_map_to_agy_flags() {
        let a = cli(vec![]);
        assert!(args(&a, 2, "x").windows(2).any(|w| w == ["--mode", "plan"]));
        assert!(
            args(&a, 3, "x")
                .windows(2)
                .any(|w| w == ["--mode", "accept-edits"])
        );
        assert!(
            args(&a, 1, "x")
                .windows(2)
                .any(|w| w == ["--mode", "accept-edits"])
        );
        assert!(args(&a, 4, "x").contains(&"--dangerously-skip-permissions".to_string()));
        let d = args(&a, 0, "x");
        assert!(
            !d.contains(&"--mode".to_string())
                && !d.contains(&"--dangerously-skip-permissions".to_string())
        );
    }

    #[test]
    fn resume_model_and_slash_commands() {
        let mut a = cli(vec![
            "-c".into(),
            "--model".into(),
            "gemini-x".into(),
            "--effort".into(),
            "high".into(),
        ]);
        let v = args(&a, 0, "/researcher rust");
        assert!(v.contains(&"-c".to_string()));
        assert!(
            v.windows(2).any(|w| w == ["--model", "gemini-x"]) && !v.contains(&"-m".to_string())
        );
        assert!(v.windows(2).any(|w| w == ["--effort", "high"]));
        // a slash command goes through as the prompt: print mode expands it
        assert_eq!(v.last().map(String::as_str), Some("/researcher rust"));
        assert_eq!(a.model(), "gemini-x");
        a.tid = Some("abc".into());
        let v = args(&a, 0, "x");
        assert!(
            v.windows(2).any(|w| w == ["--conversation", "abc"]) && !v.contains(&"-c".to_string())
        );
    }

    #[test]
    fn streams_text_and_joins_deltas() {
        let mut a = app();
        a.feed(json!({"event": "init", "init": {"cwd": "/x", "model": "gemini-3", "permission_mode": "request-review"}}));
        assert_eq!(a.mname, "gemini-3");
        a.feed(step(0, "user_input", "DONE", json!({"text_delta": "hi"})));
        a.feed(step(
            1,
            "agent_response",
            "ACTIVE",
            json!({"text_delta": "Hel"}),
        ));
        a.feed(step(
            1,
            "agent_response",
            "ACTIVE",
            json!({"text_delta": "lo "}),
        ));
        a.feed(step(
            1,
            "agent_response",
            "DONE",
            json!({"text_delta": "world"}),
        ));
        assert_eq!(texts(&a), ["Hello world"]);
        assert_eq!(sid(&a).as_deref(), Some("c-1"));
    }

    #[test]
    fn a_closing_event_with_the_whole_text_does_not_double_it() {
        let mut a = app();
        a.feed(step(
            1,
            "agent_response",
            "ACTIVE",
            json!({"text_delta": "Hello "}),
        ));
        a.feed(step(
            1,
            "agent_response",
            "DONE",
            json!({"text_delta": "Hello world"}),
        ));
        assert_eq!(texts(&a), ["Hello world"]);
        let mut a = app();
        a.feed(step(
            1,
            "agent_response",
            "DONE",
            json!({"text_delta": "one piece"}),
        ));
        assert_eq!(texts(&a), ["one piece"]);
    }

    #[test]
    fn a_closing_event_with_leading_whitespace_does_not_double_it() {
        let mut a = app();
        for (st, d) in [
            ("ACTIVE", "\n"),
            ("ACTIVE", "Hello"),
            ("DONE", "\nHello world"),
        ] {
            a.feed(step(1, "agent_response", st, json!({ "text_delta": d })));
        }
        assert_eq!(texts(&a), ["Hello world"]);
    }

    #[test]
    fn a_shell_tool_goes_from_running_to_done() {
        let mut a = app();
        let ti = |out: Value| json!({"tool_name": "run_command", "tool_info": {"name": "run_command", "parameters": {"CommandLine": "echo hi"}, "output": out}});
        a.feed(step(2, "tool", "ACTIVE", ti(Value::Null)));
        assert!(
            matches!(&a.bs[0], B::Tl(t) if t.k == Tk::Bash && t.st == St::Run && t.a == "echo hi")
        );
        a.feed(step(2, "tool", "DONE", ti(json!("hi\n"))));
        assert_eq!(a.bs.len(), 1);
        assert!(matches!(&a.bs[0], B::Tl(t) if t.st == St::Ok && t.sum == "hi"));
    }

    #[test]
    fn a_failed_tool_is_an_error_and_a_denied_one_says_how_to_allow_it() {
        let mut a = app();
        a.feed(step(0, "tool", "DONE", json!({"tool_name": "view_file", "tool_info": {"parameters": {"AbsolutePath": "/a/b.txt"}, "error": {"type": "NOT_FOUND", "message": "no such file"}}})));
        assert!(
            matches!(&a.bs[0], B::Tl(t) if t.k == Tk::Read && t.a == "b.txt" && t.st == St::Err && t.sum == "no such file")
        );
        a.feed(step(1, "tool", "DONE", json!({"tool_name": "run_command", "tool_info": {"parameters": {"CommandLine": "rm x"}, "error": {"type": "PERMISSION", "message": "permission denied by policy"}}})));
        assert!(
            matches!(&a.bs[1], B::Tl(t) if t.st == St::Err && t.sum.contains("auto or bypass"))
        );
    }

    #[test]
    fn tool_kinds_follow_the_tool_name() {
        let mut a = app();
        for (i, (n, p)) in [
            ("replace_file_content", json!({"TargetFile": "/s/m.rs"})),
            ("grep_search", json!({"Query": "foo"})),
            ("read_url_content", json!({"Url": "https://x.y"})),
            ("mystery", json!({})),
        ]
        .into_iter()
        .enumerate()
        {
            a.feed(step(
                i as u64,
                "tool",
                "DONE",
                json!({"tool_name": n, "tool_info": {"parameters": p}}),
            ));
        }
        let k: Vec<Tk> =
            a.bs.iter()
                .filter_map(|b| if let B::Tl(t) = b { Some(t.k) } else { None })
                .collect();
        assert_eq!(k, [Tk::Edit, Tk::Grep, Tk::Web, Tk::Oth]);
    }

    #[test]
    fn result_shows_time_tokens_and_the_fallback_answer() {
        let mut a = app();
        a.feed(json!({"event": "result", "result": {"conversation_id": "c-9", "status": "SUCCESS", "response": "all done", "duration_seconds": 2.5, "usage": {"total_tokens": 1234}}}));
        assert_eq!(texts(&a), ["all done"]);
        assert!(matches!(a.bs.last(), Some(B::Rc(s, _)) if s == "2.5s  ·  1.2k tok"));
        assert_eq!(sid(&a).as_deref(), Some("c-9"));
        // text that already streamed is not shown a second time
        let mut a = app();
        a.feed(step(
            1,
            "agent_response",
            "DONE",
            json!({"text_delta": "hey"}),
        ));
        a.feed(json!({"event": "result", "result": {"status": "SUCCESS", "response": "hey"}}));
        assert_eq!(texts(&a), ["hey"]);
    }

    #[test]
    fn a_failed_run_shows_its_error() {
        let mut a = app();
        a.feed(json!({"event": "result", "result": {"status": "ERROR", "error": "unknown model", "conversation_id": ""}}));
        assert!(texts(&a).iter().any(|t| t == "**agy:** unknown model"));
        assert_eq!(sid(&a), None);
    }

    #[test]
    fn no_result_event_shows_stderr_at_the_end() {
        let mut a = app();
        a.busy = true;
        a.feed(json!({"event": "_stderr", "text": "authentication required"}));
        a.feed(json!({"type": "_eof"}));
        assert!(
            texts(&a)
                .iter()
                .any(|t| t.contains("authentication required"))
        );
        assert!(!a.busy);
        // nothing on stderr: say what to check
        let mut a = app();
        a.feed(json!({"type": "_eof"}));
        assert!(texts(&a).iter().any(|t| t.contains("signed in")));
    }

    #[test]
    fn a_soft_denial_on_stderr_is_shown_after_a_good_run() {
        let mut a = app();
        a.feed(json!({"event": "_stderr", "text": "progress: 3 steps"}));
        a.feed(json!({"event": "_stderr", "text": "permission needed for command(git): add it under permissions.allow"}));
        a.feed(json!({"event": "result", "result": {"status": "SUCCESS", "response": "ok"}}));
        a.feed(json!({"type": "_eof"}));
        assert!(
            a.bs.iter()
                .any(|b| matches!(b, B::Sys(s) if s.contains("permission needed")))
        );
        assert!(
            !a.bs
                .iter()
                .any(|b| matches!(b, B::Sys(s) if s.contains("progress")))
        );
    }

    #[test]
    fn the_reason_at_the_end_of_a_long_stderr_is_shown() {
        let mut a = app();
        a.busy = true;
        let mut err = |t: String| a.feed(json!({"event": "_stderr", "text": t}));
        for i in 0..1000 {
            err(format!("debug: loading plugin {i}"));
        }
        err("Error: sign in again".into());
        a.feed(json!({"type": "_eof"}));
        assert!(texts(&a).iter().any(|t| t.contains("sign in again")));
    }

    #[test]
    fn a_refused_tool_is_named_after_a_long_stderr_too() {
        let mut a = Agy::default();
        a.stderr("permission needed: rm");
        for i in 0..1000 {
            a.stderr(&format!("debug: loading plugin {i}"));
        }
        a.fin = true;
        assert!(matches!(&a.finish()[..], [Ev::Sys(t)] if t == "permission needed: rm"));
    }

    #[test]
    fn images_go_in_by_path_and_stay_for_the_session() {
        let c = cli(vec![]);
        let img = [("image/png", b"pixels".to_vec())];
        let p = Prompt {
            text: "look",
            imgs: &img,
            mode: 0,
            t: 0,
            effort: "",
        };
        let (_, i) = c.build(&p, &["/tmp/a.png".into()]);
        assert!(i.unwrap().contains("(attached image: /tmp/a.png)"));
        assert!(c.p.reopens());
    }
}
