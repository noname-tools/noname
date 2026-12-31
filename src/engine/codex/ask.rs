//! The questions codex app-server asks, the one gate each of them passes, and the answers.

use serde_json::{Value, json};

use super::super::sv;
use super::items::{short, unwrap_shell};
use crate::engine::native::tools::guarded;

/// What a question is about.
#[derive(Debug, PartialEq)]
pub(crate) enum Subject {
    /// A shell command.
    Command(String),
    /// Writing these files.
    Edit(Vec<String>),
    /// Reading these paths.
    Read(Vec<String>),
    /// Anything else, such as network access or an MCP tool.
    Other(String),
}

/// What noname does with a question.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    /// Answered yes without asking.
    Allow,
    /// Answered no without asking.
    Deny,
    /// Shown to the user.
    Ask,
}

/// Decides about a question before it is shown; `mode` is the permission mode, an index into
/// `MODES`, as it is now. Every question of codex passes here, so permission rules belong here.
pub(crate) fn gate(mode: usize, about: &Subject) -> Verdict {
    match (mode, about) {
        (3 | 4, _) => Verdict::Allow,
        (2, Subject::Read(_)) => Verdict::Ask,
        (2, _) => Verdict::Deny,
        (1, Subject::Edit(paths))
            if !paths.is_empty() && paths.iter().all(|p| guarded(p, &[]).is_none()) =>
        {
            Verdict::Allow
        }
        _ => Verdict::Ask,
    }
}

/// How the answer to a question has to look.
#[derive(Debug)]
enum Form {
    /// A command or a file change.
    Decision,
    /// More permissions than the sandbox gives, as codex asked for them.
    Grant(Value),
    /// May an MCP tool run; `session` when codex can remember a yes.
    Tool { session: bool },
}

/// A question that waits for an answer.
#[derive(Debug)]
pub(super) struct Question {
    /// The id of the server's request.
    pub(super) id: Value,
    form: Form,
    /// What it is about, for [`gate`].
    pub(super) about: Subject,
    /// The question as the chat shows it: the whole command or every path.
    pub(super) text: String,
}

impl Question {
    /// The result for the answer `c`: `y` yes, `a` yes for the rest of the session, else no.
    pub(super) fn reply(&self, c: char) -> Value {
        let yes = matches!(c, 'y' | 'a');
        match &self.form {
            Form::Decision => json!({"decision": match c {
                'y' => "accept",
                'a' => "acceptForSession",
                _ => "decline",
            }}),
            Form::Grant(asked) if yes => json!({
                "permissions": asked,
                "scope": if c == 'a' { "session" } else { "turn" },
            }),
            Form::Grant(_) => json!({"permissions": {}, "scope": "turn"}),
            Form::Tool { session } if yes && *session && c == 'a' => {
                json!({"action": "accept", "content": {}, "_meta": {"persist": "session"}})
            }
            Form::Tool { .. } if yes => json!({"action": "accept", "content": {}}),
            Form::Tool { .. } => json!({"action": "decline"}),
        }
    }

    /// The result that withdraws from a turn the user stopped.
    pub(super) fn cancel(&self) -> Value {
        match &self.form {
            Form::Decision => json!({"decision": "cancel"}),
            Form::Grant(_) => self.reply('n'),
            Form::Tool { .. } => json!({"action": "cancel"}),
        }
    }
}

/// A request of the server.
pub(super) enum Request {
    /// One the chat can ask.
    Question(Question),
    /// One noname cannot show: the answer that refuses it (`Err` for a JSON-RPC error), and what
    /// it was, for the chat.
    Refuse {
        reply: Result<Value, String>,
        what: String,
    },
}

