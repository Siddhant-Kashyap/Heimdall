//! Glide's brain for the phone app, exposed to Kotlin through UniFFI.
//!
//! One [`Assistant`] holds one conversation. Calls return at once; everything that
//! happens is reported to the [`Listener`], from a background thread.

mod log;
mod phone_tools;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use glide_backends::{ApiConfig, ApiKind, ApiLoop, Backend, BackendEvent, HostTool, Part, ToolHost};
use glide_link::{Answers, Code, LaptopBackend, Net, Side};
use glide_shared::convo::{Convo, Cut};
use glide_shared::SentenceSplitter;
use serde_json::Value;
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

uniffi::setup_scaffolding!();

const MAX_STEPS: usize = 40;

#[derive(Debug, Clone, uniffi::Record)]
pub struct AiSettings {
    /// Anthropic's own API, or anything OpenAI-compatible.
    pub anthropic: bool,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

/// A pairing with a laptop. `secret` is this phone's private key: store it encrypted.
#[derive(Debug, Clone, uniffi::Record)]
pub struct Laptop {
    pub secret: String,
    pub id: String,
    pub name: String,
}

#[derive(Debug, uniffi::Error)]
pub enum PairError {
    /// In words for the user.
    Failed { reason: String },
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let PairError::Failed { reason } = self;
        f.write_str(reason)
    }
}

/// Pairs with the laptop that shows this code. Blocks until its user has answered.
#[uniffi::export]
pub fn pair(code: String, phone_name: String) -> Result<Laptop, PairError> {
    log::start();
    let failed = |reason: String| PairError::Failed { reason };
    let code = Code::parse(&code).map_err(|e| failed(e.to_string()))?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().map_err(|e| failed(e.to_string()))?;
    let key = glide_link::new_key();
    let r = rt.block_on(glide_link::pair::join(&Net::Internet, &code, key.clone(), &phone_name));
    rt.shutdown_background();
    let peer = r.map_err(|e| failed(e.to_string()))?;
    let secret = key.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Laptop { secret, id: peer.id.to_string(), name: peer.name })
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ToolReply {
    pub text: String,
    pub is_error: bool,
    /// A JPEG picture, in base64.
    pub image: Option<String>,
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
    /// A risky step needs a yes or no: speak it, then call [`Assistant::answer`].
    Question { id: u64, text: String },
    /// The question was answered or ran out of time.
    QuestionOver { id: u64 },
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
            Ok(r) => {
                let mut parts = vec![Part::Text(r.text)];
                parts.extend(r.image.map(|data| Part::Image { data, mime: "image/jpeg".into() }));
                (parts, r.is_error)
            }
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

type Shared = Arc<tokio::sync::Mutex<Box<dyn Backend>>>;

#[derive(uniffi::Object)]
pub struct Assistant {
    rt: Option<tokio::runtime::Runtime>,
    backend: Shared,
    answers: Option<Answers>,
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
        Self::build(Box::new(ApiLoop::with_host(cfg, Arc::new(Host(tools)))), None, Default::default(), listener)
    }

    /// Uses the agent on a paired laptop.
    #[uniffi::constructor]
    pub fn on_laptop(laptop: Laptop, tools: Arc<dyn PhoneTools>, listener: Arc<dyn Listener>) -> Result<Arc<Self>, PairError> {
        let bad = || PairError::Failed { reason: "The saved pairing is damaged. Pair again.".into() };
        let (key, id) = (laptop.secret.parse().map_err(|_| bad())?, laptop.id.parse().map_err(|_| bad())?);
        Ok(Self::over(Net::Internet, key, id, tools, listener))
    }

    /// Gets the AI ready while the user is still talking.
    pub fn warm(&self) {
        let backend = self.backend.clone();
        if let Some(rt) = &self.rt {
            rt.spawn(async move {
                let _ = backend.lock().await.ensure_ready().await;
            });
        }
    }

    /// The user's yes or no to a [`Event::Question`].
    pub fn answer(&self, id: u64, yes: bool) {
        if let Some(a) = &self.answers {
            a.send(id, yes);
        }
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

impl Assistant {
    fn build(backend: Box<dyn Backend>, answers: Option<Answers>, state: Arc<Mutex<State>>, listener: Arc<dyn Listener>) -> Arc<Self> {
        log::start();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio runtime");
        Arc::new(Self { rt: Some(rt), backend: Arc::new(tokio::sync::Mutex::new(backend)), answers, state, listener })
    }

    fn over(net: Net, key: glide_link::SecretKey, laptop: glide_link::EndpointId, tools: Arc<dyn PhoneTools>, listener: Arc<dyn Listener>) -> Arc<Self> {
        let state: Arc<Mutex<State>> = Default::default();
        let (s, l) = (state.clone(), listener.clone());
        let side = move |x: Side| {
            let Some(turn) = s.lock().unwrap().current.as_ref().map(|c| c.0) else { return };
            l.on_event(turn, match x {
                Side::Say(text) => Event::Sentence { text },
                Side::Question { id, text } => Event::Question { id, text },
                Side::QuestionOver { id } => Event::QuestionOver { id },
            });
        };
        let b = LaptopBackend::new(net, key, laptop, Arc::new(Host(tools)), Arc::new(side));
        let answers = b.answers();
        Self::build(Box::new(b), Some(answers), state, listener)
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
    backend: Shared,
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
    if m.contains("your laptop") {
        m.into()
    } else if m.contains("could not reach") {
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
