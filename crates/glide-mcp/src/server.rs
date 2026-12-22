//! Glide's MCP server: tools every backend can call (approval, confirm, say).
//! Served over Streamable HTTP on 127.0.0.1 with a random bearer token.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use rmcp::handler::server::router::tool::{ToolRoute, ToolRouter};
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use rmcp::model::{CallToolResult, ContentBlock};

use crate::rules::{Decision, Rules};
use crate::screen::*;

/// A tool that is carried out somewhere else, such as on a paired phone.
#[derive(Debug, Clone)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// What a remote tool gives back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteReply {
    pub text: String,
    /// A JPEG picture, in base64.
    pub image: Option<String>,
}

/// What the MCP tools need from the app.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// Ask the user a yes/no question (spoken + shown). Returns true for yes.
    async fn confirm(&self, question: String) -> bool;
    /// Say a short status line out loud.
    fn say(&self, text: String);
    /// Record an action in the audit log.
    fn log_action(&self, entry: Value);
    /// Ask the desktop shell to do something (screenshot, click, type, …).
    async fn screen(&self, _method: &str, _params: Value) -> Result<Value, String> {
        Err("Screen control is not available.".into())
    }
    /// More tools to offer next to Glide's own.
    fn remote_tools(&self) -> Vec<RemoteTool> {
        vec![]
    }
    async fn call_remote(&self, _name: &str, _args: Value) -> Result<RemoteReply, String> {
        Err("That tool is not available.".into())
    }
}