fn command(p: &Value, cwd: &str) -> (Subject, String) {
    let cmd = p["command"].as_str().map(unwrap_shell);
    let net = &p["networkApprovalContext"];
    let net = net["host"]
        .as_str()
        .map(|h| format!("network access to {h} ({})", sv(net, "protocol")));
    let at = sv(p, "cwd");
    let mut text = match (&cmd, &net) {
        (Some(c), Some(n)) => format!("{c}\n{n}"),
        (Some(c), None) => c.clone(),
        (None, Some(n)) => n.clone(),
        (None, None) => sv(p, "reason"),
    };
    if p["kind"] == "writeStdin" {
        text = format!("input to a running command: {text}");
    }
    if !at.is_empty() && at != cwd {
        text = format!("{text}\nin {at}");
    }
    let about = match (cmd, net) {
        (_, Some(n)) => Subject::Other(n),
        (Some(c), None) => Subject::Command(c),
        (None, None) => Subject::Other(text.clone()),
    };
    (about, text)
}

fn edit(p: &Value, files: &[(String, Value)], cwd: &str) -> (Subject, String) {
    let mut paths = vec![];
    let mut lines = vec![];
    let shown = |p: &str| {
        let named = std::path::Path::new(cwd).join(p);
        let where_a_link_leads = guarded(p, &[]).filter(|f| std::path::Path::new(f) != named);
        where_a_link_leads.unwrap_or_else(|| short(p, cwd).to_string())
    };
    for (path, kind) in files {
        paths.push(path.clone());
        let moved = kind["move_path"].as_str();
        let line = match (kind["type"].as_str(), moved) {
            (Some("add"), _) => format!("create {}", shown(path)),
            (Some("delete"), _) => format!("delete {}", shown(path)),
            (_, Some(to)) => {
                paths.push(to.to_string());
                format!("move {} to {}", shown(path), shown(to))
            }
            _ => format!("edit {}", shown(path)),
        };
        lines.push(line);
    }
    if let Some(root) = p["grantRoot"].as_str() {
        paths.push(root.to_string());
        lines.push(format!("write access under {root}"));
    }
    if lines.is_empty() {
        lines.push("edit files codex did not name".to_string());
    }
    (Subject::Edit(paths), lines.join("\n"))
}

/// What the permissions `asked` would allow, a line for each.
fn grants(asked: &Value) -> Vec<String> {
    let mut v = vec![];
    if asked["network"]["enabled"] == true {
        v.push("network access".to_string());
    }
    let fs = &asked["fileSystem"];
    for (key, verb) in [("read", "read"), ("write", "write")] {
        for p in fs[key].as_array().into_iter().flatten() {
            v.push(format!("{verb} {}", p.as_str().unwrap_or_default()));
        }
    }
    for e in fs["entries"].as_array().into_iter().flatten() {
        let path = &e["path"];
        let what = path["path"]
            .as_str()
            .or_else(|| path["pattern"].as_str())
            .map(String::from)
            .unwrap_or_else(|| path["value"].to_string());
        v.push(format!("{} {what}", sv(e, "access")));
    }
    v
}

fn tool(p: &Value) -> (Subject, String) {
    let meta = &p["_meta"];
    let args = match &meta["tool_params"] {
        Value::Object(o) if o.is_empty() => String::new(),
        Value::Null => String::new(),
        a => a.to_string(),
    };
    let text = format!(
        "{} tool {}  {args}",
        sv(p, "serverName"),
        sv(meta, "tool_name")
    );
    let text = text.trim_end().to_string();
    (Subject::Other(text.clone()), text)
}

