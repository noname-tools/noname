//! The inline configuration noname starts `opencode acp` with, so that opencode asks before it
//! changes files, runs commands, leaves the project or calls an MCP tool, and noname's modes and
//! rules can answer. Only an allow that covers everything becomes ask: what the user's own settings
//! deny stays denied. Code Mode of opencode 2 is turned off, because what it asks about does not
//! name the MCP tool. No file of the user changes.

use std::collections::BTreeMap;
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

/// Matches the action of every MCP tool of opencode 2, which is `<server>_<tool>`.
const MCP: &str = "*_*";

/// The same for opencode 1, which merges by key and in which this one has to come before the keys
/// noname adds after it: `serde_json` writes keys sorted.
const MCP_1: &str = "**_*";

/// The action of Code Mode in opencode 2.
const CODE_MODE: &str = "execute";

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
/// rules about [`ASKED`] and MCP tools once more, in their order, with each allow of everything
/// turned into ask.
fn by_agent(agents: &Value) -> Option<String> {
    let rule = |action: &str, resource: &str, effect: &str| json!({"action": action, "resource": resource, "effect": effect});
    let asked = || ASKED.into_iter().chain([MCP]);
    let mut out = Map::new();
    for agent in agents.as_array()? {
        let id = sv(agent, "id");
        if id.is_empty() {
            continue;
        }
        let mut rules: Vec<Value> = asked().map(|a| rule(a, "*", "ask")).collect();
        for r in agent["permissions"].as_array().into_iter().flatten() {
            let (action, resource) = (sv(r, "action"), sv(r, "resource"));
            let effect = match sv(r, "effect") {
                e if e == "allow" && resource == "*" => "ask".to_string(),
                e => e,
            };
            if action == "*" {
                rules.extend(asked().map(|a| rule(a, &resource, &effect)));
            } else if ASKED.contains(&action.as_str()) || action.contains(['_', '*']) {
                rules.push(rule(&action, &resource, &effect));
            }
        }
        rules.push(rule(CODE_MODE, "*", "deny"));
        out.insert(id, json!({ "permissions": rules }));
    }
    (!out.is_empty()).then(|| json!({ "agents": out }).to_string())
}

/// For opencode 1, which merges this into the user's settings key by key: ask about each tool
/// whose settings have no deny that the merge would put ask over, and give every agent rules about
/// MCP tools.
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
    let mut agents: BTreeMap<&str, &Value> = ["build", "plan", "general", "explore"]
        .map(|a| (a, &Value::Null))
        .into();
    for (name, agent) in config["agent"].as_object().into_iter().flatten() {
        agents.insert(name, &agent["permission"]);
    }
    let agents: Map<String, Value> = agents
        .into_iter()
        .map(|(name, own)| {
            let permission = mcp_of_agent(all, own, name == "explore");
            (name.to_string(), json!({ "permission": permission }))
        })
        .collect();
    json!({ "permission": out, "agent": agents }).to_string()
}

/// The rules about MCP tools for an agent of opencode 1 with the settings `own`, where `global`
/// are those of all agents: ask, then what either says about them once more, under keys that are
/// new to the agent and so count last. `denies` is for an agent that denies them by itself.
fn mcp_of_agent(global: &Value, own: &Value, denies: bool) -> Map<String, Value> {
    let keyed = |v: &Value| match v {
        Value::Object(o) => o.clone(),
        Value::Null => Map::new(),
        all => Map::from_iter([("*".to_string(), all.clone())]),
    };
    let own = keyed(own);
    let by_itself = if denies {
        keyed(&json!("deny"))
    } else {
        Map::new()
    };
    let global = if own.contains_key("*") {
        Map::new()
    } else {
        keyed(global)
    };
    let mut out = Map::from_iter([(MCP_1.to_string(), json!("ask"))]);
    for (layer, settings) in [&by_itself, &global, &own].into_iter().enumerate() {
        for (key, value) in settings {
            let new = if key == "*" {
                format!("*_{}", "*".repeat(layer + 2))
            } else if !key.contains(['_', '*']) {
                continue;
            } else if own.contains_key(key) {
                format!("{key}**")
            } else {
                key.clone()
            };
            out.insert(new, asking(value));
        }
    }
    out
}

