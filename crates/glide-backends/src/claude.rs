//! Drives one long-lived `claude -p` process over stream-json.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

/// Glide's extra instructions for Claude, as a file (used on Windows; one per daemon).
fn prompt_file() -> PathBuf {
    std::env::temp_dir().join(format!("glide-claude-prompt-{}.txt", std::process::id()))
}

use crate::{Backend, BackendEvent, ClaudeParser};

const INTERRUPT_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    pub bin: String,
    pub model: String,
    pub effort: Option<String>,
    pub allowed_tools: Vec<String>,
    pub append_system_prompt: String,
    pub cwd: PathBuf,
    pub extra_args: Vec<String>,
    /// File with `--mcp-config` JSON (kept private: it holds a token).
    pub mcp_config: Option<PathBuf>,
    /// MCP tool that answers permission prompts, e.g. `mcp__glide__approve`.
    pub permission_tool: Option<String>,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

pub struct ClaudeCode {
    cfg: ClaudeConfig,
    proc: Option<Proc>,
    parser: ClaudeParser,
    session_id: Option<String>,
    request_seq: u64,
}

impl ClaudeCode {
    pub fn new(cfg: ClaudeConfig) -> Self {
        Self {
            cfg,
            proc: None,
            parser: ClaudeParser::default(),
            session_id: None,
            request_seq: 0,
        }
    }

    pub fn build_args(&self, resume: Option<&str>) -> Vec<String> {
        let c = &self.cfg;
        let mut a: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--setting-sources",
            "project",
            "--strict-mcp-config",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        a.push("--add-dir".into());
        a.push(c.cwd.display().to_string());
        a.push("--model".into());
        a.push(c.model.clone());
        if let Some(e) = &c.effort {
            a.push("--effort".into());
            a.push(e.clone());
        }
        a.push("--allowedTools".into());
        a.push(c.allowed_tools.join(","));
        if let Some(cfg) = &c.mcp_config {
            a.push("--mcp-config".into());
            a.push(cfg.display().to_string());
        }
        match &c.permission_tool {
            Some(tool) => {
                a.push("--permission-prompt-tool".into());
                a.push(tool.clone());
                a.push("--permission-prompts".into());
                a.push("host".into());
            }
            None => {
                a.push("--permission-prompts".into());
                a.push("none".into());
            }
        }
        // A Windows `.cmd` script cannot receive a multi-line argument: pass a file there.
        if cfg!(windows) {
            a.push("--append-system-prompt-file".into());
            a.push(prompt_file().display().to_string());
        } else {
            a.push("--append-system-prompt".into());
            a.push(c.append_system_prompt.clone());
        }
        if let Some(id) = resume {
            a.push("--resume".into());
            a.push(id.to_string());
        }
        a.extend(c.extra_args.iter().cloned());
        a
    }

    fn spawn(&mut self) -> Result<()> {
        let args = self.build_args(self.session_id.as_deref());
        if cfg!(windows) {
            std::fs::write(prompt_file(), &self.cfg.append_system_prompt).context("writing Glide's instructions for Claude")?;
        }
        tracing::info!(resume = ?self.session_id, "starting claude");
        let mut child = Command::new(crate::find_program(&self.cfg.bin))
            .args(&args)
            .current_dir(&self.cfg.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("could not start `{}` (is Claude Code installed?)", self.cfg.bin))?;
        let stdin = child.stdin.take().context("claude stdin")?;
        let stdout = child.stdout.take().context("claude stdout")?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!(target: "claude_stderr", "{l}");
                }
            });
        }
        self.parser = ClaudeParser::default();
        self.proc = Some(Proc { child, stdin, lines: BufReader::new(stdout).lines() });
        Ok(())
    }

    /// Stop the process, remembering the session so the next spawn resumes it.
    fn kill(&mut self) {
        if let Some(id) = self.parser.session_id() {
            self.session_id = Some(id.to_string());
        }
        if let Some(mut p) = self.proc.take() {
            let _ = p.child.start_kill();
        }
    }

    /// Ask Claude to stop the current turn; kill the process if it does not finish quickly.
    async fn interrupt(&mut self) {
        self.request_seq += 1;
        let req = json!({
            "type": "control_request",
            "request_id": format!("glide-{}", self.request_seq),
            "request": {"subtype": "interrupt"}
        });
        let Some(p) = self.proc.as_mut() else { return };
        let wrote = write_line(&mut p.stdin, &req).await.is_ok();
        let drained = wrote
            && tokio::time::timeout(INTERRUPT_GRACE, async {
                while let Ok(Some(line)) = p.lines.next_line().await {
                    if serde_json::from_str::<Value>(&line)
                        .ok()
                        .and_then(|v| v.get("type").and_then(Value::as_str).map(|t| t == "result"))
                        .unwrap_or(false)
                    {
                        return true;
                    }
                }
                false
            })
            .await
            .unwrap_or(false);
        if !drained {
            tracing::warn!("claude did not stop in time; restarting it");
            self.kill();
        }
    }
}

async fn write_line(stdin: &mut ChildStdin, v: &Value) -> Result<()> {
    let mut s = v.to_string();
    s.push('\n');
    stdin.write_all(s.as_bytes()).await?;
    stdin.flush().await?;
    Ok(())
}