/// Reads the request `method`; `files` are the changes of the item it is about, and `cwd` is
/// the thread's folder.
pub(super) fn read(
    id: Value,
    method: &str,
    p: &Value,
    files: &[(String, Value)],
    cwd: &str,
) -> Request {
    let (form, (about, text)) = match method {
        "item/commandExecution/requestApproval" => (Form::Decision, command(p, cwd)),
        "item/fileChange/requestApproval" => (Form::Decision, edit(p, files, cwd)),
        "item/permissions/requestApproval" => {
            let asked = p["permissions"].clone();
            let lines = grants(&asked);
            let text = format!("more permissions\n{}", lines.join("\n"));
            let reads: Option<Vec<String>> = lines
                .iter()
                .map(|l| l.strip_prefix("read ").map(String::from))
                .collect();
            let about = match reads {
                Some(paths) if !paths.is_empty() => Subject::Read(paths),
                _ => Subject::Other(text.clone()),
            };
            (Form::Grant(asked), (about, text))
        }
        "mcpServer/elicitation/request" if p["_meta"]["codex_approval_kind"] == "mcp_tool_call" => {
            let session = p["_meta"]["persist"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == "session"));
            (Form::Tool { session }, tool(p))
        }
        "mcpServer/elicitation/request" => {
            return Request::Refuse {
                reply: Ok(json!({"action": "decline"})),
                what: format!(
                    "MCP server {} asked \"{}\"",
                    sv(p, "serverName"),
                    super::super::one(&sv(p, "message"), 120)
                ),
            };
        }
        "item/tool/requestUserInput" => {
            let q = p["questions"][0]["question"].as_str().unwrap_or("");
            return Request::Refuse {
                reply: Err("noname cannot show this question".into()),
                what: format!("codex asked \"{}\"", super::super::one(q, 120)),
            };
        }
        "execCommandApproval" | "applyPatchApproval" => {
            return Request::Refuse {
                reply: Ok(json!({"decision": "denied"})),
                what: format!("codex asked for {method}"),
            };
        }
        _ => {
            return Request::Refuse {
                reply: Err(format!("noname does not offer {method}")),
                what: format!("codex asked for {method}"),
            };
        }
    };
    Request::Question(Question {
        id,
        form,
        about,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(method: &str, p: Value) -> Question {
        match read(json!(1), method, &p, &[], "/w") {
            Request::Question(q) => q,
            Request::Refuse { what, .. } => panic!("refused: {what}"),
        }
    }

    #[test]
    fn a_command_question_shows_the_whole_command() {
        let long = "x".repeat(400);
        let q = question(
            "item/commandExecution/requestApproval",
            json!({"command": format!("/bin/bash -lc 'echo {long}'"), "cwd": "/w"}),
        );
        assert_eq!(q.text, format!("echo {long}"));
        assert_eq!(q.about, Subject::Command(format!("echo {long}")));
        let elsewhere = question(
            "item/commandExecution/requestApproval",
            json!({"command": "ls", "cwd": "/tmp"}),
        );
        assert_eq!(elsewhere.text, "ls\nin /tmp");
    }

    #[test]
    fn network_and_stdin_questions_say_what_they_are() {
        let net = question(
            "item/commandExecution/requestApproval",
            json!({"command": "curl x", "cwd": "/w",
                "networkApprovalContext": {"host": "example.com", "protocol": "https"}}),
        );
        assert_eq!(net.text, "curl x\nnetwork access to example.com (https)");
        assert!(matches!(net.about, Subject::Other(_)));
        let stdin = question(
            "item/commandExecution/requestApproval",
            json!({"command": "y", "kind": "writeStdin"}),
        );
        assert_eq!(stdin.text, "input to a running command: y");
    }

    #[test]
    fn a_file_question_lists_every_path() {
        let cwd = if cfg!(windows) { "C:/w" } else { "/w" };
        let at = |name: &str| format!("{cwd}/{name}");
        let files = [
            (at("a.rs"), json!({"type": "add"})),
            (at("b.rs"), json!({"type": "delete"})),
            (
                at("c.rs"),
                json!({"type": "update", "move_path": at("d.rs")}),
            ),
        ];
        let Request::Question(q) = read(
            json!(1),
            "item/fileChange/requestApproval",
            &json!({"grantRoot": "/etc"}),
            &files,
            cwd,
        ) else {
            panic!("a question");
        };
        assert_eq!(
            q.text,
            "create a.rs\ndelete b.rs\nmove c.rs to d.rs\nwrite access under /etc"
        );
        let mut paths: Vec<String> = ["a.rs", "b.rs", "c.rs", "d.rs"].map(at).to_vec();
        paths.push("/etc".into());
        assert_eq!(q.about, Subject::Edit(paths));
    }

    #[test]
    fn answers_take_the_form_of_the_question() {
        let cmd = question(
            "item/commandExecution/requestApproval",
            json!({"command": "x"}),
        );
        for (c, d) in [('y', "accept"), ('a', "acceptForSession"), ('n', "decline")] {
            assert_eq!(cmd.reply(c), json!({"decision": d}));
        }
        assert_eq!(cmd.cancel(), json!({"decision": "cancel"}));
        let asked = json!({"network": {"enabled": true}, "fileSystem": {"write": ["/x"]}});
        let grant = question(
            "item/permissions/requestApproval",
            json!({"permissions": asked}),
        );
        assert_eq!(grant.text, "more permissions\nnetwork access\nwrite /x");
        assert_eq!(
            grant.reply('a'),
            json!({"permissions": asked, "scope": "session"})
        );
        assert_eq!(
            grant.reply('y'),
            json!({"permissions": asked, "scope": "turn"})
        );
        assert_eq!(
            grant.reply('n'),
            json!({"permissions": {}, "scope": "turn"})
        );
        assert!(matches!(grant.about, Subject::Other(_)));
        let reading = question(
            "item/permissions/requestApproval",
            json!({"permissions": {"fileSystem": {"entries": [
                {"access": "read", "path": {"type": "path", "path": "/x"}}]}}}),
        );
        assert_eq!(reading.about, Subject::Read(vec!["/x".into()]));
    }

    #[test]
    fn an_mcp_tool_approval_is_asked_and_other_elicitations_are_refused() {
        let meta = |persist: Value| {
            json!({"serverName": "fx", "_meta": {"codex_approval_kind": "mcp_tool_call",
                "persist": persist, "tool_name": "echo", "tool_params": {"text": "hi"}}})
        };
        let q = question(
            "mcpServer/elicitation/request",
            meta(json!(["session", "always"])),
        );
        assert_eq!(q.text, r#"fx tool echo  {"text":"hi"}"#);
        assert_eq!(
            q.reply('a'),
            json!({"action": "accept", "content": {}, "_meta": {"persist": "session"}})
        );
        assert_eq!(q.reply('n'), json!({"action": "decline"}));
        let once = question("mcpServer/elicitation/request", meta(Value::Null));
        assert_eq!(once.reply('a'), json!({"action": "accept", "content": {}}));
        let form = json!({"serverName": "fx", "message": "Which colour?", "_meta": null});
        let Request::Refuse { reply, what } =
            read(json!(2), "mcpServer/elicitation/request", &form, &[], "/w")
        else {
            panic!("refused");
        };
        assert_eq!(reply, Ok(json!({"action": "decline"})));
        assert_eq!(what, "MCP server fx asked \"Which colour?\"");
    }

    #[test]
    fn what_noname_does_not_know_is_refused() {
        for method in ["item/tool/call", "attestation/generate", "new/thing"] {
            let Request::Refuse { reply, .. } = read(json!(3), method, &json!({}), &[], "/w")
            else {
                panic!("refused");
            };
            assert!(reply.is_err(), "{method}");
        }
    }

    #[test]
    fn the_gate_follows_the_mode() {
        let cwd = std::env::current_dir().expect("a working folder");
        let inside = Subject::Edit(vec![cwd.join("a.rs").to_string_lossy().into_owned()]);
        let git = Subject::Edit(vec![cwd.join(".git/config").to_string_lossy().into_owned()]);
        let outside = Subject::Edit(vec![
            std::env::temp_dir()
                .join("noname-outside")
                .to_string_lossy()
                .into_owned(),
        ]);
        let cmd = Subject::Command("ls".into());
        let none = Subject::Edit(vec![]);
        for s in [&cmd, &inside, &git, &outside, &none] {
            assert_eq!(gate(0, s), Verdict::Ask);
            assert_eq!(gate(2, s), Verdict::Deny);
            assert_eq!(gate(3, s), Verdict::Allow);
            assert_eq!(gate(4, s), Verdict::Allow);
        }
        assert_eq!(gate(1, &inside), Verdict::Allow);
        for s in [&cmd, &git, &outside, &none] {
            assert_eq!(gate(1, s), Verdict::Ask);
        }
        assert_eq!(gate(2, &Subject::Read(vec![])), Verdict::Ask);
    }
}
