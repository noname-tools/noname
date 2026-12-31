//! Request bodies and streamed answers for the two wire formats. The history is kept in
//! OpenAI's chat format and converted for Anthropic when sent.

use serde_json::{Map, Value, json};

use super::prov::{Api, Prov};

const ANTHROPIC_OWN_MAX: u64 = 64_000;

/// One tool call the model asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ask {
    pub(crate) id: String,
    pub(crate) name: String,
    /// Arguments as the JSON text the model wrote.
    pub(crate) args: String,
    /// Provider data that must go back with the call, like Gemini's thought signature
    /// (`extra_content`); null when there is none.
    pub(crate) extra: Value,
}

/// What one model call produced.
#[derive(Debug, Default)]
pub(crate) struct Step {
    pub(crate) text: String,
    pub(crate) think: String,
    pub(crate) calls: Vec<Ask>,
    /// The index the provider gave each of `calls`, for OpenAI's format.
    slots: Vec<Option<u64>>,
    pub(crate) tok: u64,
    /// The tokens the context holds after this answer, as the provider counted them.
    pub(crate) context: Option<u64>,
    /// The limit that cut the answer short, if one did.
    pub(crate) cut: Option<&'static str>,
    /// Whether the provider said that the answer is complete.
    pub(crate) whole: bool,
    /// An error the provider sent instead of an answer.
    pub(crate) err: Option<String>,
    /// Lines that were not server-sent events, kept to explain an error body.
    raw: String,
}

/// The limit a finish or stop reason `r` stands for, or `None` when the answer is complete.
fn limit(r: &Value) -> Option<&'static str> {
    match r.as_str()? {
        "length" | "max_tokens" => Some("the token limit"),
        "model_length" | "model_context_window_exceeded" => Some("the context limit"),
        _ => None,
    }
}

/// Why a request failed, from the error body `b`: its message, which some APIs wrap in a list.
fn message(b: &str) -> Option<String> {
    let v: Value = serde_json::from_str(b).ok()?;
    let v = v.get(0).unwrap_or(&v);
    v["error"]["message"]
        .as_str()
        .or(v["error"].as_str())
        .or(v["message"].as_str())
        .map(String::from)
}

/// Error body `b` on one line: its message, or its start when it holds none.
pub(crate) fn failure(b: &str) -> String {
    let m = message(b).unwrap_or_else(|| b.split_whitespace().collect::<Vec<_>>().join(" "));
    super::super::one(&m, 200)
}

/// A piece of the answer as it streams in.
#[derive(Debug, PartialEq)]
pub(crate) enum Piece {
    Text(String),
    Think(String),
}

/// The URL path for a chat request.
pub(crate) fn path(api: Api) -> &'static str {
    match api {
        Api::Openai => "/chat/completions",
        Api::Anthropic => "/messages",
    }
}

/// Request headers carrying `key`.
pub(crate) fn headers(api: Api, key: &str) -> Vec<(String, String)> {
    let mut h = vec![];
    match api {
        Api::Openai if !key.is_empty() => {
            h.push(("Authorization".into(), format!("Bearer {key}")));
        }
        Api::Openai => {}
        Api::Anthropic => {
            h.push(("x-api-key".into(), key.into()));
            h.push(("anthropic-version".into(), "2023-06-01".into()));
        }
    }
    h
}

/// The request body for `model` with the history `msgs` and tool definitions `tools`.
pub(crate) fn body(api: Api, model: &str, msgs: &[Value], tools: &Value) -> Value {
    match api {
        Api::Openai => {
            let msgs: Vec<Value> = msgs.iter().map(plain_result).collect();
            let mut b = json!({
                "model": model,
                "messages": msgs,
                "stream": true,
                "stream_options": {"include_usage": true},
            });
            // some providers reject an empty tool list, so an agent without tools sends none
            if tools.as_array().is_some_and(|t| !t.is_empty()) {
                b["tools"] = tools.clone();
            }
            b
        }
        Api::Anthropic => {
            let system: String = msgs
                .iter()
                .filter(|m| m["role"] == "system")
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let tools: Vec<Value> = tools
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| {
                    let f = &t["function"];
                    json!({"name": f["name"], "description": f["description"], "input_schema": f["parameters"]})
                })
                .collect();
            let mut b = json!({
                "model": model,
                "max_tokens": 16000,
                "system": system,
                "messages": anthropic(msgs),
                "stream": true,
            });
            if !tools.is_empty() {
                b["tools"] = Value::Array(tools);
            }
            b
        }
    }
}

fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let name = host.split(':').next().unwrap_or(host);
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// The request body for `model` of provider `p`, with its limit for the length of the answer and
/// the `effort` level, if one is given.
///
/// # Errors
///
/// Returns a message for the chat when the `max_tokens` of the engine file is unusable.
pub(crate) fn request(
    p: &Prov,
    model: &str,
    msgs: &[Value],
    tools: &Value,
    effort: Option<&str>,
) -> Result<Value, String> {
    let set = p.max_tokens.clone()?;
    let host = host(&p.url);
    let limit = match p.api {
        Api::Anthropic => set
            .or((host == "api.anthropic.com").then_some(ANTHROPIC_OWN_MAX))
            .map(|n| ("max_tokens", n)),
        Api::Openai if host == "api.openai.com" => set.map(|n| ("max_completion_tokens", n)),
        Api::Openai => set.map(|n| ("max_tokens", n)),
    };
    let mut b = body(p.api, model, msgs, tools);
    if let Some((key, n)) = limit {
        b[key] = json!(n);
    }
    if let Some(e) = effort {
        match p.api {
            Api::Openai => b["reasoning_effort"] = json!(e),
            Api::Anthropic => b["output_config"] = json!({"effort": e}),
        }
    }
    Ok(b)
}

/// An OpenAI content part as an Anthropic one.
fn part(p: &Value) -> Value {
    if p["type"] == "image_url" {
        let u = p["image_url"]["url"].as_str().unwrap_or("");
        let (mt, data) = u
            .strip_prefix("data:")
            .and_then(|r| r.split_once(";base64,"))
            .unwrap_or(("image/png", ""));
        json!({"type": "image", "source": {"type": "base64", "media_type": mt, "data": data}})
    } else {
        json!({"type": "text", "text": p["text"]})
    }
}

/// `m` for OpenAI's format, whose tool results are text only: a result with images, as an MCP
/// tool gives it, keeps its text and says that the images stayed out.
fn plain_result(m: &Value) -> Value {
    let mut m = m.clone();
    if m["role"] == "tool"
        && let Value::Array(parts) = &m["content"]
    {
        let mut text: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
        if parts.iter().any(|p| p["type"] == "image_url") {
            text.push("[image not shown: this provider takes no images in tool results]");
        }
        m["content"] = json!(text.join("\n"));
    }
    m
}

/// Whether `text` is text of only spaces and line breaks, which Anthropic refuses as a block.
fn blank(text: &Value) -> bool {
    text.as_str().is_some_and(|t| t.trim().is_empty())
}

