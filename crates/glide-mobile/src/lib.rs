//! Glide's brain for the phone app, exposed to Kotlin through UniFFI.
//!
//! One [`Assistant`] holds one conversation. Calls return at once; everything that
//! happens is reported to the [`Listener`], from a background thread.

mod phone_tools;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use glide_backends::{ApiConfig, ApiKind, ApiLoop, Backend, BackendEvent, HostTool, Part, ToolHost};
use glide_shared::convo::{Convo, Cut};
use glide_shared::SentenceSplitter;
use serde_json::Value;
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

uniffi::setup_scaffolding!();

const MAX_STEPS: usize = 20;

#[derive(Debug, Clone, uniffi::Record)]
pub struct AiSettings {
    /// Anthropic's own API, or anything OpenAI-compatible.
    pub anthropic: bool,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ToolReply {
    pub text: String,
    pub is_error: bool,
}

/// Carries out tool calls on the phone. May block; runs on a background thread.
#[uniffi::export(with_foreign)]
pub trait PhoneTools: Send + Sync {
    fn run(&self, name: String, args_json: String) -> ToolReply;
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum Event {
    Thinking,
    /// What it is doing right now, in a few words.
    Activity { text: String },
    /// One complete sentence of the reply, ready to be spoken.
    Sentence { text: String },
    Done,
    Failed { message: String },
}

#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    /// `turn` is the number `ask` returned.
    fn on_event(&self, turn: u64, event: Event);
}

struct Host(Arc<dyn PhoneTools>);

#[async_trait]
impl ToolHost for Host {
    fn tools(&self) -> Vec<HostTool> {
        phone_tools::specs()
    }

    async fn call(&self, name: &str, args: &Value) -> (Vec<Part>, bool) {
        let (tools, name, args) = (self.0.clone(), name.to_string(), args.to_string());
        match tokio::task::spawn_blocking(move || tools.run(name, args)).await {
            Ok(r) => (vec![Part::Text(r.text)], r.is_error),
            Err(_) => (vec![Part::Text("the phone could not do that".into())], true),
        }
    }
}

#[derive(Default)]
struct State {
    convo: Convo,
    next: u64,
    /// The turn whose events still count, and how to stop it.
    current: Option<(u64, CancellationToken)>,
}

#[derive(uniffi::Object)]
pub struct Assistant {
    rt: Option<tokio::runtime::Runtime>,
    backend: Arc<tokio::sync::Mutex<ApiLoop>>,
    state: Arc<Mutex<State>>,
    listener: Arc<dyn Listener>,
}

#[uniffi::export]
impl Assistant {
    #[uniffi::constructor]
    pub fn new(settings: AiSettings, tools: Arc<dyn PhoneTools>, listener: Arc<dyn Listener>) -> Arc<Self> {
        let cfg = ApiConfig {
            kind: if settings.anthropic { ApiKind::Anthropic } else { ApiKind::OpenAi },
            base_url: settings.base_url.trim().to_string(),
            model: settings.model.trim().to_string(),
            api_key: Some(settings.api_key.trim().to_string()).filter(|k| !k.is_empty()),
            system_prompt: phone_tools::PROMPT.into(),
            home: "/".into(),
            max_steps: MAX_STEPS,
            mcp: None,
        };
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
        Arc::new(Self {
            rt: Some(rt),
            backend: Arc::new(tokio::sync::Mutex::new(ApiLoop::with_host(cfg, Arc::new(Host(tools))))),
            state: Default::default(),
            listener,
        })
    }

    /// Starts a new turn, stopping the current one if there is one. Returns its number.
    pub fn ask(&self, text: String) -> u64 {
        if self.state.lock().unwrap().current.is_some() {
            self.interrupt(String::new(), false);
        }
        let cancel = CancellationToken::new();
        let (turn, prompt) = {
            let mut s = self.state.lock().unwrap();
            s.next += 1;
            let turn = s.next;
            let prompt = s.convo.compose(&text);
            s.convo.started(turn, &text, 0);
            s.current = Some((turn, cancel.clone()));
            (turn, prompt)
        };
        let (backend, state, listener) = (self.backend.clone(), self.state.clone(), self.listener.clone());
        if let Some(rt) = &self.rt {
            rt.spawn(run_turn(turn, prompt, cancel, backend, state, listener));
        }
        turn
    }

