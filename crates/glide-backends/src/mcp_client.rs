//! Minimal MCP client (Streamable HTTP) so Glide's own agent loop can use Glide's
//! MCP tools (screen control, confirm, say) exactly like Claude Code and Codex do.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

const PROTOCOL: &str = "2025-06-18";

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Image { data: String, mime: String },
}

#[derive(Debug, Clone)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

pub struct McpClient {
    http: reqwest::Client,
    url: String,
    token: String,
    session: Option<String>,
    next_id: u64,
}

impl McpClient {
    pub async fn connect(url: &str, token: &str) -> Result<McpClient> {
        let mut c = McpClient { http: reqwest::Client::new(), url: url.into(), token: token.into(), session: None, next_id: 1 };
        c.request("initialize", json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "glide-agent", "version": env!("CARGO_PKG_VERSION")},
        }))
        .await
        .context("connecting to Glide's tool server")?;
        c.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
        Ok(c)
    }

    pub async fn list_tools(&mut self) -> Result<Vec<McpTool>> {
        let r = self.request("tools/list", json!({})).await?;
        Ok(r["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let mut schema = t["inputSchema"].clone();
                if let Some(o) = schema.as_object_mut() {
                    // Some OpenAI-compatible servers reject these keys.
                    o.remove("$schema");
                    o.remove("title");
                }
                McpTool {
                    name: t["name"].as_str().unwrap_or_default().to_string(),
                    description: t["description"].as_str().unwrap_or_default().to_string(),
                    schema,
                }
            })
            .collect())
    }

    /// Returns the tool's content and whether it is an error.
    pub async fn call(&mut self, name: &str, args: &Value) -> Result<(Vec<Part>, bool)> {
        let args = if args.is_object() { args.clone() } else { json!({}) };
        let r = self.request("tools/call", json!({"name": name, "arguments": args})).await?;
        let parts = r["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| match c["type"].as_str()? {
                "text" => Some(Part::Text(c["text"].as_str()?.to_string())),
                "image" => Some(Part::Image {
                    data: c["data"].as_str()?.to_string(),
                    mime: c["mimeType"].as_str().unwrap_or("image/png").to_string(),
                }),
                _ => None,
            })
            .collect();
        Ok((parts, r["isError"].as_bool().unwrap_or(false)))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let v = self.post(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        let v = v.ok_or_else(|| anyhow!("no reply to {method}"))?;
        if let Some(e) = v.get("error") {
            bail!("{method}: {}", e["message"].as_str().unwrap_or("error"));
        }
        Ok(v["result"].clone())
    }

    /// POSTs one message; returns the JSON-RPC response (from JSON or SSE), if any.
    async fn post(&mut self, body: Value) -> Result<Option<Value>> {
        let mut req = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", PROTOCOL)
            .json(&body);
        if let Some(s) = &self.session {
            req = req.header("mcp-session-id", s);
        }
        let resp = req.send().await?;
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|h| h.to_str().ok()) {
            self.session = Some(s.to_string());
        }
        let status = resp.status();
        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|c| c.starts_with("text/event-stream"));
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("tool server returned {status}: {}", text.chars().take(200).collect::<String>());
        }
        let want = body.get("id").cloned();
        if want.is_none() {
            return Ok(None);
        }
        if !is_sse {
            return Ok(serde_json::from_str(&text).ok());
        }
        Ok(text
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .find(|v| v.get("id") == want.as_ref()))
    }
}
