//! The `/mcp` panel of the engines other than Claude, which has its own requests for it.

use super::{Row, visible};
use crate::{App, Pk};

impl App {
    /// Opens the panel; the engine sends its rows.
    pub(crate) fn mcpopen(&mut self) {
        self.pk = Some(Pk {
            kind: 2,
            title: "mcp".into(),
            ..Default::default()
        });
        if let Some(note) = self.en.as_mut().and_then(|e| e.mcp(None)) {
            self.toast(note);
        }
    }

    /// Reconnects the server `name` of the open panel, or turns it on or off.
    pub(crate) fn mcppick(&mut self, name: &str, toggle: bool) {
        if self.claude() {
            self.mcpact(name, toggle);
            return;
        }
        if let Some(note) = self.en.as_mut().and_then(|e| e.mcp(Some((name, toggle)))) {
            self.toast(note);
        }
    }

    /// Puts `rows` into the panel, if it is still open.
    pub(crate) fn mcprows(&mut self, rows: Result<Vec<Row>, String>) {
        let codex = self.en.as_ref().is_some_and(|e| e.name() == "codex");
        let Some(p) = self.pk.as_mut().filter(|p| p.kind == 2) else {
            return;
        };
        let rows = match rows {
            Ok(rows) => rows,
            Err(why) => {
                self.pk = None;
                self.fail(format!(
                    "the MCP servers are not listed: {why}  ·  try /mcp again"
                ));
                return;
            }
        };
        if rows.is_empty() {
            self.pk = None;
            self.toast(if codex {
                "no MCP servers  ·  add them with codex mcp add"
            } else {
                "no MCP servers  ·  add them to .mcp.json"
            });
            return;
        }
        p.sel = p.sel.min(rows.len() - 1);
        p.pages = rows
            .iter()
            .map(|r| r.log.iter().map(|l| (' ', l.clone())).collect())
            .collect();
        p.items = rows
            .into_iter()
            .map(|r| (visible(&r.name), r.state, r.name))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Ev, by_name};

    fn app(engine: &str) -> App {
        let e = by_name(engine, vec![]).expect("a known engine");
        let mut a = App::with_engine(e).expect("the folder is read");
        a.pk = Some(Pk {
            kind: 2,
            title: "mcp".into(),
            sel: 5,
            ..Default::default()
        });
        a
    }

    fn row(name: &str) -> Row {
        Row {
            name: name.into(),
            state: "starting".into(),
            log: vec!["a line".into()],
        }
    }

    fn said(a: &App) -> String {
        let toast = a.toast.as_ref().map_or("", |t| t.0.as_str());
        format!(
            "{toast}{}",
            a.bs.iter().filter_map(line).collect::<String>()
        )
    }

    fn line(b: &crate::B) -> Option<&str> {
        match b {
            crate::B::Sys(t) | crate::B::Err(t) => Some(t),
            _ => None,
        }
    }

    #[test]
    fn rows_fill_the_open_panel_with_the_selection_in_range() {
        let mut a = app("native");
        a.mcprows(Ok(vec![row("one\u{1b}"), row("two")]));
        let p = a.pk.as_ref().expect("the panel");
        assert_eq!(p.sel, 1);
        assert_eq!(p.items[0].0, "one\\u{1b}");
        assert_eq!(p.items[0].2, "one\u{1b}");
        assert_eq!(p.pages[1], [(' ', "a line".to_string())]);
    }

    #[test]
    fn an_empty_or_failed_list_closes_the_panel_and_says_why() {
        for (engine, rows, says) in [
            ("native", Ok(vec![]), "add them to .mcp.json"),
            ("codex", Ok(vec![]), "add them with codex mcp add"),
            (
                "codex",
                Err("boom".to_string()),
                "the MCP servers are not listed: boom",
            ),
        ] {
            let mut a = app(engine);
            a.mcprows(rows);
            assert!(a.pk.is_none());
            assert!(said(&a).contains(says), "{}", said(&a));
        }
    }

    #[test]
    fn rows_do_not_open_a_closed_panel() {
        let mut a = app("native");
        a.pk = None;
        a.mcprows(Ok(vec![row("one")]));
        assert!(a.pk.is_none());
    }

    #[test]
    fn a_question_closes_the_panel_that_would_cover_it() {
        let mut a = app("native");
        a.apply(Ev::Ask("may I".into()));
        assert!(a.pk.is_none() && a.ask.is_some());
    }
}
