//! noname's session commands on the native engine, against the fake API server.

use std::sync::mpsc::channel;

use super::*;

/// An engine with a session of the messages `hist` that talks to a server with `answers`, whose
/// model has a window of `window` tokens.
fn session(
    d: &crate::scratch::Scratch,
    window: u64,
    hist: Vec<Value>,
    answers: Vec<(String, bool)>,
) -> (Native, Receiver<String>) {
    let models = json!({"data": [{"id": "m", "context_length": window}]}).to_string();
    let (port, got) = http::serve_models(models, answers);
    let mut n = engine();
    n.dir = d.path().to_path_buf();
    n.spec = format!("test-port-{port}/m");
    n.sid = "old".into();
    n.hist = hist;
    (n, got)
}

fn said(role: &str, text: &str) -> Value {
    json!({"role": role, "content": text})
}

/// A history whose older part is about `tokens` tokens.
fn long(tokens: usize) -> Vec<Value> {
    vec![
        said("user", "read the file"),
        said("assistant", &"word ".repeat(tokens * 4 / 5)),
        said("user", "and now?"),
        said("assistant", "done"),
    ]
}

fn answer(text: &str) -> (String, bool) {
    (data(json!({"content": text}), "stop"), false)
}

fn ask(n: &mut Native, text: &str, effort: &str) -> Vec<Ev> {
    n.send(&Prompt {
        text,
        imgs: &[],
        mode: 4,
        t: 0,
        effort,
    })
    .expect("sent");
    until(n, |e| matches!(e, Ev::Done))
}

