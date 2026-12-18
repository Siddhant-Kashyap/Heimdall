//! Glide's own agent loop for models reached over HTTP: any OpenAI-compatible
//! endpoint (OpenAI, OpenRouter, Groq, Ollama, LM Studio, llama.cpp) or Anthropic.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::{api_tools, summarize_tool, Approver, Backend, BackendEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKind {
    OpenAi,
    Anthropic,
}

#[derive(Clone)]
pub struct ApiConfig {
    pub kind: ApiKind,
    /// e.g. `http://localhost:11434/v1` (OpenAI-style) or `https://api.anthropic.com`.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub system_prompt: String,
    pub home: PathBuf,
    pub max_steps: usize,
}

pub struct ApiLoop {
    cfg: ApiConfig,
    approver: Arc<dyn Approver>,
    http: reqwest::Client,
    history: Vec<Value>,
}

/// One model reply: text plus tool calls (id, name, args).
#[derive(Debug, Default)]
struct Reply {
    text: String,
    calls: Vec<(String, String, Value)>,
}

impl ApiLoop {
    pub fn new(cfg: ApiConfig, approver: Arc<dyn Approver>) -> Self {
        Self { cfg, approver, http: reqwest::Client::new(), history: Vec::new() }
    }

    fn request_body(&self) -> Value {
        let specs = api_tools::specs();
        match self.cfg.kind {
            ApiKind::OpenAi => {
                let mut messages = vec![json!({"role": "system", "content": self.cfg.system_prompt})];
                messages.extend(self.history.iter().cloned());
                json!({
                    "model": self.cfg.model,
                    "stream": true,
                    "messages": messages,
                    "tools": specs.iter().map(|t| json!({"type": "function", "function": {
                        "name": t.name, "description": t.description, "parameters": t.parameters}})).collect::<Vec<_>>(),
                })
            }
            ApiKind::Anthropic => json!({
                "model": self.cfg.model,
                "max_tokens": 1024,
                "stream": true,
                "system": self.cfg.system_prompt,
                "messages": self.history,
                "tools": specs.iter().map(|t| json!({
                    "name": t.name, "description": t.description, "input_schema": t.parameters})).collect::<Vec<_>>(),
            }),
        }
    }

    async fn complete(&self, tx: &UnboundedSender<BackendEvent>) -> Result<Reply> {
        let base = self.cfg.base_url.trim_end_matches('/');
        let mut req = match self.cfg.kind {
            ApiKind::OpenAi => self.http.post(format!("{base}/chat/completions")),
            ApiKind::Anthropic => self
                .http
                .post(format!("{base}/v1/messages"))
                .header("anthropic-version", "2023-06-01"),
        };
        if let Some(key) = &self.cfg.api_key {
            req = match self.cfg.kind {
                ApiKind::OpenAi => req.bearer_auth(key),
                ApiKind::Anthropic => req.header("x-api-key", key),
            };
        }
        let resp = req.json(&self.request_body()).send().await.map_err(|e| anyhow!("could not reach {base}: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("{status}: {}", body.chars().take(300).collect::<String>()));
        }
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut acc = Accumulator::default();
        while let Some(chunk) = stream.next().await {
            buf.push_str(&String::from_utf8_lossy(&chunk?));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim_end_matches('\r').to_string();
                buf.drain(..=nl);
                let Some(data) = line.strip_prefix("data:") else { continue };
                let data = data.trim();
                if data == "[DONE]" || data.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                if let Some(text) = acc.feed(self.cfg.kind, &v)? {
                    let _ = tx.send(BackendEvent::TextDelta { text });
                }
            }
        }
        Ok(acc.finish())
    }

    fn push_assistant(&mut self, r: &Reply) {
        match self.cfg.kind {
            ApiKind::OpenAi => {
                let mut m = json!({"role": "assistant", "content": if r.text.is_empty() { Value::Null } else { json!(r.text) }});
                if !r.calls.is_empty() {
                    m["tool_calls"] = json!(r.calls.iter().map(|(id, name, args)| json!({
                        "id": id, "type": "function", "function": {"name": name, "arguments": args.to_string()}})).collect::<Vec<_>>());
                }
                self.history.push(m);
            }
            ApiKind::Anthropic => {
                let mut content = vec![];
                if !r.text.is_empty() {
                    content.push(json!({"type": "text", "text": r.text}));
                }
                for (id, name, args) in &r.calls {
                    content.push(json!({"type": "tool_use", "id": id, "name": name, "input": args}));
                }
                self.history.push(json!({"role": "assistant", "content": content}));
            }
        }
    }

    fn push_results(&mut self, results: Vec<(String, String, bool)>) {
        match self.cfg.kind {
            ApiKind::OpenAi => {
                for (id, out, _) in results {
                    self.history.push(json!({"role": "tool", "tool_call_id": id, "content": out}));
                }
            }
            ApiKind::Anthropic => {
                let content: Vec<Value> = results
                    .into_iter()
                    .map(|(id, out, err)| json!({"type": "tool_result", "tool_use_id": id, "content": out, "is_error": err}))
                    .collect();
                self.history.push(json!({"role": "user", "content": content}));
            }
        }
    }

