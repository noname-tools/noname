//! Tests of the engine against a sink, a recorded session and a fake app-server process.

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;
use crate::scratch::Scratch;
use crate::{App, B, St, Tk};

/// A codex engine that finds no permission rules of the person running the tests.
fn engine(launch: Launch, args: Vec<String>) -> Codex {
    let mut e = Codex::launched(launch, args);
    e.server.cfg = "/nonexistent/noname-rules".into();
    e
}

/// Collects what noname writes to app-server.
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("sink lock").extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink {
    fn sent(&self) -> Vec<Value> {
        String::from_utf8_lossy(&self.0.lock().expect("sink lock"))
            .lines()
            .map(|l| serde_json::from_str(l).expect("noname writes JSON lines"))
            .collect()
    }

    fn params(&self, method: &str) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|v| v["method"] == method)
            .map(|v| v["params"].clone())
            .collect()
    }

    /// noname's last answer to the server's request `id`.
    fn answered(&self, id: u64) -> Value {
        self.sent()
            .into_iter()
            .rfind(|v| v["id"] == id && v.get("method").is_none())
            .map(|v| v.get("result").unwrap_or(&v["error"]).clone())
            .unwrap_or(Value::Null)
    }
}

fn nowhere() -> Launch {
    Launch {
        program: "noname-test-no-such-program".into(),
        args: vec![],
        envs: vec![],
    }
}

fn cwd() -> String {
    std::env::current_dir()
        .expect("a working folder")
        .to_string_lossy()
        .into_owned()
}

/// An app whose codex writes into a sink, asked to initialize (request 1).
fn wired(mode: usize, args: &[&str], folder: &str) -> (App, Sink) {
    let s = Sink::default();
    let mut e = engine(nowhere(), args.iter().map(|a| a.to_string()).collect());
    e.server.connect(s.clone(), folder);
    let mut a = App::with_engine(Box::new(e)).expect("app");
    a.mode = mode;
    (a, s)
}

fn say(a: &mut App, text: &str) {
    a.inp = text.into();
    a.submit();
}

/// An app with a running turn `u1` on thread `t1`, after the handshake and `turn/start` (request
/// 5).
fn running(mode: usize) -> (App, Sink) {
    let (mut a, s) = wired(mode, &[], &cwd());
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 2, "result": {"config": {}}}));
    a.feed(json!({"id": 3, "result": {"data": [
        {"model": "m1", "isDefault": true, "defaultReasoningEffort": "medium",
         "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "medium"}]},
    ]}}));
    a.feed(json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "m1"}}));
    a.feed(json!({"id": 5, "result": {"turn": {"id": "u1"}}}));
    (a, s)
}

fn event(a: &mut App, method: &str, mut params: Value) {
    params["threadId"] = json!("t1");
    params["turnId"] = json!("u1");
    a.feed(json!({"method": method, "params": params}));
}

fn ask_command(a: &mut App, id: u64, command: &str) {
    a.feed(
        json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {
        "threadId": "t1", "turnId": "u1", "itemId": format!("c{id}"),
        "command": format!("/bin/bash -lc '{command}'"), "cwd": cwd()}}),
    );
}

fn ask_edit(a: &mut App, id: u64, path: &str) {
    let item = format!("f{id}");
    event(
        a,
        "item/started",
        json!({"item": {"type": "fileChange", "id": item, "status": "inProgress",
            "changes": [{"path": path, "kind": {"type": "add"}, "diff": "x\n"}]}}),
    );
    a.feed(
        json!({"id": id, "method": "item/fileChange/requestApproval", "params": {
        "threadId": "t1", "turnId": "u1", "itemId": item}}),
    );
}

fn questions(a: &App) -> Vec<(String, Option<char>)> {
    a.bs.iter()
        .filter_map(|b| match b {
            B::Ask(k) => Some((k.cmd.clone(), k.ans)),
            _ => None,
        })
        .collect()
}

