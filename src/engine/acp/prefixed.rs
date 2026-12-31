//! Agents such as opencode name an MCP tool `<server>_<tool>`, with every other character of the
//! two turned into `_`. This reads such a name as the `mcp__server__tool` noname's rules know.
//! Where more than one server fits, or none is known to, the request stays unclear: deny and ask
//! rules look at every reading of the name and no allow rule matches.

use std::collections::{BTreeSet, HashSet};

use serde_json::{Value, json};

use super::{Acp, wanted};
use crate::engine::sv;
use crate::mcp::{server_part, tool_name};
use crate::rules::{Act, Kind, Request};

/// The tools of opencode with a `_` in their name, besides the `opencode_` ones.
const BUILT_IN: [&str; 17] = [
    "artifact_create",
    "artifact_delete",
    "artifact_read",
    "artifact_update",
    "doom_loop",
    "external_directory",
    "generate_image",
    "generate_video",
    "list_mcp_events",
    "list_mcp_resources",
    "machine_forward",
    "plan_enter",
    "plan_exit",
    "read_mcp_resource",
    "worktree_create",
    "worktree_list",
    "worktree_remove",
];

/// What is known about the MCP servers of an agent that names tools this way.
pub(super) struct Prefixed {
    /// The servers it has besides those noname passes on, `None` when it did not say.
    own: Option<Vec<String>>,
}

impl Prefixed {
    /// The permission request for the tool call `t`, where noname passed on the servers
    /// `passed`. A tool call that is certain to be an MCP tool is renamed to its
    /// `mcp__server__tool`, so the question shows that name too.
    pub(super) fn request(&self, passed: &[String], t: &mut Value) -> Request {
        let base = wanted::request(t);
        let Some(name) = prefixed_name(t) else {
            return base;
        };
        let servers: BTreeSet<&String> = self.own.iter().flatten().chain(passed).collect();
        let fitting: Vec<String> = servers
            .into_iter()
            .filter_map(|server| {
                let start = format!("{}_", as_agent(server));
                let tool = name.strip_prefix(&start).filter(|t| !t.is_empty())?;
                Some(noname(server, tool))
            })
            .collect();
        let built_in = name.starts_with("opencode_") || BUILT_IN.contains(&name.as_str());
        if fitting.is_empty() && built_in {
            return base;
        }
        let mut more = base.more;
        match fitting.as_slice() {
            [tool] if self.own.is_some() && !built_in => {
                t["name"] = json!(tool);
                t["title"] = json!(tool);
                // the name stood in for the command of a tool without one
                more.retain(|a| !matches!(a, Act::Command(c) if *c == name));
                Request {
                    kind: Kind::Other,
                    acts: vec![Act::Tool(tool.clone())],
                    more,
                    clear: true,
                }
            }
            _ => {
                let split = name.match_indices('_').filter_map(|(i, _)| {
                    let (server, tool) = (name.get(..i)?, name.get(i + 1..)?);
                    (!server.is_empty() && !tool.is_empty()).then(|| noname(server, tool))
                });
                let readings: BTreeSet<String> = split.chain(fitting).collect();
                more.extend(readings.into_iter().map(Act::Tool));
                Request {
                    kind: Kind::Other,
                    acts: vec![],
                    more,
                    clear: false,
                }
            }
        }
    }
}

/// The name of the tool call `t` when it can be one of an MCP tool.
fn prefixed_name(t: &Value) -> Option<String> {
    let name = match sv(t, "name") {
        n if n.is_empty() => sv(t, "title"),
        n => n,
    };
    let kind = sv(t, "kind");
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let fits = matches!(kind.as_str(), "" | "other" | "search")
        && name.contains('_')
        && name.chars().all(word);
    fits.then_some(name)
}

/// The server name as the agent writes it in a tool name.
fn as_agent(server: &str) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    server
        .chars()
        .map(|c| if word(c) { c } else { '_' })
        .collect()
}

/// The name noname's own agent gives `tool` of `server`.
fn noname(server: &str, tool: &str) -> String {
    tool_name(&server_part(server), server, tool, &HashSet::new())
}

impl Acp {
    /// Says that the agent names MCP tools `<server>_<tool>` and has the MCP servers `own` besides
    /// those noname passes on, `None` when they are not known.
    pub(crate) fn names_mcp_by_server(&mut self, own: Option<Vec<String>>) {
        self.prefixed = Some(Prefixed { own });
    }
}

#[cfg(test)]
mod tests;
