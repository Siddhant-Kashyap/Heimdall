//! Glide's safety rules and MCP tool server.

pub mod rules;
pub mod screen;
mod server;

pub use rules::{Decision, Rules};
pub use server::{decide, start, GlideTools, Host, McpServer};