fn notes(a: &App) -> Vec<String> {
    a.bs.iter()
        .filter_map(|b| match b {
            B::Sys(t) | B::Err(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn mcp_lists_the_servers_codex_reports_and_changes_none() {
    let mut a = faked("serve");
    say(&mut a, "/mcp");
    until(&mut a, |a| {
        a.pk.as_ref().is_some_and(|p| !p.items.is_empty())
    });
    let items = a.pk.as_ref().map(|p| p.items.clone()).unwrap_or_default();
    let shown: Vec<(&str, &str)> = items
        .iter()
        .map(|(n, s, _)| (n.as_str(), s.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("files", "2 tools  connected"),
            ("web", "needs sign in  ·  codex mcp login"),
            ("broken", "failed  no such file"),
            ("off", "disabled"),
            ("later", "1 tools"),
        ]
    );
    let note = a.en.as_mut().and_then(|e| e.mcp(Some(("files", true))));
    assert_eq!(
        note.as_deref(),
        Some("read only here  ·  change them with codex mcp")
    );
}

#[test]
fn mcp_says_why_codex_did_not_list_the_servers() {
    let mut e = engine(fake("old"), vec![]);
    assert!(e.lists_mcp());
    assert_eq!(e.mcp(None), None);
    let t0 = Instant::now();
    let why = loop {
        if let Some(Ev::Mcp(Err(why))) = e.listed() {
            break why;
        }
        assert!(t0.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(why.contains("app-server"), "{why}");
}

#[test]
fn a_recorded_session_shows_in_the_chat_and_answers_its_questions() {
    let (mut a, s) = wired(0, &[], "/work/repo");
    let lines = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/codex/turns.jsonl"
    ))
    .expect("fixture exists");
    let mut messages = ["Create hello.txt and made.txt", "again", "once more"].into_iter();
    let mut limits = vec![];
    for l in lines.lines() {
        if !a.busy
            && let Some(m) = messages.next()
        {
            say(&mut a, m);
        }
        a.feed(serde_json::from_str(l).expect("fixture lines are JSON"));
        if a.h5 > 0.0 {
            limits = vec![a.h5, a.d7];
        }
        if a.ask.is_some() {
            let always = questions(&a)
                .last()
                .is_some_and(|q| q.0.starts_with("touch"));
            a.answer(if always { 'a' } else { 'y' });
        }
    }
    assert!(!a.busy);
    let methods: Vec<String> = s
        .sent()
        .iter()
        .map(|v| crate::engine::sv(v, "method"))
        .filter(|m| !m.is_empty())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "initialized",
            "config/read",
            "model/list",
            "thread/start",
            "turn/start",
            "turn/start",
            "turn/start"
        ]
    );
    assert_eq!(s.answered(0), json!({"decision": "accept"}));
    assert_eq!(s.answered(1), json!({"decision": "acceptForSession"}));
    assert_eq!(s.answered(2), json!({"action": "accept", "content": {}}));
    assert_eq!(s.answered(3), json!({"action": "decline"}));
    let asked = questions(&a);
    assert!(asked[0].0.starts_with("create ") && asked[0].0.ends_with("hello.txt"));
    assert_eq!(asked[1], ("touch made.txt && echo ok".into(), Some('a')));
    assert_eq!(asked[2], ("fx tool ask".into(), Some('y')));
    assert!(
        a.bs.iter()
            .any(|b| matches!(b, B::Th(t) if t == "Planning the file"))
    );
    let tools: Vec<(&str, &str, &str, St)> =
        a.bs.iter()
            .filter_map(|b| match b {
                B::Tl(t) => Some((t.nm.as_str(), t.a.as_str(), t.sum.as_str(), t.st)),
                _ => None,
            })
            .collect();
    assert_eq!(tools[0].0, "edit");
    assert_eq!((tools[0].2, tools[0].3), ("+1 -0", St::Ok));
    assert_eq!(
        tools[1],
        ("bash", "touch made.txt && echo ok", "ok", St::Ok)
    );
    assert_eq!(
        tools[2],
        (
            "bash",
            "for i in 1 2 3; do echo line $i; done; exit 3",
            "exit 3",
            St::Err
        )
    );
    assert_eq!(tools[3], ("fx", "ask", "done", St::Ok));
    assert_eq!(tools[4], ("web", "rust ratatui", "done", St::Ok));
    assert!(
        a.bs.iter()
            .any(|b| matches!(b, B::T(t) if t == "All done."))
    );
    assert!(
        a.bs.iter()
            .any(|b| matches!(b, B::T(t) if t == "after retry"))
    );
    let said = notes(&a);
    assert!(
        said.iter()
            .any(|t| t.contains("Which colour?") && t.ends_with("it was refused"))
    );
    assert!(
        said.last()
            .is_some_and(|t| t.starts_with("codex did not answer: the usage limit is reached (")),
        "{said:?}"
    );
    assert_eq!(limits, [12.0, 40.0]);
    assert_eq!(a.mname, "gpt-5.5");
    assert!(
        a.bs.iter()
            .any(|b| matches!(b, B::Rc(t, _) if t.ends_with("6.1k tok")))
    );
}

#[test]
fn each_mode_picks_its_sandbox_and_approval_policy() {
    for (mode, approval, sandbox, start) in [
        (0, "on-request", "readOnly", "read-only"),
        (1, "on-request", "readOnly", "read-only"),
        (2, "never", "readOnly", "read-only"),
        (3, "on-request", "workspaceWrite", "workspace-write"),
        (4, "never", "dangerFullAccess", "danger-full-access"),
    ] {
        let (_a, s) = running(mode);
        let thread = &s.params("thread/start")[0];
        assert_eq!(thread["sandbox"], start, "mode {mode}");
        assert_eq!(thread["approvalPolicy"], approval);
        assert_eq!(thread["approvalsReviewer"], "user");
        let turn = &s.params("turn/start")[0];
        assert_eq!(turn["sandboxPolicy"]["type"], sandbox);
        assert_eq!(turn["approvalPolicy"], approval);
    }
}

#[test]
fn auto_mode_keeps_the_workspace_settings_of_codex() {
    let (mut a, s) = wired(3, &[], &cwd());
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "m1"}}));
    assert!(
        s.params("turn/start").is_empty(),
        "the config is not in yet"
    );
    a.feed(
        json!({"id": 2, "result": {"config": {"sandbox_workspace_write": {
        "writable_roots": ["/data"], "network_access": true}}}}),
    );
    let policy = &s.params("turn/start")[0]["sandboxPolicy"];
    assert_eq!(policy["writableRoots"], json!(["/data"]));
    assert_eq!(policy["networkAccess"], true);
    assert_eq!(policy["excludeSlashTmp"], false);
}

#[test]
fn questions_are_shown_one_at_a_time() {
    let (mut a, s) = running(0);
    ask_command(&mut a, 7, "first");
    ask_command(&mut a, 8, "second");
    assert_eq!(questions(&a), [("first".into(), None)]);
    a.answer('y');
    assert_eq!(s.answered(7), json!({"decision": "accept"}));
    assert_eq!(s.answered(8), Value::Null);
    assert_eq!(questions(&a)[1], ("second".into(), None));
    a.answer('n');
    assert_eq!(s.answered(8), json!({"decision": "decline"}));
}

#[test]
fn accept_edits_takes_edits_in_the_project_and_asks_for_the_rest() {
    let (mut a, s) = running(1);
    ask_edit(&mut a, 7, &format!("{}/src/new.rs", cwd()));
    assert!(questions(&a).is_empty());
    assert_eq!(s.answered(7), json!({"decision": "accept"}));
    ask_edit(&mut a, 8, &format!("{}/.git/config", cwd()));
    assert_eq!(questions(&a).len(), 1);
    a.answer('n');
    ask_command(&mut a, 9, "rm x");
    assert_eq!(questions(&a).len(), 2);
    assert_eq!(s.answered(9), Value::Null);
}

#[test]
fn plan_refuses_and_auto_allows_without_a_question() {
    for (mode, decision) in [(2, "decline"), (3, "accept"), (4, "accept")] {
        let (mut a, s) = running(mode);
        ask_command(&mut a, 7, "touch x");
        ask_edit(&mut a, 8, "/etc/hosts");
        assert!(questions(&a).is_empty(), "mode {mode}");
        assert_eq!(s.answered(7), json!({"decision": decision}));
        assert_eq!(s.answered(8), json!({"decision": decision}));
    }
}

#[test]
fn a_mode_changed_during_a_turn_counts_from_the_next_question_on() {
    let (mut a, s) = running(0);
    ask_command(&mut a, 7, "first");
    ask_command(&mut a, 8, "second");
    a.lmode(3);
    assert_eq!(s.answered(7), Value::Null, "the question on screen stays");
    a.answer('y');
    assert_eq!(s.answered(8), json!({"decision": "accept"}));
    assert_eq!(questions(&a).len(), 1);
    a.lmode(0);
    ask_command(&mut a, 9, "third");
    assert_eq!(questions(&a).len(), 2);
}

#[test]
fn a_question_codex_settles_itself_is_withdrawn_for_the_next_one() {
    let (mut a, s) = running(0);
    ask_command(&mut a, 7, "first");
    ask_command(&mut a, 8, "second");
    event(&mut a, "serverRequest/resolved", json!({"requestId": 7}));
    assert_eq!(
        questions(&a),
        [("first".into(), Some('w')), ("second".into(), None)]
    );
    a.answer('y');
    assert_eq!(s.answered(7), Value::Null);
    assert_eq!(s.answered(8), json!({"decision": "accept"}));
}