    /// Stops the current turn. `heard` is the part of the reply the user heard; `stop` means
    /// they asked it to stop, rather than starting to say something else. Also call this when
    /// the reply is complete but is still being read out.
    pub fn interrupt(&self, heard: String, stop: bool) {
        let mut s = self.state.lock().unwrap();
        if let Some((_, cancel)) = s.current.take() {
            cancel.cancel();
        }
        s.convo.cut(if stop { Cut::Stopped } else { Cut::Interrupted }, &heard);
    }

    /// Forgets the conversation.
    pub fn reset(&self) {
        self.interrupt(String::new(), true);
        self.state.lock().unwrap().convo = Convo::default();
        let backend = self.backend.clone();
        if let Some(rt) = &self.rt {
            rt.spawn(async move {
                let _ = backend.lock().await.reset().await;
            });
        }
    }
}

impl Drop for Assistant {
    fn drop(&mut self) {
        // The last reference may go away on one of the runtime's own threads, where the
        // normal drop would panic.
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

async fn run_turn(
    turn: u64,
    prompt: String,
    cancel: CancellationToken,
    backend: Arc<tokio::sync::Mutex<ApiLoop>>,
    state: Arc<Mutex<State>>,
    listener: Arc<dyn Listener>,
) {
    let (tx, mut rx) = unbounded_channel();
    let work = async {
        let mut b = backend.lock().await;
        if !cancel.is_cancelled() {
            let _ = b.send(&prompt, tx, cancel.clone()).await;
        }
    };
    let report = async {
        // An interrupted turn goes quiet at once.
        let emit = |e: Event| {
            if !cancel.is_cancelled() {
                listener.on_event(turn, e);
            }
        };
        emit(Event::Thinking);
        let mut splitter = SentenceSplitter::default();
        while let Some(ev) = rx.recv().await {
            match ev {
                BackendEvent::TextDelta { text } => splitter.push(&text).into_iter().for_each(|text| emit(Event::Sentence { text })),
                BackendEvent::ToolUse { name, summary } => {
                    splitter.flush().into_iter().for_each(|text| emit(Event::Sentence { text }));
                    let args = serde_json::from_str(&summary).unwrap_or(Value::Null);
                    let text = phone_tools::describe(&name, &args);
                    state.lock().unwrap().convo.step(turn, &text);
                    emit(Event::Activity { text });
                }
                BackendEvent::ToolResult { .. } | BackendEvent::Cancelled => {}
                BackendEvent::Done { .. } => {
                    splitter.flush().into_iter().for_each(|text| emit(Event::Sentence { text }));
                    end(&state, turn, true);
                    emit(Event::Done);
                }
                BackendEvent::Error { message } => {
                    end(&state, turn, false);
                    emit(Event::Failed { message: plain_error(&message) });
                }
            }
        }
    };
    tokio::join!(work, report);
}

fn end(state: &Mutex<State>, turn: u64, ok: bool) {
    let mut s = state.lock().unwrap();
    s.convo.finished(turn, ok);
    if s.current.as_ref().is_some_and(|c| c.0 == turn) {
        s.current = None;
    }
}

/// API errors in words a person can act on.
fn plain_error(m: &str) -> String {
    let starts = |c: &str| m.starts_with(c);
    if m.contains("could not reach") {
        "I can't reach the AI. Check the internet connection.".into()
    } else if starts("401") || starts("403") {
        "The AI service did not accept the API key. Check it in Glide's settings.".into()
    } else if starts("404") {
        "The AI service doesn't know that model or address. Check them in Glide's settings.".into()
    } else if starts("429") {
        "The AI service says you've reached its limit. Try again in a moment.".into()
    } else if starts("5") {
        "The AI service is having trouble. Try again in a moment.".into()
    } else {
        format!("Something went wrong: {}", m.chars().take(160).collect::<String>())
    }
}

#[cfg(test)]
mod tests;
