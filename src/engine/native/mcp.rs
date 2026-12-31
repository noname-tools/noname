//! MCP in the native engine: the questions before a project's server starts, the servers' tools
//! as the model gets them, the calls to them and the `/mcp` panel.

use std::sync::Arc;

use serde_json::{Value, json};

use super::super::{Call, Ev, one, tail};
use super::{Agent, Native, Turn, tool_is, tools};
use crate::mcp::{Hub, Tool, clean, visible};
use crate::rules::{Act, Gate, Kind, Request, Ruling};
use crate::{St, Tk};

/// The most images one result brings along, and the largest one in Base64.
const IMAGES: usize = 4;
const IMAGE: usize = 5 << 20;
/// The image types every API takes.
const TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// What happens to the call of an MCP tool, from what the rules say about it and the permission
/// mode `mode` (an index of `MODES`). What a server says about a tool, such as `readOnlyHint`, does
/// not count, so plan mode refuses every call that no allow rule names.
fn gate(ruling: &Ruling, mode: usize) -> Gate<&'static str> {
    match ruling {
        Ruling::Deny(rule) => Gate::Denied(rule.clone()),
        Ruling::Allow => Gate::Run,
        _ if mode == 2 => Gate::Refused("plan mode only reads; switch modes with shift+tab"),
        Ruling::Open if mode >= 3 => Gate::Run,
        Ruling::Ask(_) | Ruling::Open => Gate::Ask,
    }
}

/// Whether the `tools:` line of an agent names the MCP tool `name`: by itself or by its server.
fn names(line: &str, name: &str) -> bool {
    let line = line.strip_suffix("__*").unwrap_or(line);
    tool_is(line, name)
        || line.starts_with("mcp__")
            && name
                .strip_prefix(line)
                .is_some_and(|rest| rest.starts_with("__"))
}

/// The hub for a turn of `agent`, none when the agent's tools leave no room for MCP.
pub(super) fn for_agent(hub: &Arc<Hub>, agent: Option<&Agent>) -> Option<Arc<Hub>> {
    let shut = agent
        .is_some_and(|a| !a.tools.is_empty() && !a.tools.iter().any(|t| t.starts_with("mcp__")));
    (!shut).then(|| hub.clone())
}

fn definition(t: &Tool) -> Value {
    json!({"type": "function", "function": {
        "name": t.name, "description": t.description, "parameters": t.schema,
    }})
}

/// The definitions of the servers' tools a model is offered, only those `only` names when it names
/// any.
pub(super) fn definitions(hub: &Hub, only: &[String]) -> Vec<Value> {
    hub.tools()
        .iter()
        .filter(|t| only.is_empty() || only.iter().any(|l| names(l, &t.name)))
        .map(definition)
        .collect()
}

/// The text and the images of a `tools/call` result `r`.
fn read_result(r: &Value) -> (String, Vec<String>) {
    let mut text = vec![];
    let mut images = vec![];
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    for c in r["content"].as_array().into_iter().flatten() {
        match c["type"].as_str().unwrap_or("") {
            "text" => text.push(s(&c["text"])),
            "image" => {
                let (kind, data) = (s(&c["mimeType"]), s(&c["data"]));
                let base64 = data
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
                if images.len() == IMAGES {
                    text.push("[image left out: too many]".into());
                } else if !TYPES.contains(&kind.as_str()) || data.is_empty() || !base64 {
                    text.push("[image left out: no image noname can pass on]".into());
                } else if data.len() > IMAGE {
                    text.push("[image left out: too large]".into());
                } else {
                    images.push(format!("data:{kind};base64,{data}"));
                }
            }
            "audio" => text.push("[audio left out]".into()),
            "resource_link" => text.push(format!("[link {} {}]", s(&c["name"]), s(&c["uri"]))),
            "resource" => match c["resource"]["text"].as_str() {
                Some(t) => text.push(t.to_string()),
                None => text.push(format!("[file {} left out]", s(&c["resource"]["uri"]))),
            },
            other => text.push(format!("[{other} left out]")),
        }
    }
    if text.is_empty()
        && let Some(data) = r.get("structuredContent")
    {
        text.push(data.to_string());
    }
    (text.join("\n"), images)
}

/// What goes into the history: the text, with the images behind it when there are some.
fn content(text: String, images: Vec<String>) -> Value {
    if images.is_empty() {
        return Value::String(text);
    }
    let mut parts = vec![json!({"type": "text", "text": text})];
    parts.extend(
        images
            .into_iter()
            .map(|url| json!({"type": "image_url", "image_url": {"url": url}})),
    );
    Value::Array(parts)
}

impl Turn {
    /// Asks about the project's servers, starts what may run and waits for it a while.
    pub(super) fn meet_servers(&self) {
        let Some(hub) = &self.mcp else {
            return;
        };
        hub.reload();
        for name in hub.unasked() {
            let Some(question) = hub.question(&name) else {
                continue;
            };
            let Some(answer) = self.ask(question, vec![]) else {
                return;
            };
            if let Err(e) = hub.decide(&name, matches!(answer, 'y' | 'a')) {
                self.ev(Ev::Err(e));
            }
        }
        hub.start();
        hub.settle(&self.ctl.stop);
    }

    /// The tools for the next request, the native ones and those of the servers.
    pub(super) fn offered(&self) -> Value {
        let mut all = self.tools.clone();
        let Some(hub) = &self.mcp else {
            return all;
        };
        hub.tick();
        hub.settle(&self.ctl.stop);
        if let Some(all) = all.as_array_mut() {
            all.extend(definitions(hub, &self.only));
        }
        all
    }