#[test]
fn a_request_noname_cannot_show_is_refused_and_named() {
    let (mut a, s) = running(0);
    a.feed(
        json!({"id": 7, "method": "item/tool/requestUserInput", "params": {
        "threadId": "t1", "turnId": "u1", "questions": [{"question": "Which one?"}]}}),
    );
    a.feed(json!({"id": 8, "method": "something/new", "params": {}}));
    assert_eq!(s.answered(7)["code"], -32601);
    assert_eq!(s.answered(8)["code"], -32601);
    let said = notes(&a);
    assert_eq!(
        said,
        [
            "codex asked \"Which one?\", which noname cannot show, so it was refused",
            "codex asked for something/new, which noname cannot show, so it was refused",
        ]
    );
    assert!(questions(&a).is_empty());
}

#[test]
fn esc_interrupts_the_turn_and_the_next_message_waits_for_its_end() {
    let (mut a, s) = running(0);
    ask_command(&mut a, 7, "slow");
    a.stop();
    assert_eq!(s.answered(7), json!({"decision": "cancel"}));
    assert_eq!(
        s.params("turn/interrupt")[0],
        json!({"threadId": "t1", "turnId": "u1"})
    );
    assert!(!a.busy);
    event(
        &mut a,
        "item/completed",
        json!({"item": {"type": "agentMessage", "id": "m", "text": "too late"}}),
    );
    ask_command(&mut a, 8, "late");
    assert_eq!(s.answered(8), json!({"decision": "cancel"}));
    say(&mut a, "next");
    assert_eq!(s.params("turn/start").len(), 1, "the old turn still runs");
    event(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "interrupted"}}),
    );
    assert_eq!(s.params("turn/start").len(), 2);
    assert_eq!(s.params("turn/start")[1]["input"][0]["text"], "next");
    assert!(a.busy);
    assert!(!a.bs.iter().any(|b| matches!(b, B::T(t) if t == "too late")));
}

#[test]
fn a_turn_stopped_before_codex_named_it_is_interrupted_once_it_has() {
    let (mut a, s) = wired(0, &[], &cwd());
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 2, "result": {"config": {}}}));
    a.feed(json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "m1"}}));
    a.stop();
    assert!(s.params("turn/interrupt").is_empty());
    a.feed(json!({"id": 5, "result": {"turn": {"id": "u1"}}}));
    assert_eq!(s.params("turn/interrupt")[0]["turnId"], "u1");
}

#[test]
fn model_and_effort_go_with_the_next_turn() {
    let (mut a, s) = running(0);
    event(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "completed"}}),
    );
    assert!(a.cmds().iter().any(|c| c.0 == "effort"));
    a.cmd("effort max");
    a.cmd("effort low");
    a.cmd("model m2");
    assert_eq!(a.mname, "m2");
    say(&mut a, "two");
    let turn = &s.params("turn/start")[1];
    assert_eq!(
        (&turn["model"], &turn["effort"]),
        (&json!("m2"), &json!("low"))
    );
    assert!(s.params("turn/start")[0].get("model").is_none());
    assert!(s.params("turn/start")[0].get("effort").is_none());
}

#[test]
fn the_default_row_of_the_picker_drops_the_model_picked_before() {
    let (mut a, s) = running(0);
    event(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "completed"}}),
    );
    a.switch("codex\tm2");
    assert_eq!(a.mname, "m2");
    a.switch("codex\t");
    assert_ne!(a.mname, "m2");
    say(&mut a, "two");
    assert_ne!(s.params("turn/start")[1]["model"], "m2");
}

#[test]
fn an_effort_the_model_lacks_is_not_taken() {
    let (mut a, s) = running(0);
    a.cmd("effort max");
    event(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "completed"}}),
    );
    say(&mut a, "two");
    assert!(s.params("turn/start")[1].get("effort").is_none());
}

#[test]
fn a_turn_counts_its_own_tokens_and_shows_title_and_plan() {
    let (mut a, _s) = running(0);
    for (total, last) in [(1000, 1000), (1000, 1000), (2500, 1500)] {
        event(
            &mut a,
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {"total": {"totalTokens": total}, "last": {"totalTokens": last}}}),
        );
    }
    event(
        &mut a,
        "thread/name/updated",
        json!({"threadName": "Fix it"}),
    );
    event(
        &mut a,
        "turn/plan/updated",
        json!({"plan": [{"step": "a", "status": "completed"},
            {"step": "b", "status": "inProgress"}, {"step": "c", "status": "pending"}]}),
    );
    event(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "completed"}}),
    );
    assert!(
        a.bs.iter()
            .any(|b| matches!(b, B::Rc(t, _) if t.ends_with("2.5k tok")))
    );
    assert_eq!(a.stitle, "Fix it");
    assert_eq!(a.todo, [(2, "a".into()), (1, "b".into()), (0, "c".into())]);
}

#[test]
fn only_the_five_hour_and_weekly_windows_fill_the_bars() {
    let (mut a, _s) = running(0);
    let window = |minutes: u64| json!({"usedPercent": 50, "windowDurationMins": minutes});
    a.feed(json!({"method": "account/rateLimits/updated", "params": {
        "rateLimits": {"limitId": "codex_other", "primary": window(300)}}}));
    a.feed(json!({"method": "account/rateLimits/updated", "params": {
        "rateLimits": {"limitId": "codex", "primary": window(60)}}}));
    assert_eq!((a.h5, a.d7), (-1.0, -1.0));
    a.feed(json!({"method": "account/rateLimits/updated", "params": {
        "rateLimits": {"primary": window(10080)}}}));
    assert_eq!((a.h5, a.d7), (-1.0, 50.0));
}

#[test]
fn a_retry_is_shown_and_a_live_command_shows_its_output() {
    let (mut a, _s) = running(0);
    event(
        &mut a,
        "error",
        json!({"error": {"message": "Reconnecting... 1/5"}, "willRetry": true}),
    );
    assert_eq!(
        a.retry.as_ref().map(|r| r.0.as_str()),
        Some("Reconnecting... 1/5")
    );
    event(
        &mut a,
        "item/started",
        json!({"item": {"type": "commandExecution", "id": "c", "command": "cargo build",
            "status": "inProgress"}}),
    );
    assert!(a.retry.is_none());
    for _ in 0..3000 {
        event(
            &mut a,
            "item/commandExecution/outputDelta",
            json!({"itemId": "c", "delta": "compiling something ü\n"}),
        );
    }
    let Some(B::Tl(t)) = a.bs.iter().find(|b| matches!(b, B::Tl(_))) else {
        panic!("a tool");
    };
    assert_eq!((t.k, t.st, t.body.len()), (Tk::Bash, St::Run, 12));
    a.stop();
    assert!(notes(&a).contains(&"interrupted".to_string()));
}

