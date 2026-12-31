//! The inline configuration noname starts `opencode acp` with, so that opencode asks before it
//! changes files, runs commands or leaves the project, and noname's modes and rules can answer.
//! Only an allow that covers everything becomes ask: what the user's own settings deny stays
//! denied. No file of the user changes.

use std::process::Command;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{json_at, output};
use crate::engine::sv;

/// The variable opencode reads inline configuration from.
pub(super) const VAR: &str = "OPENCODE_CONFIG_CONTENT";

/// What opencode 2 has to ask about.
const ASKED: [&str; 3] = ["edit", "shell", "external_directory"];

/// The same as opencode 1 calls it.
const ASKED_1: [&str; 3] = ["edit", "bash", "external_directory"];

/// The inline configuration for the opencode at `program`, built from the settings in effect in
/// the working folder.
pub(super) fn inline(program: &str, v2: bool) -> Result<String, String> {
    let (args, open): (&[&str], char) = if v2 {
        (&["debug", "agents", "--standalone"], '[')
    } else {
        (&["debug", "config"], '{')
    };
    let mut c = Command::new(crate::sys::bin(program));
    c.args(args);
    let (ok, out, err) = output(c, "opencode debug", Duration::from_secs(30))?;
    let settings = json_at(&out, open).filter(|_| ok).ok_or_else(|| {
        let why = err.lines().find(|l| !l.trim().is_empty()).unwrap_or(&out);
        format!(
            "opencode {}: {}",
            args.join(" "),
            crate::engine::one(why, 120)
        )
    })?;
    if v2 {
        by_agent(&settings).ok_or_else(|| "opencode named no agents".to_string())
    } else {
        Ok(by_tool(&settings))
    }
}

/// For opencode 2, whose rules are a list where the last match counts: every agent gets its own
/// rules about [`ASKED`] once more, in their order, with each allow of everything turned into ask.
fn by_agent(agents: &Value) -> Option<String> {
    let rule = |action: &str, resource: &str, effect: &str| json!({"action": action, "resource": resource, "effect": effect});
    let mut out = Map::new();
    for agent in agents.as_array()? {
        let id = sv(agent, "id");
        if id.is_empty() {
            continue;
        }
        let mut rules: Vec<Value> = ASKED.map(|a| rule(a, "*", "ask")).to_vec();
        for r in agent["permissions"].as_array().into_iter().flatten() {
            let (action, resource) = (sv(r, "action"), sv(r, "resource"));
            let effect = match sv(r, "effect") {
                e if e == "allow" && resource == "*" => "ask".to_string(),
                e => e,
            };
            let named = ASKED.iter().filter(|a| action == "*" || action == **a);
            rules.extend(named.map(|a| rule(a, &resource, &effect)));
        }
        out.insert(id, json!({ "permissions": rules }));
    }
    (!out.is_empty()).then(|| json!({ "agents": out }).to_string())
}

/// For opencode 1, which merges this into the user's settings key by key: ask about each tool
/// whose settings have no deny that the merge would put ask over.
fn by_tool(config: &Value) -> String {
    let all = &config["permission"];
    let mut out = Map::new();
    for tool in ASKED_1 {
        let own = match all {
            Value::String(_) => all,
            _ if all[tool].is_null() => &all["*"],
            _ => &all[tool],
        };
        let ask = match own {
            Value::Object(o) => {
                let safe = match o.get("*") {
                    Some(rest) => rest != "deny",
                    None => !o.values().any(|v| v == "deny"),
                };
                safe.then(|| json!({"*": "ask"}))
            }
            v => (v != "deny").then(|| json!("ask")),
        };
        if let Some(ask) = ask {
            out.insert(tool.to_string(), ask);
        }
    }
    json!({ "permission": out }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(config: &str, agent: &str) -> Vec<String> {
        let v: Value = serde_json::from_str(config).unwrap();
        v["agents"][agent]["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                format!(
                    "{} {} {}",
                    sv(r, "action"),
                    sv(r, "resource"),
                    sv(r, "effect")
                )
            })
            .collect()
    }

    /// What the last matching rule says about `action` on `resource`.
    fn effect(rules: &[String], action: &str, resource: &str) -> String {
        rules
            .iter()
            .rev()
            .find_map(|r| {
                let (a, rest) = r.split_once(' ')?;
                let (res, e) = rest.rsplit_once(' ')?;
                (a == action && (res == "*" || res == resource)).then(|| e.to_string())
            })
            .unwrap_or_default()
    }

    #[test]
    fn allows_of_everything_become_ask_and_denies_stay() {
        let r = |a: &str, res: &str, e: &str| json!({"action": a, "resource": res, "effect": e});
        let agents = json!([
            {"id": "build", "permissions": [
                r("*", "*", "allow"),
                r("shell", "*", "allow"),
                r("shell", "rm *", "deny"),
                r("edit", "*", "deny"),
                r("read", "*", "allow"),
            ]},
            {"id": "plan", "permissions": [
                r("*", "*", "allow"),
                r("edit", "*", "deny"),
                r("edit", "plans/*", "allow"),
            ]},
            {"id": "title", "permissions": [r("*", "*", "allow"), r("*", "*", "deny")]},
            {"permissions": []},
        ]);
        let c = by_agent(&agents).unwrap();
        let build = rules(&c, "build");
        assert_eq!(effect(&build, "shell", "ls"), "ask");
        assert_eq!(effect(&build, "shell", "rm *"), "deny");
        assert_eq!(effect(&build, "edit", "a.rs"), "deny");
        assert_eq!(effect(&build, "external_directory", "/etc"), "ask");
        assert!(!build.iter().any(|r| r.starts_with("read ")), "{build:?}");
        let plan = rules(&c, "plan");
        assert_eq!(effect(&plan, "edit", "a.rs"), "deny");
        assert_eq!(effect(&plan, "edit", "plans/*"), "allow");
        let title = rules(&c, "title");
        for a in ASKED {
            assert_eq!(effect(&title, a, "x"), "deny");
        }
        assert_eq!(by_agent(&json!([])), None);
        assert_eq!(by_agent(&json!({})), None);
    }

    #[test]
    fn opencode_1_is_asked_to_ask_where_nothing_stricter_is_set() {
        let asked = |permission: Value| {
            let v: Value =
                serde_json::from_str(&by_tool(&json!({ "permission": permission }))).unwrap();
            v["permission"].clone()
        };
        let all = json!({"edit": "ask", "bash": "ask", "external_directory": "ask"});
        assert_eq!(asked(Value::Null), all);
        assert_eq!(asked(json!("allow")), all);
        assert_eq!(asked(json!("deny")), json!({}));
        assert_eq!(
            asked(json!({"edit": "deny", "bash": {"*": "allow", "rm *": "deny"}})),
            json!({"bash": {"*": "ask"}, "external_directory": "ask"})
        );
        assert_eq!(
            asked(json!({"*": "deny", "bash": {"git *": "allow"}})),
            json!({"bash": {"*": "ask"}})
        );
        assert_eq!(
            asked(json!({"bash": {"rm *": "deny"}, "edit": {"*": "deny"}})),
            json!({"external_directory": "ask"})
        );
    }

    #[test]
    fn a_program_that_is_not_there_gives_no_configuration() {
        assert!(inline("noname-test-no-such-opencode", true).is_err());
        assert!(inline("noname-test-no-such-opencode", false).is_err());
    }
}
