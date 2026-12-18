//! Turns `codex app-server` JSON-RPC messages into [`BackendEvent`]s.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::{summarize_tool, BackendEvent};

/// A request from Codex that needs an answer from Glide.
#[derive(Debug, Clone, PartialEq)]
pub enum CodexRequest {
    /// Approve a tool action. `tool`/`input` use Claude Code names for the rule engine.
    Approval { id: Value, method: String, tool: String, input: Value },
    /// Anything else we do not support: answer with an error.
    Unsupported { id: Value, method: String },
}

#[derive(Debug, Default)]
pub struct CodexParser {
    /// agentMessage item id → phase ("commentary" | "final_answer").
    phases: HashMap<String, String>,
    /// fileChange item id → changed paths.
    file_changes: HashMap<String, Vec<String>>,
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
}

pub enum Parsed {
    Events(Vec<BackendEvent>),
    Request(CodexRequest),
    /// A response to one of our requests.
    Response { id: Value, result: Option<Value>, error: Option<Value> },
}

impl CodexParser {
    pub fn parse_line(&mut self, line: &str) -> Parsed {
        let Ok(m) = serde_json::from_str::<Value>(line.trim()) else {
            return Parsed::Events(vec![]);
        };
        let method = m.get("method").and_then(Value::as_str);
        match (m.get("id"), method) {
            (Some(id), Some(method)) => Parsed::Request(self.request(id.clone(), method, &m["params"])),
            (Some(id), None) => Parsed::Response {
                id: id.clone(),
                result: m.get("result").cloned(),
                error: m.get("error").cloned(),
            },
            (None, Some(method)) => Parsed::Events(self.notification(method, &m["params"])),
            _ => Parsed::Events(vec![]),
        }
    }

    fn request(&mut self, id: Value, method: &str, p: &Value) -> CodexRequest {
        let approval = |tool: &str, input: Value| CodexRequest::Approval {
            id: id.clone(),
            method: method.to_string(),
            tool: tool.to_string(),
            input,
        };
        match method {
            "item/commandExecution/requestApproval" | "execCommandApproval" => {
                let cmd = match &p["command"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
                    _ => String::new(),
                };
                approval("Bash", json!({"command": unwrap_shell(&cmd)}))
            }
            "item/fileChange/requestApproval" | "applyPatchApproval" => {
                let item = p["itemId"].as_str().unwrap_or("");
                let paths = self.file_changes.get(item).cloned().unwrap_or_default();
                // One request may cover several files: ask about the first; the rule engine
                // treats "outside home" and "overwrite" strictly either way.
                let path = paths.first().cloned().unwrap_or_default();
                approval("Edit", json!({"file_path": path, "all_paths": paths}))
            }
            "mcpServer/elicitation/request" => approval("mcp__glide__elicitation", p.clone()),
            other => CodexRequest::Unsupported { id, method: other.to_string() },
        }
    }

    fn notification(&mut self, method: &str, p: &Value) -> Vec<BackendEvent> {
        match method {
            "turn/started" => {
                self.turn_id = p.pointer("/turn/id").and_then(Value::as_str).map(String::from);
                vec![]
            }
            "item/started" => self.item_started(&p["item"]),
            "item/agentMessage/delta" => {
                let item = p["itemId"].as_str().unwrap_or("");
                let delta = p["delta"].as_str().unwrap_or("");
                if delta.is_empty() {
                    return vec![];
                }
                match self.phases.get(item).map(String::as_str) {
                    Some("commentary") => vec![],
                    _ => vec![BackendEvent::TextDelta { text: delta.to_string() }],
                }
            }
            "item/completed" => {
                let item = &p["item"];
                match item["type"].as_str() {
                    Some("agentMessage") if item["phase"] == "commentary" => {
                        let text = item["text"].as_str().unwrap_or("").trim();
                        if text.is_empty() {
                            vec![]
                        } else {
                            vec![BackendEvent::ToolUse { name: "Note".into(), summary: truncate(text) }]
                        }
                    }
                    Some("commandExecution") => {
                        let failed = item["status"] == "failed" || item["status"] == "declined"
                            || item["exitCode"].as_i64().is_some_and(|c| c != 0);
                        vec![BackendEvent::ToolResult { is_error: failed }]
                    }
                    Some("fileChange") | Some("mcpToolCall") => {
                        vec![BackendEvent::ToolResult { is_error: item["status"] == "failed" }]
                    }
                    _ => vec![],
                }
            }
            "turn/completed" => {
                let turn = &p["turn"];
                match turn["status"].as_str() {
                    Some("interrupted") => vec![BackendEvent::Cancelled],
                    Some("failed") => vec![BackendEvent::Error {
                        message: turn.pointer("/error/message").and_then(Value::as_str).unwrap_or("Codex failed").into(),
                    }],
                    _ => vec![BackendEvent::Done {
                        session_id: self.thread_id.clone(),
                        cost_usd: None,
                        duration_ms: turn["durationMs"].as_u64(),
                    }],
                }
            }
            "error" => {
                let will_retry = p["willRetry"].as_bool().unwrap_or(false);
                if will_retry {
                    vec![]
                } else {
                    let msg = p.pointer("/error/message").and_then(Value::as_str).unwrap_or("Codex error");
                    vec![BackendEvent::ToolUse { name: "Error".into(), summary: truncate(msg) }]
                }
            }
            _ => vec![],
        }
    }

