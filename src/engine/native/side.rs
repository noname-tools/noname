//! `/btw` on the native engine: a question to the model with a copy of the conversation. It has no
//! tools, so it can change nothing, and nothing of it goes back into the session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{ask, compact, http, prov};
use crate::engine::Ev;

/// A side question that is being answered. Dropping it gives the question up.
pub(super) struct Side {
    rx: Receiver<Ev>,
    stop: Arc<AtomicBool>,
    run: http::Running,
}

/// What a side question is asked with.
pub(super) struct Question {
    /// `provider/model`.
    pub(super) spec: String,
    /// The system prompt of the session.
    pub(super) sys: String,
    /// A copy of the history, without open tool calls.
    pub(super) hist: Vec<Value>,
    pub(super) text: String,
    pub(super) effort: String,
    pub(super) meter: Arc<Mutex<compact::Meter>>,
}

impl Question {
    fn messages(&self) -> Vec<Value> {
        let mut msgs = vec![json!({"role": "system", "content": self.sys})];
        msgs.extend(ask::plain(&self.hist));
        msgs.push(json!({"role": "user", "content": format!(
            "Side question, answer briefly in 1-3 sentences without tools: {}",
            self.text
        )}));
        msgs
    }

    fn answer(
        &self,
        run: &http::Running,
        stop: &AtomicBool,
        say: impl Fn(Ev),
    ) -> Result<(), String> {
        let (p, model) = prov::split(&self.spec)?;
        if p.url.is_empty() || model.is_empty() {
            return Err("no model is picked, type /model".into());
        }
        let key = prov::key(&p)?;
        let refused = self
            .meter
            .lock()
            .is_ok_and(|m| m.no_effort.contains(&self.spec));
        let call = ask::Call {
            p: &p,
            model: &model,
            key: &key,
            effort: (!self.effort.is_empty() && !refused).then_some(self.effort.as_str()),
            run,
            stop,
        };
        let got = ask::once(&call, &self.messages(), |t| say(Ev::Side(t.to_string())))?;
        if got.refused_effort {
            if let Ok(mut m) = self.meter.lock() {
                m.no_effort.insert(self.spec.clone());
            }
            say(Ev::Reply(format!(
                "**{}:** {model} does not take effort {}, asked without it",
                p.name, self.effort
            )));
        }
        Ok(())
    }
}

impl Side {
    /// Asks `q` in the background.
    pub(super) fn start(q: Question) -> Side {
        let (tx, rx) = channel();
        let (stop, run) = (Arc::new(AtomicBool::new(false)), http::Running::default());
        let (s, r) = (stop.clone(), run.clone());
        std::thread::spawn(move || {
            // a failed send means the question was given up, so nobody waits for the answer
            let end = q
                .answer(&r, &s, |e| {
                    let _ = tx.send(e);
                })
                .err();
            let _ = tx.send(Ev::SideEnd(end));
        });
        Side { rx, stop, run }
    }

    /// The pieces that came in, and whether the answer is complete.
    pub(super) fn poll(&self) -> (Vec<Ev>, bool) {
        let v: Vec<Ev> = self.rx.try_iter().collect();
        let over = v.iter().any(|e| matches!(e, Ev::SideEnd(_)));
        (v, over)
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut ch) = self.run.lock().ok().and_then(|mut r| r.take()) {
            crate::proc::bury(&mut ch, || ());
        }
    }
}
