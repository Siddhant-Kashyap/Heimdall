//! Drives `codex app-server` (JSON-RPC over stdio) with one persistent thread.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::codex_parse::{CodexParser, CodexRequest, Parsed};
use crate::{Approver, Backend, BackendEvent};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const INTERRUPT_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct CodexConfig {
    pub bin: String,
    /// Empty = Codex's default model.
    pub model: String,
    /// low | medium | high (empty = default)
    pub effort: String,
    pub developer_instructions: String,
    pub cwd: PathBuf,
    /// Glide's MCP server (url, bearer token).
    pub mcp: Option<(String, String)>,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

pub struct Codex {
    cfg: CodexConfig,
    approver: Arc<dyn Approver>,
    proc: Option<Proc>,
    parser: CodexParser,
    next_id: i64,
    thread_id: Option<String>,
}

impl Codex {
    pub fn new(cfg: CodexConfig, approver: Arc<dyn Approver>) -> Self {
        Self { cfg, approver, proc: None, parser: CodexParser::default(), next_id: 1, thread_id: None }
    }

    pub fn build_args(&self) -> Vec<String> {
        let mut a = vec!["app-server".to_string()];
        if let Some((url, _)) = &self.cfg.mcp {
            a.push("-c".into());
            a.push(format!("mcp_servers.glide.url={}", toml_str(url)));
            a.push("-c".into());
            a.push("mcp_servers.glide.bearer_token_env_var=\"GLIDE_MCP_TOKEN\"".into());
        }
        a
    }

    async fn spawn(&mut self) -> Result<()> {
        let mut cmd = Command::new(crate::find_program(&self.cfg.bin));
        cmd.args(self.build_args())
            .current_dir(&self.cfg.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some((_, token)) = &self.cfg.mcp {
            cmd.env("GLIDE_MCP_TOKEN", token);
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("could not start `{}` (is Codex installed?)", self.cfg.bin))?;
        let stdin = child.stdin.take().context("codex stdin")?;
        let stdout = child.stdout.take().context("codex stdout")?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!(target: "codex_stderr", "{l}");
                }
            });
        }
        self.proc = Some(Proc { child, stdin, lines: BufReader::new(stdout).lines() });
        self.parser = CodexParser::default();

        self.request("initialize", json!({"clientInfo": {"name": "glide", "version": env!("CARGO_PKG_VERSION")}}))
            .await?;
        self.notify("initialized", json!({})).await?;
        let thread = match self.thread_id.clone() {
            Some(id) => self.request("thread/resume", json!({"threadId": id})).await,
            None => Err(anyhow!("no thread")),
        };
        let thread = match thread {
            Ok(t) => t,
            Err(_) => {
                self.request(
                    "thread/start",
                    json!({
                        "cwd": self.cfg.cwd,
                        "approvalPolicy": "untrusted",
                        "sandbox": "danger-full-access",
                        "developerInstructions": self.cfg.developer_instructions,
                        "model": none_if_empty(&self.cfg.model),
                    }),
                )
                .await?
            }
        };
        let id = thread
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .context("codex did not return a thread id")?
            .to_string();
        self.parser.thread_id = Some(id.clone());
        self.thread_id = Some(id);
        Ok(())
    }

    fn kill(&mut self) {
        if let Some(mut p) = self.proc.take() {
            let _ = p.child.start_kill();
        }
    }

    async fn write(&mut self, v: &Value) -> Result<()> {
        let p = self.proc.as_mut().context("codex not running")?;
        let mut s = v.to_string();
        s.push('\n');
        p.stdin.write_all(s.as_bytes()).await?;
        p.stdin.flush().await?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(&json!({"method": method, "params": params})).await
    }

    /// Sends a request and waits for its response (used outside turns).
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({"id": id, "method": method, "params": params})).await?;
        let wait = async {
            loop {
                let p = self.proc.as_mut().context("codex not running")?;
                let Some(line) = p.lines.next_line().await? else { bail!("codex exited") };
                if let Parsed::Response { id: rid, result, error } = self.parser.parse_line(&line) {
                    if rid == json!(id) {
                        return match error {
                            Some(e) => Err(anyhow!("codex {method}: {}", e["message"].as_str().unwrap_or("error"))),
                            None => Ok(result.unwrap_or(Value::Null)),
                        };
                    }
                }
            }
        };
        tokio::time::timeout(HANDSHAKE_TIMEOUT, wait).await.map_err(|_| anyhow!("codex {method} timed out"))?
    }

    async fn answer(&mut self, req: CodexRequest) -> Result<()> {
        match req {
            CodexRequest::Approval { id, method, tool, input } => {
                let ok = self.approver.approve(&tool, &input).await;
                let result = match method.as_str() {
                    "mcpServer/elicitation/request" => json!({"action": if ok { "accept" } else { "decline" }}),
                    "execCommandApproval" | "applyPatchApproval" => json!({"decision": if ok { "approved" } else { "denied" }}),
                    _ => json!({"decision": if ok { "accept" } else { "decline" }}),
                };
                self.write(&json!({"id": id, "result": result})).await
            }
            CodexRequest::Unsupported { id, method } => {
                tracing::debug!("codex request not supported: {method}");
                self.write(&json!({"id": id, "error": {"code": -32601, "message": "not supported by Glide"}})).await
            }
        }
    }

    async fn interrupt(&mut self) -> bool {
        let (Some(thread), Some(turn)) = (self.thread_id.clone(), self.parser.turn_id.clone()) else {
            return false;
        };
        let id = self.next_id;
        self.next_id += 1;
        if self.write(&json!({"id": id, "method": "turn/interrupt", "params": {"threadId": thread, "turnId": turn}})).await.is_err() {
            return false;
        }
        let drained = tokio::time::timeout(INTERRUPT_GRACE, async {
            loop {
                let Some(p) = self.proc.as_mut() else { return false };
                match p.lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Parsed::Events(evs) = self.parser.parse_line(&line) {
                            if evs.iter().any(BackendEvent::is_terminal) {
                                return true;
                            }
                        }
                    }
                    _ => return false,
                }
            }
        })
        .await
        .unwrap_or(false);
        if !drained {
            self.kill();
        }
        drained
    }
}

