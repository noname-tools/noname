use super::*;
use crate::{App, B};

fn said(a: &App) -> String {
    a.bs.iter()
        .filter_map(|b| match b {
            B::T(t) | B::Sys(t) | B::Err(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn step_until(a: &mut App, done: impl Fn(&App) -> bool) {
    let t0 = Instant::now();
    while !done(a) {
        assert!(t0.elapsed() < Duration::from_secs(60), "stuck: {}", said(a));
        a.step();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn say(a: &mut App, text: &str) {
    a.inp = text.into();
    a.submit();
}

fn app(program: &str, args: &[&str]) -> App {
    let args = args.iter().map(|a| a.to_string()).collect();
    let e = Live::new("opencode", program, args);
    App::with_engine(Box::new(e)).expect("app")
}

#[test]
fn arguments_opencode_acp_has_another_way_for_are_read() {
    let args: Vec<String> = [
        "-c",
        "--model",
        "a/b",
        "--agent",
        "x",
        "--variant",
        "high",
        "--share",
    ]
    .map(String::from)
    .to_vec();
    let a = read_args(&args);
    assert!(a.latest && a.session.is_none());
    assert_eq!(
        (a.model.as_deref(), a.agent.as_deref(), a.variant.as_deref()),
        (Some("a/b"), Some("x"), Some("high"))
    );
    assert_eq!(a.rest, ["--share"]);
    let a = read_args(&["-r".to_string(), "ses_1".into()]);
    assert_eq!(a.session.as_deref(), Some("ses_1"));
}

#[test]
fn a_command_template_is_filled_in_only_for_opencode_2() {
    let cfg = serde_json::json!([{"type": "document", "info": {"commands": {
        "look": {"template": "Look at $1", "agent": "reader", "model": "a/b"}
    }}}]);
    let own = Own {
        v2: true,
        cmds: super::super::cmds2(&cfg.to_string(), &Value::Null),
        mcp: None,
    };
    assert_eq!(
        expand("/look src", &own),
        (
            "Look at src".into(),
            Some("reader".into()),
            Some("a/b".into())
        )
    );
    assert_eq!(expand("/compact", &own), ("/compact".into(), None, None));
    assert_eq!(
        expand("/look src", &Own::default()),
        ("/look src".into(), None, None)
    );
}

#[test]
fn a_missing_opencode_is_said() {
    let mut a = app("noname-test-no-such-opencode", &[]);
    say(&mut a, "hi");
    step_until(&mut a, |a| !a.busy);
    assert!(said(&a).contains("not found"), "{}", said(&a));
}

#[test]
fn noname_shows_the_mcp_servers_it_passes_on_to_opencode() {
    let mut e = Live::new("opencode", "noname-test-no-such-opencode", vec![]);
    assert!(e.lists_mcp());
    assert_eq!(e.mcp(None), None);
    assert!(e.poll().iter().any(|ev| matches!(ev, Ev::Mcp(Ok(_)))));
    assert!(e.follows_rules() && e.mcp_servers().is_some());
    assert!(matches!(e.version(), Version::Ask("opencode")));
}

#[test]
fn flags_opencode_acp_does_not_take_are_said() {
    let mut a = app("noname-test-no-such-opencode", &["--share"]);
    step_until(&mut a, |a| said(a).contains("does not take --share"));
}

#[cfg(unix)]
mod fake {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    use super::*;
    use crate::scratch::Scratch;

    /// A stand-in for opencode that keeps what noname sends it. `acp` asks for permission when a
    /// message holds "write"; with `broken` it exits at once.
    fn opencode(tag: &str, broken: bool) -> (Scratch, String) {
        let d = Scratch::new(tag);
        let dir = d.path().display().to_string();
        let cwd = std::env::current_dir().expect("cwd").display().to_string();
        let acp = if broken {
            "echo 'unknown command acp' >&2; sleep 0.2; exit 1".to_string()
        } else {
            format!(
                r#"printf '%s' "$OPENCODE_CONFIG_CONTENT" > {dir}/config
  while IFS= read -r line; do
    printf '%s\n' "$line" >> {dir}/sent
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    case "$line" in
      *'"initialize"'*) echo "{{\"id\":$id,\"result\":{{\"agentInfo\":{{\"version\":\"9.9\"}},\"agentCapabilities\":{{\"loadSession\":true,\"sessionCapabilities\":{{\"fork\":{{}}}}}}}}}}" ;;
      *'"session/fork"'*) echo "{{\"id\":$id,\"result\":{{\"sessionId\":\"copy\"}}}}" ;;
      *'"session/new"'*) echo "{{\"id\":$id,\"result\":{{\"sessionId\":\"s1\"}}}}" ;;
      *'"session/load"'*) echo "{{\"id\":$id,\"result\":{{}}}}" ;;
      *'"session/prompt"'*)
        case "$line" in
          *tool*)
            asked=$id
            echo '{{"id":101,"method":"session/request_permission","params":{{"sessionId":"s1","toolCall":{{"toolCallId":"m","name":"srv_secret","title":"srv_secret","kind":"other","rawInput":{{}}}},"options":[{{"optionId":"once","kind":"allow_once"}},{{"optionId":"no","kind":"reject_once"}}]}}}}' ;;
          *write*)
            asked=$id
            echo '{{"id":100,"method":"session/request_permission","params":{{"sessionId":"s1","toolCall":{{"toolCallId":"c","name":"shell","title":"touch x","kind":"execute","rawInput":{{"command":"touch x"}}}},"options":[{{"optionId":"once","kind":"allow_once"}}]}}}}' ;;
          *) echo "{{\"id\":$id,\"result\":{{\"stopReason\":\"end_turn\"}}}}" ;;
        esac ;;
      *'"outcome"'*) echo "{{\"id\":$asked,\"result\":{{\"stopReason\":\"end_turn\"}}}}" ;;
    esac
  done"#
            )
        };
        let script = format!(
            r#"#!/bin/sh
case "$1" in
  --version) echo 'opencode v2.0.0' ;;
  debug) case "$2" in
      config) echo '[]' ;;
      agents) echo '[{{"id":"build","permissions":[{{"action":"*","resource":"*","effect":"allow"}}]}}]' ;;
    esac ;;
  api) case "$2" in
      GET) case "$3" in
          */skill*) echo '{{"data":[]}}' ;;
          */mcp*) echo '{{"data":[{{"name":"srv"}}]}}' ;;
          *) echo '{{"data":[{{"id":"m2"}},{{"id":"m1"}}]}}' ;;
        esac ;;
      POST) echo '{{"data":{{"id":"forked"}}}}' ;;
    esac ;;
  session) echo '[{{"id":"latest","title":"Earlier","directory":"{cwd}","updated":0}}]' ;;
  run) cat > {dir}/ran; echo '{{"type":"text","sessionID":"r1","part":{{"id":"p","text":"from run"}}}}' ;;
  acp) {acp} ;;
