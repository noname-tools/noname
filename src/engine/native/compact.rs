//! `/compact`: the model summarizes the older part of the conversation, and the history becomes
//! that summary plus the last messages. noname does it by itself when the context is almost full.
//! All sizes without a number from the provider are estimates of four characters a token.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::{Turn, ask, facts, prov};
use crate::engine::Ev;

/// How a summary starts in the history, which tells it apart from a message of the user.
const SUMMARY: &str = "This conversation was summarized to save context. What happened before:\n\n";

/// The share of the context window, in percent, at which noname compacts by itself.
const FULL: u64 = 85;

/// The tokens of the last messages kept as they are, when the window is not known.
const KEPT: u64 = 8_000;

/// The tokens an image counts for in an estimate.
const IMAGE: u64 = 1_500;

const ORDER: &str = "You summarize the conversation between a user and a coding agent so that the \
    agent can go on from your summary alone. Say what the user asked for, what was done, which \
    files matter and how they changed, what was found out, what failed and what is still open. \
    Keep names, paths, commands and numbers exact. Write the summary only.";

/// The file that turns compacting by itself off.
fn switch_file() -> String {
    crate::sys::cfgfile("autocompact")
}

/// Whether noname compacts by itself before the context is full.
pub(crate) fn auto() -> bool {
    match std::fs::read_to_string(switch_file()) {
        Ok(t) => t.trim() != "off",
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                crate::report(format!(
                    "the auto compact setting could not be read: {}",
                    crate::sys::why(&e)
                ));
            }
            true
        }
    }
}

/// Saves whether noname compacts by itself.
pub(crate) fn set_auto(on: bool) {
    crate::wcfg(&switch_file(), if on { "on" } else { "off" });
}

/// Whether the message `m` is a summary and nothing the user wrote.
pub(super) fn is_summary(m: &Value) -> bool {
    m["content"]
        .as_str()
        .is_some_and(|t| t.starts_with(SUMMARY))
}

/// About how many tokens the text `t` is.
pub(super) fn text_tokens(t: &str) -> u64 {
    (t.chars().count() as u64).div_ceil(4)
}

fn message_tokens(m: &Value) -> u64 {
    let content = match &m["content"] {
        Value::Array(parts) => parts
            .iter()
            .map(|p| p["text"].as_str().map_or(IMAGE, text_tokens))
            .sum(),
        c => c.as_str().map_or(0, text_tokens),
    };
    let calls = m["tool_calls"]
        .as_array()
        .map_or(0, |_| text_tokens(&m["tool_calls"].to_string()));
    content + calls
}

/// About how many tokens the messages `msgs` are.
pub(super) fn estimate(msgs: &[Value]) -> u64 {
    msgs.iter().map(message_tokens).sum()
}

/// `12345` as `12.3k`.
pub(super) fn count(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{:.1}k", tokens as f64 / 1000.0)
    }
}

/// What a session knows about how full its context is, shared with its turns.
#[derive(Default)]
pub(super) struct Meter {
    /// The tokens the provider counted for the last answer, and how long the history was then.
    pub(super) used: Option<(u64, usize)>,
    /// Compacting did not make enough room, so it is not tried by itself again.
    pub(super) stuck: bool,
    /// The models, as `provider/model`, whose provider refused the effort level.
    pub(super) no_effort: HashSet<String>,
}

impl Meter {
    /// How many tokens `hist` is: the provider's last count and an estimate of what came since.
    pub(super) fn size(&self, hist: &[Value]) -> Option<u64> {
        let (used, len) = self.used?;
        Some(used + estimate(&hist[len.min(hist.len())..]))
    }

    /// Whether a history of `size` tokens has to be compacted for a window of `window`.
    pub(super) fn full(size: u64, window: u64) -> bool {
        size.saturating_mul(100) >= window.saturating_mul(FULL)
    }
}

/// The two parts of a history: the one the summary replaces and the one that stays.
#[derive(Debug, PartialEq)]
struct Plan {
    old: Vec<Value>,
    kept: Vec<Value>,
}