fn notes(v: &[Ev]) -> Vec<String> {
    v.iter()
        .filter_map(|e| match e {
            Ev::Sys(t) | Ev::Err(t) | Ev::Reply(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn body(got: &Receiver<String>) -> Value {
    let b = got
        .recv_timeout(Duration::from_secs(30))
        .expect("a request");
    serde_json::from_str(&b).expect("a JSON body")
}

fn texts(body: &Value) -> String {
    body["messages"].to_string()
}

#[test]
fn compact_replaces_the_older_messages_with_the_summary() {
    let d = crate::scratch::Scratch::new("compact");
    let (mut n, got) = session(&d, 100_000, long(30_000), vec![answer("SUMMARY HERE")]);
    n.compact("the file name").expect("started");
    let v = until(&mut n, |e| matches!(e, Ev::Done));
    let b = body(&got);
    assert!(texts(&b).contains("Summarize it. Above all keep: the file name"));
    assert!(b.get("tools").is_none_or(|t| t == &json!([])), "{b}");
    assert!(compact::is_summary(&n.history()[0]), "{:?}", n.history());
    assert_eq!(n.history()[1..], long(30_000)[2..]);
    assert!(
        notes(&v)
            .iter()
            .any(|t| t.starts_with("compacted  ·  about ") && t.contains(" → about ")),
        "{:?}",
        notes(&v)
    );
}

#[test]
fn a_stopped_compaction_keeps_the_history() {
    let d = crate::scratch::Scratch::new("compact-stop");
    let held = (data(json!({"content": "Half a"}), ""), true);
    let (mut n, got) = session(&d, 100_000, long(30_000), vec![held]);
    n.compact("").expect("started");
    body(&got);
    n.stop();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(n.history(), long(30_000));
}

#[test]
fn a_full_context_is_compacted_before_the_next_request() {
    let d = crate::scratch::Scratch::new("compact-auto");
    let (mut n, got) = session(
        &d,
        100_000,
        long(90_000),
        vec![answer("SHORT"), answer("there")],
    );
    let v = ask(&mut n, "go on", "");
    assert!(texts(&body(&got)).contains("Summarize it."));
    let next = texts(&body(&got));
    assert!(next.contains("SHORT") && next.contains("go on"), "{next}");
    assert!(
        notes(&v)
            .iter()
            .any(|t| t == "the context is almost full, compacting…")
    );
}

#[test]
fn a_summary_that_does_not_help_is_not_tried_again() {
    let d = crate::scratch::Scratch::new("compact-loop");
    let huge = "word ".repeat(72_000);
    let (mut n, got) = session(
        &d,
        100_000,
        long(90_000),
        vec![answer(&huge), answer("one"), answer("two")],
    );
    let v = ask(&mut n, "go on", "");
    assert!(
        notes(&v)
            .iter()
            .any(|t| t.starts_with("compacting does not free enough room")),
        "{:?}",
        notes(&v)
    );
    let v = ask(&mut n, "and on", "");
    assert!(!notes(&v).iter().any(|t| t.contains("compacting…")));
    body(&got);
    body(&got);
    assert!(texts(&body(&got)).contains("and on"));
}

#[test]
fn a_refused_effort_is_left_out_and_said_once() {
    let d = crate::scratch::Scratch::new("effort");
    let refusal = "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n\
        {\"error\":{\"message\":\"unknown parameter: reasoning_effort\"}}";
    let (mut n, got) = session(
        &d,
        100_000,
        vec![],
        vec![(refusal.into(), false), answer("a"), answer("b")],
    );
    let v = ask(&mut n, "one", "high");
    assert_eq!(body(&got)["reasoning_effort"], "high");
    assert!(body(&got).get("reasoning_effort").is_none());
    assert!(
        notes(&v)
            .iter()
            .any(|t| t.contains("does not take effort high")),
        "{:?}",
        notes(&v)
    );
    let v = ask(&mut n, "two", "high");
    assert!(body(&got).get("reasoning_effort").is_none());
    assert!(!notes(&v).iter().any(|t| t.contains("effort")));
}

#[test]
fn an_answer_reports_how_full_the_window_is() {
    let d = crate::scratch::Scratch::new("context");
    let counted = data(json!({"content": "hi"}), "stop")
        + "data: {\"choices\": [], \"usage\": {\"total_tokens\": 500}}\n\n";
    let (mut n, _got) = session(&d, 2_000, vec![], vec![(counted, false)]);
    let v = ask(&mut n, "go", "");
    assert!(v.iter().any(|e| matches!(
        e,
        Ev::Context {
            used: Some(500),
            window: Some(2_000)
        }
    )));
    n.context();
    let v = until(&mut n, |e| matches!(e, Ev::Reply(_)));
    let report = notes(&v).pop().expect("a report");
    for part in [
        "system prompt",
        "tools",
        "messages",
        "total",
        "2.0k  (",
        "500 tokens",
    ] {
        assert!(report.contains(part), "{part}: {report}");
    }
}

#[test]
fn a_side_question_sees_the_history_without_tools_and_changes_nothing() {
    let d = crate::scratch::Scratch::new("btw");
    let hist = vec![
        said("user", "list"),
        json!({"role": "assistant", "content": "", "tool_calls": [
            {"id": "c", "type": "function", "function": {"name": "bash", "arguments": "ls"}}]}),
        json!({"role": "tool", "tool_call_id": "c", "name": "bash", "content": "a.txt"}),
    ];
    let (mut n, got) = session(&d, 100_000, hist.clone(), vec![answer("It is a.txt.")]);
    n.btw("which file?", "").expect("asked");
    let v = until(&mut n, |e| matches!(e, Ev::SideEnd(_)));
    assert!(
        v.iter()
            .any(|e| matches!(e, Ev::Side(t) if t == "It is a.txt."))
    );
    assert!(v.iter().any(|e| matches!(e, Ev::SideEnd(None))));
    let b = body(&got);
    assert!(b.get("tools").is_none_or(|t| t == &json!([])), "{b}");
    let sent = texts(&b);
    assert!(sent.contains("which file?") && sent.contains("a.txt"));
    assert!(!sent.contains("tool_call"), "{sent}");
    assert_eq!(n.history(), hist);
}

#[test]
fn a_named_session_is_listed_and_can_be_branched() {
    let d = crate::scratch::Scratch::new("branch");
    let mut n = engine();
    n.dir = d.path().to_path_buf();
    n.sid = "old".into();
    n.hist = long(10);
    n.rename("The Plan").expect("named");
    n.branch("Side Way").expect("copied");
    let v = n.poll();
    assert!(
        v.iter()
            .any(|e| matches!(e, Ev::Branched { from } if from == "old"))
    );
    let now = n.session().expect("a session");
    assert_ne!(now, "old");
    n.disk.wait(WRITTEN);
    let listed = sessions::list(&n.dir, &cwd(), &now);
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].0.as_str(), listed[0].1.as_str()),
        ("old", "The Plan")
    );
    let copy = sessions::load(&d.join(format!("{now}.jsonl"))).expect("the copy");
    assert_eq!((copy.title.as_str(), copy.msgs), ("Side Way", long(10)));
}

#[test]
fn a_rules_file_that_leads_out_is_asked_about_once() {
    for (reply, may) in [('y', true), ('n', false)] {
        let mut n = engine();
        let (tx, rx) = channel();
        let (atx, arx) = channel();
        let ctl = Ctl::new(vec![], atx.clone(), 0);
        let t = n.turn(ctl, tx, arx, "");
        let link = Peek::Outside(PathBuf::from("/elsewhere/AGENTS.md"));
        atx.send(reply).expect("the turn waits for it");
        assert_eq!(t.may_read_rules("AGENTS.md", &link), may);
        assert_eq!(t.may_read_rules("AGENTS.md", &link), may);
        let asked: Vec<String> = rx
            .try_iter()
            .filter_map(|e| match e {
                Ev::Ask(t) | Ev::AskRule(t, _) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].ends_with("as project rules, AGENTS.md links there"));
        n.reset();
    }
}

#[test]
fn the_rules_of_the_project_need_no_question() {
    let got = prompt::rules(|f, _| panic!("asked about {f}"));
    assert_eq!(got.map(|r| r.0), Some("AGENTS.md"));
}

#[test]
fn permission_rules_decide_about_a_rules_file_that_leads_out() {
    let linked = if cfg!(windows) {
        "C:/elsewhere/AGENTS.md"
    } else {
        "/elsewhere/AGENTS.md"
    };
    let link = Peek::Outside(PathBuf::from(linked));
    for (lists, may, lines) in [
        (json!({"deny": ["Read"]}), false, 1),
        (json!({"allow": ["Read"]}), true, 0),
    ] {
        let d = crate::scratch::Scratch::new("linked-rules");
        let text = json!({ "permissions": lists }).to_string();
        std::fs::write(d.join("permissions.json"), text).expect("written");
        let mut n = engine();
        n.cfg = d.path().to_path_buf();
        let (tx, rx) = channel();
        let (atx, arx) = channel();
        let t = n.turn(Ctl::new(vec![], atx, 0), tx, arx, "");
        assert_eq!(t.may_read_rules("AGENTS.md", &link), may, "{lists}");
        assert_eq!(t.may_read_rules("AGENTS.md", &link), may, "{lists}");
        let said: Vec<Ev> = rx.try_iter().collect();
        assert!(
            !said
                .iter()
                .any(|e| matches!(e, Ev::Ask(_) | Ev::AskRule(..))),
            "{lists}"
        );
        assert_eq!(said.len(), lines, "{lists}");
    }
}