/// `setting` with every allow turned into ask.
fn asking(setting: &Value) -> Value {
    match setting {
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), asking(v))).collect(),
        v if v == "allow" => json!("ask"),
        v => v.clone(),
    }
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
        assert_eq!(effect(&build, MCP, "x"), "ask");
        assert_eq!(build.last().unwrap(), "execute * deny");
        let plan = rules(&c, "plan");
        assert_eq!(effect(&plan, "edit", "a.rs"), "deny");
        assert_eq!(effect(&plan, "edit", "plans/*"), "allow");
        let title = rules(&c, "title");
        for a in ASKED.into_iter().chain([MCP]) {
            assert_eq!(effect(&title, a, "x"), "deny");
        }
        assert_eq!(by_agent(&json!([])), None);
        assert_eq!(by_agent(&json!({})), None);
    }

    #[test]
    fn mcp_tools_are_asked_about_where_the_user_allows_them_and_denies_stay() {
        let r = |a: &str, e: &str| json!({"action": a, "resource": "*", "effect": e});
        let agents = json!([{"id": "build", "permissions": [
            r("*", "allow"),
            r("srv_read", "allow"),
            r("srv_drop", "deny"),
            r("sh*", "deny"),
            r("git_*", "deny"),
        ]}]);
        let build = rules(&by_agent(&agents).unwrap(), "build");
        let last = |tool: &str| {
            let mut counts = build.iter().rev().filter_map(|r| r.split_once(" * "));
            let fits = |p: &str| match (p.strip_prefix('*'), p.strip_suffix('*')) {
                _ if p == "*_*" => tool.contains('_'),
                (_, Some(start)) => tool.starts_with(start),
                _ => p == tool,
            };
            counts.find(|(a, _)| fits(a)).map(|x| x.1.to_string())
        };
        assert_eq!(last("srv_read").as_deref(), Some("ask"));
        assert_eq!(last("srv_drop").as_deref(), Some("deny"));
        assert_eq!(last("git_push").as_deref(), Some("deny"));
        assert_eq!(last("other_tool").as_deref(), Some("ask"));
        assert_eq!(last("shell").as_deref(), Some("deny"));
    }

    /// Whether `name` fits the wildcard `pattern` of opencode.
    fn fits(pattern: &str, name: &str) -> bool {
        match pattern.split_once('*') {
            None => pattern == name,
            Some((start, rest)) => name.strip_prefix(start).is_some_and(|after| {
                (0..=after.len()).any(|i| after.get(i..).is_some_and(|t| fits(rest, t)))
            }),
        }
    }

    /// What opencode 1 does with a call of `tool` by `agent`, given the user's `global` settings,
    /// the agent's `own` ones in the order written, and noname's merged into them: the keys the
    /// agent has keep their place, new ones follow, and the last one that fits counts.
    fn of_1(global: &[(&str, &str)], agent: &str, own: &[(&str, &str)], tool: &str) -> String {
        let object = |v: &[(&str, &str)]| -> Value {
            let o: Map<String, Value> = v.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
            o.into()
        };
        let mut config = json!({"permission": object(global)});
        if !own.is_empty() {
            config["agent"][agent] = json!({"permission": object(own)});
        }
        let ours: Value = serde_json::from_str(&by_tool(&config)).unwrap();
        let ours = ours["agent"][agent]["permission"].as_object().unwrap();
        let mut merged: Vec<(&str, &str)> = own
            .iter()
            .map(|(k, v)| (*k, ours.get(*k).and_then(Value::as_str).unwrap_or(v)))
            .collect();
        for (k, v) in ours {
            if !own.iter().any(|(o, _)| o == k) {
                merged.push((k, v.as_str().unwrap()));
            }
        }
        let mut all = vec![("*", "allow")];
        if agent == "explore" {
            all.push(("*", "deny"));
        }
        all.extend(global);
        all.extend(merged);
        let last = all.iter().rev().find(|(k, _)| fits(k, tool));
        last.unwrap().1.to_string()
    }

    #[test]
    fn opencode_1_asks_about_mcp_tools_in_every_agent_and_denies_stay() {
        for agent in ["build", "plan", "general"] {
            assert_eq!(of_1(&[], agent, &[], "srv_tool"), "ask");
            assert_eq!(of_1(&[("*", "allow")], agent, &[], "srv_tool"), "ask");
            assert_eq!(of_1(&[("*", "deny")], agent, &[], "srv_tool"), "deny");
        }
        assert_eq!(of_1(&[], "explore", &[], "srv_tool"), "deny");
        assert_eq!(of_1(&[("*", "allow")], "explore", &[], "srv_tool"), "ask");
        assert_eq!(
            of_1(&[("srv_tool", "allow")], "explore", &[], "srv_tool"),
            "ask"
        );

        let global = [("*", "allow"), ("srv_drop", "deny"), ("srv_read", "allow")];
        assert_eq!(of_1(&global, "build", &[], "srv_drop"), "deny");
        assert_eq!(of_1(&global, "build", &[], "srv_read"), "ask");
        assert_eq!(of_1(&global, "build", &[], "git_push"), "ask");

        let global = [("*", "deny"), ("srv_read", "allow")];
        assert_eq!(of_1(&global, "build", &[], "srv_read"), "ask");
        assert_eq!(of_1(&global, "build", &[], "srv_drop"), "deny");

        let own = [("srv_*", "deny"), ("srv_read", "allow")];
        assert_eq!(of_1(&[], "build", &own, "srv_drop"), "deny");
        assert_eq!(of_1(&[], "build", &own, "srv_read"), "ask");
        assert_eq!(of_1(&[], "build", &own, "git_push"), "ask");

        let own = [("*", "deny")];
        assert_eq!(of_1(&[], "reviewer", &own, "srv_tool"), "deny");
        let own = [("*", "allow")];
        assert_eq!(
            of_1(&[("srv_tool", "deny")], "reviewer", &own, "srv_tool"),
            "ask"
        );
        assert_eq!(
            of_1(
                &[("srv_tool", "deny")],
                "build",
                &[("srv_tool", "allow")],
                "srv_tool"
            ),
            "ask"
        );
        assert_eq!(
            of_1(
                &[],
                "build",
                &[("external_directory", "deny")],
                "external_directory"
            ),
            "deny"
        );
        assert_eq!(
            of_1(&[("opencode_api", "deny")], "build", &[], "opencode_api"),
            "deny"
        );
    }

    #[test]
    fn opencode_1_keeps_the_deny_of_a_pattern() {
        let config =
            json!({"permission": {"external_directory": {"*": "allow", "/etc/*": "deny"}}});
        let v: Value = serde_json::from_str(&by_tool(&config)).unwrap();
        assert_eq!(
            v["agent"]["build"]["permission"]["external_directory"],
            json!({"*": "ask", "/etc/*": "deny"})
        );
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