    /// The server's tool a call of the model names, when it is one of those on offer.
    pub(super) fn mcp_tool(&self, offered: &Value, name: &str) -> Option<Tool> {
        let listed = offered
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["function"]["name"] == name);
        let hub = self.mcp.as_ref().filter(|_| listed)?;
        hub.tools().into_iter().find(|t| t.name == name)
    }

    /// Runs the call `args` of `tool`, shown as the chat block `key`, and returns what goes to
    /// the model.
    pub(super) fn call_mcp(&self, key: &str, tool: &Tool, args: &str) -> Value {
        let parsed: Result<Value, _> =
            serde_json::from_str(if args.is_empty() { "{}" } else { args });
        let a = match parsed {
            Ok(a) if a.is_object() => a,
            Ok(_) => return json!("error: the arguments are not a JSON object"),
            Err(e) => return json!(format!("error: the arguments are not JSON: {e}")),
        };
        let shown = visible(&a.to_string());
        let server = visible(&tool.server);
        let label = format!("{}  {shown}", visible(&tool.tool));
        let show = |st: St, sum: String, body| {
            self.ev(Ev::Call {
                key: key.to_string(),
                call: Call {
                    k: Tk::Oth,
                    nm: server.clone(),
                    a: one(&label, 140),
                    st,
                    sum,
                    body,
                },
            })
        };
        let refused = |sum: &str, why: &str| {
            show(St::Err, sum.into(), vec![]);
            json!(format!("error: {why}"))
        };
        show(St::Run, String::new(), vec![]);
        if self.stopped() {
            return refused("interrupted", "the user stopped the turn");
        }
        let known = self.always.lock().is_ok_and(|s| s.contains(&tool.name));
        let rules = self.load_rules();
        let mode = rules.mode(self.ctl.mode.load(std::sync::atomic::Ordering::Relaxed));
        let req = Request::one(Kind::Other, Act::Tool(tool.name.clone()));
        let ruling = rules.judge(&req, mode);
        match gate(&ruling, mode) {
            Gate::Denied(rule) => {
                let why = format!("the user's permission rule {rule} denies this");
                return refused(&format!("denied by your rule {rule}"), &why);
            }
            Gate::Refused(why) => return refused(why, &format!("not allowed: {why}")),
            Gate::Ask if !known || ruling != Ruling::Open => {
                let question =
                    format!("MCP server {server}, tool {}: {shown}", visible(&tool.tool));
                let save = rules.offer(&req, mode);
                match self.ask(question, save.clone()) {
                    Some('a') => {
                        if let Ok(mut s) = self.always.lock() {
                            s.insert(tool.name.clone());
                        }
                    }
                    Some('y') => {}
                    Some('p') if !save.is_empty() => self.remember(&save),
                    _ => return refused("denied", "the user denied this action"),
                }
            }
            Gate::Ask | Gate::Run => {}
        }
        let Some(hub) = &self.mcp else {
            return refused("not available", "the server is gone");
        };
        match hub.call(&tool.name, &a, &self.ctl.stop) {
            Err(why) => {
                let why = clean(&why);
                refused(&one(&why, 48), &why)
            }
            Ok(r) => {
                let (text, images) = read_result(&r);
                let mut text = tools::cap(hub.redact(&tool.server, &clean(&text)));
                if text.trim().is_empty() && images.is_empty() {
                    text = "(no output)".into();
                }
                let failed = r["isError"] == true;
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                let sum = match images.len() {
                    0 => format!("{} lines", lines.len()),
                    n => format!("{} lines, {n} images", lines.len()),
                };
                show(if failed { St::Err } else { St::Ok }, sum, tail(&lines));
                if failed {
                    text = format!("error: {text}");
                }
                content(text, images)
            }
        }
    }
}

impl Native {
    /// Takes the answer to a question `/mcp` asked, when that is what waits for one.
    pub(super) fn answered_server(&mut self, c: char) -> bool {
        let Some(name) = self.trusting.take() else {
            return false;
        };
        if let Err(e) = self.mcp.decide(&name, matches!(c, 'y' | 'a')) {
            self.note(Ev::Err(e));
        }
        self.mcp.start();
        true
    }

    /// What the servers have to say since the last poll: lines for the chat and new rows for an
    /// open panel.
    pub(super) fn hear_servers(&mut self) -> Vec<Ev> {
        let mut out: Vec<Ev> = self.mcp.notes().into_iter().map(Ev::Err).collect();
        if let Some(seen) = self.panel {
            self.mcp.tick();
            let now = self.mcp.version();
            if now != seen {
                self.panel = Some(now);
                out.push(Ev::Mcp(Ok(self.mcp.rows())));
            }
        }
        out
    }

    /// The `/mcp` panel, see [`crate::engine::Engine::mcp`].
    pub(super) fn mcp_panel(&mut self, act: Option<(&str, bool)>) -> Option<String> {
        match act {
            None => {
                self.mcp.reload();
                self.mcp.start();
                self.note(Ev::Mcp(Ok(self.mcp.rows())));
                self.panel = Some(self.mcp.version());
                None
            }
            Some((name, true)) => match self.mcp.toggle(name) {
                Ok(on) => {
                    self.mcp.start();
                    on.map(|on| {
                        let what = if on { "enabling" } else { "disabled" };
                        format!("{what}  {}", visible(name))
                    })
                }
                Err(e) => {
                    self.note(Ev::Err(e));
                    None
                }
            },
            Some((name, false)) => match self.mcp.question(name) {
                Some(_) if self.ctl.is_some() => Some("answer it after this turn".into()),
                Some(question) => {
                    self.trusting = Some(name.to_string());
                    self.note(Ev::Ask(question));
                    None
                }
                None => {
                    self.mcp.disconnect(name);
                    self.mcp.start();
                    Some(format!("reconnecting  {}", visible(name)))
                }
            },
        }
    }
}

#[cfg(test)]
mod tests;
