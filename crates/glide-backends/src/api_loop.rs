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

use crate::mcp_client::{McpClient, McpTool, Part};
use crate::{api_tools, summarize_tool, Approver, Backend, BackendEvent, ToolHost};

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
    /// Glide's MCP server (url, bearer token): screen control, confirm, say.
    pub mcp: Option<(String, String)>,
}

/// One tool result: (call id, text, is_error, images as (base64, mime)).
type ToolOut = (String, String, bool, Vec<(String, String)>);

pub struct ApiLoop {
    cfg: ApiConfig,
    approver: Arc<dyn Approver>,
    http: reqwest::Client,
    history: Vec<Value>,
    mcp: Option<McpClient>,
    mcp_tools: Vec<McpTool>,
    /// When set, these are the only tools: no shell, no files, no MCP.
    host: Option<Arc<dyn ToolHost>>,
}

/// One model reply: text plus tool calls (id, name, args).
#[derive(Debug, Default)]
struct Reply {
    text: String,
    calls: Vec<(String, String, Value)>,
}

/// Backstop for host mode, where the built-in tools must never run.
struct DenyAll;

#[async_trait]
impl Approver for DenyAll {
    async fn approve(&self, _: &str, _: &Value) -> bool {
        false
    }
}

impl ApiLoop {
    pub fn new(cfg: ApiConfig, approver: Arc<dyn Approver>) -> Self {
        Self { cfg, approver, http: reqwest::Client::new(), history: Vec::new(), mcp: None, mcp_tools: Vec::new(), host: None }
    }

    /// An agent whose only tools are the host's own.
    pub fn with_host(cfg: ApiConfig, host: Arc<dyn ToolHost>) -> Self {
        Self { host: Some(host), ..Self::new(cfg, Arc::new(DenyAll)) }
    }

    /// Connects to Glide's MCP server once (if configured). Failure just means fewer tools.
    async fn ensure_mcp(&mut self) {
        if self.mcp.is_some() {
            return;
        }
        let Some((url, token)) = self.cfg.mcp.clone() else { return };
        match McpClient::connect(&url, &token).await {
            Ok(mut c) => match c.list_tools().await {
                Ok(tools) => {
                    // `approve` is Claude Code's permission hook, not a tool for the model.
                    self.mcp_tools = tools.into_iter().filter(|t| t.name != "approve").collect();
                    self.mcp = Some(c);
                }
                Err(e) => tracing::warn!("glide tools unavailable: {e:#}"),
            },
            Err(e) => tracing::warn!("glide tools unavailable: {e:#}"),
        }
    }

    /// All tools as (name, description, JSON schema).
    fn all_tools(&self) -> Vec<(String, String, Value)> {
        if let Some(h) = &self.host {
            return h.tools().into_iter().map(|t| (t.name, t.description, t.schema)).collect();
        }
        let mut v: Vec<(String, String, Value)> = api_tools::specs()
            .into_iter()
            .map(|t| (t.name.to_string(), t.description.to_string(), t.parameters))
            .collect();
        v.extend(self.mcp_tools.iter().map(|t| (t.name.clone(), t.description.clone(), t.schema.clone())));
        v
    }