    async fn run_turn(&mut self, tx: &UnboundedSender<BackendEvent>) -> Result<()> {
        for _ in 0..self.cfg.max_steps {
            let reply = self.complete(tx).await?;
            self.push_assistant(&reply);
            if reply.calls.is_empty() {
                return Ok(());
            }
            let mut results = vec![];
            for (id, name, args) in &reply.calls {
                let rule_name = if name == "run_shell" { "Bash" } else { name.as_str() };
                let field = if name == "run_shell" { json!({"command": args["command"]}) } else { json!({"file_path": args["path"]}) };
                let _ = tx.send(BackendEvent::ToolUse { name: rule_name.to_string(), summary: summarize_tool(rule_name, &field) });
                let (out, err) = api_tools::run(name, args, self.approver.as_ref(), &self.cfg.home).await;
                let _ = tx.send(BackendEvent::ToolResult { is_error: err });
                results.push((id.clone(), out, err));
            }
            self.push_results(results);
        }
        Err(anyhow!("stopped after {} steps", self.cfg.max_steps))
    }
}

/// Builds a [`Reply`] from streamed chunks.
#[derive(Default)]
struct Accumulator {
    text: String,
    /// index → (id, name, args json text)
    calls: std::collections::BTreeMap<u64, (String, String, String)>,
}

impl Accumulator {
    /// Feeds one streamed JSON chunk; returns new text to show.
    fn feed(&mut self, kind: ApiKind, v: &Value) -> Result<Option<String>> {
        match kind {
            ApiKind::OpenAi => {
                if let Some(e) = v.get("error") {
                    return Err(anyhow!("{}", e["message"].as_str().unwrap_or("model error")));
                }
                let delta = &v["choices"][0]["delta"];
                for tc in delta["tool_calls"].as_array().into_iter().flatten() {
                    let idx = tc["index"].as_u64().unwrap_or(0);
                    let e = self.calls.entry(idx).or_default();
                    if let Some(id) = tc["id"].as_str() {
                        e.0 = id.to_string();
                    }
                    if let Some(n) = tc.pointer("/function/name").and_then(Value::as_str) {
                        e.1.push_str(n);
                    }
                    if let Some(a) = tc.pointer("/function/arguments").and_then(Value::as_str) {
                        e.2.push_str(a);
                    }
                }
                Ok(delta["content"].as_str().filter(|s| !s.is_empty()).map(|s| {
                    self.text.push_str(s);
                    s.to_string()
                }))
            }
            ApiKind::Anthropic => match v["type"].as_str() {
                Some("content_block_start") if v["content_block"]["type"] == "tool_use" => {
                    let idx = v["index"].as_u64().unwrap_or(0);
                    let b = &v["content_block"];
                    self.calls.insert(idx, (b["id"].as_str().unwrap_or("").into(), b["name"].as_str().unwrap_or("").into(), String::new()));
                    Ok(None)
                }
                Some("content_block_delta") => {
                    let d = &v["delta"];
                    match d["type"].as_str() {
                        Some("text_delta") => {
                            let t = d["text"].as_str().unwrap_or("").to_string();
                            self.text.push_str(&t);
                            Ok(Some(t).filter(|t| !t.is_empty()))
                        }
                        Some("input_json_delta") => {
                            let idx = v["index"].as_u64().unwrap_or(0);
                            if let Some(e) = self.calls.get_mut(&idx) {
                                e.2.push_str(d["partial_json"].as_str().unwrap_or(""));
                            }
                            Ok(None)
                        }
                        _ => Ok(None),
                    }
                }
                Some("error") => Err(anyhow!("{}", v["error"]["message"].as_str().unwrap_or("model error"))),
                _ => Ok(None),
            },
        }
    }

    fn finish(self) -> Reply {
        let calls = self
            .calls
            .into_values()
            .enumerate()
            .map(|(i, (id, name, args))| {
                let id = if id.is_empty() { format!("call_{i}") } else { id };
                let args = serde_json::from_str(if args.trim().is_empty() { "{}" } else { &args }).unwrap_or(json!({}));
                (id, name, args)
            })
            .collect();
        Reply { text: self.text, calls }
    }
}