#[derive(Clone)]
pub struct GlideTools {
    host: Arc<dyn Host>,
    rules: Arc<Rules>,
    last_shot: Arc<std::sync::Mutex<Option<ShotMap>>>,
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
        let mut tool_router = Self::tool_router();
        for t in host.remote_tools() {
            // Never let a remote tool stand in for one of Glide's own.
            if tool_router.has_route(&t.name) {
                continue;
            }
            let schema = t.schema.as_object().cloned().unwrap_or_default();
            let tool = rmcp::model::Tool::new(t.name.clone(), t.description, schema);
            tool_router.add_route(ToolRoute::new_dyn(tool, move |ctx: ToolCallContext<'_, GlideTools>| {
                let (host, name) = (ctx.service.host.clone(), t.name.clone());
                let args = Value::Object(ctx.arguments.unwrap_or_default());
                Box::pin(async move {
                    let r = host.call_remote(&name, args.clone()).await;
                    host.log_action(json!({"tool": name, "input": args, "allowed": true, "ok": r.is_ok()}));
                    let shown = |r: RemoteReply| {
                        let mut parts = vec![ContentBlock::text(r.text)];
                        parts.extend(r.image.map(|i| ContentBlock::image(i, "image/jpeg")));
                        CallToolResult::success(parts)
                    };
                    Ok(r.map_or_else(fail, shown).into())
                })
            }));
        }
        Self { host, rules, last_shot: Default::default(), tool_router }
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

    #[tool(
        name = "read_screen",
        description = "Read the focused window as text: its buttons, links, fields and text, each actionable one numbered like [7]. Faster and more exact than a screenshot; use it first, then press_element. Falls back to screenshot for apps that expose nothing."
    )]
    async fn read_screen(&self) -> CallToolResult {
        match self.shell("read_screen", json!({})).await {
            Ok(v) => done(format!(
                "Window: {} — {}\n{}",
                v["app"].as_str().unwrap_or("?"),
                v["title"].as_str().unwrap_or(""),
                v["text"].as_str().unwrap_or("")
            )),
            Err(e) => e,
        }
    }

    #[tool(
        name = "press_element",
        description = "Press a numbered element from the last read_screen (clicks buttons and links, toggles checkboxes, focuses text fields so you can type_text). Risky ones like Send, Delete or Pay ask the user first. Press one element per call and wait for it: never send several presses at once, or they may land out of order."
    )]
    async fn press_element(&self, Parameters(a): Parameters<ElementArgs>) -> CallToolResult {
        let info = match self.shell("element", json!({"id": a.id})).await {
            Ok(v) => v,
            Err(e) => return e,
        };
        let name = info["name"].as_str().unwrap_or("").to_string();
        let (ok, _) = decide(&self.rules, self.host.as_ref(), "click", &json!({"element_name": name, "role": info["role"]})).await;
        if !ok {
            return fail("The user declined this. Do not retry it.");
        }
        match self.shell("press_element", json!({"id": a.id})).await {
            Ok(v) => done(format!("Done: {}.", v["done"].as_str().unwrap_or("pressed"))),
            Err(e) => e,
        }
    }

    #[tool(
        name = "screenshot",
        description = "See the screen. Returns an image of one monitor; use its pixel coordinates for click and scroll. Take a fresh one after acting to check the result."
    )]
    async fn screenshot(&self, Parameters(a): Parameters<ScreenshotArgs>) -> CallToolResult {
        let r = match self.shell("screenshot", json!({"monitor": a.monitor})).await {
            Ok(r) => r,
            Err(e) => return e,
        };
        let Some(path) = r["path"].as_str() else { return fail("the shell returned no image") };
        let enc = encode_for_model(Path::new(path));
        let _ = std::fs::remove_file(path);
        let (b64, w, h, scale) = match enc {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        // Scale against the monitor's logical size, so HiDPI screens map correctly.
        let scale = r["width"].as_f64().map(|lw| lw / w as f64).unwrap_or(scale);
        *self.last_shot.lock().unwrap() =
            Some(ShotMap { x: r["x"].as_i64().unwrap_or(0), y: r["y"].as_i64().unwrap_or(0), scale, img_w: w, img_h: h });
        let monitors = r["monitors"].as_u64().unwrap_or(1);
        let note = format!(
            "Monitor {} of {monitors}, image {w}x{h}. Focused window: {}.",
            r["monitor"].as_u64().unwrap_or(0),
            r["focused"].as_str().unwrap_or("none")
        );
        CallToolResult::success(vec![ContentBlock::image(b64, "image/jpeg"), ContentBlock::text(note)])
    }

    #[tool(
        name = "click",
        description = "Click at a point in the last screenshot. Say what you are clicking in `target`; clicks on things like Send, Delete, Pay or Buy ask the user first. One click per call; don't send several at once."
    )]
    async fn click(&self, Parameters(a): Parameters<ClickArgs>) -> CallToolResult {
        let (x, y) = match self.map(a.x, a.y) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let (ok, _) = decide(&self.rules, self.host.as_ref(), "click", &json!({"element_name": a.target, "x": x, "y": y})).await;
        if !ok {
            return fail("The user declined this click. Do not retry it.");
        }
        let button = a.button.as_deref().unwrap_or("left");
        match self.shell("click", json!({"x": x, "y": y, "button": button, "clicks": a.clicks.unwrap_or(1)})).await {
            Ok(_) => done(format!("Clicked {}.", a.target)),
            Err(e) => e,
        }
    }

    #[tool(
        name = "type_text",
        description = "Type text into the focused field, like a keyboard. To press Enter afterwards, end the text with a newline or call press_keys with \"enter\"."
    )]
    async fn type_text(&self, Parameters(mut a): Parameters<TypeArgs>) -> CallToolResult {
        a.text = normalize_typed(&a.text);
        if let Err(e) = self.guard_typing(&a.text).await {
            return e;
        }
        self.host.log_action(json!({"tool": "type_text", "input": {"chars": a.text.chars().count()}, "allowed": true}));
        match self.shell("type", json!({"text": a.text})).await {
            Ok(_) => done("Typed."),
            Err(e) => e,
        }
    }

    #[tool(name = "press_keys", description = "Press a key or shortcut, e.g. \"enter\", \"ctrl+l\", \"ctrl+shift+t\", \"alt+f4\", \"super\".")]
    async fn press_keys(&self, Parameters(a): Parameters<KeysArgs>) -> CallToolResult {
        match self.shell("keys", json!({"keys": a.keys})).await {
            Ok(_) => done(format!("Pressed {}.", a.keys)),
            Err(e) => e,
        }
    }

    #[tool(name = "scroll", description = "Scroll at a point in the last screenshot.")]
    async fn scroll(&self, Parameters(a): Parameters<ScrollArgs>) -> CallToolResult {
        let (x, y) = match self.map(a.x, a.y) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let args = json!({"x": x, "y": y, "direction": a.direction, "amount": a.amount.unwrap_or(5)});
        match self.shell("scroll", args).await {
            Ok(_) => done("Scrolled."),
            Err(e) => e,
        }
    }

    #[tool(name = "list_windows", description = "List open windows (id, app, title, which is focused).")]
    async fn list_windows(&self) -> CallToolResult {
        match self.shell("list_windows", json!({})).await {
            Ok(v) => done(serde_json::to_string_pretty(&v).unwrap_or_default()),
            Err(e) => e,
        }
    }

    #[tool(name = "focus_window", description = "Bring a window to the front (id from list_windows).")]
    async fn focus_window(&self, Parameters(a): Parameters<WindowArgs>) -> CallToolResult {
        match self.shell("focus_window", json!({"id": a.id})).await {
            Ok(v) => done(format!("Focused {}.", v["title"].as_str().unwrap_or("the window"))),
            Err(e) => e,
        }
    }

    #[tool(
        name = "window",
        description = "Manage a window: close, minimize, maximize, restore, focus, move (x, y) or resize (width, height, optionally x, y). \
Find it by app name, part of its title, or id; omit `window` for the focused one. The result gives the window's frame and the screen size \
(call it with action `focus` first if you need them to plan a move or resize). \
Closing works like clicking the window's close button, so apps still ask about unsaved work."
    )]
    async fn window(&self, Parameters(a): Parameters<ManageWindowArgs>) -> CallToolResult {
        const ACTIONS: &[&str] = &["close", "minimize", "maximize", "restore", "focus", "move", "resize"];
        if !ACTIONS.contains(&a.action.as_str()) {
            return fail(format!("unknown action `{}`; use one of {}", a.action, ACTIONS.join(", ")));
        }
        let params = json!({"window": a.window, "action": a.action, "x": a.x, "y": a.y, "width": a.width, "height": a.height});
        match self.shell("window", params.clone()).await {
            Ok(v) => {
                self.host.log_action(json!({"tool": "window", "input": params, "allowed": true}));
                done(format!(
                    "{}: {}. Frame now {}; screen {}.",
                    v["window"].as_str().unwrap_or("window"),
                    a.action,
                    v["frame"],
                    v["screen"]
                ))
            }
            Err(e) => e,
        }
    }

    #[tool(
        name = "open_app",
        description = "Open an installed app by name (or bring it to the front if already open). Prefer this over launching apps from the shell."
    )]
    async fn open_app(&self, Parameters(a): Parameters<OpenAppArgs>) -> CallToolResult {
        match self.shell("open_app", json!({"name": a.name})).await {
            Ok(v) => {
                self.host.log_action(json!({"tool": "open_app", "input": {"name": a.name}, "allowed": true}));
                done(format!("Opened {}.", v["name"].as_str().unwrap_or(&a.name)))
            }
            Err(e) => e,
        }
    }
}

