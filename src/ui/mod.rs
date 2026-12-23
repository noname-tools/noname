//! The chat view of the `noname` binary, split by concern.

mod body;
mod chat;
mod geo;
mod input;
mod links;
mod logo;
mod panel;
mod sheet;
mod status;
mod tasks;
mod text;
mod view;

pub(crate) use body::*;
pub(crate) use links::*;
pub(crate) use panel::*;
pub(crate) use sheet::*;
pub(crate) use tasks::*;
pub(crate) use text::*;