fn none_if_empty(s: &str) -> Value {
    if s.is_empty() {
        Value::Null
    } else {
        json!(s)
    }
}

fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[async_trait]
impl Backend for Codex {
    fn name(&self) -> &'static str {
        "codex"
    }

    async fn ensure_ready(&mut self) -> Result<()> {
        let alive = match self.proc.as_mut() {
            Some(p) => matches!(p.child.try_wait(), Ok(None)),
            None => false,
        };
        if !alive {
            self.proc = None;
            if let Err(e) = self.spawn().await {
                self.kill();
                return Err(e);
            }
        }
        Ok(())
    }

    async fn send(&mut self, text: &str, tx: UnboundedSender<BackendEvent>, cancel: CancellationToken) -> Result<()> {
        if let Err(e) = self.ensure_ready().await {
            let _ = tx.send(BackendEvent::Error { message: format!("{e:#}") });
            return Err(e);
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut params = json!({
            "threadId": self.thread_id,
            "input": [{"type": "text", "text": text}],
        });
        if !self.cfg.effort.is_empty() {
            params["effort"] = json!(self.cfg.effort);
        }
        self.write(&json!({"id": id, "method": "turn/start", "params": params})).await?;
        loop {
            let line = {
                let p = self.proc.as_mut().context("codex not running")?;
                tokio::select! {
                    _ = cancel.cancelled() => None,
                    l = p.lines.next_line() => Some(l),
                }
            };
            let Some(line) = line else {
                self.interrupt().await;
                let _ = tx.send(BackendEvent::Cancelled);
                return Ok(());
            };
            match line {
                Ok(Some(line)) => match self.parser.parse_line(&line) {
                    Parsed::Events(evs) => {
                        for ev in evs {
                            let terminal = ev.is_terminal();
                            let _ = tx.send(ev);
                            if terminal {
                                return Ok(());
                            }
                        }
                    }
                    Parsed::Request(req) => self.answer(req).await?,
                    Parsed::Response { id: rid, error: Some(e), .. } if rid == json!(id) => {
                        let message = format!("Codex refused the turn: {}", e["message"].as_str().unwrap_or("error"));
                        let _ = tx.send(BackendEvent::Error { message: message.clone() });
                        return Err(anyhow!(message));
                    }
                    Parsed::Response { .. } => {}
                },
                Ok(None) | Err(_) => {
                    self.kill();
                    let message = "Codex exited unexpectedly".to_string();
                    let _ = tx.send(BackendEvent::Error { message: message.clone() });
                    return Err(anyhow!(message));
                }
            }
        }
    }

    async fn reset(&mut self) -> Result<()> {
        self.kill();
        self.thread_id = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AllowAll;
    #[async_trait]
    impl Approver for AllowAll {
        async fn approve(&self, _: &str, _: &Value) -> bool {
            true
        }
    }

    fn codex() -> Codex {
        Codex::new(
            CodexConfig {
                bin: "codex".into(),
                model: String::new(),
                effort: "low".into(),
                developer_instructions: "Reply in one short sentence.".into(),
                cwd: std::env::temp_dir(),
                mcp: None,
            },
            Arc::new(AllowAll),
        )
    }

    #[test]
    fn args_include_mcp() {
        let mut c = codex();
        assert_eq!(c.build_args(), vec!["app-server"]);
        c.cfg.mcp = Some(("http://127.0.0.1:5/mcp".into(), "t".into()));
        let a = c.build_args();
        assert!(a.contains(&"mcp_servers.glide.url=\"http://127.0.0.1:5/mcp\"".to_string()));
    }

    async fn turn(c: &mut Codex, text: &str) -> (String, BackendEvent) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        c.send(text, tx, CancellationToken::new()).await.unwrap();
        let mut out = String::new();
        let mut last = None;
        while let Some(ev) = rx.recv().await {
            if let BackendEvent::TextDelta { text } = &ev {
                out.push_str(text);
            }
            last = Some(ev);
        }
        (out, last.unwrap())
    }

    #[tokio::test]
    #[ignore = "runs the real codex CLI"]
    async fn live_two_turns_keep_context() {
        let mut c = codex();
        let (t1, e1) = turn(&mut c, "Remember the word papaya. Reply with just: ok").await;
        assert!(matches!(e1, BackendEvent::Done { .. }), "{e1:?}");
        assert!(!t1.is_empty());
        let (t2, e2) = turn(&mut c, "What word did I ask you to remember? One word.").await;
        assert!(matches!(e2, BackendEvent::Done { .. }), "{e2:?}");
        assert!(t2.to_lowercase().contains("papaya"), "{t2}");
    }
}