#[async_trait]
impl Backend for ClaudeCode {
    fn name(&self) -> &'static str {
        "claude"
    }

    async fn ensure_ready(&mut self) -> Result<()> {
        let alive = match self.proc.as_mut() {
            Some(p) => matches!(p.child.try_wait(), Ok(None)),
            None => false,
        };
        if !alive {
            self.proc = None;
            self.spawn()?;
        }
        Ok(())
    }

    async fn send(
        &mut self,
        text: &str,
        tx: UnboundedSender<BackendEvent>,
        cancel: CancellationToken,
    ) -> Result<()> {
        if let Err(e) = self.ensure_ready().await {
            let _ = tx.send(BackendEvent::Error { message: format!("{e:#}") });
            return Err(e);
        }
        let msg = json!({"type": "user", "message": {"role": "user", "content": text}});
        let p = self.proc.as_mut().expect("process after ensure_ready");
        if let Err(e) = write_line(&mut p.stdin, &msg).await {
            self.kill();
            let _ = tx.send(BackendEvent::Error { message: format!("Claude Code stopped: {e}") });
            return Err(e);
        }
        loop {
            let p = self.proc.as_mut().expect("process during turn");
            tokio::select! {
                _ = cancel.cancelled() => {
                    self.interrupt().await;
                    let _ = tx.send(BackendEvent::Cancelled);
                    return Ok(());
                }
                line = p.lines.next_line() => match line {
                    Ok(Some(line)) => {
                        for ev in self.parser.parse_line(&line) {
                            let terminal = ev.is_terminal();
                            if let BackendEvent::Done { session_id: Some(id), .. } = &ev {
                                self.session_id = Some(id.clone());
                            }
                            let _ = tx.send(ev);
                            if terminal {
                                return Ok(());
                            }
                        }
                    }
                    Ok(None) | Err(_) => {
                        self.kill();
                        let message = "Claude Code exited unexpectedly".to_string();
                        let _ = tx.send(BackendEvent::Error { message: message.clone() });
                        return Err(anyhow!(message));
                    }
                }
            }
        }
    }

    async fn reset(&mut self) -> Result<()> {
        self.kill();
        self.session_id = None;
        self.parser = ClaudeParser::default();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(model: &str) -> ClaudeConfig {
        ClaudeConfig {
            bin: "claude".into(),
            model: model.into(),
            effort: None,
            allowed_tools: vec!["Read".into(), "Glob".into()],
            append_system_prompt: "P".into(),
            cwd: "/home/x".into(),
            extra_args: vec![],
            mcp_config: None,
            permission_tool: None,
        }
    }

    fn has_pair(a: &[String], k: &str, v: &str) -> bool {
        a.windows(2).any(|w| w[0] == k && w[1] == v)
    }

    #[test]
    fn args() {
        let c = ClaudeCode::new(cfg("sonnet"));
        let a = c.build_args(Some("abc"));
        assert!(has_pair(&a, "--model", "sonnet"));
        assert!(has_pair(&a, "--allowedTools", "Read,Glob"));
        assert!(has_pair(&a, "--permission-prompts", "none"));
        assert!(has_pair(&a, "--resume", "abc"));
        assert!(has_pair(&a, "--setting-sources", "project"));
        assert!(has_pair(&a, "--add-dir", "/home/x"));
        assert!(!c.build_args(None).contains(&"--resume".to_string()));
        let c = ClaudeCode::new(ClaudeConfig {
            mcp_config: Some("/run/g.json".into()),
            permission_tool: Some("mcp__glide__approve".into()),
            ..cfg("sonnet")
        });
        let a = c.build_args(None);
        assert!(has_pair(&a, "--mcp-config", "/run/g.json"));
        assert!(has_pair(&a, "--permission-prompt-tool", "mcp__glide__approve"));
        assert!(has_pair(&a, "--permission-prompts", "host"));
    }

    async fn turn(c: &mut ClaudeCode, text: &str) -> (String, BackendEvent) {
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
    #[ignore = "runs the real claude CLI"]
    async fn live_two_turns() {
        let mut c = ClaudeCode::new(ClaudeConfig {
            cwd: std::env::temp_dir(),
            ..cfg("haiku")
        });
        let (t1, e1) = turn(&mut c, "Say exactly: one.").await;
        assert!(matches!(e1, BackendEvent::Done { .. }), "{e1:?}");
        assert!(t1.to_lowercase().contains("one"));
        let (t2, e2) = turn(&mut c, "Say exactly: two.").await;
        assert!(matches!(e2, BackendEvent::Done { .. }), "{e2:?}");
        assert!(t2.to_lowercase().contains("two"));
    }

    #[tokio::test]
    #[ignore = "runs the real claude CLI"]
    async fn live_cancel_then_continue() {
        let mut c = ClaudeCode::new(ClaudeConfig {
            cwd: std::env::temp_dir(),
            ..cfg("haiku")
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            c2.cancel();
        });
        let started = std::time::Instant::now();
        c.send("Write the numbers from 1 to 400 as English words, one per line.", tx, cancel)
            .await
            .unwrap();
        let mut last = None;
        while let Some(ev) = rx.recv().await {
            last = Some(ev);
        }
        assert_eq!(last, Some(BackendEvent::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
        let (t, e) = turn(&mut c, "Say exactly: ready.").await;
        assert!(matches!(e, BackendEvent::Done { .. }), "{e:?}");
        assert!(t.to_lowercase().contains("ready"));
    }
}
