//! Agent backends for Glide: drive a CLI agent or API and emit [`BackendEvent`]s.

mod claude_parse;
pub mod event;

pub use claude_parse::{summarize_tool, ClaudeParser};
pub use event::BackendEvent;
