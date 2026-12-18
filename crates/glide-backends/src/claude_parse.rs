//! Parses Claude Code `--output-format stream-json` lines into [`BackendEvent`]s.

use serde_json::Value;

use crate::BackendEvent;

const SUMMARY_MAX: usize = 80;

#[derive(Debug, Default)]
pub struct ClaudeParser {
    session_id: Option<String>,
}

impl ClaudeParser {
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn parse_line(&mut self, line: &str) -> Vec<BackendEvent> {
        let line = line.trim();
        if line.is_empty() {
            return vec![];
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![];
        };
        if let Some(id) = v.get("session_id").and_then(Value::as_str) {
            self.session_id = Some(id.to_string());
        }
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return vec![];
        }
        match v.get("type").and_then(Value::as_str) {
            Some("stream_event") => parse_stream_event(&v),
            Some("assistant") => content_blocks(&v)
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                .map(|b| {
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    BackendEvent::ToolUse {
                        name: name.to_string(),
                        summary: summarize_tool(name, &input),
                    }
                })
                .collect(),
            Some("user") => content_blocks(&v)
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                .map(|b| BackendEvent::ToolResult {
                    is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect(),
            Some("result") => vec![self.parse_result(&v)],
            _ => vec![],
        }
    }

    fn parse_result(&self, v: &Value) -> BackendEvent {
        let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        if is_error || subtype.starts_with("error") {
            let message = v
                .get("result")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(if subtype.is_empty() { "unknown error" } else { subtype })
                .to_string();
            return BackendEvent::Error { message };
        }
        BackendEvent::Done {
            session_id: self.session_id.clone(),
            cost_usd: v.get("total_cost_usd").and_then(Value::as_f64),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64),
        }
    }
}

fn parse_stream_event(v: &Value) -> Vec<BackendEvent> {
    let Some(ev) = v.get("event") else { return vec![] };
    if ev.get("type").and_then(Value::as_str) != Some("content_block_delta") {
        return vec![];
    }
    let delta = &ev["delta"];
    if delta.get("type").and_then(Value::as_str) != Some("text_delta") {
        return vec![];
    }
    match delta.get("text").and_then(Value::as_str) {
        Some(t) if !t.is_empty() => vec![BackendEvent::TextDelta { text: t.to_string() }],
        _ => vec![],
    }
}

fn content_blocks(v: &Value) -> impl Iterator<Item = &Value> {
    v.pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// A short human-readable description of a tool call, for the activity line.
pub fn summarize_tool(name: &str, input: &Value) -> String {
    let field = match name {
        "Bash" => Some("command"),
        "Read" | "Write" | "Edit" | "NotebookEdit" => Some("file_path"),
        "Glob" | "Grep" => Some("pattern"),
        "WebFetch" => Some("url"),
        "WebSearch" => Some("query"),
        _ => None,
    };
    let raw = match field.and_then(|f| input.get(f)).and_then(Value::as_str) {
        Some(s) => s.to_string(),
        None if input.is_null() => String::new(),
        None => input.to_string(),
    };
    truncate(&raw, SUMMARY_MAX)
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max - 1).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summaries() {
        assert_eq!(summarize_tool("Bash", &json!({"command": "ls -la"})), "ls -la");
        assert_eq!(summarize_tool("Read", &json!({"file_path": "/a/b.txt"})), "/a/b.txt");
        let long = "x".repeat(200);
        assert_eq!(summarize_tool("Bash", &json!({"command": long})).chars().count(), 80);
        assert_eq!(summarize_tool("mcp__x__y", &json!({"a": 1})), r#"{"a":1}"#);
    }
}