#[test]
fn reasoning_streams_and_other_threads_stay_out() {
    let (mut a, _s) = running(0);
    let part = |a: &mut App, method: &str, delta: &str| {
        event(a, method, json!({"itemId": "r", "delta": delta}));
    };
    part(&mut a, "item/reasoning/summaryTextDelta", "**One**");
    part(&mut a, "item/reasoning/summaryPartAdded", "");
    part(&mut a, "item/reasoning/summaryTextDelta", "two");
    a.feed(json!({"method": "item/agentMessage/delta", "params": {
        "threadId": "other", "turnId": "u1", "itemId": "x", "delta": "subagent"}}));
    a.feed(json!({"method": "turn/completed", "params": {
        "threadId": "other", "turn": {"id": "u9", "status": "completed"}}}));
    assert!(a.busy);
    assert!(
        a.bs.iter()
            .any(|b| matches!(b, B::Th(t) if t == "One\n\ntwo"))
    );
    assert!(!a.bs.iter().any(|b| matches!(b, B::T(t) if t == "subagent")));
}

#[test]
fn a_new_thread_hears_the_kept_chat_and_images_go_as_data() {
    let s = Sink::default();
    let mut e = engine(nowhere(), vec![]);
    e.server.connect(s.clone(), &cwd());
    assert_eq!(e.carry("User: one".into()), None);
    let img = [("image/png", b"pixels".to_vec())];
    let prompt = Prompt {
        text: "two",
        imgs: &img,
        mode: 0,
        t: 0,
        effort: "high",
    };
    e.send(&prompt).expect("sent");
    e.ingest(json!({"id": 1, "result": {}}));
    e.ingest(json!({"id": 2, "result": {"config": {}}}));
    e.ingest(json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "m1"}}));
    let turn = &s.params("turn/start")[0];
    let text = turn["input"][0]["text"].as_str().expect("text");
    assert!(
        text.contains("User: one") && text.ends_with("\n\ntwo"),
        "{text}"
    );
    assert_eq!(turn["input"][1]["url"], "data:image/png;base64,cGl4ZWxz");
    assert_eq!(turn["effort"], "high");
}

#[test]
fn resume_and_extra_arguments_reach_app_server() {
    let args = ["-r", "old", "--config", "a=1", "--search", "-m", "m9"];
    let (mut a, s) = wired(0, &args, &cwd());
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 2, "result": {"config": {}}}));
    let resume = &s.params("thread/resume")[0];
    assert_eq!(
        (&resume["threadId"], &resume["model"]),
        (&json!("old"), &json!("m9"))
    );
    a.epump();
    assert!(
        notes(&a)
            .iter()
            .any(|t| t.contains("does not take --search"))
    );
    let e = engine(nowhere(), args.map(String::from).to_vec());
    assert_eq!(e.server.launch.args, ["--config", "a=1"]);
}

#[test]
fn continue_picks_the_latest_session_of_the_folder() {
    let (mut a, s) = wired(0, &["-c"], &cwd());
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 2, "result": {"config": {}}}));
    assert_eq!(s.params("thread/list")[0]["limit"], 1);
    a.feed(json!({"id": 4, "result": {"data": [{"id": "latest"}]}}));
    assert_eq!(s.params("thread/resume")[0]["threadId"], "latest");
}

#[test]
fn a_session_that_cannot_be_resumed_is_said_and_not_replaced() {
    let (mut a, s) = wired(0, &["-r", "gone"], &cwd());
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 4, "error": {"code": -32600, "message": "no rollout found"}}));
    assert!(!a.busy);
    assert_eq!(
        notes(&a).last().map(String::as_str),
        Some("codex cannot resume session gone: no rollout found  ·  /clear starts a new one")
    );
    assert!(s.params("thread/start").is_empty());
}

#[test]
fn an_app_server_that_never_answers_is_left_for_exec() {
    let (mut a, _s) = wired(0, &[], &cwd());
    say(&mut a, "go");
    let Some(e) = &mut a.en else {
        panic!("an engine");
    };
    let v = e.poll();
    assert!(v.is_empty(), "it still has time");
    let mut c = engine(nowhere(), vec![]);
    c.server.connect(Sink::default(), &cwd());
    c.server.expire();
    let v = c.poll();
    assert!(matches!(&v[..], [Ev::Sys(t)] if t.contains("(it did not answer)")));
    assert!(c.exec.is_some());
}

/// Not a test: the fake app-server the tests below start this binary as.
#[test]
fn fake_app_server() {
    let Ok(kind) = std::env::var("NONAME_FAKE_CODEX") else {
        return;
    };
    if kind == "old" {
        eprintln!("error: unrecognized subcommand 'app-server'");
        std::process::exit(2);
    }
    let out = std::io::stdout();
    let mut out = out.lock();
    let mut send = |v: Value| {
        writeln!(out, "{v}")
            .and_then(|()| out.flush())
            .expect("stdout");
    };
    let ends_the_line_the_test_harness_left_open = json!({});
    send(ends_the_line_the_test_harness_left_open);
    let mut thread = "t1".to_string();
    for line in std::io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.expect("stdin")).expect("JSON");
        let (id, p) = (&v["id"], &v["params"]);
        match v["method"].as_str() {
            Some("thread/start" | "thread/resume") if kind == "no-threads" => send(json!({
                "id": id, "error": {"code": -32600, "message": "unknown variant `thread/start`"}})),
            Some("thread/start" | "thread/resume") => {
                thread = p["threadId"].as_str().unwrap_or("t1").to_string();
                send(json!({"id": id, "result": {"thread": {"id": thread}, "model": "fake"}}));
            }
            Some("turn/start") => {
                let text = p["input"][0]["text"].as_str().unwrap_or("").to_string();
                if text == "die" {
                    eprintln!("boom");
                    std::process::exit(1);
                }
                send(json!({"id": id, "result": {"turn": {"id": "u"}}}));
                send(
                    json!({"id": 100, "method": "item/commandExecution/requestApproval",
                    "params": {"threadId": thread, "turnId": "u", "command": text}}),
                );
            }
            Some("thread/turns/list") => send(json!({"id": id, "result": {
                "data": [{"id": "a"}, {"id": "b"}], "nextCursor": null}})),
            Some("thread/fork") => send(json!({"id": id, "result": {
                "thread": {"id": format!("fork-after-{}", p["lastTurnId"].as_str().unwrap_or(""))}}})),
            Some("thread/list") => send(json!({"id": id, "result": {"data": [
                {"id": "t1", "preview": "one", "updatedAt": 0},
                {"id": "t2", "preview": "two", "updatedAt": 0}]}})),
            Some("mcpServerStatus/list") if p["cursor"].is_null() => {
                send(json!({"id": id, "result": {"nextCursor": "2", "data": [
                    {"name": "files", "runtimeStatus": "connected", "authStatus": "unsupported",
                        "tools": {"a": {}, "b": {}}},
                    {"name": "web", "runtimeStatus": null, "authStatus": "notLoggedIn", "tools": {}},
                ]}}))
            }
            Some("mcpServerStatus/list") => send(json!({"id": id, "result": {"data": [
                {"name": "broken", "runtimeStatus": "failed", "authStatus": "unknown",
                    "tools": {}, "toolsError": "\u{1b}[31mno such file\u{1b}[0m"},
                {"name": "off", "runtimeStatus": "disabled", "authStatus": "unknown", "tools": {}},
                {"name": "later", "authStatus": "unsupported", "tools": {"a": {}}},
            ]}})),
            Some("model/list") => send(json!({"id": id, "result": {"data": [
                {"model": "m2"}, {"model": "m1"}], "nextCursor": null}})),
            Some(_) if !id.is_null() => send(json!({"id": id, "result": {}})),
            Some(_) => {}
            None => {
                let answer = v["result"]["decision"].as_str().unwrap_or("").to_string();
                send(
                    json!({"method": "item/completed", "params": {"threadId": thread,
                    "turnId": "u", "item": {"type": "agentMessage", "id": "m",
                    "text": format!("{thread}: {answer}")}}}),
                );
                send(
                    json!({"method": "turn/completed", "params": {"threadId": thread,
                    "turn": {"id": "u", "status": "completed"}}}),
                );
            }
        }
    }
}

