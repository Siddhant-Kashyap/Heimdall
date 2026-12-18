//! Glide's MCP server: tools every backend can call (approval, confirm, say).
//! Served over Streamable HTTP on 127.0.0.1 with a random bearer token.

use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::rules::{Decision, Rules};

/// What the MCP tools need from the app.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// Ask the user a yes/no question (spoken + shown). Returns true for yes.
    async fn confirm(&self, question: String) -> bool;
    /// Say a short status line out loud.
    fn say(&self, text: String);
    /// Record an action in the audit log.
    fn log_action(&self, entry: Value);
}

#[derive(Clone)]
pub struct GlideTools {
    host: Arc<dyn Host>,
    rules: Arc<Rules>,
    tool_router: ToolRouter<GlideTools>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApproveArgs {
    /// Name of the tool the agent wants to use.
    pub tool_name: String,
    /// The tool's input.
    #[serde(default)]
    pub input: Value,
    #[serde(default)]
    pub tool_use_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConfirmArgs {
    /// A short yes/no question for the user, e.g. "Send this email to Rahul?"
    pub question: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SayArgs {
    /// One short sentence to speak to the user.
    pub text: String,
}

/// The one approval path for every backend: rules first, then ask the user when needed.
/// Logs the outcome. Returns (allowed, why).
pub async fn decide(rules: &Rules, host: &dyn Host, tool: &str, input: &Value) -> (bool, String) {
    let decision = rules.classify(tool, input);
    let (allowed, why) = match &decision {
        Decision::Allow => (true, "rule".to_string()),
        Decision::Ask(reason) => {
            let yes = host.confirm(format!("Should I {reason}?")).await;
            (yes, if yes { "user said yes".into() } else { "user said no".into() })
        }
        Decision::Deny(reason) => (false, reason.clone()),
    };
    host.log_action(json!({
        "tool": tool,
        "input": input,
        "decision": format!("{decision:?}"),
        "allowed": allowed,
        "why": why,
    }));
    (allowed, why)
}

#[tool_router(router = tool_router)]
impl GlideTools {
    pub fn new(host: Arc<dyn Host>, rules: Arc<Rules>) -> Self {
        Self { host, rules, tool_router: Self::tool_router() }
    }

    /// Decides one permission request. Returns the Claude Code permission-prompt JSON.
    pub async fn decide(&self, a: &ApproveArgs) -> Value {
        let (allowed, why) = decide(&self.rules, self.host.as_ref(), &a.tool_name, &a.input).await;
        if allowed {
            json!({"behavior": "allow", "updatedInput": a.input})
        } else {
            json!({
                "behavior": "deny",
                "message": format!("Not allowed ({why}). Do not retry this action; briefly tell the user it was not done.")
            })
        }
    }

    #[tool(
        name = "approve",
        description = "Permission check for the agent's own tools. Called automatically; do not call directly."
    )]
    async fn approve(&self, Parameters(a): Parameters<ApproveArgs>) -> String {
        self.decide(&a).await.to_string()
    }

    #[tool(
        name = "confirm",
        description = "Ask the user a yes/no question out loud and wait for the answer. Use before anything that cannot be undone (sending messages, purchases, deleting). Returns \"yes\" or \"no\"."
    )]
    async fn confirm(&self, Parameters(a): Parameters<ConfirmArgs>) -> String {
        let yes = self.host.confirm(a.question.clone()).await;
        self.host.log_action(json!({"tool": "confirm", "question": a.question, "answer": yes}));
        if yes { "yes" } else { "no" }.to_string()
    }

    #[tool(
        name = "say",
        description = "Speak one short status sentence to the user while you keep working on a long task."
    )]
    async fn say(&self, Parameters(a): Parameters<SayArgs>) -> String {
        self.host.say(a.text);
        "ok".to_string()
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GlideTools {}

/// A running MCP server.
pub struct McpServer {
    pub url: String,
    pub token: String,
    cancel: CancellationToken,
}

impl McpServer {
    /// Claude Code `--mcp-config` JSON for this server.
    pub fn claude_config(&self) -> Value {
        json!({"mcpServers": {"glide": {
            "type": "http",
            "url": self.url,
            "headers": {"Authorization": format!("Bearer {}", self.token)}
        }}})
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub async fn start(host: Arc<dyn Host>, rules: Rules) -> Result<McpServer> {
    let token = random_token()?;
    let cancel = CancellationToken::new();
    let rules = Arc::new(rules);
    let service = StreamableHttpService::new(
        move || Ok(GlideTools::new(host.clone(), rules.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(cancel.child_token()),
    );
    let expected = format!("Bearer {token}");
    let router = axum::Router::new()
        .route_service("/mcp", service)
        .layer(axum::middleware::from_fn(move |req: Request, next: Next| {
            let ok = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v == expected);
            async move {
                if ok {
                    next.run(req).await
                } else {
                    Response::builder().status(StatusCode::UNAUTHORIZED).body(axum::body::Body::empty()).unwrap()
                }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.context("binding MCP server")?;
    let addr = listener.local_addr()?;
    let ct = cancel.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { ct.cancelled_owned().await })
            .await;
    });
    tracing::info!("glide tools listening on {addr}");
    Ok(McpServer { url: format!("http://{addr}/mcp"), token, cancel })
}

fn random_token() -> Result<String> {
    use std::io::Read;
    let mut buf = [0u8; 24];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeHost {
        answer: bool,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Host for FakeHost {
        async fn confirm(&self, q: String) -> bool {
            self.asked.lock().unwrap().push(q);
            self.answer
        }
        fn say(&self, _: String) {}
        fn log_action(&self, _: Value) {}
    }

    fn tools(answer: bool) -> (GlideTools, Arc<FakeHost>) {
        let host = Arc::new(FakeHost { answer, asked: Mutex::new(vec![]) });
        (GlideTools::new(host.clone(), Arc::new(Rules::new("/home/u"))), host)
    }

    fn args(tool: &str, input: Value) -> ApproveArgs {
        ApproveArgs { tool_name: tool.into(), input, tool_use_id: None }
    }

    #[tokio::test]
    async fn safe_is_allowed_without_asking() {
        let (t, h) = tools(false);
        let v = t.decide(&args("Bash", json!({"command": "ls"}))).await;
        assert_eq!(v["behavior"], "allow");
        assert_eq!(v["updatedInput"]["command"], "ls");
        assert!(h.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn risky_asks_and_follows_answer() {
        let (t, h) = tools(true);
        let v = t.decide(&args("Bash", json!({"command": "rm /home/u/a.txt"}))).await;
        assert_eq!(v["behavior"], "allow");
        assert_eq!(h.asked.lock().unwrap()[0], "Should I delete a.txt?");
        let (t, _) = tools(false);
        let v = t.decide(&args("Bash", json!({"command": "rm /home/u/a.txt"}))).await;
        assert_eq!(v["behavior"], "deny");
    }
}
