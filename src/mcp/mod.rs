//! noname's own MCP client, for tools: the servers of `<config>/mcp.json` and the project's
//! `.mcp.json`. The native engine uses them itself, ACP agents get them passed on. See
//! <https://modelcontextprotocol.io/specification>.

mod client;
mod config;
#[cfg(test)]
pub(crate) mod fake;
mod http;
mod hub;
mod panel;
mod stdio;

pub(crate) use client::clean;
pub(crate) use config::visible;
pub(crate) use hub::{Hub, Paths, Row, Tool, server_part, tool_name};
