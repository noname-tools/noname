//! noname's own commands on the session of an engine other than Claude: `/compact`, `/context`,
//! `/effort`, `/btw`, `/rename`, `/branch` and `/help`, and what the engine reports for them. Claude
//! Code has its own.

use crate::engine::one;
use crate::{App, B, Btw};

impl App {
    /// `/compact [what to keep]`: the engine summarizes its session, which counts as a turn.
    pub(crate) fn ecompact(&mut self, keep: &str) {
        let keep = keep.trim();
        if self.busy || self.snaps.held() {
            self.toast("compact when the turn is done, esc stops it");
            return;
        }
        if !self.revive() {
            return;
        }
        let Some(e) = &mut self.en else { return };
        if let Err(m) = e.compact(keep) {
            self.toast(m);
            return;
        }
        self.begin();
        self.sb = None;
        self.retry = None;
        self.bs
            .push(B::Sys(format!("/compact {keep}").trim_end().to_string()));
    }

    /// `/context`: the engine says what fills its context.
    pub(crate) fn econtext(&mut self) {
        if let Some(e) = &mut self.en {
            e.context();
        }
    }

    /// `/effort [LEVEL]`: picks one of the levels the model takes, or `auto` for the model's own.
    pub(crate) fn eeffort(&mut self, typed: &str) {
        let Some(e) = &mut self.en else { return };
        let mut levels = e.effort_levels();
        let word = typed.trim().to_lowercase();
        if matches!(word.as_str(), "auto" | "unset" | "default") {
            e.effort_changed();
            self.effs.clear();
            self.toast("effort  auto");
        } else if levels.is_empty() {
            let m = format!("{} takes no effort setting", self.mname);
            self.toast(m);
        } else if word.is_empty() {
            self.effortpicker();
        } else if levels.contains(&word) {
            e.effort_changed();
            self.toast(format!("effort  {word}"));
            self.effs = word;
        } else {
            levels.push("auto".into());
            let last = levels.pop().unwrap_or_default();
            self.bs.push(B::Sys(format!(
                "unknown effort level  {}  ·  use {} or {last}",
                one(typed, 40),
                levels.join(", ")
            )));
        }
    }

    /// `/btw QUESTION`: asks on a copy of the session while it goes on.
    pub(crate) fn ebtw(&mut self, typed: &str) {
        if typed.trim().is_empty() {
            self.toast("/btw needs a question");
            return;
        }
        let q = self.expand(typed.trim());
        let Some(e) = &mut self.en else { return };
        match e.btw(&q, &self.effs) {
            Ok(()) => {
                self.btw = Some(Btw {
                    q,
                    a: String::new(),
                    full: String::new(),
                    fin: false,
                })
            }
            Err(m) => self.toast(m),
        }
    }

    /// Closes the `/btw` window and gives up an answer that is still coming.
    pub(crate) fn close_btw(&mut self) {
        self.btw = None;
        if let Some(e) = &mut self.en {
            e.btw_close();
        }
    }

    pub(crate) fn side_piece(&mut self, t: &str) {
        if let Some(b) = self.btw.as_mut().filter(|b| !b.fin) {
            b.full.push_str(t);
        }
    }

    pub(crate) fn side_end(&mut self, why: Option<String>) {
        let Some(b) = self.btw.as_mut().filter(|b| !b.fin) else {
            return;
        };
        let why = why.or_else(|| {
            b.full
                .trim()
                .is_empty()
                .then(|| "the answer was empty".into())
        });
        if let Some(why) = why {
            // only appended, as the window types out what is there
            if !b.full.is_empty() {
                b.full.push_str("\n\n");
            }
            b.full
                .push_str(&format!("no answer: {why}  ·  try /btw again"));
        }
        b.fin = true;
    }