/// Splits `hist` so that about `budget` tokens of the last messages stay. The cut is always before
/// a user or assistant message, so a tool result never loses its call, and the last message of the
/// user stays word for word. `None` when there is nothing to summarize.
fn plan(hist: &[Value], budget: u64) -> Option<Plan> {
    let user = hist
        .iter()
        .rposition(|m| m["role"] == "user" && !is_summary(m));
    let fits = |i: &usize| estimate(&hist[*i..]) <= budget;
    let after = user.map_or(0, |u| u + 1);
    let mut starts = (after..hist.len()).filter(|&i| hist[i]["role"] == "assistant");
    let cut = match user {
        Some(u) if fits(&u) => u,
        _ => {
            let mut last = None;
            starts
                .find(|i| {
                    last = Some(*i);
                    fits(i)
                })
                .or(last)
                .or(user)?
        }
    };
    let news = hist[..cut]
        .iter()
        .enumerate()
        .any(|(i, m)| Some(i) != user && !is_summary(m));
    news.then(|| {
        let mut kept: Vec<Value> = user
            .filter(|&u| u < cut)
            .map(|u| hist[u].clone())
            .into_iter()
            .collect();
        kept.extend_from_slice(&hist[cut..]);
        Plan {
            old: hist[..cut].to_vec(),
            kept,
        }
    })
}

impl Plan {
    /// The request for the summary, which keeps what `keep` asks for, in at most `room` characters.
    fn request(&self, keep: &str, room: usize) -> Vec<Value> {
        let mut ask = format!(
            "The conversation so far:\n\n{}\n\nSummarize it.",
            ask::transcript(&self.old, room)
        );
        if !keep.is_empty() {
            ask.push_str(&format!(" Above all keep: {keep}"));
        }
        vec![
            json!({"role": "system", "content": ORDER}),
            json!({"role": "user", "content": ask}),
        ]
    }

    fn apply(&self, summary: &str) -> Vec<Value> {
        let mut h = vec![json!({"role": "user", "content": format!("{SUMMARY}{summary}")})];
        h.extend(self.kept.iter().cloned());
        h
    }
}

/// How compacting ended.
pub(super) enum Outcome {
    /// The history is the summary and the last messages now; the tokens before and after.
    Done {
        before: u64,
        after: u64,
        tokens: u64,
    },
    /// There is nothing older than the last messages.
    Nothing,
    /// The summary would not have been smaller than what it replaces.
    NoGain,
    /// The user stopped it.
    Stopped,
    /// The model gave no summary.
    Failed(String),
}

impl Turn {
    /// Replaces the older part of the turn's history with a summary by the model. The history only
    /// changes when the summary is complete and smaller.
    pub(super) fn compact(
        &self,
        p: &prov::Prov,
        model: &str,
        key: &str,
        facts: &facts::Facts,
        keep: &str,
        tools: &Value,
    ) -> Outcome {
        let Ok(hist) = self.ctl.hist.lock().map(|h| h.clone()) else {
            return Outcome::Stopped;
        };
        let budget = facts.window.map_or(KEPT, |w| w / 5);
        let Some(plan) = plan(&hist, budget) else {
            return Outcome::Nothing;
        };
        // three characters for every token of the window leave room for the answer
        let room = facts.window.map_or(usize::MAX, |w| {
            usize::try_from(w.saturating_mul(3)).unwrap_or(usize::MAX)
        });
        let call = ask::Call {
            p,
            model,
            key,
            effort: None,
            run: &self.ctl.run,
            stop: &self.ctl.stop,
        };
        let answer = match ask::once(&call, &plan.request(keep, room), |_| {}) {
            Ok(a) => a,
            Err(_) if self.stopped() => return Outcome::Stopped,
            Err(e) => return Outcome::Failed(e),
        };
        let new = plan.apply(answer.text.trim());
        let (was, is) = (estimate(&hist), estimate(&new));
        // a summary that saves less than a tenth is not worth losing the details for
        if is.saturating_mul(10) > was.saturating_mul(9) {
            return Outcome::NoGain;
        }
        let around = text_tokens(&self.sys) + text_tokens(&tools.to_string());
        let counted = self.meter.lock().ok().and_then(|m| m.size(&hist));
        {
            let Ok(mut h) = self.ctl.hist.lock() else {
                return Outcome::Stopped;
            };
            // checked under the lock, so a stop keeps the history as it was
            if self.stopped() {
                return Outcome::Stopped;
            }
            *h = new;
        }
        if let Ok(mut m) = self.meter.lock() {
            m.used = None;
        }
        self.ev(Ev::Context {
            used: None,
            window: facts.window,
        });
        Outcome::Done {
            before: counted.unwrap_or(was + around),
            after: is + around,
            tokens: answer.tokens,
        }
    }