/// A launch that runs [`fake_app_server`] as the kind `kind`.
fn fake(kind: &str) -> Launch {
    let args = [
        "--exact",
        "engine::codex::tests::fake_app_server",
        "--nocapture",
        "--quiet",
    ];
    Launch {
        program: std::env::current_exe().expect("this test binary").into(),
        args: args.map(String::from).to_vec(),
        envs: vec![("NONAME_FAKE_CODEX".into(), kind.into())],
    }
}

fn until(a: &mut App, done: impl Fn(&App) -> bool) {
    let t0 = Instant::now();
    while !done(a) {
        assert!(t0.elapsed() < Duration::from_secs(60), "{:?}", notes(a));
        a.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn faked(kind: &str) -> App {
    let e = engine(fake(kind), vec![]);
    let mut a = App::with_engine(Box::new(e)).expect("app");
    a.mode = 0;
    a
}

fn answered(a: &mut App, text: &str) {
    say(a, text);
    until(a, |a| a.ask.is_some());
    a.answer('y');
    until(a, |a| !a.busy);
}

#[test]
fn the_process_stays_for_the_session_and_is_restarted_when_it_ended() {
    let mut a = faked("serve");
    answered(&mut a, "one");
    answered(&mut a, "two");
    say(&mut a, "die");
    until(&mut a, |a| !a.busy);
    assert_eq!(
        notes(&a).last().map(String::as_str),
        Some("codex app-server stopped (boom)  ·  send the message again")
    );
    answered(&mut a, "three");
    let replies =
        a.bs.iter()
            .filter(|b| matches!(b, B::T(t) if t == "t1: accept"))
            .count();
    assert_eq!(replies, 3);
}

#[test]
fn a_codex_without_app_server_runs_exec_and_says_so_once() {
    for kind in ["old", "no-threads"] {
        let mut a = faked(kind);
        say(&mut a, "one");
        until(&mut a, |a| !a.busy);
        say(&mut a, "two");
        until(&mut a, |a| !a.busy);
        let said = notes(&a);
        let fell: Vec<&String> = said.iter().filter(|t| t.contains("cannot ask")).collect();
        assert_eq!(fell.len(), 1, "{kind}: {said:?}");
        let failed_exec_runs_of_this_test_binary = said
            .iter()
            .filter(|t| t.starts_with("codex did not answer"))
            .count();
        assert_eq!(failed_exec_runs_of_this_test_binary, 2, "{kind}: {said:?}");
    }
}

#[test]
fn a_missing_codex_is_said_without_a_fallback() {
    let mut a = App::with_engine(Box::new(engine(nowhere(), vec![]))).expect("app");
    say(&mut a, "one");
    assert!(!a.busy);
    assert!(
        notes(&a)
            .last()
            .is_some_and(|t| t.starts_with("the message was not sent: codex not found"))
    );
}

#[test]
fn sessions_rewind_and_models_come_from_short_lived_app_servers() {
    let mut e = engine(fake("serve"), vec!["-r".into(), "t1".into()]);
    let list = e.sessions().expect("listable")().expect("listed");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].0, "t2");
    let cut = e.rewind(1, "").expect("cuttable").expect("work")().expect("cut");
    assert_eq!(cut.as_deref(), Some("fork-after-a"));
    e.rewound(cut);
    assert_eq!(e.session().as_deref(), Some("fork-after-a"));
    assert!(!e.blank());
    let all = e.rewind(2, "").expect("cuttable").expect("work")().expect("cut");
    e.rewound(all);
    assert!(e.blank());
    assert_eq!(
        history::models(&fake("serve")),
        Ok(vec!["m2".into(), "m1".into()])
    );
}

/// An app like [`running`], whose permission rules for all projects are `rules`.
fn ruled(mode: usize, rules: Value) -> (App, Sink, Scratch) {
    let d = Scratch::new("codex-rules");
    let text = json!({ "permissions": rules }).to_string();
    std::fs::write(d.join("permissions.json"), text).expect("written");
    let s = Sink::default();
    let mut e = engine(nowhere(), vec![]);
    e.server.cfg = d.path().to_path_buf();
    e.server.connect(s.clone(), &cwd());
    let mut a = App::with_engine(Box::new(e)).expect("app");
    a.mode = mode;
    say(&mut a, "go");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 2, "result": {"config": {}}}));
    a.feed(json!({"id": 3, "result": {"data": []}}));
    a.feed(json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "m1"}}));
    a.feed(json!({"id": 5, "result": {"turn": {"id": "u1"}}}));
    (a, s, d)
}

fn request(a: &mut App, id: u64, method: &str, mut params: Value) {
    params["threadId"] = json!("t1");
    params["turnId"] = json!("u1");
    a.feed(json!({"id": id, "method": method, "params": params}));
}

fn ask_raw(a: &mut App, id: u64, mut params: Value) {
    params["itemId"] = json!(format!("c{id}"));
    if params["cwd"].is_null() {
        params["cwd"] = json!(cwd());
    }
    request(a, id, "item/commandExecution/requestApproval", params);
}

