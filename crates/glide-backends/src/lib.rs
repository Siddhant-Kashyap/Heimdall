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

/// Folders where agent CLIs and their runtimes (node, bun) are usually installed for one
/// user. A service started at login gets a bare PATH; these make `claude` and `codex` (and
/// the node they need) findable there too.
pub fn user_program_dirs(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> =
        [".local/bin", ".npm-global/bin", ".bun/bin", ".cargo/bin", ".volta/bin", ".claude/local"].iter().map(|d| home.join(d)).collect();
    if cfg!(target_os = "macos") {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from));
    }
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(std::path::PathBuf::from(appdata).join("npm"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            dirs.push(std::path::PathBuf::from(pf).join("nodejs"));
        }
    }
    dirs
}

/// PATH with `extra` folders that exist and aren't in it yet, appended.
pub fn extended_path(current: &std::ffi::OsStr, extra: &[std::path::PathBuf]) -> std::ffi::OsString {
    let mut parts: Vec<std::path::PathBuf> = std::env::split_paths(current).collect();
    for d in extra {
        if d.is_dir() && !parts.contains(d) {
            parts.push(d.clone());
        }
    }
    std::env::join_paths(parts).unwrap_or_else(|_| current.to_os_string())
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn appends_existing_new_dirs_only() {
        let tmp = std::env::temp_dir();
        let missing = tmp.join("glide-no-such-dir-xyz");
        let current = std::env::join_paths([std::path::PathBuf::from("/usr/bin")]).unwrap();
        let out = extended_path(&current, &[tmp.clone(), missing, std::path::PathBuf::from("/usr/bin")]);
        let parts: Vec<_> = std::env::split_paths(&out).collect();
        assert_eq!(parts, vec![std::path::PathBuf::from("/usr/bin"), tmp]);
    }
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