/// The OpenAI history as Anthropic messages: tool calls become `tool_use` blocks and tool
/// results go into the next user message.
fn anthropic(msgs: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for m in msgs {
        let (role, blocks): (&str, Vec<Value>) = match m["role"].as_str().unwrap_or("") {
            "user" => (
                "user",
                match &m["content"] {
                    // an image sent without words has a blank text part
                    Value::Array(a) => a.iter().filter(|p| !blank(&p["text"])).map(part).collect(),
                    c => vec![json!({"type": "text", "text": c.as_str().unwrap_or("")})],
                },
            ),
            "assistant" => {
                let mut b = vec![];
                if let Some(t) = m["content"].as_str().filter(|t| !t.trim().is_empty()) {
                    b.push(json!({"type": "text", "text": t}));
                }
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    let f = &c["function"];
                    let input: Value = serde_json::from_str(f["arguments"].as_str().unwrap_or(""))
                        // lint-allow(result-to-default): the tool already answered that the arguments were not JSON
                        .unwrap_or_else(|_| json!({}));
                    b.push(json!({"type": "tool_use", "id": c["id"], "name": f["name"], "input": input}));
                }
                ("assistant", b)
            }
            "tool" => (
                "user",
                vec![
                    json!({"type": "tool_result", "tool_use_id": m["tool_call_id"], "content": match &m["content"] {
                        Value::Array(a) => Value::Array(a.iter().filter(|p| !blank(&p["text"])).map(part).collect()),
                        text => text.clone(),
                    }}),
                ],
            ),
            _ => continue,
        };
        if blocks.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(l) if l["role"] == role => {
                if let Some(a) = l["content"].as_array_mut() {
                    a.extend(blocks);
                }
            }
            _ => out.push(json!({"role": role, "content": blocks})),
        }
    }
    out
}

impl Step {
    /// Takes one line of the streamed answer; returns the visible piece it carried, if any.
    pub(crate) fn line(&mut self, api: Api, l: &str) -> Option<Piece> {
        let Some(d) = l.strip_prefix("data:") else {
            if !l.starts_with("event:") && !l.starts_with(':') && self.raw.len() < 8000 {
                self.raw.push_str(l);
                self.raw.push('\n');
            }
            return None;
        };
        let d = d.trim();
        if d == "[DONE]" {
            self.whole = true;
            return None;
        }
        let v: Value = serde_json::from_str(d).ok()?;
        if let Some(m) = v["error"]["message"].as_str().or(v["error"].as_str()) {
            self.err = Some(m.to_string());
            return None;
        }
        match api {
            Api::Openai => self.openai(&v),
            Api::Anthropic => self.anthropic(&v),
        }
    }