    fn item_started(&mut self, item: &Value) -> Vec<BackendEvent> {
        let id = item["id"].as_str().unwrap_or("").to_string();
        match item["type"].as_str() {
            Some("agentMessage") => {
                self.phases.insert(id, item["phase"].as_str().unwrap_or("final_answer").to_string());
                vec![]
            }
            Some("commandExecution") => {
                let cmd = unwrap_shell(item["command"].as_str().unwrap_or(""));
                vec![BackendEvent::ToolUse { name: "Bash".into(), summary: summarize_tool("Bash", &json!({"command": cmd})) }]
            }
            Some("fileChange") => {
                let paths: Vec<String> = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["path"].as_str().map(String::from))
                    .collect();
                let summary = truncate(&paths.join(", "));
                self.file_changes.insert(id, paths);
                vec![BackendEvent::ToolUse { name: "Edit".into(), summary }]
            }
            Some("mcpToolCall") => vec![BackendEvent::ToolUse {
                name: format!("{}.{}", item["server"].as_str().unwrap_or("mcp"), item["tool"].as_str().unwrap_or("tool")),
                summary: truncate(&item["arguments"].to_string()),
            }],
            Some("webSearch") => vec![BackendEvent::ToolUse {
                name: "WebSearch".into(),
                summary: truncate(item["query"].as_str().unwrap_or("")),
            }],
            _ => vec![],
        }
    }
}

/// `/usr/bin/zsh -lc 'ls /tmp | wc -l'` → `ls /tmp | wc -l`.
pub fn unwrap_shell(cmd: &str) -> String {
    if let Some(words) = shlex_split(cmd) {
        if words.len() == 3 {
            let sh = words[0].rsplit('/').next().unwrap_or("");
            if matches!(sh, "sh" | "bash" | "zsh" | "dash" | "fish") && matches!(words[1].as_str(), "-c" | "-lc" | "-ic" | "-lic") {
                return words[2].clone();
            }
        }
    }
    cmd.to_string()
}

fn shlex_split(s: &str) -> Option<Vec<String>> {
    // Minimal POSIX-ish split: handles single and double quotes and backslashes.
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => return None,
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => {
                            if let Some(x) = chars.next() {
                                cur.push(x)
                            }
                        }
                        Some(x) => cur.push(x),
                        None => return None,
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(x) = chars.next() {
                    cur.push(x)
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c)
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Some(out)
}

fn truncate(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= 80 {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(79).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_shell() {
        assert_eq!(unwrap_shell("/usr/bin/zsh -lc 'ls /tmp | wc -l'"), "ls /tmp | wc -l");
        assert_eq!(unwrap_shell("bash -c \"echo 'hi'\""), "echo 'hi'");
        assert_eq!(unwrap_shell("ls -la"), "ls -la");
    }
}

#[cfg(test)]
mod fixture_tests {
    use super::*;

    #[test]
    fn command_turn_fixture() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/codex_command_turn.jsonl");
        let mut p = CodexParser::default();
        let mut events = vec![];
        let mut requests = vec![];
        for line in std::fs::read_to_string(path).unwrap().lines() {
            match p.parse_line(line) {
                Parsed::Events(e) => events.extend(e),
                Parsed::Request(r) => requests.push(r),
                Parsed::Response { .. } => {}
            }
        }
        // Commentary is shown as a note, not spoken; the final answer is spoken.
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                BackendEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "64");
        assert!(events.contains(&BackendEvent::ToolUse { name: "Note".into(), summary: "I’ll run the command now.".into() }));
        assert!(events.contains(&BackendEvent::ToolUse { name: "Bash".into(), summary: "ls /tmp | wc -l".into() }));
        assert!(events.contains(&BackendEvent::ToolResult { is_error: false }));
        assert!(matches!(events.last(), Some(BackendEvent::Done { .. })));
        assert_eq!(requests.len(), 1);
        match &requests[0] {
            CodexRequest::Approval { tool, input, method, .. } => {
                assert_eq!(method, "item/commandExecution/requestApproval");
                assert_eq!(tool, "Bash");
                assert_eq!(input["command"], "ls /tmp | wc -l");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(p.turn_id.is_some());
    }
}
