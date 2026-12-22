//! Asking the user yes/no: spoken + shown, answered by voice, CLI or UI.

use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::runtime::{Runtime, UiEvent};

pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct PendingConfirm {
    pub id: u64,
    pub question: String,
    pub reply: oneshot::Sender<bool>,
    /// Unclear voice answers so far.
    pub unclear: u8,
}

/// What a spoken answer means.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Unclear,
}

pub fn parse_answer(text: &str) -> Answer {
    let norm: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '\'' { c } else { ' ' })
        .collect();
    let words: Vec<&str> = norm.split_whitespace().collect();
    let joined = words.join(" ");
    const NO: &[&str] = &["no", "nope", "nah", "cancel", "stop", "don't", "dont", "do not", "negative", "never mind", "wait"];
    const YES: &[&str] = &[
        "yes", "yeah", "yep", "yup", "sure", "ok", "okay", "do it", "go ahead", "confirm", "confirmed", "please do",
        "affirmative", "correct", "proceed", "go for it", "of course", "absolutely",
    ];
    let has = |list: &[&str]| list.iter().any(|p| joined == *p || joined.starts_with(&format!("{p} ")) || words.contains(p));
    // "No" wins over "yes" ("yes, no wait").
    if has(NO) {
        Answer::No
    } else if has(YES) {
        Answer::Yes
    } else {
        Answer::Unclear
    }
}

impl Runtime {
    /// Ask the user a yes/no question; resolves to false on "no", timeout or stop.
    pub async fn ask_user(self: &Arc<Self>, question: String) -> bool {
        let (tx, rx) = oneshot::channel();
        let id = self.next_confirm.fetch_add(1, Ordering::SeqCst);
        {
            let mut p = self.pending.lock().unwrap();
            if let Some(old) = p.take() {
                let _ = old.reply.send(false);
            }
            *p = Some(PendingConfirm { id, question: question.clone(), reply: tx, unclear: 0 });
        }
        self.emit(UiEvent::ConfirmRequest { id, question: question.clone() });
        self.tts().speak(&question);
        // Open the mic once the question has been spoken.
        if self.voice_in().is_some() {
            let rt = self.clone();
            tokio::spawn(async move {
                rt.tts().wait_idle().await;
                if rt.pending_id() == Some(id) && !rt.is_listening() {
                    rt.toggle();
                }
            });
        }
        let answer = matches!(tokio::time::timeout(CONFIRM_TIMEOUT, rx).await, Ok(Ok(true)));
        {
            let mut p = self.pending.lock().unwrap();
            if p.as_ref().is_some_and(|c| c.id == id) {
                *p = None;
            }
        }
        self.emit(UiEvent::ConfirmResolved { id, approved: answer });
        answer
    }

    /// Answer the open question (from CLI/UI). Returns false if nothing was being asked.
    pub fn answer(&self, yes: bool) -> bool {
        match self.pending.lock().unwrap().take() {
            Some(p) => p.reply.send(yes).is_ok(),
            None => false,
        }
    }

    pub fn pending_question(&self) -> Option<String> {
        self.pending.lock().unwrap().as_ref().map(|p| p.question.clone())
    }

    pub fn pending_id(&self) -> Option<u64> {
        self.pending.lock().unwrap().as_ref().map(|p| p.id)
    }

    /// A transcript arrived while a question is open. Returns true if it was used as the answer.
    pub(crate) fn answer_by_voice(self: &Arc<Self>, text: &str) -> bool {
        let mut guard = self.pending.lock().unwrap();
        let Some(p) = guard.as_mut() else { return false };
        match parse_answer(text) {
            Answer::Yes => {
                let p = guard.take().unwrap();
                let _ = p.reply.send(true);
            }
            Answer::No => {
                let p = guard.take().unwrap();
                let _ = p.reply.send(false);
            }
            Answer::Unclear if p.unclear == 0 => {
                p.unclear = 1;
                drop(guard);
                self.tts().speak("Please say yes or no.");
                let rt = self.clone();
                tokio::spawn(async move {
                    rt.tts().wait_idle().await;
                    if rt.pending_id().is_some() && !rt.is_listening() {
                        rt.toggle();
                    }
                });
            }
            Answer::Unclear => {
                let p = guard.take().unwrap();
                let _ = p.reply.send(false);
            }
        }
        true
    }
}

/// Connects the MCP tools to the runtime (set after the runtime exists).
#[derive(Default)]
pub struct RuntimeHost {
    rt: OnceLock<Weak<Runtime>>,
    a11y: crate::a11y::A11y,
    /// Screen actions run one at a time, in the order they arrive.
    act: tokio::sync::Mutex<()>,
}