    fn openai(&mut self, v: &Value) -> Option<Piece> {
        if let Some(t) = v["usage"]["total_tokens"].as_u64() {
            self.tok = t;
            self.context = (t > 0).then_some(t);
        }
        let c = &v["choices"][0];
        self.cut = limit(&c["finish_reason"]).or(self.cut);
        self.whole |= c["finish_reason"].is_string();
        let d = &c["delta"];
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let set = |v: &Value| v.as_str().filter(|x| !x.is_empty()).map(String::from);
            let (i, id, name) = (
                c["index"].as_u64(),
                set(&c["id"]),
                set(&c["function"]["name"]),
            );
            let known = match i {
                Some(_) => self.slots.iter().rposition(|x| *x == i),
                None => None,
            };
            // some servers give every parallel call index 0: a new id with a name starts a new
            // call, while an id that changes without a name belongs to the call already there
            let known = known.filter(|&k| {
                id.is_none()
                    || name.is_none()
                    || self.calls[k].id.is_empty()
                    || id.as_ref() == Some(&self.calls[k].id)
            });
            let k = known.unwrap_or_else(|| {
                self.calls.push(Ask::default());
                self.slots.push(i);
                self.calls.len() - 1
            });
            let a = &mut self.calls[k];
            if let Some(id) = id.filter(|_| a.id.is_empty()) {
                a.id = id;
            }
            if let Some(n) = name {
                a.name.push_str(&n);
            }
            if let Some(x) = c["function"]["arguments"].as_str() {
                a.args.push_str(x);
            }
            if let Some(x) = c.get("extra_content") {
                a.extra = x.clone();
            }
        }
        let th = d["reasoning_content"]
            .as_str()
            .or(d["reasoning"].as_str())
            .filter(|s| !s.is_empty());
        let text = d["content"].as_str().filter(|s| !s.is_empty());
        if let Some(t) = th {
            self.think.push_str(t);
            // the end of the thinking and the start of the answer can come in one delta
            if text.is_none() {
                return Some(Piece::Think(t.into()));
            }
        }
        let t = text?;
        self.text.push_str(t);
        Some(Piece::Text(t.into()))
    }

    fn anthropic(&mut self, v: &Value) -> Option<Piece> {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &v["message"]["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                let new = n("input_tokens").saturating_add(n("cache_read_input_tokens"));
                self.tok = self.tok.saturating_add(new);
                let held = new.saturating_add(n("cache_creation_input_tokens"));
                self.context = (held > 0).then_some(held);
                None
            }
            "message_delta" => {
                self.cut = limit(&v["delta"]["stop_reason"]).or(self.cut);
                self.whole |= v["delta"]["stop_reason"].is_string();
                let out = v["usage"]["output_tokens"].as_u64().unwrap_or(0);
                self.tok = self.tok.saturating_add(out);
                self.context = self.context.map(|c| c.saturating_add(out));
                None
            }
            "content_block_start" => {
                let b = &v["content_block"];
                if b["type"] == "tool_use" {
                    self.calls.push(Ask {
                        id: b["id"].as_str().unwrap_or("").into(),
                        name: b["name"].as_str().unwrap_or("").into(),
                        args: String::new(),
                        extra: Value::Null,
                    });
                }
                None
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("");
                        self.text.push_str(t);
                        Some(Piece::Text(t.into()))
                    }
                    "thinking_delta" => {
                        let t = d["thinking"].as_str().unwrap_or("");
                        self.think.push_str(t);
                        Some(Piece::Think(t.into()))
                    }
                    "input_json_delta" => {
                        if let Some(a) = self.calls.last_mut() {
                            a.args.push_str(d["partial_json"].as_str().unwrap_or(""));
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Called when the stream ended with HTTP status `status`: an answer that was not a stream
    /// is an error body, and an answer with neither text nor tool calls is an error too, so no
    /// empty message goes into the history.
    pub(crate) fn end(&mut self, status: u16) {
        if self.err.is_some() || !self.text.is_empty() || !self.calls.is_empty() {
            return;
        }
        let r = self.raw.trim();
        if r.is_empty() {
            self.err = Some(match self.cut {
                _ if status >= 400 => format!("HTTP {status} without a message"),
                Some(l) => format!("no answer, the model reached {l} before it"),
                None => "the model sent an empty answer".into(),
            });
            return;
        }
        self.err = Some(message(r).unwrap_or_else(|| match status {
            400.. => format!("HTTP {status}: {}", failure(r)),
            _ => failure(r),
        }));
    }

    /// The limit that cut each of `calls` short, `None` for a complete one. The arguments of a cut
    /// call are emptied, as providers may refuse a history that holds half of a JSON object.
    pub(crate) fn drop_cut_calls(&mut self) -> Vec<Option<&'static str>> {
        let cut = self.cut;
        self.calls
            .iter_mut()
            .map(|c| {
                let half = serde_json::from_str::<Map<String, Value>>(&c.args).is_err();
                cut.filter(|_| half).inspect(|_| c.args.clear())
            })
            .collect()
    }

    /// The assistant message to add to the history.
    pub(crate) fn message(&self) -> Value {
        let mut m = Map::new();
        m.insert("role".into(), json!("assistant"));
        m.insert("content".into(), json!(self.text));
        if !self.calls.is_empty() {
            let c: Vec<Value> = self
                .calls
                .iter()
                .map(|a| {
                    let mut c = json!({"id": a.id, "type": "function", "function": {"name": a.name, "arguments": if a.args.is_empty() { "{}" } else { a.args.as_str() }}});
                    if !a.extra.is_null() {
                        c["extra_content"] = a.extra.clone();
                    }
                    c
                })
                .collect();
            m.insert("tool_calls".into(), Value::Array(c));
        }
        Value::Object(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_stream_collects_text_thinking_and_tool_calls() {
        let mut s = Step::default();
        let ls = [
            r#"data: {"choices":[{"delta":{"reasoning_content":"hmm"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a\"}"}}]}}]}"#,
            r#"data: {"choices":[],"usage":{"total_tokens":42}}"#,
            "data: [DONE]",
        ];
        let p: Vec<_> = ls.iter().filter_map(|l| s.line(Api::Openai, l)).collect();
        assert_eq!(p, [Piece::Think("hmm".into()), Piece::Text("Hi".into())]);
        assert_eq!(s.calls[0].name, "read");
        assert_eq!(s.calls[0].args, r#"{"path":"a"}"#);
        assert_eq!(s.tok, 42);
        assert_eq!(
            s.message()["tool_calls"][0]["function"]["arguments"],
            r#"{"path":"a"}"#
        );
    }

    #[test]
    fn a_delta_with_thinking_and_text_keeps_the_text() {
        let mut s = Step::default();
        let l = r#"data: {"choices":[{"delta":{"reasoning_content":"hm","content":"Hi"}}]}"#;
        assert_eq!(s.line(Api::Openai, l), Some(Piece::Text("Hi".into())));
        assert_eq!((s.think.as_str(), s.text.as_str()), ("hm", "Hi"));
    }

    #[test]
    fn parallel_calls_that_share_an_index_stay_apart() {
        let mut s = Step::default();
        for l in [
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{\"path\":\"1\"}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"b","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"chunk-2","function":{"arguments":"th\":\"2\"}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c","function":{"name":"glob","arguments":"{}"}}]}}]}"#,
        ] {
            s.line(Api::Openai, l);
        }
        let v: Vec<_> = s
            .calls
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str(), c.args.as_str()))
            .collect();
        assert_eq!(
            v,
            [
                ("a", "read", r#"{"path":"1"}"#),
                ("b", "read", r#"{"path":"2"}"#),
                ("c", "glob", "{}")
            ]
        );
    }

    #[test]
    fn gemini_thought_signatures_go_back_with_the_tool_call() {
        let mut s = Step::default();
        s.line(
            Api::Openai,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{}"},"extra_content":{"google":{"thought_signature":"sig"}}}]}}]}"#,
        );
        let m = s.message();
        assert_eq!(
            m["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "sig"
        );
        let b = body(Api::Openai, "m", &[m], &json!([]));
        assert_eq!(
            b["messages"][0]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "sig"
        );
        let mut plain = Step::default();
        plain.line(
            Api::Openai,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c2","function":{"name":"read"}}]}}]}"#,
        );
        assert!(
            plain.message()["tool_calls"][0]
                .get("extra_content")
                .is_none()
        );
    }

    #[test]
    fn an_empty_tool_list_is_left_out() {
        let msgs = [json!({"role": "user", "content": "hi"})];
        for api in [Api::Openai, Api::Anthropic] {
            assert!(body(api, "m", &msgs, &json!([])).get("tools").is_none());
            let b = body(api, "m", &msgs, &super::super::tools::defs());
            assert_eq!(b["tools"].as_array().map(Vec::len), Some(6));
        }
    }

    #[test]
    fn anthropic_stream_collects_blocks_and_usage() {
        let mut s = Step::default();
        for l in [
            r#"data: {"type":"message_start","message":{"usage":{"input_tokens":10}}}"#,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Ok"}}"#,
            r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"bash"}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"ls\"}"}}"#,
            r#"data: {"type":"message_delta","usage":{"output_tokens":5}}"#,
        ] {
            s.line(Api::Anthropic, l);
        }
        assert_eq!((s.text.as_str(), s.tok), ("Ok", 15));
        assert_eq!(s.calls[0].name, "bash");
        assert_eq!(s.calls[0].args, r#"{"command":"ls"}"#);
    }

    #[test]
    fn huge_token_counts_do_not_crash() {
        let mut s = Step::default();
        let max = u64::MAX;
        s.line(Api::Anthropic, &format!(r#"data: {{"type":"message_start","message":{{"usage":{{"input_tokens":{max},"cache_read_input_tokens":2}}}}}}"#));
        s.line(
            Api::Anthropic,
            r#"data: {"type":"message_delta","usage":{"output_tokens":5}}"#,
        );
        assert_eq!(s.tok, max);
    }

    #[test]
    fn a_json_error_body_becomes_the_error() {
        let mut s = Step::default();
        s.line(Api::Openai, r#"{"error":{"message":"invalid api key"}}"#);
        s.end(401);
        assert_eq!(s.err.as_deref(), Some("invalid api key"));
    }

    #[test]
    fn an_error_body_over_several_lines_keeps_its_message() {
        let mut s = Step::default();
        let b = "[{\n  \"error\": {\n    \"code\": 400,\n    \"message\": \"API key not valid.\"\n  }\n}\n]";
        for l in b.lines() {
            s.line(Api::Openai, l);
        }
        s.end(400);
        assert_eq!(s.err.as_deref(), Some("API key not valid."));
        assert_eq!(failure(b), "API key not valid.");
        let mut s = Step::default();
        for l in ["<html>", "  <h1>Bad Gateway</h1>"] {
            s.line(Api::Openai, l);
        }
        s.end(502);
        let e = s.err.as_deref();
        assert_eq!(e, Some("HTTP 502: <html> <h1>Bad Gateway</h1>"));
    }

    #[test]
    fn an_answer_cut_by_a_limit_is_marked() {
        let cut = |api, l: &str| {
            let mut s = Step::default();
            s.line(api, l);
            s.end(200);
            (s.cut, s.err)
        };
        let l = r#"data: {"choices":[{"delta":{"content":"The first"},"finish_reason":"length"}]}"#;
        assert_eq!(cut(Api::Openai, l), (Some("the token limit"), None));
        let l = r#"data: {"choices":[{"delta":{"content":"All"},"finish_reason":"stop"}]}"#;
        assert_eq!(cut(Api::Openai, l), (None, None));
        let l = r#"data: {"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":5}}"#;
        let (c, e) = cut(Api::Anthropic, l);
        assert_eq!(c, Some("the token limit"));
        assert!(e.unwrap().contains("token limit"));
    }

    #[test]
    fn the_length_limit_depends_on_the_host_and_the_engine_file() {
        let limits = |name: &str, src: &str| {
            let base = super::super::prov::builtin(name);
            let p = super::super::prov::parse(name, src, base);
            let b = request(&p, "m", &[], &json!([]), None).unwrap();
            (
                b.get("max_tokens").and_then(Value::as_u64),
                b.get("max_completion_tokens").and_then(Value::as_u64),
            )
        };
        assert_eq!(limits("anthropic", ""), (Some(64_000), None));
        for url in [
            "https://API.Anthropic.com:443/v1",
            "https://user@api.anthropic.com./v1",
        ] {
            let src = format!("url = {url}");
            assert_eq!(limits("anthropic", &src), (Some(64_000), None), "{url}");
        }
        for url in [
            "https://proxy.test/v1",
            "https://api.anthropic.com.proxy.test/v1",
            "https://proxy.test/api.anthropic.com",
        ] {
            let src = format!("url = {url}\napi = anthropic");
            assert_eq!(limits("mine", &src), (Some(16_000), None), "{url}");
        }
        assert_eq!(
            limits("anthropic", "max_tokens = 128000"),
            (Some(128_000), None)
        );
        for name in ["openai", "ollama", "openrouter"] {
            assert_eq!(limits(name, ""), (None, None), "{name}");
        }
        assert_eq!(limits("openai", "max_tokens = 900"), (None, Some(900)));
        assert_eq!(limits("ollama", "max_tokens = 900"), (Some(900), None));
    }

    #[test]
    fn only_the_half_written_calls_of_a_cut_answer_are_dropped() {
        let call = |args: &str| Ask {
            args: args.into(),
            ..Ask::default()
        };
        let args = [r#"{"path":"a"}"#, r#"{"path":"b","content":"ha"#, "", "{}"];
        let mut s = Step {
            calls: args.map(call).into(),
            ..Step::default()
        };
        assert_eq!(s.drop_cut_calls(), [None; 4]);
        assert_eq!(s.calls[1].args, args[1]);
        s.cut = Some("the token limit");
        let l = Some("the token limit");
        assert_eq!(s.drop_cut_calls(), [None, l, l, None]);
        let left: Vec<&str> = s.calls.iter().map(|c| c.args.as_str()).collect();
        assert_eq!(left, [args[0], "", "", "{}"]);
    }

    #[test]
    fn the_effort_goes_in_the_field_of_each_wire_format() {
        let p = |name| super::super::prov::builtin(name).unwrap();
        let b = request(&p("openai"), "m", &[], &json!([]), Some("high")).unwrap();
        assert_eq!(b["reasoning_effort"], "high");
        assert!(b.get("output_config").is_none());
        let b = request(&p("anthropic"), "m", &[], &json!([]), Some("max")).unwrap();
        assert_eq!(b["output_config"], json!({"effort": "max"}));
        assert!(b.get("reasoning_effort").is_none());
        for name in ["openai", "anthropic"] {
            let b = request(&p(name), "m", &[], &json!([]), None).unwrap();
            assert!(b.get("output_config").is_none() && b.get("reasoning_effort").is_none());
        }
    }

    #[test]
    fn the_context_is_what_the_last_call_held() {
        let mut s = Step::default();
        s.line(
            Api::Openai,
            r#"data: {"choices":[],"usage":{"prompt_tokens":30,"completion_tokens":12,"total_tokens":42}}"#,
        );
        assert_eq!(s.context, Some(42));
        let mut s = Step::default();
        for l in [
            r#"data: {"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":4,"cache_creation_input_tokens":6}}}"#,
            r#"data: {"type":"message_delta","usage":{"output_tokens":5}}"#,
        ] {
            s.line(Api::Anthropic, l);
        }
        assert_eq!((s.context, s.tok), (Some(25), 19));
        assert_eq!(Step::default().context, None);
    }

    #[test]
    fn an_empty_answer_is_an_error() {
        let mut s = Step::default();
        s.end(502);
        assert_eq!(s.err.as_deref(), Some("HTTP 502 without a message"));
        let mut s = Step::default();
        s.end(200);
        assert_eq!(s.err.as_deref(), Some("the model sent an empty answer"));
        let mut s = Step::default();
        s.line(Api::Openai, "Bad Gateway");
        s.end(502);
        assert_eq!(s.err.as_deref(), Some("HTTP 502: Bad Gateway"));
        let mut s = Step::default();
        s.line(
            Api::Openai,
            r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#,
        );
        s.end(200);
        assert!(s.err.is_none());
    }

    #[test]
    fn history_converts_to_anthropic_messages() {
        let msgs = vec![
            json!({"role": "system", "content": "be brief"}),
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "data"}),
            json!({"role": "user", "content": [{"type": "text", "text": "and"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}]}),
        ];
        let b = body(Api::Anthropic, "m", &msgs, &super::super::tools::defs());
        assert_eq!(b["system"], "be brief");
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1]["content"][0]["type"], "tool_use");
        assert_eq!(m[1]["content"][0]["input"]["path"], "a");
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][2]["source"]["data"], "QUJD");
        assert_eq!(b["tools"][0]["name"], "read");
    }

    #[test]
    fn anthropic_gets_no_blank_text_block() {
        let msgs = [
            json!({"role": "user", "content": [{"type": "text", "text": ""},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}]}),
            json!({"role": "assistant", "content": "\n\n",
                "tool_calls": [{"id": "t1", "function": {"name": "glob", "arguments": "{}"}}]}),
        ];
        let out = anthropic(&msgs);
        let types: Vec<&str> = out
            .iter()
            .flat_map(|m| m["content"].as_array().unwrap())
            .map(|c| c["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["image", "tool_use"]);
    }
}
