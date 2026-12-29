use serde::{Deserialize, Serialize};

/// A backend-neutral event produced while an agent works on one turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendEvent {
    /// A chunk of the assistant's reply text.
    TextDelta { text: String },
    /// The agent started a tool call.
    ToolUse { name: String, summary: String },
    /// A tool call finished.
    ToolResult { is_error: bool },
    /// The turn finished normally.
    Done {
        session_id: Option<String>,
        cost_usd: Option<f64>,
        duration_ms: Option<u64>,
    },
    /// The turn was cancelled by the user.
    Cancelled,
    /// The turn failed.
    Error { message: String },
}

impl BackendEvent {
    /// True for the events that end a turn.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            BackendEvent::Done { .. } | BackendEvent::Cancelled | BackendEvent::Error { .. }
        )
    }
}