    /// `/rename NAME`: names the session.
    pub(crate) fn erename(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.toast("/rename NAME names this session");
            return;
        }
        let Some(e) = &mut self.en else { return };
        if let Err(m) = e.rename(name) {
            self.toast(m);
        }
    }

    /// `/branch [NAME]`: goes on in a copy of the session.
    pub(crate) fn ebranch(&mut self, name: &str) {
        if self.busy || self.snaps.held() {
            self.toast("branch when the turn is done, esc stops it");
            return;
        }
        if !self.revive() {
            return;
        }
        let Some(e) = &mut self.en else { return };
        if let Err(m) = e.branch(name.trim()) {
            self.toast(m);
        }
    }

    /// The engine goes on in a copy of session `from`.
    pub(crate) fn branched(&mut self, from: &str) {
        let Some(id) = self.en.as_ref().and_then(|e| e.session()) else {
            return;
        };
        crate::proj::save_session(&id, &self.proj);
        self.psid = id;
        self.bs.push(B::Sys(format!(
            "you are in a copy of the session now  ·  /resume {from} goes back to the old one"
        )));
    }

    /// `/help`: noname's keys.
    pub(crate) fn ehelp(&mut self) {
        self.bs
            .push(B::Sys(format!("{}  ·  / lists the commands", crate::HELP)));
    }

    /// Takes the engine's count of the context: a bar where the window is known, else the tokens.
    pub(crate) fn set_context(&mut self, used: Option<u64>, window: Option<u64>) {
        self.ctx_tok = used.unwrap_or(0);
        self.ctx = match (used, window.filter(|w| *w > 0)) {
            (Some(u), Some(w)) => (u as f64 / w as f64 * 100.0).min(100.0) as f32,
            _ => -1.0,
        };
    }

    /// Drops what belonged to the session that was on screen.
    pub(crate) fn fresh_counts(&mut self) {
        if self.ctx_tok > 0 {
            self.set_context(None, None);
        }
        self.stok = 0;
        self.stitle.clear();
        self.btw = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Ev;
    use crate::engine::by_name;

    fn native() -> App {
        App::with_engine(by_name("native", vec![]).expect("the native engine"))
            .expect("the folder is read")
    }

    fn toast(a: &App) -> &str {
        a.toast.as_ref().map_or("", |t| t.0.as_str())
    }

    #[test]
    fn the_context_is_a_share_of_a_known_window_and_else_tokens() {
        let mut a = native();
        a.apply(Ev::Context {
            used: Some(2_000),
            window: Some(8_000),
        });
        assert_eq!((a.ctx, a.ctx_tok), (25.0, 2_000));
        a.apply(Ev::Context {
            used: Some(9_000),
            window: Some(8_000),
        });
        assert_eq!(a.ctx, 100.0);
        for window in [None, Some(0)] {
            a.apply(Ev::Context {
                used: Some(5),
                window,
            });
            assert_eq!((a.ctx, a.ctx_tok), (-1.0, 5), "{window:?}");
        }
        a.apply(Ev::Context {
            used: None,
            window: Some(8_000),
        });
        assert_eq!((a.ctx, a.ctx_tok), (-1.0, 0));
    }

    #[test]
    fn a_new_session_starts_without_the_old_counts_and_name() {
        let mut a = native();
        a.apply(Ev::Recap {
            tok: 40,
            secs: None,
        });
        a.apply(Ev::Recap { tok: 2, secs: None });
        a.apply(Ev::Title("old".into()));
        a.apply(Ev::Context {
            used: Some(10),
            window: Some(100),
        });
        assert_eq!(a.stok, 42);
        a.cmd("clear");
        assert_eq!((a.stok, a.ctx_tok, a.ctx), (0, 0, -1.0));
        assert!(a.stitle.is_empty());
    }

    #[test]
    fn effort_takes_the_levels_of_the_model_and_auto() {
        let mut a = native();
        a.cmd("effort HIGH");
        assert_eq!(a.effs, "high");
        a.cmd("effort extreme");
        assert_eq!(a.effs, "high");
        assert!(
            matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("low, medium, high, xhigh, max or auto"))
        );
        a.cmd("clear");
        assert_eq!(a.effs, "high", "the effort stays over /clear");
        a.cmd("effort");
        assert!(a.pk.as_ref().is_some_and(|p| p.kind == 1 && p.sel == 2));
        a.pk = None;
        a.cmd("effort auto");
        assert_eq!(a.effs, "");
    }

    #[test]
    fn a_side_question_grows_and_says_why_it_failed() {
        let mut a = native();
        a.btw = Some(Btw {
            q: "why".into(),
            a: String::new(),
            full: String::new(),
            fin: false,
        });
        a.apply(Ev::Side("Be".into()));
        a.apply(Ev::Side("cause".into()));
        a.apply(Ev::SideEnd(Some("no connection".into())));
        a.apply(Ev::Side("late".into()));
        let b = a.btw.as_ref().expect("open");
        assert_eq!(
            b.full,
            "Because\n\nno answer: no connection  ·  try /btw again"
        );
        assert!(b.fin);
        a.close_btw();
        a.apply(Ev::SideEnd(None));
        assert!(a.btw.is_none());
    }

    #[test]
    fn an_empty_side_question_or_answer_says_so() {
        let mut a = native();
        a.cmd("btw");
        assert!(a.btw.is_none());
        assert!(toast(&a).contains("/btw needs a question"));
        a.btw = Some(Btw {
            q: "q".into(),
            a: String::new(),
            full: String::new(),
            fin: false,
        });
        a.apply(Ev::SideEnd(None));
        assert!(
            a.btw
                .as_ref()
                .is_some_and(|b| b.full.contains("the answer was empty"))
        );
    }

    #[test]
    fn compact_and_branch_wait_for_the_turn_and_need_a_session() {
        let mut a = native();
        a.cmd("compact");
        assert!(toast(&a).contains("nothing to compact"), "{}", toast(&a));
        assert!(!a.busy);
        a.cmd("branch");
        assert!(toast(&a).contains("nothing to branch"), "{}", toast(&a));
        a.busy = true;
        for c in ["compact", "branch"] {
            a.cmd(c);
            assert!(toast(&a).contains("when the turn is done"), "{c}");
        }
    }

    #[test]
    fn help_shows_the_keys() {
        let mut a = native();
        a.cmd("help");
        assert!(matches!(a.bs.last(), Some(B::Sys(t)) if t.contains("esc stop")));
    }
}