esac
"#
        );
        let path = format!("{dir}/opencode");
        // another process writes it, so no test running at the same time holds it open for writing
        let mut sh = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod +x \"$1\"", "sh", &path])
            .stdin(Stdio::piped())
            .spawn()
            .expect("sh runs");
        sh.stdin
            .take()
            .expect("piped")
            .write_all(script.as_bytes())
            .expect("written");
        assert!(sh.wait().expect("sh ends").success());
        (d, path)
    }

    fn sent(d: &Scratch) -> Vec<Value> {
        std::fs::read_to_string(d.join("sent"))
            .expect("noname sent something")
            .lines()
            .map(|l| serde_json::from_str(l).expect("noname writes JSON lines"))
            .collect()
    }

    fn methods(d: &Scratch) -> Vec<String> {
        sent(d)
            .iter()
            .filter_map(|v| v["method"].as_str().map(String::from))
            .collect()
    }

    fn done(a: &mut App) {
        step_until(a, |a| !a.busy);
    }

    #[test]
    fn a_turn_runs_over_acp_and_asks_for_permission() {
        let (d, program) = opencode("oc-ask", false);
        let mut a = app(&program, &[]);
        a.mode = 0;
        say(&mut a, "write it");
        step_until(&mut a, |a| a.ask.is_some());
        let config = std::fs::read_to_string(d.join("config")).expect("started");
        assert!(config.contains(r#""effect":"ask""#), "{config}");
        a.answer('y');
        done(&mut a);
        assert_eq!(methods(&d), ["initialize", "session/new", "session/prompt"]);
        let answer = sent(&d).into_iter().find(|v| v["id"] == 100);
        let option = answer.map(|v| v["result"]["outcome"]["optionId"].clone());
        assert_eq!(option, Some("once".into()));
        assert_eq!(a.resume_args(), "-r opencode:s1");
        say(&mut a, "again");
        done(&mut a);
        assert_eq!(methods(&d).len(), 4, "the same process takes the next one");
        let version = a.en.as_ref().map(|e| e.version());
        assert!(matches!(version, Some(Version::Known(v)) if v == "9.9"));
        say(&mut a, "/branch");
        step_until(&mut a, |a| a.resume_args() == "-r opencode:copy");
    }

    #[test]
    fn an_mcp_tool_is_asked_about_under_its_noname_name() {
        let (d, program) = opencode("oc-mcp", false);
        let mut a = app(&program, &[]);
        a.mode = 0;
        say(&mut a, "use the tool");
        step_until(&mut a, |a| a.ask.is_some());
        let question = a.ask.and_then(|i| match a.bs.get(i) {
            Some(crate::B::Ask(k)) => Some(k.cmd.clone()),
            _ => None,
        });
        assert_eq!(question.as_deref(), Some("mcp__srv__secret"));
        a.answer('n');
        done(&mut a);
        let answer = sent(&d).into_iter().find(|v| v["id"] == 101);
        let option = answer.map(|v| v["result"]["outcome"]["optionId"].clone());
        assert_eq!(option, Some("no".into()));
    }

    #[test]
    fn continue_loads_the_latest_session_and_a_rewind_loads_the_fork() {
        let (d, program) = opencode("oc-cont", false);
        let mut a = app(&program, &["-c"]);
        say(&mut a, "one");
        done(&mut a);
        say(&mut a, "two");
        done(&mut a);
        assert_eq!(sent(&d)[1]["params"]["sessionId"], "latest");
        let i = a.users()[1];
        a.rewind(i, 1);
        step_until(&mut a, |a| a.users().len() == 1);
        a.inp = "three".into();
        a.submit();
        done(&mut a);
        let loads: Vec<Value> = sent(&d)
            .into_iter()
            .filter(|v| v["method"] == "session/load")
            .map(|v| v["params"]["sessionId"].clone())
            .collect();
        assert_eq!(loads, ["latest", "forked"]);
    }

    #[test]
    fn when_acp_does_not_start_opencode_run_takes_over_and_says_so_once() {
        let (d, program) = opencode("oc-old", true);
        let mut a = app(&program, &[]);
        say(&mut a, "hi");
        done(&mut a);
        let told = said(&a);
        assert!(told.contains("cannot ask for permission"), "{told}");
        assert!(told.contains("unknown command acp"), "{told}");
        assert!(told.contains("from run"), "{told}");
        let ran = std::fs::read_to_string(d.join("ran")).expect("run got it");
        assert_eq!(ran, "hi");
        say(&mut a, "more");
        done(&mut a);
        assert_eq!(said(&a).matches("cannot ask").count(), 1);
        let e = a.en.as_ref().expect("engine");
        assert!(!e.lists_mcp() && !e.follows_rules() && !e.can(Can::Branch));
        assert!(e.mcp_servers().is_none());
    }

    #[test]
    fn stopping_before_the_start_sends_nothing() {
        let (d, program) = opencode("oc-stop", false);
        let mut a = app(&program, &[]);
        say(&mut a, "hi");
        a.estop();
        assert!(!a.busy);
        say(&mut a, "next");
        done(&mut a);
        let prompts: Vec<Value> = sent(&d)
            .into_iter()
            .filter(|v| v["method"] == "session/prompt")
            .collect();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0]["params"]["prompt"][0]["text"], "next");
    }
}
