//! `a` for an agent that would keep "always allow" beyond the session, as opencode does in its
//! database. noname tells it "allow once" and remembers the answer itself: the rules `p` would
//! write, held in memory only, or the exact call where there is no such rule. Deny and ask rules
//! and plan mode still come first.

use std::collections::HashSet;

use serde_json::Value;

use super::Acp;
use crate::engine::sv;
use crate::rules::{Decision, Request, Rules, Ruling};

/// What `a` allowed until the session ends.
#[derive(Default)]
pub(super) struct Allowed {
    rules: Vec<String>,
    calls: HashSet<String>,
}

/// The tool and input of the call `t`.
fn exact(t: &Value) -> String {
    let name = match sv(t, "name") {
        n if n.is_empty() => sv(t, "title"),
        n => n,
    };
    format!("{name} {}", t["rawInput"])
}

impl Allowed {
    /// Remembers the call `t`, for which `p` would write the rules `save`.
    pub(super) fn add(&mut self, t: &Value, save: &[String]) {
        if save.is_empty() {
            self.calls.insert(exact(t));
        } else {
            self.rules.extend_from_slice(save);
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Allowed::default();
    }

    /// The decision about `request` for the call `t` in permission mode `mode`, with what was
    /// allowed on top of `rules`.
    pub(super) fn decide(
        &self,
        mut rules: Rules,
        request: &Request,
        t: &Value,
        mode: usize,
    ) -> Decision {
        rules.also_allow(&self.rules);
        let open = || {
            crate::MODES.get(mode) != Some(&"plan") && rules.judge(request, mode) == Ruling::Open
        };
        match rules.decide(request, mode) {
            Decision::Ask(_) if self.calls.contains(&exact(t)) && open() => Decision::RunByRule,
            decision => decision,
        }
    }
}

impl Acp {
    /// Says that the agent keeps "always allow" for longer than the session, so noname remembers
    /// `a` itself.
    pub(crate) fn remember_always_here(&mut self) {
        self.allowed = Some(Allowed::default());
    }
}