    /// Runs `/compact`: the summary, what came of it, and the end of the turn.
    pub(super) fn compact_now(self, keep: &str) {
        let outcome = match self.reach() {
            Ok((p, model, key)) => {
                let facts = facts::of(&self.facts, &p, &key, &model);
                self.compact(&p, &model, &key, &facts, keep, &self.offered())
            }
            Err(m) => Outcome::Failed(m),
        };
        match outcome {
            Outcome::Done {
                before,
                after,
                tokens,
            } => {
                if let Ok(mut m) = self.meter.lock() {
                    m.stuck = false;
                }
                self.ev(Ev::Sys(compacted(before, after)));
                if tokens > 0 {
                    self.ev(Ev::Recap {
                        tok: tokens,
                        secs: None,
                    });
                }
            }
            Outcome::Nothing => self.ev(Ev::Sys(
                "nothing to compact, there is nothing older than the last messages".into(),
            )),
            Outcome::NoGain => self.ev(Ev::Sys(
                "not compacted: a summary would not be smaller".into(),
            )),
            Outcome::Stopped => {}
            Outcome::Failed(e) => self.ev(Ev::Err(format!("not compacted: {e}"))),
        }
        self.ev(Ev::Done);
    }

    /// Compacts by itself when the next request would fill the window to [`FULL`] percent.
    /// Returns the tokens the summary cost when it did, and notes when that did not help, so it
    /// stops trying.
    pub(super) fn make_room(
        &self,
        p: &prov::Prov,
        model: &str,
        key: &str,
        facts: &facts::Facts,
        tools: &Value,
    ) -> Option<u64> {
        let window = facts.window?;
        let hist = self.ctl.hist.lock().map(|h| h.clone()).ok()?;
        let around = text_tokens(&self.sys) + text_tokens(&tools.to_string());
        let size = match self.meter.lock() {
            Ok(m) if !m.stuck => m.size(&hist).unwrap_or(estimate(&hist) + around),
            _ => return None,
        };
        if !Meter::full(size, window) || !auto() {
            return None;
        }
        self.ev(Ev::Sys("the context is almost full, compacting…".into()));
        let failed = match self.compact(p, model, key, facts, "", tools) {
            Outcome::Done {
                before,
                after,
                tokens,
            } => {
                self.ev(Ev::Sys(compacted(before, after)));
                if Meter::full(after, window) {
                    self.give_up();
                }
                return Some(tokens);
            }
            Outcome::Stopped => return None,
            Outcome::Nothing => "there is nothing older to summarize".into(),
            Outcome::NoGain => "a summary would not be smaller".into(),
            Outcome::Failed(e) => e,
        };
        self.ev(Ev::Sys(format!("not compacted: {failed}")));
        self.give_up();
        None
    }

    /// Stops compacting by itself for this session and says so once.
    pub(super) fn give_up(&self) {
        let was = self
            .meter
            .lock()
            .is_ok_and(|mut m| std::mem::replace(&mut m.stuck, true));
        if !was {
            self.ev(Ev::Sys(
                "compacting does not free enough room  ·  /clear starts a new chat, /model picks a model with more".into(),
            ));
        }
    }
}