#[async_trait]
impl Backend for ApiLoop {
    fn name(&self) -> &'static str {
        "api"
    }

    async fn ensure_ready(&mut self) -> Result<()> {
        Ok(())
    }

    async fn send(&mut self, text: &str, tx: UnboundedSender<BackendEvent>, cancel: CancellationToken) -> Result<()> {
        self.history.push(match self.cfg.kind {
            ApiKind::OpenAi | ApiKind::Anthropic => json!({"role": "user", "content": text}),
        });
        // Everything from the user's message on is rolled back if the turn does not finish.
        let len_before = self.history.len() - 1;
        let outcome = tokio::select! {
            _ = cancel.cancelled() => None,
            r = self.run_turn(&tx) => Some(r),
        };
        match outcome {
            None => {
                // Drop a half-finished exchange so the history stays valid for the next turn.
                self.history.truncate(len_before);
                let _ = tx.send(BackendEvent::Cancelled);
                Ok(())
            }
            Some(Ok(())) => {
                let _ = tx.send(BackendEvent::Done { session_id: None, cost_usd: None, duration_ms: None });
                Ok(())
            }
            Some(Err(e)) => {
                self.history.truncate(len_before);
                let _ = tx.send(BackendEvent::Error { message: format!("{e:#}") });
                Err(e)
            }
        }
    }

    async fn reset(&mut self) -> Result<()> {
        self.history.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Yes;
    #[async_trait]
    impl Approver for Yes {
        async fn approve(&self, _: &str, _: &Value) -> bool {
            true
        }
    }

    /// Serves scripted SSE bodies, one per request, and records request bodies.
    async fn mock(path: &'static str, bodies: Vec<String>) -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let n = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(bodies);
        let (s2, n2, b2) = (seen.clone(), n.clone(), bodies.clone());
        let app = axum::Router::new().route(
            path,
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let (s, n, b) = (s2.clone(), n2.clone(), b2.clone());
                async move {
                    s.lock().unwrap().push(body);
                    let i = n.fetch_add(1, Ordering::SeqCst).min(b.len() - 1);
                    ([("content-type", "text/event-stream")], b[i].clone()).into_response()
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (format!("http://{addr}"), seen)
    }

    fn sse(chunks: &[Value]) -> String {
        chunks.iter().map(|c| format!("data: {c}\n\n")).collect::<String>() + "data: [DONE]\n\n"
    }

    async fn run(kind: ApiKind, base: String) -> (Vec<BackendEvent>, ApiLoop) {
        let mut l = ApiLoop::new(
            ApiConfig {
                kind,
                base_url: base,
                model: "m".into(),
                api_key: Some("k".into()),
                system_prompt: "sys".into(),
                home: std::env::temp_dir(),
                max_steps: 5,
            },
            Arc::new(Yes),
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        l.send("say hi via shell", tx, CancellationToken::new()).await.unwrap();
        let mut evs = vec![];
        while let Some(e) = rx.recv().await {
            evs.push(e);
        }
        (evs, l)
    }

    fn text(evs: &[BackendEvent]) -> String {
        evs.iter().filter_map(|e| if let BackendEvent::TextDelta { text } = e { Some(text.as_str()) } else { None }).collect()
    }

    #[tokio::test]
    async fn openai_tool_round_trip() {
        let first = sse(&[
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "run_shell", "arguments": "{\"comm"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "and\": \"echo hi\"}"}}]}}]}),
        ]);
        let second = sse(&[json!({"choices": [{"delta": {"content": "The shell "}}]}), json!({"choices": [{"delta": {"content": "said hi."}}]})]);
        let (base, seen) = mock("/v1/chat/completions", vec![first, second]).await;
        let (evs, l) = run(ApiKind::OpenAi, format!("{base}/v1")).await;
        assert!(evs.contains(&BackendEvent::ToolUse { name: "Bash".into(), summary: "echo hi".into() }));
        assert!(evs.contains(&BackendEvent::ToolResult { is_error: false }));
        assert_eq!(text(&evs), "The shell said hi.");
        assert!(matches!(evs.last(), Some(BackendEvent::Done { .. })));
        let reqs = seen.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        let tool_msg = reqs[1]["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap().clone();
        assert_eq!(tool_msg["tool_call_id"], "c1");
        assert_eq!(tool_msg["content"].as_str().unwrap().trim(), "hi");
        assert_eq!(l.history.len(), 4); // user, assistant(tool), tool, assistant(text)
    }

    #[tokio::test]
    async fn anthropic_tool_round_trip() {
        let first = sse(&[
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t1", "name": "run_shell"}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"echo hi\"}"}}),
            json!({"type": "message_stop"}),
        ]);
        let second = sse(&[
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "It said hi."}}),
        ]);
        let (base, seen) = mock("/v1/messages", vec![first, second]).await;
        let (evs, _) = run(ApiKind::Anthropic, base).await;
        assert_eq!(text(&evs), "It said hi.");
        assert!(evs.contains(&BackendEvent::ToolResult { is_error: false }));
        let reqs = seen.lock().unwrap();
        let last_user = reqs[1]["messages"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(last_user["content"][0]["type"], "tool_result");
        assert_eq!(last_user["content"][0]["tool_use_id"], "t1");
    }

    #[tokio::test]
    async fn http_error_is_reported_and_history_rolled_back() {
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "bad key") }),
        );
        let lst = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = lst.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(lst, app).await.unwrap() });
        let mut l = ApiLoop::new(
            ApiConfig { kind: ApiKind::OpenAi, base_url: format!("http://{addr}/v1"), model: "m".into(), api_key: None,
                system_prompt: "s".into(), home: std::env::temp_dir(), max_steps: 3 },
            Arc::new(Yes),
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(l.send("hi", tx, CancellationToken::new()).await.is_err());
        let ev = rx.recv().await.unwrap();
        assert!(matches!(&ev, BackendEvent::Error { message } if message.contains("401")), "{ev:?}");
        assert_eq!(l.history.len(), 0);
    }
}