fn blocks(a: &App) -> Vec<(String, St)> {
    a.bs.iter()
        .filter_map(|b| match b {
            B::Tl(t) => Some((t.sum.clone(), t.st)),
            _ => None,
        })
        .collect()
}

const ACCEPT: &str = "accept";
const DECLINE: &str = "decline";

fn decision(d: &str) -> Value {
    json!({ "decision": d })
}

#[test]
fn a_deny_rule_refuses_in_every_mode_and_is_named_in_the_chat() {
    for mode in 0..5 {
        let (mut a, s, _d) = ruled(mode, json!({"deny": ["Bash(rm *)"]}));
        let item = json!({"type": "commandExecution", "id": "c7", "status": "inProgress",
            "command": "/bin/bash -lc 'ls && rm -rf x'", "cwd": cwd()});
        event(&mut a, "item/started", json!({ "item": item }));
        ask_command(&mut a, 7, "ls && rm -rf x");
        assert_eq!(s.answered(7), decision(DECLINE), "mode {mode}");
        assert!(questions(&a).is_empty(), "mode {mode}");
        let denied = ("denied by your rule Bash(rm *)".to_string(), St::Err);
        assert_eq!(blocks(&a), std::slice::from_ref(&denied), "mode {mode}");
        let mut done = item.clone();
        done["status"] = json!("declined");
        event(&mut a, "item/completed", json!({ "item": done }));
        assert_eq!(blocks(&a), [denied], "mode {mode}");
        ask_command(&mut a, 8, "rm y");
        assert!(
            notes(&a)
                .iter()
                .any(|t| t == "denied by your rule Bash(rm *): rm y"),
            "{:?}",
            notes(&a)
        );
    }
}

#[test]
fn a_deny_rule_reads_the_scripts_codex_hands_to_powershell() {
    let (mut a, s, _d) = ruled(4, json!({"deny": ["Bash(rm *)"]}));
    for (id, command) in [
        (7, r#""C:\\Program Files\\pwsh.exe" -Command 'rm -r x'"#),
        (8, r#"powershell.exe -NoProfile -Command "cd a; rm x""#),
        (9, r#"pwsh -c 'rm x'"#),
    ] {
        ask_raw(&mut a, id, json!({ "command": command }));
        assert_eq!(s.answered(id), decision(DECLINE), "{command}");
    }
}

#[test]
fn an_ask_rule_asks_in_auto_and_bypass_and_no_answer_outlasts_it() {
    for mode in [1, 3, 4] {
        let (mut a, s, _d) = ruled(mode, json!({"ask": ["Bash(git push *)"]}));
        ask_command(&mut a, 7, "git push origin");
        assert_eq!(questions(&a).len(), 1, "mode {mode}");
        assert_eq!(s.answered(7), Value::Null);
        a.answer('a');
        assert_eq!(s.answered(7), decision(ACCEPT));
    }
}

#[test]
fn an_allow_rule_approves_one_command_once() {
    let rules = json!({"allow": ["Bash(touch *)"]});
    let (mut a, s, _d) = ruled(0, rules.clone());
    ask_command(&mut a, 7, "touch x");
    assert_eq!(s.answered(7), decision(ACCEPT));
    assert!(questions(&a).is_empty());
    ask_command(&mut a, 8, "touch x && curl example.com");
    assert_eq!(s.answered(8), Value::Null);

    let (mut a, s, _d) = ruled(2, rules);
    ask_command(&mut a, 7, "touch x");
    assert_eq!(s.answered(7), decision(DECLINE), "plan mode");
}

#[test]
fn an_allow_rule_leaves_what_is_more_than_the_command_to_the_user() {
    for more in [
        json!({"kind": "writeStdin"}),
        json!({"networkApprovalContext": {"host": "example.com", "protocol": "https"}}),
        json!({"cwd": "/"}),
    ] {
        let (mut a, s, _d) = ruled(0, json!({"allow": ["Bash(touch *)"]}));
        let mut params = more.clone();
        params["command"] = json!("/bin/bash -lc 'touch x'");
        ask_raw(&mut a, 7, params);
        assert_eq!(s.answered(7), Value::Null, "{more}");
        assert_eq!(questions(&a).len(), 1, "{more}");
    }
}

#[test]
fn p_writes_the_rule_and_answers_the_waiting_question_it_covers() {
    let (mut a, s, d) = ruled(0, json!({}));
    ask_command(&mut a, 7, "touch x");
    ask_command(&mut a, 8, "touch x");
    a.answer('p');
    assert_eq!(s.answered(7), decision(ACCEPT));
    assert_eq!(s.answered(8), decision(ACCEPT));
    assert_eq!(questions(&a).len(), 1);
    let saved: Vec<String> = std::fs::read_dir(d.join("permissions"))
        .expect("a project file")
        .map(|f| std::fs::read_to_string(f.expect("entry").path()).expect("readable"))
        .collect();
    assert!(saved.concat().contains("Bash(touch x)"), "{saved:?}");
}

#[test]
fn rules_judge_every_file_codex_would_change() {
    let inside = format!("{}/src/new.rs", cwd());
    let rules = json!({"allow": ["Edit(./src/**)"], "deny": ["Edit(./keep/**)"]});
    let (mut a, s, _d) = ruled(0, rules.clone());
    ask_edit(&mut a, 7, &inside);
    assert_eq!(s.answered(7), decision(ACCEPT));
    let change = json!({"type": "fileChange", "id": "f8", "status": "inProgress",
        "changes": [{"path": inside, "diff": "x\n", "kind":
            {"type": "update", "move_path": format!("{}/keep/it.rs", cwd())}}]});
    event(&mut a, "item/started", json!({ "item": change }));
    request(
        &mut a,
        8,
        "item/fileChange/requestApproval",
        json!({"itemId": "f8"}),
    );
    assert_eq!(s.answered(8), decision(DECLINE));
    request(
        &mut a,
        9,
        "item/fileChange/requestApproval",
        json!({"itemId": "f7", "grantRoot": cwd()}),
    );
    assert_eq!(
        s.answered(9),
        Value::Null,
        "writing a whole folder is asked"
    );
}

#[test]
fn a_read_rule_grants_reading_for_one_turn_and_never_writing() {
    let inside = format!("{}/docs", cwd());
    let (mut a, s, _d) = ruled(0, json!({"allow": ["Read", "Edit"]}));
    let grant = |key: &str| json!({"permissions": {"fileSystem": {key: [inside]}}});
    request(&mut a, 7, "item/permissions/requestApproval", grant("read"));
    assert_eq!(s.answered(7)["scope"], "turn");
    assert_eq!(
        s.answered(7)["permissions"]["fileSystem"]["read"],
        json!([inside])
    );
    request(
        &mut a,
        8,
        "item/permissions/requestApproval",
        grant("write"),
    );
    assert_eq!(s.answered(8), Value::Null);
}

#[test]
fn rules_name_the_mcp_tools_of_codex() {
    let rules = json!({"allow": ["mcp__fx__echo"], "deny": ["mcp__fx__wipe"]});
    let (mut a, s, _d) = ruled(0, rules);
    let call = |tool: &str| {
        json!({"serverName": "fx", "_meta": {"codex_approval_kind": "mcp_tool_call",
            "persist": ["session"], "tool_name": tool, "tool_params": {}}})
    };
    request(&mut a, 7, "mcpServer/elicitation/request", call("echo"));
    assert_eq!(s.answered(7), json!({"action": "accept", "content": {}}));
    request(&mut a, 8, "mcpServer/elicitation/request", call("wipe"));
    assert_eq!(s.answered(8), json!({"action": "decline"}));
    assert!(
        notes(&a)
            .iter()
            .any(|t| t.starts_with("denied by your rule mcp__fx__wipe: fx tool wipe")),
        "{:?}",
        notes(&a)
    );
}

#[test]
fn a_broken_rules_file_is_said_once_and_only_denies() {
    let (mut a, s, d) = ruled(0, json!({}));
    let text = "{\"permissions\": {\"allow\": [\"Bash(touch *)\"], \"deny\": [\"Bash(rm *)\", 1]}}";
    std::fs::write(d.join("permissions.json"), text).expect("written");
    ask_command(&mut a, 7, "rm x");
    assert_eq!(s.answered(7), decision(DECLINE));
    ask_command(&mut a, 8, "touch x");
    assert_eq!(s.answered(8), Value::Null);
    let said =
        a.bs.iter()
            .filter(|b| matches!(b, B::T(t) | B::Sys(t) if t.contains("**permissions:**")))
            .count();
    assert_eq!(said, 1);
}

fn finished(a: &mut App) {
    event(
        a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "completed"}}),
    );
}