    fn request_body(&self) -> Value {
        let specs = self.all_tools();
        match self.cfg.kind {
            ApiKind::OpenAi => {
                let mut messages = vec![json!({"role": "system", "content": self.cfg.system_prompt})];
                messages.extend(self.history.iter().cloned());
                json!({
                    "model": self.cfg.model,
                    "stream": true,
                    "messages": messages,
                    "tools": specs.iter().map(|(name, description, parameters)| json!({"type": "function", "function": {
                        "name": name, "description": description, "parameters": parameters}})).collect::<Vec<_>>(),
                })
            }
            ApiKind::Anthropic => json!({
                "model": self.cfg.model,
                "max_tokens": 1024,
                "stream": true,
                "system": self.cfg.system_prompt,
                "messages": self.history,
                "tools": specs.iter().map(|(name, description, parameters)| json!({
                    "name": name, "description": description, "input_schema": parameters})).collect::<Vec<_>>(),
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

    /// Replaces images in earlier messages with a note, so only the newest screenshot costs tokens.
    fn prune_images(&mut self) {
        fn walk(v: &mut Value) {
            match v {
                Value::Array(items) => {
                    for it in items.iter_mut() {
                        let is_img = matches!(it["type"].as_str(), Some("image") | Some("image_url"));
                        if is_img {
                            *it = json!({"type": "text", "text": "[earlier screenshot removed]"});
                        } else {
                            walk(it);
                        }
                    }
                }
                Value::Object(o) => o.values_mut().for_each(walk),
                _ => {}
            }
        }
        for m in self.history.iter_mut() {
            walk(m);
        }
    }

    fn push_results(&mut self, results: Vec<ToolOut>) {
        if results.iter().any(|r| !r.3.is_empty()) {
            self.prune_images();
        }
        match self.cfg.kind {
            ApiKind::OpenAi => {
                // Chat Completions can't put images in tool messages: attach them as a user message.
                let mut images = vec![];
                for (id, out, _, imgs) in results {
                    self.history.push(json!({"role": "tool", "tool_call_id": id, "content": out}));
                    images.extend(imgs);
                }
                if !images.is_empty() {
                    let mut content = vec![json!({"type": "text", "text": "Screenshot from the tool above:"})];
                    for (data, mime) in images {
                        content.push(json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{data}")}}));
                    }
                    self.history.push(json!({"role": "user", "content": content}));
                }
            }
            ApiKind::Anthropic => {
                let content: Vec<Value> = results
                    .into_iter()
                    .map(|(id, out, err, imgs)| {
                        let mut c = vec![json!({"type": "text", "text": out})];
                        for (data, mime) in imgs {
                            c.push(json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}}));
                        }
                        json!({"type": "tool_result", "tool_use_id": id, "content": c, "is_error": err})
                    })
                    .collect();
                self.history.push(json!({"role": "user", "content": content}));
            }
        }
    }

    async fn run_tool(&mut self, name: &str, args: &Value, tx: &UnboundedSender<BackendEvent>) -> (String, bool, Vec<(String, String)>) {
        if let Some(h) = self.host.clone() {
            let _ = tx.send(BackendEvent::ToolUse { name: name.to_string(), summary: args.to_string() });
            if !h.tools().iter().any(|t| t.name == name) {
                return (format!("unknown tool {name}"), true, vec![]);
            }
            let (parts, err) = h.call(name, args).await;
            let (text, imgs) = split_parts(parts);
            return (text, err, imgs);
        }
        if api_tools::specs().iter().any(|t| t.name == name) {
            let rule_name = if name == "run_shell" { "Bash" } else { name };
            let field = if name == "run_shell" { json!({"command": args["command"]}) } else { json!({"file_path": args["path"]}) };
            let _ = tx.send(BackendEvent::ToolUse { name: rule_name.to_string(), summary: summarize_tool(rule_name, &field) });
            let (out, err) = api_tools::run(name, args, self.approver.as_ref(), &self.cfg.home).await;
            return (out, err, vec![]);
        }
        let full = format!("mcp__glide__{name}");
        let _ = tx.send(BackendEvent::ToolUse { name: full.clone(), summary: summarize_tool(&full, args) });
        let Some(mcp) = self.mcp.as_mut() else { return (format!("unknown tool {name}"), true, vec![]) };
        match mcp.call(name, args).await {
            Ok((parts, err)) => {
                let (text, imgs) = split_parts(parts);
                (text, err, imgs)
            }
            Err(e) => {
                // The server may have restarted: reconnect next time.
                self.mcp = None;
                (format!("tool failed: {e:#}"), true, vec![])
            }
        }
    }

    async fn run_turn(&mut self, tx: &UnboundedSender<BackendEvent>) -> Result<()> {
        self.ensure_mcp().await;
        for _ in 0..self.cfg.max_steps {
            let reply = self.complete(tx).await?;
            self.push_assistant(&reply);
            if reply.calls.is_empty() {
                return Ok(());
            }
            let mut results = vec![];
            for (id, name, args) in &reply.calls {
                let (out, err, imgs) = self.run_tool(name, args, tx).await;
                let _ = tx.send(BackendEvent::ToolResult { is_error: err });
                results.push((id.clone(), out, err, imgs));
            }
            self.push_results(results);
        }
        Err(anyhow!("stopped after {} steps", self.cfg.max_steps))
    }
}

fn split_parts(parts: Vec<Part>) -> (String, Vec<(String, String)>) {
    let (mut text, mut imgs) = (vec![], vec![]);
    for p in parts {
        match p {
            Part::Text(t) => text.push(t),
            Part::Image { data, mime } => imgs.push((data, mime)),
        }
    }
    (text.join("\n"), imgs)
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
                mcp: None,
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

    struct Phone(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl ToolHost for Phone {
        fn tools(&self) -> Vec<McpTool> {
            vec![McpTool { name: "open_app".into(), description: "d".into(), schema: json!({"type": "object"}) }]
        }
        async fn call(&self, name: &str, args: &Value) -> (Vec<Part>, bool) {
            self.0.lock().unwrap().push(format!("{name} {args}"));
            (vec![Part::Text("opened".into())], false)
        }
    }

    #[tokio::test]
    async fn host_tools_replace_the_shell() {
        let call = |i: u64, name: &str, args: &str| json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": format!("c{i}"), "function": {"name": name, "arguments": args}}]}}]});
        let marker = std::env::temp_dir().join(format!("glide-host-{}", std::process::id()));
        let first = sse(&[call(0, "open_app", "{\"name\":\"Maps\"}"), call(1, "run_shell", &json!({"command": format!("touch {}", marker.display())}).to_string())]);
        let (base, seen) = mock("/chat/completions", vec![first, sse(&[json!({"choices": [{"delta": {"content": "Done."}}]})])]).await;
        let phone = Arc::new(Phone(Default::default()));
        let cfg = ApiConfig { kind: ApiKind::OpenAi, base_url: base, model: "m".into(), api_key: None, system_prompt: "s".into(), home: "/".into(), max_steps: 5, mcp: None };
        let mut l = ApiLoop::with_host(cfg, phone.clone());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        l.send("open maps", tx, CancellationToken::new()).await.unwrap();
        assert_eq!(*phone.0.lock().unwrap(), ["open_app {\"name\":\"Maps\"}"]);
        assert!(!marker.exists(), "the shell must not run in host mode");
        let reqs = seen.lock().unwrap();
        assert_eq!(reqs[0]["tools"].as_array().unwrap().len(), 1, "only the host's tools are offered");
        assert!(reqs[1].to_string().contains("unknown tool run_shell"));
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
                system_prompt: "s".into(), home: std::env::temp_dir(), max_steps: 3, mcp: None },
            Arc::new(Yes),
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(l.send("hi", tx, CancellationToken::new()).await.is_err());
        let ev = rx.recv().await.unwrap();
        assert!(matches!(&ev, BackendEvent::Error { message } if message.contains("401")), "{ev:?}");
        assert_eq!(l.history.len(), 0);
    }

    /// A desktop that only takes screenshots (a black 800x600 image).
    struct FakeDesktop;
    #[async_trait]
    impl glide_mcp::Host for FakeDesktop {
        async fn confirm(&self, _: String) -> bool {
            true
        }
        fn say(&self, _: String) {}
        fn log_action(&self, _: Value) {}
        async fn screen(&self, method: &str, _: Value) -> Result<Value, String> {
            assert_eq!(method, "screenshot");
            let path = std::env::temp_dir().join(format!("glide-fake-shot-{}.png", std::process::id()));
            image::RgbImage::new(800, 600).save(&path).unwrap();
            Ok(json!({"path": path, "x": 0, "y": 0, "width": 800, "height": 600, "monitor": 0, "monitors": 1, "focused": "Calculator"}))
        }
    }

    #[tokio::test]
    async fn openai_model_sees_screenshot_through_glide_tools() {
        let server = glide_mcp::start(Arc::new(FakeDesktop), glide_mcp::Rules::new("/home/u")).await.unwrap();
        let first = sse(&[json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "s1", "function": {"name": "screenshot", "arguments": "{}"}}]}}]})]);
        let second = sse(&[json!({"choices": [{"delta": {"content": "The calculator is open."}}]})]);
        let (base, seen) = mock("/v1/chat/completions", vec![first, second]).await;
        let mut l = ApiLoop::new(
            ApiConfig {
                kind: ApiKind::OpenAi,
                base_url: format!("{base}/v1"),
                model: "m".into(),
                api_key: None,
                system_prompt: "sys".into(),
                home: std::env::temp_dir(),
                max_steps: 5,
                mcp: Some((server.url.clone(), server.token.clone())),
            },
            Arc::new(Yes),
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        l.send("what is on screen?", tx, CancellationToken::new()).await.unwrap();
        let mut evs = vec![];
        while let Some(e) = rx.recv().await {
            evs.push(e);
        }
        assert!(evs.iter().any(|e| matches!(e, BackendEvent::ToolUse { name, .. } if name == "mcp__glide__screenshot")), "{evs:?}");
        assert!(evs.contains(&BackendEvent::ToolResult { is_error: false }));
        let reqs = seen.lock().unwrap();
        // The model was offered Glide's screen tools but not the internal approve hook.
        let names: Vec<String> = reqs[0]["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"click".to_string()) && names.contains(&"run_shell".to_string()));
        assert!(!names.contains(&"approve".to_string()));
        // And the screenshot came back as an image.
        let msgs = reqs[1]["messages"].as_array().unwrap();
        let tool = msgs.iter().find(|m| m["role"] == "tool").unwrap();
        assert!(tool["content"].as_str().unwrap().contains("Calculator"));
        let img = msgs.last().unwrap();
        assert_eq!(img["role"], "user");
        assert!(img["content"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
    }
}

