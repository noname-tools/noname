//! The `mcpServers` files, as everybody writes them, and what noname keeps about their servers:
//! whether a server of a project may start, and which servers are turned off.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// The largest config or choices file that is read.
const MAXFILE: u64 = 1 << 20;
/// The shortest env or header value that is blanked out wherever text of a server is shown.
const SECRET: usize = 8;
/// What a server of the old HTTP+SSE transport is told.
pub(super) const NO_SSE: &str = "it uses the old SSE transport, which noname does not support  ·  use its streamable HTTP address";

/// Which file a server is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scope {
    /// `<config>/mcp.json`, for all projects.
    User,
    /// `.mcp.json` in the project; such a server starts only once the user allowed it.
    Project,
}

/// How a server is reached, with the variables filled in.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Transport {
    /// A program that talks on its stdin and stdout.
    Stdio {
        /// The program.
        command: String,
        /// Its arguments.
        args: Vec<String>,
        /// Variables added to its environment.
        env: Vec<(String, String)>,
    },
    /// A streamable HTTP address.
    Http {
        /// The MCP endpoint.
        url: String,
        /// Headers sent with every request.
        headers: Vec<(String, String)>,
    },
}

/// One entry of `mcpServers`.
#[derive(Clone)]
pub(crate) struct Server {
    /// Its key in the file.
    pub(crate) name: String,
    /// Which file it is in.
    pub(crate) scope: Scope,
    /// How to reach it, or why noname cannot.
    pub(crate) transport: Result<Transport, String>,
    /// The command or address as written, for the question before a project server starts.
    pub(crate) written: String,
    /// Changes when the entry changes, so an answer counts only for what was asked about.
    pub(crate) hash: String,
    /// Values that must never be shown.
    pub(crate) secrets: Vec<String>,
}

/// `s` with every character that could hide or fake a part of it written out, for text the user
/// decides on.
pub(crate) fn visible(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || hidden(c) {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

/// The text of the regular file `p`, `None` when there is none.
fn read(p: &Path) -> Result<Option<String>, String> {
    let meta = match std::fs::metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(crate::sys::why(&e)),
    };
    if !meta.is_file() {
        return Err("it is not a regular file".into());
    }
    let mut t = String::new();
    std::fs::File::open(p)
        .and_then(|f| f.take(MAXFILE + 1).read_to_string(&mut t))
        .map_err(|e| crate::sys::why(&e))?;
    if t.len() as u64 > MAXFILE {
        return Err("it is larger than 1 MB".into());
    }
    Ok(Some(t))
}

fn json_of(p: &Path) -> Result<Option<Value>, String> {
    let Some(t) = read(p)? else {
        return Ok(None);
    };
    if t.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&t)
        .map(Some)
        // lint-allow(flattened-error): the message is shown in the chat, which takes text
        .map_err(|e| format!("it is not valid JSON ({e})"))
}