/// The chat line for a compaction that went from `before` to `after` tokens.
pub(super) fn compacted(before: u64, after: u64) -> String {
    format!(
        "compacted  ·  about {} → about {} tokens",
        count(before),
        count(after)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(t: &str) -> Value {
        json!({"role": "user", "content": t})
    }

    fn said(t: &str) -> Value {
        json!({"role": "assistant", "content": t})
    }

    fn called(id: &str) -> Value {
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "type": "function",
            "function": {"name": "read", "arguments": "{}"}}]})
    }

    fn out(id: &str, n: usize) -> Value {
        json!({"role": "tool", "tool_call_id": id, "name": "read", "content": "x".repeat(n)})
    }

    #[test]
    fn the_last_exchange_stays_and_the_older_one_goes() {
        let h = [user("one"), said("first"), user("two"), said("second")];
        let p = plan(&h, 1000).expect("something older");
        assert_eq!(p.old, h[..2]);
        assert_eq!(p.kept, h[2..]);
        let new = p.apply("S");
        assert!(is_summary(&new[0]) && new[0]["content"].as_str().unwrap().ends_with("\n\nS"));
        assert_eq!(new[1..], h[2..]);
    }

    #[test]
    fn a_long_turn_is_cut_between_tool_calls_and_keeps_the_question() {
        let h = [
            user("go"),
            called("a"),
            out("a", 4000),
            called("b"),
            out("b", 4000),
            called("c"),
            out("c", 40),
        ];
        let p = plan(&h, 200).expect("something older");
        assert_eq!(p.old, h[..5]);
        assert_eq!(p.kept, [h[0].clone(), h[5].clone(), h[6].clone()]);
    }

    #[test]
    fn a_result_too_big_for_the_budget_stays_with_its_call() {
        let h = [
            user("go"),
            called("a"),
            out("a", 40),
            called("b"),
            out("b", 90_000),
        ];
        let p = plan(&h, 10).expect("something older");
        assert_eq!(p.kept, [h[0].clone(), h[3].clone(), h[4].clone()]);
    }

    #[test]
    fn there_is_nothing_to_compact_without_older_messages() {
        assert_eq!(plan(&[], 100), None);
        assert_eq!(plan(&[user("hi")], 100), None);
        assert_eq!(plan(&[user("hi"), said("yes")], 100), None);
        let summed = [user(&format!("{SUMMARY}S")), user("next")];
        assert_eq!(plan(&summed, 100), None);
        let huge = [user(&"x".repeat(9000))];
        assert_eq!(plan(&huge, 10), None);
    }

    #[test]
    fn a_new_question_too_big_for_the_budget_still_lets_older_ones_go() {
        let h = [user("one"), said("first"), user(&"x".repeat(9000))];
        let p = plan(&h, 10).expect("something older");
        assert_eq!(p.kept, h[2..]);
    }

    #[test]
    fn sizes_count_what_came_after_the_last_answer() {
        let h = [user("abcd"), said("abcd"), user(&"x".repeat(400))];
        assert_eq!(estimate(&h), 102);
        let m = Meter {
            used: Some((500, 2)),
            ..Meter::default()
        };
        assert_eq!(m.size(&h), Some(600));
        assert_eq!(m.size(&h[..1]), Some(500));
        assert_eq!(Meter::default().size(&h), None);
        assert!(Meter::full(85, 100) && !Meter::full(84, 100));
    }

    #[test]
    fn an_image_has_a_size_of_its_own() {
        let m = json!({"role": "user", "content": [{"type": "text", "text": "abcd"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAAAAAA"}}]});
        assert_eq!(estimate(&[m]), 1 + IMAGE);
    }

    #[test]
    fn a_result_of_text_and_images_is_sized_kept_and_summarized() {
        let shot = json!({"role": "tool", "tool_call_id": "a", "name": "mcp__s__shot", "content": [
            {"type": "text", "text": "abcd"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]});
        assert_eq!(estimate(std::slice::from_ref(&shot)), 1 + IMAGE);
        let h = [user("go"), called("a"), shot, called("b"), out("b", 40)];
        let p = plan(&h, 100).expect("something older");
        assert_eq!(p.kept, [h[0].clone(), h[3].clone(), h[4].clone()]);
        let ask = p.request("", usize::MAX);
        let ask = ask[1]["content"].as_str().expect("text");
        assert!(
            ask.contains("abcd\n[image]") && !ask.contains("base64"),
            "{ask}"
        );
    }

    #[test]
    fn the_request_says_what_to_keep() {
        let p = plan(&[user("one"), said("first"), user("two")], 100).expect("a plan");
        let r = p.request("the test names", usize::MAX);
        let ask = r[1]["content"].as_str().expect("text");
        assert!(ask.contains("USER: one") && ask.ends_with("Above all keep: the test names"));
        assert!(!ask.contains("USER: two"));
    }
}
