//! Agent backends for Glide: drive a CLI agent or API and emit [`BackendEvent`]s.

pub mod claude;
mod claude_parse;
pub mod event;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub use claude::{ClaudeCode, ClaudeConfig};
pub use claude_parse::{summarize_tool, ClaudeParser};
pub use event::BackendEvent;

/// One agent that can take a user message and work on it.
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
