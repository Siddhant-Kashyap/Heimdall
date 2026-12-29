//! Agent backends for Glide: drive a CLI agent or API and emit [`BackendEvent`]s.

pub mod api_loop;
mod api_tools;
pub mod mcp_client;
pub mod claude;
mod claude_parse;
pub mod codex;
mod codex_parse;
pub mod event;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub use api_loop::{ApiConfig, ApiKind, ApiLoop};
pub use mcp_client::{McpTool as HostTool, Part};
pub use claude::{ClaudeCode, ClaudeConfig};
pub use claude_parse::{summarize_tool, ClaudeParser};
pub use codex::{Codex, CodexConfig};
pub use codex_parse::{unwrap_shell, CodexParser, CodexRequest};
pub use event::BackendEvent;

/// Where a program named in the config lives: found on PATH like a shell would (on Windows
/// that includes npm's `.cmd` scripts, which starting `claude` directly would miss).
pub fn find_program(bin: &str) -> std::path::PathBuf {
    which::which(bin).unwrap_or_else(|_| bin.into())
}

/// Decides whether a backend's own tool call may run (rule engine + asking the user).
/// `tool` uses Claude Code names ("Bash", "Write", "Edit", …) so one rule set serves all backends.
#[async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, tool: &str, input: &serde_json::Value) -> bool;
}

/// One agent that can take a user message and work on it.
/// Tools that run inside this process, for hosts without a shell (the phone app).
#[async_trait]
pub trait ToolHost: Send + Sync {
    fn tools(&self) -> Vec<HostTool>;
    /// Returns the content and whether it is an error. Risk checks are the host's job.
    async fn call(&self, name: &str, args: &serde_json::Value) -> (Vec<Part>, bool);
}

#[async_trait]
pub trait Backend: Send {
    fn name(&self) -> &'static str;
    /// Start or restart the underlying process so the next turn is fast.
    async fn ensure_ready(&mut self) -> anyhow::Result<()>;
    /// Run one turn. Emits events on `tx`, ending with exactly one terminal
    /// event (`Done`, `Cancelled` or `Error`).
    async fn send(
        &mut self,
        text: &str,
        tx: UnboundedSender<BackendEvent>,
        cancel: CancellationToken,
    ) -> anyhow::Result<()>;
    /// Forget the conversation; the next turn starts fresh.
    async fn reset(&mut self) -> anyhow::Result<()>;
}
