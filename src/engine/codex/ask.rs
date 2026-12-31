//! The questions codex app-server asks, the one gate each of them passes, and the answers.
//! noname's permission rules decide at that gate before the permission mode does.

use serde_json::{Value, json};

use super::super::sv;
use super::items::{one_word, short, unwrap_shell};
use crate::engine::native::tools::guarded;
use crate::rules::{self, Act, Gate, Kind, Rules};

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
    /// Answered no because of this deny rule.
    Denied(String),
    /// Shown to the user.
    Ask,
}

/// Decides about a question before it is shown; `mode` is the permission mode, an index into
/// `MODES`, as it is now. `wants` is what the question does as `rules` see it: their deny and ask
/// rules count in every mode, an allow rule only spares the user the question.
pub(crate) fn gate(mode: usize, about: &Subject, wants: &rules::Request, rules: &Rules) -> Verdict {
    let mode = rules.mode(mode);
    let by_mode = match (mode, about) {
        (3 | 4, _) => Ok(true),
        (2, Subject::Read(_)) => Ok(false),
        (2, _) => Err(()),
        (1, Subject::Edit(paths))
            if !paths.is_empty() && paths.iter().all(|p| guarded(p, rules.extra()).is_none()) =>
        {
            Ok(true)
        }
        _ => Ok(false),
    };
    let ruling = rules.judge(wants, mode);
    match rules::settle(&ruling, mode, wants.kind == Kind::Reads, by_mode) {
        Gate::Run => Verdict::Allow,
        Gate::Ask => Verdict::Ask,
        Gate::Denied(rule) => Verdict::Denied(rule),
        Gate::Refused(()) => Verdict::Deny,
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
    /// What it does, as the permission rules see it.
    pub(super) wants: rules::Request,
    /// Whether its command was taken out of a `sh` wrapper.
    pub(super) sh: bool,
    /// The item of the turn it is about.
    pub(super) item: String,
    /// The rules "always in this project" would write, once it is on screen.
    pub(super) save: Vec<String>,
    /// Whether an ask rule put it on screen, so that no answer may stop codex from asking again.
    pub(super) insisted: bool,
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

/// What a question is about, how the chat shows it and what the permission rules see.
type Read = (Subject, String, rules::Request);

/// The commands of the script `cmd` hands to PowerShell, as codex does on Windows, for the deny and
/// ask rules.
fn powershell(cmd: &str) -> Vec<String> {
    let lower = cmd.to_ascii_lowercase();
    let Some((at, flag)) = [" -command ", " -c "]
        .iter()
        .find_map(|f| lower.find(f).map(|at| (at, f.len())))
    else {
        return vec![];
    };
    let shell = &lower[..at];
    if !shell.contains("powershell") && !shell.contains("pwsh") {
        return vec![];
    }
    let rest = cmd[at + flag..].trim();
    let script = one_word(rest).unwrap_or_else(|| rest.trim_matches(['"', '\'']).to_string());
    let parts = script.split([';', '\n']).map(str::trim);
    parts.filter(|p| !p.is_empty()).map(String::from).collect()
}

/// What running the command of the request `p` does. Allow rules only count for a command codex
/// runs in the thread's folder `cwd`, not for input to a program or for network access.
fn command_wants(p: &Value, cwd: &str, cmd: Option<&str>, sh: bool) -> rules::Request {
    let at = sv(p, "cwd");
    let elsewhere = !at.is_empty() && at != cwd;
    let mut more = vec![];
    if let Some(c) = cmd.filter(|_| elsewhere) {
        more.push(Act::Command(format!("cd \"{at}\" && {c}")));
    }
    let run = cmd.map(|c| Act::Command(c.to_string()));
    let host = p["networkApprovalContext"]["host"].as_str();
    if host.is_some() || p["kind"] == "writeStdin" {
        more.extend(run);
        more.extend(host.map(|h| Act::Fetch(format!("https://{h}"))));
        return rules::Request {
            kind: Kind::Other,
            acts: vec![],
            more,
            clear: false,
        };
    }
    more.extend(cmd.into_iter().flat_map(powershell).map(Act::Command));
    // a line that is not for `sh` may be for PowerShell, which expands `$` also inside quotes
    let expands = cfg!(windows) && !sh && cmd.is_some_and(|c| c.contains(['$', '`']));
    let clear = run.is_some() && !elsewhere && !expands;
    rules::Request {
        kind: Kind::Runs,
        acts: run.into_iter().collect(),
        more,
        clear,
    }
}

fn command(p: &Value, cwd: &str) -> (Read, bool) {
    let raw = p["command"].as_str();
    let cmd = raw.map(unwrap_shell);
    let sh = cmd.as_deref() != raw;
    let wants = command_wants(p, cwd, cmd.as_deref(), sh);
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
    ((about, text, wants), sh)
}

fn edit(p: &Value, files: &[(String, Value)], cwd: &str) -> Read {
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
    let acts = paths
        .iter()
        .map(|p| Act::Edit {
            tool: "Edit",
            path: p.clone(),
        })
        .collect();
    let clear = !files.is_empty() && p["grantRoot"].is_null();
    let wants = rules::Request {
        kind: Kind::Edits,
        acts,
        more: vec![],
        clear,
    };
    (Subject::Edit(paths), lines.join("\n"), wants)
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

/// What more permissions would let codex do. Only a request to read places it names one by one can
/// be covered by allow rules.
fn grant_wants(asked: &Value, about: &Subject) -> rules::Request {
    let fs = &asked["fileSystem"];
    let mut paths = vec![];
    let mut clear = matches!(about, Subject::Read(_)) && asked["network"]["enabled"] != true;
    for (key, write) in [("read", false), ("write", true)] {
        for p in fs[key].as_array().into_iter().flatten() {
            match p.as_str() {
                Some(p) => paths.push((write, p)),
                None => clear = false,
            }
        }
    }
    for e in fs["entries"].as_array().into_iter().flatten() {
        let path = &e["path"];
        clear &= path["type"] == "path" && path["path"].is_string();
        let named = path["path"].as_str().or_else(|| path["pattern"].as_str());
        paths.extend(named.map(|p| (e["access"] == "write", p)));
    }
    let acts: Vec<Act> = paths
        .into_iter()
        .map(|(write, path)| {
            let path = path.to_string();
            if write {
                Act::Edit { tool: "Edit", path }
            } else {
                Act::Read { tool: "Read", path }
            }
        })
        .collect();
    let clear = clear && !acts.is_empty();
    let kind = match about {
        Subject::Read(_) => Kind::Reads,
        _ => Kind::Other,
    };
    rules::Request {
        kind,
        acts,
        more: vec![],
        clear,
    }
}

fn tool(p: &Value) -> Read {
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
    let (server, name) = (sv(p, "serverName"), sv(meta, "tool_name"));
    let clear = !server.is_empty() && !name.is_empty();
    let act = Act::Tool(format!("mcp__{server}__{name}"));
    let wants = rules::Request {
        kind: Kind::Other,
        acts: vec![act],
        more: vec![],
        clear,
    };
    (Subject::Other(text.clone()), text, wants)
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
    let mut sh = false;
    let (form, (about, text, wants)) = match method {
        "item/commandExecution/requestApproval" => {
            let (read, unwrapped) = command(p, cwd);
            sh = unwrapped;
            (Form::Decision, read)
        }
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
            let wants = grant_wants(&asked, &about);
            (Form::Grant(asked), (about, text, wants))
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
    // only a command or a file change stands or falls with the answer, so only their block says so
    let item = match wants.kind {
        Kind::Runs | Kind::Edits => sv(p, "itemId"),
        _ => String::new(),
    };
    Request::Question(Question {
        id,
        form,
        about,
        text,
        wants,
        sh,
        item,
        save: vec![],
        insisted: false,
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

    fn without_rules(mode: usize, about: &Subject) -> Verdict {
        let places = crate::rules::Places {
            cfg: "/nonexistent/noname-rules".into(),
            ..crate::rules::Places::here()
        };
        let wants = rules::Request::one(Kind::Other, Act::Tool("unnamed".into()));
        gate(mode, about, &wants, &Rules::load(&places))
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
            assert_eq!(without_rules(0, s), Verdict::Ask);
            assert_eq!(without_rules(2, s), Verdict::Deny);
            assert_eq!(without_rules(3, s), Verdict::Allow);
            assert_eq!(without_rules(4, s), Verdict::Allow);
        }
        assert_eq!(without_rules(1, &inside), Verdict::Allow);
        for s in [&cmd, &git, &outside, &none] {
            assert_eq!(without_rules(1, s), Verdict::Ask);
        }
        assert_eq!(without_rules(2, &Subject::Read(vec![])), Verdict::Ask);
    }
}