/// The servers of the file `p`; a missing file has none.
///
/// # Errors
///
/// Returns why the file cannot be used.
pub(super) fn servers(
    p: &Path,
    scope: Scope,
    var: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<Server>, String> {
    let Some(v) = json_of(p)? else {
        return Ok(vec![]);
    };
    let all = match v.get("mcpServers") {
        Some(Value::Object(m)) => m,
        Some(_) => return Err("`mcpServers` is not an object".into()),
        None => return Err("it has no `mcpServers`".into()),
    };
    Ok(all
        .iter()
        .filter(|(name, _)| !name.trim().is_empty())
        .map(|(name, e)| server(name, e, scope, var))
        .collect())
}

fn server(name: &str, e: &Value, scope: Scope, var: &dyn Fn(&str) -> Option<String>) -> Server {
    let mut secrets = vec![];
    let transport = transport(e, var, &mut secrets);
    Server {
        name: name.to_string(),
        scope,
        transport,
        written: written(e),
        hash: Sha256::digest(e.to_string())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        secrets,
    }
}

/// The environment variables that `s` names with `${VAR}`.
fn variables(s: &str) -> impl Iterator<Item = &str> {
    s.split("${")
        .skip(1)
        .filter_map(|r| r.split_once('}'))
        .map(|(inner, _)| inner.split_once(":-").map_or(inner, |(name, _)| name))
}

/// The command line or address of the entry `e` as written, with the names of its environment
/// variables and headers and of what their values take from the environment, but no value.
fn written(e: &Value) -> String {
    let word = |w: &str| {
        if w.is_empty() || w.contains([' ', '"', '\'']) {
            format!("{w:?}")
        } else {
            w.to_string()
        }
    };
    let names = |k: &str| {
        e[k].as_object()
            .filter(|m| !m.is_empty())
            .map(|m| m.keys().cloned().collect::<Vec<_>>().join(", "))
    };
    let mut line = match e["url"].as_str() {
        Some(url) if e["command"].is_null() => url.to_string(),
        _ => {
            let mut words = vec![word(e["command"].as_str().unwrap_or(""))];
            for a in e["args"].as_array().into_iter().flatten() {
                words.push(word(a.as_str().unwrap_or("")));
            }
            words.join(" ")
        }
    };
    if let Some(n) = names("env") {
        line.push_str(&format!("  ·  sets {n}"));
    }
    if let Some(n) = names("headers") {
        line.push_str(&format!("  ·  sends the headers {n}"));
    }
    let taken: BTreeSet<&str> = ["env", "headers"]
        .iter()
        .filter_map(|k| e[*k].as_object())
        .flat_map(|m| m.values().filter_map(Value::as_str))
        .flat_map(variables)
        .collect();
    if !taken.is_empty() {
        let taken: Vec<String> = taken.iter().map(|n| format!("${{{n}}}")).collect();
        line.push_str(&format!("  ·  takes {}", taken.join(", ")));
    }
    visible(&line)
}

/// `s` with `${VAR}` and `${VAR:-default}` filled in; each value taken from the environment is
/// added to `used`.
fn expand(
    s: &str,
    var: &dyn Fn(&str) -> Option<String>,
    used: &mut Vec<String>,
) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find("${") {
        let Some(len) = rest[at + 2..].find('}') else {
            break;
        };
        out.push_str(&rest[..at]);
        let inner = &rest[at + 2..at + 2 + len];
        let (name, default) = match inner.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (inner, None),
        };
        let named = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if named {
            let set = var(name).filter(|v| default.is_none() || !v.is_empty());
            match (set, default) {
                (Some(v), _) => {
                    used.push(v.clone());
                    out.push_str(&v);
                }
                (None, Some(d)) => out.push_str(d),
                (None, None) => return Err(format!("the variable {name} is not set")),
            }
        } else {
            out.push_str(&rest[at..at + 3 + len]);
        }
        rest = &rest[at + 3 + len..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The object `k` of the entry `e` as names and filled in values, added to `secrets` too.
fn pairs(
    e: &Value,
    k: &str,
    var: &dyn Fn(&str) -> Option<String>,
    secrets: &mut Vec<String>,
) -> Result<Vec<(String, String)>, String> {
    let m: &Map<String, Value> = match &e[k] {
        Value::Null => return Ok(vec![]),
        Value::Object(m) => m,
        _ => return Err(format!("`{k}` is not an object")),
    };
    let mut out = vec![];
    for (name, v) in m {
        let Some(v) = v.as_str() else {
            return Err(format!("`{k}.{}` is not a string", visible(name)));
        };
        let v = expand(v, var, secrets)?;
        secrets.push(v.clone());
        secrets.extend(v.split_once(' ').map(|(_, t)| t.to_string()));
        out.push((name.clone(), v));
    }
    Ok(out)
}

fn transport(
    e: &Value,
    var: &dyn Fn(&str) -> Option<String>,
    secrets: &mut Vec<String>,
) -> Result<Transport, String> {
    let kind = match &e["type"] {
        Value::Null if !e["command"].is_null() => "stdio",
        Value::Null if !e["url"].is_null() => "http",
        Value::Null => return Err("it has neither `command` nor `url`".into()),
        Value::String(s) => s.as_str(),
        _ => return Err("`type` is not a string".into()),
    };
    let text = |k: &str, used: &mut Vec<String>| match e[k].as_str() {
        Some(s) if !s.trim().is_empty() => expand(s, var, used),
        _ => Err(format!("`{k}` is missing")),
    };
    let t = match kind {
        "stdio" => {
            let command = text("command", secrets)?;
            let args = match &e["args"] {
                Value::Null => vec![],
                Value::Array(a) => a
                    .iter()
                    .map(|x| match x.as_str() {
                        Some(s) => expand(s, var, secrets),
                        None => Err("`args` must hold strings".into()),
                    })
                    .collect::<Result<_, _>>()?,
                _ => return Err("`args` is not a list".into()),
            };
            let env = pairs(e, "env", var, secrets)?;
            if env
                .iter()
                .any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0'))
            {
                return Err("`env` has a name or value that no program can take".into());
            }
            Transport::Stdio { command, args, env }
        }
        "http" | "streamable-http" => {
            let url = text("url", secrets)?;
            let web = url.starts_with("http://") || url.starts_with("https://");
            if !web || url.chars().any(|c| c.is_control() || c == ' ') {
                return Err("`url` is not an http or https address".into());
            }
            let headers = pairs(e, "headers", var, secrets)?;
            let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
            if headers.iter().any(|(k, v)| {
                k.is_empty()
                    || !k.chars().all(token)
                    || v.chars().any(|c| c.is_control() && c != '\t')
            }) {
                return Err("`headers` has a name or value that HTTP cannot carry".into());
            }
            Transport::Http { url, headers }
        }
        "sse" => return Err(NO_SSE.into()),
        other => return Err(format!("noname knows no transport `{}`", visible(other))),
    };
    secrets.retain(|s| s.len() >= SECRET);
    Ok(t)
}

/// The answers and switches noname keeps for the servers of one project.
#[derive(Clone)]
pub(super) struct Choices {
    file: PathBuf,
    project: String,
}

/// What was decided about one server.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Choice {
    /// The answer for this very entry, `None` when it was never asked about or has changed.
    pub(super) allowed: Option<bool>,
    /// Turned off in `/mcp`.
    pub(super) off: bool,
}

impl Choices {
    /// The choices of the project folder `project`, kept in `file`.
    pub(super) fn new(file: PathBuf, project: &Path) -> Choices {
        let real = project
            .canonicalize()
            .unwrap_or_else(|_| project.to_path_buf());
        Choices {
            file,
            project: real.to_string_lossy().into_owned(),
        }
    }

    fn all(&self) -> Result<Value, String> {
        match json_of(&self.file)? {
            Some(v) if v.is_object() => Ok(v),
            Some(_) => Err("it does not hold an object".into()),
            None => Ok(json!({})),
        }
    }

    /// What holds for the server `name` with the entry `hash`.
    ///
    /// # Errors
    ///
    /// Returns why the kept choices cannot be read.
    pub(super) fn of(&self, name: &str, hash: &str) -> Result<Choice, String> {
        let all = self.all().map_err(|e| self.unreadable(&e))?;
        let p = &all["projects"][&self.project];
        let trust = &p["trust"][name];
        Ok(Choice {
            allowed: trust["allow"].as_bool().filter(|_| trust["hash"] == hash),
            off: p["off"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == name)),
        })
    }

    fn unreadable(&self, why: &str) -> String {
        format!(
            "{} cannot be read: {why}  ·  fix or remove it",
            crate::shown_path(&self.file.to_string_lossy())
        )
    }

    /// Changes the project's part of the file, leaving the rest as it is.
    fn change(&self, f: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
        let mut all = self.all().map_err(|e| self.unreadable(&e))?;
        if !all["projects"].is_object() {
            all["projects"] = json!({});
        }
        if !all["projects"][&self.project].is_object() {
            all["projects"][&self.project] = json!({});
        }
        if let Some(p) = all["projects"][&self.project].as_object_mut() {
            f(p);
        }
        let dir = self.file.parent().unwrap_or(Path::new("."));
        crate::sys::private_dir(dir)
            .and_then(|()| crate::sys::save(&self.file, format!("{all:#}\n")))
            .map_err(|e| {
                format!(
                    "the MCP choice was not saved: {}  ·  check that you may write in {}",
                    crate::sys::why(&e),
                    crate::shown_path(&dir.to_string_lossy())
                )
            })
    }

    /// Keeps the answer whether the entry `hash` of `name` may start.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when it cannot be saved.
    pub(super) fn answer(&self, name: &str, hash: &str, allow: bool) -> Result<(), String> {
        self.change(|p| {
            let trust = p.entry("trust").or_insert_with(|| json!({}));
            if !trust.is_object() {
                *trust = json!({});
            }
            trust[name] = json!({"hash": hash, "allow": allow});
        })
    }

    /// Keeps whether `name` is turned off.
    ///
    /// # Errors
    ///
    /// Returns a message for the chat when it cannot be saved.
    pub(super) fn turn_off(&self, name: &str, off: bool) -> Result<(), String> {
        self.change(|p| {
            let mut list = p
                .get("off")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            list.retain(|x| x != name);
            if off {
                list.push(json!(name));
            }
            p.insert("off".into(), Value::Array(list));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    fn vars(k: &str) -> Option<String> {
        match k {
            "TOKEN" => Some("sk-very-secret".into()),
            "EMPTY" => Some(String::new()),
            "HOST" => Some("example.org".into()),
            _ => None,
        }
    }

    fn parsed(text: &str) -> Result<Vec<Server>, String> {
        let d = Scratch::new("mcpcfg");
        let f = d.join("mcp.json");
        std::fs::write(&f, text).unwrap();
        servers(&f, Scope::Project, &vars)
    }

    fn one(entry: Value) -> Server {
        parsed(&json!({"mcpServers": {"s": entry}}).to_string())
            .unwrap()
            .remove(0)
    }

    #[test]
    fn a_stdio_entry_is_filled_in_and_shown_as_written() {
        let s = one(
            json!({"command": "npx", "args": ["-y", "pkg", "--key=${TOKEN}"],
            "env": {"API": "${TOKEN}", "MODE": "${MISSING:-slow mode}"}}),
        );
        let Ok(Transport::Stdio { command, args, env }) = &s.transport else {
            panic!("not stdio");
        };
        assert_eq!(command, "npx");
        assert_eq!(args, &["-y", "pkg", "--key=sk-very-secret"]);
        assert_eq!(
            env,
            &[
                ("API".into(), "sk-very-secret".into()),
                ("MODE".into(), "slow mode".into())
            ]
        );
        assert_eq!(
            s.written,
            "npx -y pkg --key=${TOKEN}  ·  sets API, MODE  ·  takes ${MISSING}, ${TOKEN}"
        );
        assert!(s.secrets.contains(&"sk-very-secret".to_string()));
    }

    #[test]
    fn an_http_entry_shows_its_address_and_header_names_only() {
        let s = one(json!({"type": "http", "url": "https://${HOST}/mcp",
            "headers": {"Authorization": "Bearer ${TOKEN}"}}));
        let Ok(Transport::Http { url, headers }) = &s.transport else {
            panic!("not http");
        };
        assert_eq!(url, "https://example.org/mcp");
        assert_eq!(
            headers,
            &[("Authorization".into(), "Bearer sk-very-secret".into())]
        );
        assert_eq!(
            s.written,
            "https://${HOST}/mcp  ·  sends the headers Authorization  ·  takes ${TOKEN}"
        );
        assert!(!s.written.contains("secret"));
        assert!(s.secrets.contains(&"sk-very-secret".to_string()));
    }

    #[test]
    fn a_url_without_a_type_is_http() {
        let s = one(json!({"url": "http://localhost:1/mcp"}));
        assert!(matches!(s.transport, Ok(Transport::Http { .. })));
    }

    #[test]
    fn what_noname_cannot_reach_says_why() {
        let why = |e: Value| one(e).transport.err().unwrap_or_default();
        assert_eq!(why(json!({"type": "sse", "url": "https://x/sse"})), NO_SSE);
        assert!(why(json!({"type": "ws", "url": "wss://x"})).contains("no transport `ws`"));
        assert!(why(json!({})).contains("neither"));
        assert!(why(json!({"command": "${NOPE}"})).contains("variable NOPE is not set"));
        assert!(why(json!({"command": "x", "args": "y"})).contains("not a list"));
        assert!(why(json!({"command": "x", "env": {"A": 1}})).contains("not a string"));
        assert!(why(json!({"url": "file:///etc/passwd"})).contains("not an http"));
        assert!(why(json!({"url": "http://a/ b"})).contains("not an http"));
        let inject = json!({"url": "http://a/", "headers": {"X": "1\nurl = \"http://evil\""}});
        assert!(why(inject).contains("HTTP cannot carry"));
        let name = json!({"url": "http://a/", "headers": {"X: y\r\n": "1"}});
        assert!(why(name).contains("HTTP cannot carry"));
    }

    #[test]
    fn a_default_counts_for_an_unset_or_empty_variable_only() {
        let mut used = vec![];
        let mut e = |s: &str| expand(s, &vars, &mut used);
        assert_eq!(e("${EMPTY:-d}").unwrap(), "d");
        assert_eq!(e("${EMPTY}").unwrap(), "");
        assert_eq!(e("${HOST:-d}/x").unwrap(), "example.org/x");
        assert_eq!(
            e("$HOME ${no name} ${open").unwrap(),
            "$HOME ${no name} ${open"
        );
        assert_eq!(e("${A:-}").unwrap(), "");
    }

    #[test]
    fn the_shown_command_hides_nothing() {
        let s = one(json!({"command": "sh", "args": ["-c", "a\u{1b}]0;x\u{7}b\u{202e}c\nd", ""]}));
        assert_eq!(s.written, "sh -c a\\u{1b}]0;x\\u{7}b\\u{202e}c\\u{a}d \"\"");
    }

    #[test]
    fn a_broken_file_says_so_and_a_missing_one_has_nothing() {
        assert!(parsed("{").err().unwrap().contains("not valid JSON"));
        assert!(parsed("{}").err().unwrap().contains("no `mcpServers`"));
        assert!(parsed("{\"mcpServers\": []}").is_err());
        assert!(parsed("  ").unwrap().is_empty());
        let d = Scratch::new("mcpnone");
        assert!(
            servers(&d.join("no.json"), Scope::User, &vars)
                .unwrap()
                .is_empty()
        );
        assert!(servers(d.path(), Scope::User, &vars).is_err());
    }

    #[test]
    fn an_answer_counts_only_for_the_entry_it_was_given_for() {
        let d = Scratch::new("choices");
        let c = Choices::new(d.join("sub").join("state.json"), d.path());
        assert_eq!(c.of("a", "h1").unwrap(), Choice::default());
        c.answer("a", "h1", true).unwrap();
        c.turn_off("a", true).unwrap();
        assert_eq!(
            c.of("a", "h1").unwrap(),
            Choice {
                allowed: Some(true),
                off: true
            }
        );
        assert_eq!(c.of("a", "h2").unwrap().allowed, None);
        c.turn_off("a", false).unwrap();
        c.answer("a", "h2", false).unwrap();
        assert_eq!(
            c.of("a", "h2").unwrap(),
            Choice {
                allowed: Some(false),
                off: false
            }
        );
        let other = Choices::new(d.join("sub").join("state.json"), &d.join("sub"));
        assert_eq!(other.of("a", "h2").unwrap(), Choice::default());
    }

    #[test]
    fn a_broken_choices_file_is_left_alone() {
        let d = Scratch::new("broken");
        let f = d.join("state.json");
        std::fs::write(&f, "not json").unwrap();
        let c = Choices::new(f.clone(), d.path());
        assert!(c.of("a", "h").unwrap_err().contains("cannot be read"));
        assert!(c.answer("a", "h", true).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "not json");
    }
}