fn fail(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

fn done(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(msg.into())])
}

impl GlideTools {
    async fn shell(&self, method: &str, params: Value) -> Result<Value, CallToolResult> {
        self.host.screen(method, params).await.map_err(fail)
    }

    fn map(&self, x: f64, y: f64) -> Result<(i64, i64), CallToolResult> {
        let m = (*self.last_shot.lock().unwrap()).ok_or_else(|| fail("Take a screenshot first, then use its coordinates."))?;
        m.to_screen(x, y).map_err(fail)
    }

    /// Typing into a terminal is running a command: check it like one.
    async fn guard_typing(&self, text: &str) -> Result<(), CallToolResult> {
        let focused = self.shell("focused", json!({})).await.unwrap_or(Value::Null);
        let app = focused["app"].as_str().unwrap_or("");
        if is_terminal(app) {
            let (ok, _) = decide(&self.rules, self.host.as_ref(), "Bash", &json!({"command": text.trim()})).await;
            if !ok {
                return Err(fail("The user declined this. Do not retry it."));
            }
        }
        Ok(())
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
    // One screen state for every session: a click must map through the last screenshot
    // even if the agent's client opened a new session in between.
    let last_shot: Arc<std::sync::Mutex<Option<ShotMap>>> = Default::default();
    let service = StreamableHttpService::new(
        move || {
            let mut t = GlideTools::new(host.clone(), rules.clone());
            t.last_shot = last_shot.clone();
            Ok(t)
        },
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