impl RuntimeHost {
    pub fn attach(self: &Arc<Self>, rt: &Arc<Runtime>) {
        let _ = self.rt.set(Arc::downgrade(rt));
        rt.set_host(self);
    }
    fn rt(&self) -> Option<Arc<Runtime>> {
        self.rt.get().and_then(Weak::upgrade)
    }
}

#[async_trait]
impl glide_mcp::Host for RuntimeHost {
    async fn confirm(&self, question: String) -> bool {
        match self.rt() {
            Some(rt) => rt.ask_user(question).await,
            None => false,
        }
    }

    fn say(&self, text: String) {
        if let Some(rt) = self.rt() {
            rt.emit(UiEvent::Activity { turn: rt.current_turn(), text: format!("🗣 {text}") });
            rt.tts().speak(&text);
        }
    }

    async fn screen(&self, method: &str, params: Value) -> Result<Value, String> {
        let Some(rt) = self.rt() else { return Err("Glide is shutting down".into()) };
        let _turn = self.act.lock().await;
        let id = params["id"].as_u64().unwrap_or(0) as usize;
        match method {
            "read_screen" => {
                // The shell knows exactly which window is focused; without it, ask AT-SPI.
                let f = rt.shell().call("focused", json!({}), std::time::Duration::from_secs(3)).await.unwrap_or(Value::Null);
                let pid = f["pid"].as_u64().unwrap_or(0) as u32;
                let title = f["title"].as_str().unwrap_or("");
                return match self.a11y.read(pid, title).await {
                    Ok(text) => Ok(json!({"text": text, "app": f["app"], "title": f["title"]})),
                    Err(e) => Err(format!("{e:#}")),
                };
            }
            "element" => {
                return self.a11y.element(id).map(|e| json!({"name": e.name, "role": e.role})).map_err(|e| format!("{e:#}"));
            }
            "press_element" => {
                return match self.a11y.press(id).await {
                    Ok(done) => Ok(json!({"done": done})),
                    Err(e) => {
                        // No action: click the middle of it instead (needs the shell).
                        let (x, y, w, h) = self.a11y.extents(id).await.map_err(|_| format!("{e:#}"))?;
                        let f = rt.shell().call("focused", json!({}), std::time::Duration::from_secs(3)).await?;
                        let (bx, by) = (f["buffer"]["x"].as_i64().unwrap_or(0), f["buffer"]["y"].as_i64().unwrap_or(0));
                        let p = json!({"x": bx + (x + w / 2) as i64, "y": by + (y + h / 2) as i64});
                        rt.shell().call("click", p, std::time::Duration::from_secs(5)).await?;
                        Ok(json!({"done": "clicked it"}))
                    }
                };
            }
            _ => {}
        }
        let timeout = std::time::Duration::from_secs(if method == "type" { 60 } else { 10 });
        rt.shell().call(method, params, timeout).await
    }

    fn log_action(&self, entry: Value) {
        log_action(entry);
    }
}

/// Appends to the log of everything Glide did.
pub(crate) fn log_action(mut entry: Value) {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    entry["ts"] = json!(ts);
    let _ = std::fs::create_dir_all(crate::paths::data_dir());
    let path = crate::paths::data_dir().join("actions.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(format!("{entry}\n").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        assert_eq!(parse_answer("Yes."), Answer::Yes);
        assert_eq!(parse_answer("Yeah, go ahead"), Answer::Yes);
        assert_eq!(parse_answer("Okay"), Answer::Yes);
        assert_eq!(parse_answer("Do it."), Answer::Yes);
        assert_eq!(parse_answer("No."), Answer::No);
        assert_eq!(parse_answer("Don't."), Answer::No);
        assert_eq!(parse_answer("Yes, no wait"), Answer::No);
        assert_eq!(parse_answer("Cancel that"), Answer::No);
        assert_eq!(parse_answer("What is the weather"), Answer::Unclear);
        assert_eq!(parse_answer("Nothing"), Answer::Unclear);
    }
}

/// Approves native backend tool calls (Codex, Gemini, API loop) through the same rules.
pub struct RuleApprover {
    pub rules: glide_mcp::Rules,
    pub host: Arc<dyn glide_mcp::Host>,
}

#[async_trait]
impl glide_backends::Approver for RuleApprover {
    async fn approve(&self, tool: &str, input: &Value) -> bool {
        glide_mcp::decide(&self.rules, self.host.as_ref(), tool, input).await.0
    }
}