#[test]
fn compact_runs_as_a_turn_of_the_thread() {
    let (mut a, s) = running(0);
    finished(&mut a);
    a.cmd("compact the plan");
    assert!(a.busy);
    assert_eq!(s.params("thread/compact/start")[0]["threadId"], "t1");
    a.epump();
    assert!(notes(&a).iter().any(|n| n.contains("what to keep")));
    a.feed(json!({"id": 6, "result": {}}));
    a.feed(json!({"method": "turn/started", "params": {"threadId": "t1", "turn": {"id": "u2"}}}));
    a.feed(json!({"method": "turn/completed",
        "params": {"threadId": "t1", "turn": {"id": "u2", "status": "completed"}}}));
    assert!(!a.busy);
}

/// A codex that has had one turn and was asked to compact, and has answered that.
fn compacting() -> (Codex, Sink) {
    let s = Sink::default();
    let mut c = Codex::launched(nowhere(), vec![]);
    c.server.connect(s.clone(), &cwd());
    let p = Prompt {
        text: "go",
        imgs: &[],
        mode: 0,
        t: 0,
        effort: "",
    };
    c.send(&p).expect("sent");
    for r in [
        json!({"id": 1, "result": {}}),
        json!({"id": 2, "result": {"config": {}}}),
        json!({"id": 3, "result": {"data": []}}),
        json!({"id": 4, "result": {"thread": {"id": "t1"}, "model": "m1"}}),
        json!({"id": 5, "result": {"turn": {"id": "u1"}}}),
        json!({"method": "turn/completed",
            "params": {"threadId": "t1", "turn": {"id": "u1", "status": "completed"}}}),
    ] {
        c.ingest(r);
    }
    c.compact("").expect("asked");
    c.ingest(json!({"id": 6, "result": {}}));
    assert_eq!(s.params("thread/compact/start").len(), 1);
    (c, s)
}

#[test]
fn a_compaction_codex_never_runs_does_not_stay_busy() {
    let (mut c, _s) = compacting();
    assert!(c.poll().is_empty(), "it still has time");
    c.server.expire_compaction();
    let v = c.poll();
    assert!(matches!(&v[..], [Ev::Err(t), Ev::Failed, Ev::Done]
            if t == "codex did not start compacting within 60 s  ·  try /compact again"),);
    assert!(c.poll().is_empty());
}

#[test]
fn a_compaction_that_shows_a_sign_of_running_has_all_the_time() {
    for method in ["turn/started", "item/started"] {
        let (mut c, _s) = compacting();
        c.ingest(
            json!({"method": method, "params": {"threadId": "t1", "turnId": "u2",
            "turn": {"id": "u2"}, "item": {"id": "i", "type": "contextCompaction"}}}),
        );
        c.server.expire_compaction();
        assert!(c.poll().is_empty(), "{method}");
    }
}

#[test]
fn a_silent_compaction_that_was_stopped_lets_the_next_message_go() {
    let (mut c, s) = compacting();
    c.stop();
    let p = Prompt {
        text: "on",
        imgs: &[],
        mode: 0,
        t: 0,
        effort: "",
    };
    c.send(&p).expect("sent");
    assert_eq!(s.params("turn/start").len(), 1);
    c.server.expire_compaction();
    assert!(c.poll().is_empty());
    assert_eq!(s.params("turn/start").len(), 2);
}

#[test]
fn a_refused_compaction_ends_with_why() {
    let (mut a, _) = running(0);
    finished(&mut a);
    a.cmd("compact");
    a.feed(json!({"id": 6, "error": {"message": "too short"}}));
    assert!(!a.busy);
    assert!(
        notes(&a)
            .iter()
            .any(|n| n == "codex did not compact: too short  ·  try /compact again")
    );
}

#[test]
fn esc_interrupts_a_compaction() {
    let (mut a, s) = running(0);
    finished(&mut a);
    a.cmd("compact");
    a.stop();
    a.feed(json!({"id": 6, "result": {}}));
    a.feed(json!({"method": "turn/started", "params": {"threadId": "t1", "turn": {"id": "u2"}}}));
    assert_eq!(s.params("turn/interrupt")[0]["turnId"], "u2");
}

#[test]
fn a_new_session_has_nothing_to_compact_name_or_copy() {
    let (mut a, s) = wired(0, &[], &cwd());
    for c in ["compact", "rename x", "branch"] {
        a.toast = None;
        a.cmd(c);
        assert!(
            a.toast
                .as_ref()
                .is_some_and(|t| t.0.starts_with("nothing to")),
            "{c}: {:?}",
            a.toast.as_ref().map(|t| &t.0)
        );
    }
    assert!(!a.busy);
    assert_eq!(s.sent().len(), 1);
}

