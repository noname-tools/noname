//! The project's rules file for the system prompt, and the `/context` report about what fills the
//! context.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::tools::{self, Peek};
use super::{Agent, compact, system};
use crate::engine::skill_text;

/// The names of a rules file, the first that is there wins.
const NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// The most characters of a rules file that go into the prompt.
const MOST: usize = 20_000;

/// The project's rules as (file name, text). A file that is a link leading out of the project is
/// read only when `may` allows it for the place it leads to.
pub(super) fn rules(mut may: impl FnMut(&str, &Peek) -> bool) -> Option<(&'static str, String)> {
    for f in NAMES {
        if std::fs::symlink_metadata(f).is_err() {
            continue;
        }
        if let Some(p) = tools::peek("read", &json!({"path": f}), &[])
            && !may(f, &p)
        {
            continue;
        }
        match std::fs::read(f) {
            // a letter that is not UTF-8 is replaced, so it does not hide the rules
            Ok(b) => {
                let t = String::from_utf8_lossy(&b).chars().take(MOST).collect();
                return Some((f, t));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => crate::report(format!("{f} could not be read: {}", crate::sys::why(&e))),
        }
    }
    None
}

/// What one request of a session is made of.
pub(super) struct Parts<'a> {
    pub(super) skills: &'a [(String, String, PathBuf)],
    pub(super) agent: Option<&'a Agent>,
    pub(super) rules: Option<(&'static str, String)>,
    pub(super) tools: &'a Value,
    /// The definitions of the MCP servers' tools.
    pub(super) mcp: &'a [Value],
    pub(super) hist: &'a [Value],
}

/// The `/context` block: what takes how much of the context, as estimates, next to the `window`
/// and the provider's count `used` of the last answer where they are known.
pub(super) fn report(p: &Parts, window: Option<u64>, used: Option<u64>) -> String {
    let t = compact::text_tokens;
    let mut rows = vec![("system prompt".to_string(), t(&system(&[], None, None)))];
    if let Some((f, text)) = &p.rules {
        rows.push((format!("rules ({f})"), t(text)));
    }
    if !p.skills.is_empty() {
        rows.push(("skills".into(), t(&skill_text(p.skills))));
    }
    if let Some(a) = p.agent.filter(|a| !a.prompt.is_empty()) {
        rows.push((
            format!("agent {}", crate::fit_text(&a.name, 20, '…')),
            t(&a.prompt),
        ));
    }
    if p.tools.as_array().is_some_and(|a| !a.is_empty()) {
        rows.push(("tools".into(), t(&p.tools.to_string())));
    }
    if !p.mcp.is_empty() {
        let size = p.mcp.iter().map(|d| t(&d.to_string())).sum();
        rows.push(("MCP tools".into(), size));
    }
    rows.push(("messages".into(), compact::estimate(p.hist)));
    let total: u64 = rows.iter().map(|r| r.1).sum();
    let wide = rows
        .iter()
        .map(|r| r.0.chars().count())
        .max()
        .unwrap_or(0)
        .max(5)
        + 2;
    let mut out = String::from("context, estimated at about 4 characters a token\n```\n");
    for (name, n) in &rows {
        out.push_str(&format!("{name:<wide$}~{}\n", compact::count(*n)));
    }
    out.push_str(&format!("{:<wide$}~{}", "total", compact::count(total)));
    if let Some(w) = window.filter(|w| *w > 0) {
        out.push_str(&format!(
            "\n{:<wide$} {}  ({}% full)",
            "window",
            compact::count(w),
            total.saturating_mul(100) / w
        ));
    }
    out.push_str("\n```");
    if let Some(u) = used {
        out.push_str(&format!(
            "\nthe provider counted {} tokens with its last answer",
            compact::count(u)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_each_part_with_an_estimate() {
        let skills = [("s".to_string(), "d".to_string(), PathBuf::from("/s"))];
        let agent = Agent {
            name: "rev".into(),
            prompt: "x".repeat(40),
            ..Agent::default()
        };
        let tools = json!([{"name": "read"}]);
        let hist = [json!({"role": "user", "content": "y".repeat(4000)})];
        let p = Parts {
            skills: &skills,
            agent: Some(&agent),
            rules: Some(("AGENTS.md", "z".repeat(800))),
            tools: &tools,
            mcp: &[json!({"name": "mcp__files__read"})],
            hist: &hist,
        };
        let r = report(&p, Some(10_000), Some(1234));
        for want in [
            "about 4 characters a token",
            "system prompt",
            "rules (AGENTS.md)  ~200",
            "skills",
            "agent rev          ~10",
            "tools",
            "MCP tools          ~",
            "messages           ~1.0k",
            "window              10.0k  (",
            "counted 1.2k tokens",
        ] {
            assert!(r.contains(want), "{want:?} in {r}");
        }
    }

    #[test]
    fn without_a_window_or_a_count_the_report_has_neither() {
        let tools = json!([]);
        let p = Parts {
            skills: &[],
            agent: None,
            rules: None,
            tools: &tools,
            mcp: &[],
            hist: &[],
        };
        let r = report(&p, None, None);
        assert!(!r.contains('%') && !r.contains("counted") && !r.contains("tools"));
        assert!(r.contains("messages       ~0"), "{r}");
    }
}
