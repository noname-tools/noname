//! One model call without tools, for a `/compact` summary or a `/btw` side question, and the
//! history as such a call reads it: tool calls and results are plain text there, so the request
//! needs no tool definitions.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::{api, http, prov};

/// The most characters of one tool result that go into such a call.
const RESULT: usize = 4_000;

/// Whether the error `e` with HTTP status `status` says that the provider takes no effort level.
pub(super) fn refuses_effort(status: u16, e: &str) -> bool {
    let e = e.to_lowercase();
    matches!(status, 400 | 422) && (e.contains("effort") || e.contains("output_config"))
}

/// Where and how a call goes.
pub(super) struct Call<'a> {
    pub(super) p: &'a prov::Prov,
    pub(super) model: &'a str,
    pub(super) key: &'a str,
    pub(super) effort: Option<&'a str>,
    pub(super) run: &'a http::Running,
    pub(super) stop: &'a AtomicBool,
}

/// What the model said.
pub(super) struct Answer {
    pub(super) text: String,
    pub(super) tokens: u64,
    /// Whether the provider refused the effort level and was asked again without it.
    pub(super) refused_effort: bool,
}

/// Sends `msgs` to the model and hands every piece of the answer to `piece`.
///
/// # Errors
///
/// Returns why there is no complete answer: a refused request, no connection, a cut or a stop.
pub(super) fn once(
    c: &Call,
    msgs: &[Value],
    mut piece: impl FnMut(&str),
) -> Result<Answer, String> {
    let mut effort = c.effort;
    loop {
        let body = api::request(c.p, c.model, msgs, &json!([]), effort)?;
        let mut st = api::Step::default();
        let status = http::stream(
            &format!("{}{}", c.p.url, api::path(c.p.api)),
            &api::headers(c.p.api, c.key),
            &body,
            c.run,
            c.stop,
            |l| {
                if let Some(api::Piece::Text(t)) = st.line(c.p.api, l) {
                    piece(&t);
                }
            },
        )
        .map_err(|e| super::one(&e, 300))?;
        if c.stop.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        st.end(status);
        if let Some(e) = &st.err {
            if effort.is_some() && refuses_effort(status, e) {
                effort = None;
                continue;
            }
            return Err(super::advice(c.p, status, &super::one(e, 300)));
        }
        if let Some(l) = st.cut {
            return Err(format!("the answer was cut at {l}"));
        }
        if !st.whole {
            return Err("the connection ended in the middle of the answer".into());
        }
        return Ok(Answer {
            text: st.text,
            tokens: st.tok,
            refused_effort: c.effort.is_some() && effort.is_none(),
        });
    }
}

/// The text of a message's `content`, a string or a list of parts.
pub(super) fn text_of(content: &Value) -> String {
    match content {
        Value::Array(parts) => parts
            .iter()
            .map(|p| p["text"].as_str().unwrap_or("[image]"))
            .collect::<Vec<_>>()
            .join("\n"),
        c => c.as_str().unwrap_or("").to_string(),
    }
}

/// One tool call as a line of text.
fn called(call: &Value) -> String {
    let f = &call["function"];
    format!(
        "[called {} {}]",
        f["name"].as_str().unwrap_or(""),
        super::one(f["arguments"].as_str().unwrap_or(""), 500)
    )
}

/// A tool result as text, long ones cut.
fn result(m: &Value) -> String {
    let t = text_of(&m["content"]);
    let cut: String = t.chars().take(RESULT).collect();
    let more = if cut.len() < t.len() { " …" } else { "" };
    format!(
        "[result of {}]\n{cut}{more}",
        m["name"].as_str().unwrap_or("a tool")
    )
}

/// The history `hist` as plain user and assistant messages.
pub(super) fn plain(hist: &[Value]) -> Vec<Value> {
    hist.iter()
        .filter_map(|m| match m["role"].as_str()? {
            "user" => Some(json!({"role": "user", "content": m["content"]})),
            "assistant" => {
                let mut t: Vec<String> = vec![text_of(&m["content"])];
                t.extend(m["tool_calls"].as_array().into_iter().flatten().map(called));
                t.retain(|x| !x.trim().is_empty());
                (!t.is_empty()).then(|| json!({"role": "assistant", "content": t.join("\n")}))
            }
            "tool" => Some(json!({"role": "user", "content": result(m)})),
            _ => None,
        })
        .collect()
}

/// The history `hist` as one text of at most about `room` characters; the middle goes when it is
/// longer.
pub(super) fn transcript(hist: &[Value], room: usize) -> String {
    let t = plain(hist)
        .iter()
        .map(|m| {
            let who = m["role"].as_str().unwrap_or("").to_uppercase();
            format!("{who}: {}", text_of(&m["content"]))
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let n = t.chars().count();
    if n <= room {
        return t;
    }
    let head: String = t.chars().take(room / 4).collect();
    let tail: String = t.chars().skip(n - (room - room / 4)).collect();
    format!("{head}\n\n[… a part in the middle is left out …]\n\n{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn() -> Vec<Value> {
        vec![
            json!({"role": "user", "content": [{"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}]}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c", "type": "function",
                "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]}),
            json!({"role": "tool", "tool_call_id": "c", "name": "read", "content": "x".repeat(RESULT + 9)}),
        ]
    }

    #[test]
    fn a_side_call_carries_no_tool_calls_of_its_own() {
        let p = plain(&turn());
        assert!(
            p.iter()
                .all(|m| m.get("tool_calls").is_none() && m["role"] != "tool")
        );
        assert_eq!(p[0]["content"][1]["type"], "image_url");
        assert_eq!(p[1]["content"], "[called read {\"path\":\"a\"}]");
        let out = p[2]["content"].as_str().expect("text");
        assert!(out.starts_with("[result of read]\n") && out.ends_with(" …"));
        assert!(out.len() < RESULT + 40);
    }

    #[test]
    fn a_long_transcript_loses_its_middle() {
        let hist = [
            json!({"role": "user", "content": "start ".repeat(200)}),
            json!({"role": "assistant", "content": "end ".repeat(200)}),
        ];
        let t = transcript(&hist, 400);
        assert!(t.starts_with("USER: start") && t.trim_end().ends_with("end"));
        assert!(t.contains("left out") && t.len() < 500);
        assert!(!transcript(&hist, 100_000).contains("left out"));
    }

    #[test]
    fn only_a_refused_effort_is_asked_again() {
        for e in [
            "Unrecognized request argument supplied: reasoning_effort",
            "output_config: Extra inputs are not permitted",
            "this model does not support the effort parameter",
        ] {
            assert!(refuses_effort(400, e), "{e}");
            assert!(refuses_effort(422, e), "{e}");
            assert!(!refuses_effort(500, e), "{e}");
        }
        assert!(!refuses_effort(400, "messages: too long"));
    }
}