#[test]
fn rename_sets_the_name_of_the_thread() {
    let (mut a, s) = running(0);
    a.cmd("rename The Plan");
    let p = &s.params("thread/name/set")[0];
    assert_eq!(
        (&p["threadId"], &p["name"]),
        (&json!("t1"), &json!("The Plan"))
    );
    a.feed(json!({"method": "thread/name/updated",
        "params": {"threadId": "t1", "threadName": "The Plan"}}));
    assert_eq!(a.stitle, "The Plan");
    a.cmd("rename again");
    a.feed(json!({"id": 7, "error": {"message": "no"}}));
    assert!(
        notes(&a)
            .iter()
            .any(|n| n.contains("did not name the session"))
    );
}

#[test]
fn branch_goes_on_in_a_fork_and_names_it() {
    let (mut a, s) = running(0);
    finished(&mut a);
    a.cmd("branch side");
    let p = &s.params("thread/fork")[0];
    assert_eq!(p["threadId"], "t1");
    assert!(p.get("ephemeral").is_none());
    say(&mut a, "waits for the fork");
    assert_eq!(s.params("turn/start").len(), 1);
    a.feed(json!({"id": 6, "result": {"thread": {"id": "t2"}, "model": "m1"}}));
    assert_eq!(a.psid, "t2");
    assert_eq!(s.params("thread/name/set")[0]["threadId"], "t2");
    assert_eq!(s.params("turn/start")[1]["threadId"], "t2");
    assert!(notes(&a).iter().any(|n| n.contains("/resume t1")));
}

#[test]
fn a_refused_fork_stays_in_the_old_thread() {
    let (mut a, s) = running(0);
    finished(&mut a);
    a.cmd("branch");
    a.feed(json!({"id": 6, "error": {"message": "no"}}));
    say(&mut a, "two");
    assert_eq!(s.params("turn/start")[1]["threadId"], "t1");
    assert!(
        notes(&a)
            .iter()
            .any(|n| n.contains("did not copy the session"))
    );
}

#[test]
fn a_side_question_runs_on_a_thrown_away_fork_that_cannot_write() {
    let (mut a, s) = running(3);
    a.cmd("btw what now");
    let p = &s.params("thread/fork")[0];
    assert_eq!(
        (&p["sandbox"], &p["approvalPolicy"], &p["ephemeral"]),
        (&json!("read-only"), &json!("never"), &json!(true))
    );
    a.feed(json!({"id": 6, "result": {"thread": {"id": "side"}}}));
    let turn = s.params("turn/start")[1].clone();
    assert_eq!(turn["threadId"], "side");
    assert_eq!(turn["sandboxPolicy"], json!({"type": "readOnly"}));
    a.feed(json!({"id": 7, "result": {"turn": {"id": "s1"}}}));
    let side = |a: &mut App, method: &str, mut p: Value| {
        p["threadId"] = json!("side");
        a.feed(json!({"method": method, "params": p}));
    };
    side(
        &mut a,
        "item/agentMessage/delta",
        json!({"delta": "Because."}),
    );
    side(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "s1", "status": "completed"}}),
    );
    let b = a.btw.as_ref().expect("the window");
    assert!(b.fin && b.full == "Because.", "{:?}", b.full);
    assert_eq!(s.params("thread/unsubscribe")[0]["threadId"], "side");
    assert!(
        !a.bs.iter().any(|x| matches!(x, B::T(..))),
        "nothing goes back into the chat"
    );
}

#[test]
fn a_side_question_that_asks_or_uses_a_tool_is_turned_down() {
    let (mut a, s) = running(3);
    a.cmd("btw q");
    a.feed(json!({"id": 6, "result": {"thread": {"id": "side"}}}));
    a.feed(json!({"id": 7, "result": {"turn": {"id": "s1"}}}));
    a.feed(
        json!({"id": 70, "method": "item/commandExecution/requestApproval", "params": {
        "threadId": "side", "turnId": "s1", "itemId": "c", "command": "rm x", "cwd": cwd()}}),
    );
    assert!(questions(&a).is_empty());
    assert_ne!(s.answered(70)["decision"], "accept");
    a.feed(json!({"method": "item/started", "params": {
        "threadId": "side", "item": {"type": "mcpToolCall", "id": "m"}}}));
    assert_eq!(s.params("turn/interrupt")[0]["threadId"], "side");
    let b = a.btw.as_ref().expect("the window");
    assert!(b.fin && b.full.contains("may not"), "{:?}", b.full);
}

#[test]
fn closing_a_side_question_before_its_thread_opened_lets_the_thread_go() {
    let (mut a, s) = running(0);
    a.cmd("btw q");
    a.close_btw();
    a.feed(json!({"id": 6, "result": {"thread": {"id": "side"}}}));
    assert_eq!(s.params("turn/start").len(), 1);
    assert_eq!(s.params("thread/unsubscribe")[0]["threadId"], "side");
}

#[test]
fn an_effort_picked_before_is_undone_by_auto() {
    let (mut a, s) = running(0);
    finished(&mut a);
    a.cmd("effort low");
    say(&mut a, "two");
    a.feed(json!({"id": 6, "result": {"turn": {"id": "u1"}}}));
    finished(&mut a);
    a.cmd("effort auto");
    say(&mut a, "three");
    let turns = s.params("turn/start");
    assert_eq!(turns[1]["effort"], "low");
    assert_eq!(turns[2]["effort"], "medium");
}

#[test]
fn the_token_count_fills_the_context_bar() {
    let (mut a, _) = running(0);
    event(
        &mut a,
        "thread/tokenUsage/updated",
        json!({"tokenUsage": {"total": {"totalTokens": 900}, "last": {"totalTokens": 500},
            "modelContextWindow": 2000}}),
    );
    assert_eq!((a.ctx, a.ctx_tok), (25.0, 500));
}

#[test]
fn a_compaction_right_after_esc_waits_for_the_stopped_turn() {
    let (mut a, s) = running(0);
    a.stop();
    a.cmd("compact");
    assert!(s.params("thread/compact/start").is_empty());
    event(
        &mut a,
        "turn/completed",
        json!({"turn": {"id": "u1", "status": "interrupted"}}),
    );
    assert!(a.busy);
    assert_eq!(s.params("thread/compact/start").len(), 1);
}

#[test]
fn a_side_question_ends_when_the_session_cannot_be_opened() {
    let (mut a, _) = wired(0, &["-r", "gone"], &cwd());
    a.cmd("btw q");
    a.feed(json!({"id": 1, "result": {}}));
    a.feed(json!({"id": 2, "result": {"config": {}}}));
    a.feed(json!({"id": 4, "error": {"message": "no such thread"}}));
    let b = a.btw.as_ref().expect("the window");
    assert!(b.fin && b.full.contains("no such thread"), "{:?}", b.full);
}
