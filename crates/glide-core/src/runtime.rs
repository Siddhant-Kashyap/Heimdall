//! The runtime: runs one turn at a time from a queue, streams replies to
//! speech and to subscribers, and supports stop.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use glide_backends::{Backend, BackendEvent};
use glide_voice::{SentenceSplitter, Tts};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::convo::{Convo, Cut};

const EVENT_CAPACITY: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    TurnStarted { turn: u64, text: String },
    AssistantDelta { turn: u64, text: String },
    Activity { turn: u64, text: String },
    /// outcome: "done" | "cancelled" | "error: …"
    TurnEnded { turn: u64, outcome: String },
    /// The microphone opened (true) or closed (false).
    Listening { active: bool },
    /// What the user said, and how long transcription took.
    Heard { text: String, stt_ms: u64 },
    /// A short message for the user (e.g. "Didn't catch that.").
    Notice { text: String },
    /// Glide needs a yes/no from the user.
    ConfirmRequest { id: u64, question: String },
    ConfirmResolved { id: u64, approved: bool },
    /// Microphone loudness while listening, 0..1 (about 20 per second).
    Level { rms: f32 },
    /// Glide started (true) or finished (false) speaking.
    Speaking { active: bool },
    /// The speaking voice changed (preset name, e.g. "andrew").
    Voice { name: String },
}

impl UiEvent {
    pub fn turn(&self) -> u64 {
        match self {
            UiEvent::TurnStarted { turn, .. }
            | UiEvent::AssistantDelta { turn, .. }
            | UiEvent::Activity { turn, .. }
            | UiEvent::TurnEnded { turn, .. } => *turn,
            UiEvent::Listening { .. }
            | UiEvent::Heard { .. }
            | UiEvent::Notice { .. }
            | UiEvent::ConfirmRequest { .. }
            | UiEvent::ConfirmResolved { .. }
            | UiEvent::Level { .. }
            | UiEvent::Speaking { .. }
            | UiEvent::Voice { .. } => 0,
        }
    }
}

struct Job {
    turn: u64,
    text: String,
    cancel: CancellationToken,
    voice: bool,
}

pub struct Runtime {
    shell: Arc<crate::shell::ShellBridge>,
    desktop: Arc<dyn crate::desktop::Desktop>,
    immersive: crate::immersive::Immersive,
    host: std::sync::OnceLock<std::sync::Weak<crate::confirm::RuntimeHost>>,
    queue: mpsc::UnboundedSender<Job>,
    events: broadcast::Sender<UiEvent>,
    /// Turns that are queued or running, with their cancel tokens.
    active: Arc<Mutex<Vec<(u64, CancellationToken)>>>,
    tts: Tts,
    next_turn: AtomicU64,
    pub(crate) convo: Arc<Mutex<Convo>>,
    /// The last request was spoken (so the user is at the microphone).
    by_voice: AtomicBool,
    /// Listening while busy: 0 off, 1 only while silent, 2 also while speaking.
    pub(crate) barge: AtomicU8,
    backend_name: &'static str,
    voice: Option<Arc<crate::voice_in::VoiceIn>>,
    pub(crate) pending: Mutex<Option<crate::confirm::PendingConfirm>>,
    pub(crate) next_confirm: AtomicU64,
    /// Keeps the MCP server alive as long as the runtime.
    _mcp: Mutex<Option<glide_mcp::McpServer>>,
}

impl Runtime {
    /// Starts the turn loop and warms the backend. Call inside a tokio runtime.
    pub fn start(backend: Box<dyn Backend>, tts: Tts) -> Arc<Runtime> {
        Self::start_with_voice(backend, tts, None)
    }

    /// Like [`Runtime::start`], with microphone input. The speech model loads in the background.
    pub fn start_with_voice(
        backend: Box<dyn Backend>,
        tts: Tts,
        voice: Option<crate::voice_in::VoiceSetup>,
    ) -> Arc<Runtime> {
        let voice = voice.map(crate::voice_in::VoiceIn::new);
        if let Some(v) = voice.clone() {
            tokio::spawn(async move {
                let _ = v.stt().await;
            });
        }
        let (queue, rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let active = Arc::new(Mutex::new(Vec::new()));
        let convo = Arc::new(Mutex::new(Convo::default()));
        let shell = Arc::new(crate::shell::ShellBridge::default());
        let rt = Arc::new(Runtime {
            desktop: crate::desktop::native(shell.clone()),
            shell,
            immersive: Default::default(),
            host: std::sync::OnceLock::new(),
            queue,
            events: events.clone(),
            active: active.clone(),
            tts: tts.clone(),
            next_turn: AtomicU64::new(1),
            convo: convo.clone(),
            by_voice: AtomicBool::new(false),
            barge: AtomicU8::new(0),
            backend_name: backend.name(),
            voice,
            pending: Mutex::new(None),
            next_confirm: AtomicU64::new(1),
            _mcp: Mutex::new(None),
        });
        tokio::spawn(speaking_watch(Arc::downgrade(&rt), tts.clone()));
        tokio::spawn(turn_loop(backend, rx, events, active, tts, convo));
        rt
    }

    /// Switch voice now (no restart). Says a short hello in the new voice.
    pub fn set_voice(&self, voice_id: &str) {
        self.tts.stop();
        self.tts.set_voice(voice_id);
        let name = glide_voice::voice_label(voice_id);
        let mut pretty = name.clone();
        if let Some(c) = pretty.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        self.tts.speak(&format!("Hi, I'm {pretty}."));
        self.emit(UiEvent::Voice { name });
    }

    pub fn voice_name(&self) -> String {
        self.tts.voice().map(|v| glide_voice::voice_label(&v)).unwrap_or_else(|| "off".into())
    }

    /// Runs a screen request the same way the agent's tools do (shell + accessibility).
    pub async fn screen(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        use glide_mcp::Host;
        match self.host.get().and_then(std::sync::Weak::upgrade) {
            Some(h) => h.screen(method, params).await,
            None => self.shell.call(method, params, std::time::Duration::from_secs(60)).await,
        }
    }

    pub(crate) fn set_host(&self, host: &Arc<crate::confirm::RuntimeHost>) {
        let _ = self.host.set(Arc::downgrade(host));
    }

    pub fn immersive_on(&self) -> bool {
        self.immersive.is_on()
    }

    /// A short message in the notch.
    pub fn show_notice(&self, text: &str) {
        self.notice(text);
    }

    pub(crate) fn immersive_state(&self) -> &crate::immersive::Immersive {
        &self.immersive
    }

    /// Immersive mode: show the launcher, toggle, or turn it off.
    pub async fn immersive(self: &Arc<Self>, action: crate::immersive::Action, sites: &[(String, String, String)]) -> anyhow::Result<()> {
        self.immersive.act(self, action, sites).await
    }

    /// Glide's eyes and hands (the GNOME Shell extension).
    /// Glide's eyes and hands on this computer.
    pub fn desktop(&self) -> &Arc<dyn crate::desktop::Desktop> {
        &self.desktop
    }

    pub fn shell(&self) -> &Arc<crate::shell::ShellBridge> {
        &self.shell
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    /// Queue a user message. Returns its turn id.
    pub fn submit(&self, text: String) -> u64 {
        self.enqueue(text, false)
    }

    /// Queue something the user said. If Glide was still working or talking, that is cut
    /// short and the agent is told what was interrupted.
    pub(crate) fn submit_spoken(&self, text: String) -> u64 {
        if self.is_busy() {
            self.cut(Cut::Interrupted);
        }
        self.enqueue(text, true)
    }

    fn enqueue(&self, text: String, voice: bool) -> u64 {
        self.by_voice.store(voice, Ordering::SeqCst);
        let turn = self.next_turn.fetch_add(1, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        self.active.lock().unwrap().push((turn, cancel.clone()));
        if self.queue.send(Job { turn, text, cancel, voice }).is_err() {
            self.finish(turn, "error: runtime stopped".into());
        }
        turn
    }

    /// Keep `server` running for the runtime's lifetime.
    pub fn keep_mcp(&self, server: glide_mcp::McpServer) {
        *self._mcp.lock().unwrap() = Some(server);
    }

    /// The running (or most recently queued) turn id, 0 if none.
    pub fn current_turn(&self) -> u64 {
        self.active.lock().unwrap().first().map(|(t, _)| *t).unwrap_or(0)
    }

    /// Cancel the running turn, drop queued ones, and silence speech.
    pub fn stop(&self) {
        if self.is_busy() {
            self.cut(Cut::Stopped);
        } else {
            self.answer(false);
            self.tts.stop();
        }
    }

    fn cut(&self, how: Cut) {
        {
            let mut c = self.convo.lock().unwrap();
            let heard = c.mark().map(|m| self.tts.heard_since(m)).unwrap_or_default();
            c.cut(how, &heard);
        }
        self.answer(false);
        for (_, token) in self.active.lock().unwrap().iter() {
            token.cancel();
        }
        self.tts.stop();
    }

    pub fn is_busy(&self) -> bool {
        !self.active.lock().unwrap().is_empty() || self.tts.is_speaking()
    }

    /// True while the user should be able to talk over Glide.
    pub(crate) fn wants_barge(&self, echo_free: bool) -> bool {
        self.by_voice.load(Ordering::SeqCst)
            && !self.mic_taken()
            && self.is_busy()
            && (echo_free || !self.tts.is_speaking())
    }

    /// The busy-time listener has the microphone now, so the wake word can rest.
    pub(crate) fn barge_covers(&self) -> bool {
        let b = self.barge.load(Ordering::SeqCst);
        b > 0 && self.wants_barge(b == 2)
    }

    /// The microphone is in use for a hotkey request, or a yes/no question is open.
    pub(crate) fn mic_taken(&self) -> bool {
        self.is_listening() || self.pending_id().is_some()
    }

    pub fn is_speaking(&self) -> bool {
        self.tts.is_speaking()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<UiEvent> {
        self.events.subscribe()
    }

    pub async fn wait_speech_idle(&self) {
        self.tts.wait_idle().await;
    }

    pub(crate) fn voice_in(&self) -> Option<Arc<crate::voice_in::VoiceIn>> {
        self.voice.clone()
    }

    pub(crate) fn tts(&self) -> &Tts {
        &self.tts
    }

    pub(crate) fn emit(&self, ev: UiEvent) {
        let _ = self.events.send(ev);
    }

    pub(crate) fn notice(&self, text: &str) {
        self.emit(UiEvent::Notice { text: text.to_string() });
    }

    fn finish(&self, turn: u64, outcome: String) {
        self.active.lock().unwrap().retain(|(t, _)| *t != turn);
        let _ = self.events.send(UiEvent::TurnEnded { turn, outcome });
    }
}

async fn turn_loop(
    mut backend: Box<dyn Backend>,
    mut rx: mpsc::UnboundedReceiver<Job>,
    events: broadcast::Sender<UiEvent>,
    active: Arc<Mutex<Vec<(u64, CancellationToken)>>>,
    tts: Tts,
    convo: Arc<Mutex<Convo>>,
) {
    if let Err(e) = backend.ensure_ready().await {
        tracing::warn!("backend not ready: {e:#}");
    }
    while let Some(job) = rx.recv().await {
        let outcome = if job.cancel.is_cancelled() {
            // Cut before it began: don't lose it.
            convo.lock().unwrap().skipped(&job.text);
            "cancelled".to_string()
        } else {
            // Typed requests go to the agent as they are unless something was interrupted.
            let prompt = {
                let mut c = convo.lock().unwrap();
                let p = c.compose(&job.text);
                c.started(job.turn, &job.text, tts.mark());
                p
            };
            tracing::debug!(voice = job.voice, "prompt: {prompt}");
            let _ = events.send(UiEvent::TurnStarted { turn: job.turn, text: job.text.clone() });
            run_turn(backend.as_mut(), &job, &prompt, &events, &tts, &convo).await
        };
        convo.lock().unwrap().finished(job.turn, outcome == "done");
        active.lock().unwrap().retain(|(t, _)| *t != job.turn);
        let _ = events.send(UiEvent::TurnEnded { turn: job.turn, outcome });
    }
}

async fn run_turn(
    backend: &mut dyn Backend,
    job: &Job,
    prompt: &str,
    events: &broadcast::Sender<UiEvent>,
    tts: &Tts,
    convo: &Mutex<Convo>,
) -> String {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let turn = job.turn;
    let send = backend.send(prompt, tx, job.cancel.clone());
    let consume = async {
        let mut splitter = SentenceSplitter::default();
        let speak = |s: String| {
            if !job.cancel.is_cancelled() {
                tts.speak(&s);
            }
        };
        let mut outcome = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                BackendEvent::TextDelta { text } => {
                    let _ = events.send(UiEvent::AssistantDelta { turn, text: text.clone() });
                    splitter.push(&text).into_iter().for_each(speak);
                }
                BackendEvent::ToolUse { name, summary } => {
                    let text = if summary.is_empty() { name } else { format!("{name}: {summary}") };
                    convo.lock().unwrap().step(turn, &text);
                    let _ = events.send(UiEvent::Activity { turn, text });
                }
                BackendEvent::ToolResult { .. } => {}
                BackendEvent::Done { .. } => {
                    splitter.flush().into_iter().for_each(speak);
                    outcome = Some("done".to_string());
                }
                BackendEvent::Cancelled => outcome = Some("cancelled".to_string()),
                BackendEvent::Error { message } => {
                    splitter.flush().into_iter().for_each(speak);
                    outcome = Some(format!("error: {message}"));
                }
            }
        }
        outcome
    };
    let (res, outcome) = tokio::join!(send, consume);
    outcome.unwrap_or_else(|| match res {
        Err(e) => format!("error: {e:#}"),
        Ok(()) => "error: the agent ended without a result".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::time::Duration;
    use tokio::sync::mpsc::UnboundedSender;

    struct Scripted(Vec<BackendEvent>);

    #[async_trait]
    impl Backend for Scripted {
        fn name(&self) -> &'static str {
            "scripted"
        }
        async fn ensure_ready(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send(&mut self, _: &str, tx: UnboundedSender<BackendEvent>, _: CancellationToken) -> anyhow::Result<()> {
            for e in self.0.clone() {
                let _ = tx.send(e);
            }
            Ok(())
        }
        async fn reset(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    struct WaitsForCancel;

    #[async_trait]
    impl Backend for WaitsForCancel {
        fn name(&self) -> &'static str {
            "waits"
        }
        async fn ensure_ready(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send(&mut self, _: &str, tx: UnboundedSender<BackendEvent>, c: CancellationToken) -> anyhow::Result<()> {
            c.cancelled().await;
            let _ = tx.send(BackendEvent::Cancelled);
            Ok(())
        }
        async fn reset(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    async fn collect_until_ended(rx: &mut broadcast::Receiver<UiEvent>, turn: u64) -> Vec<UiEvent> {
        let mut out = vec![];
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
            if ev.turn() != turn {
                continue;
            }
            let end = matches!(ev, UiEvent::TurnEnded { .. });
            out.push(ev);
            if end {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn events_in_order() {
        let rt = Runtime::start(
            Box::new(Scripted(vec![
                BackendEvent::TextDelta { text: "Hi. ".into() },
                BackendEvent::ToolUse { name: "Read".into(), summary: "a.txt".into() },
                BackendEvent::TextDelta { text: "Bye.".into() },
                BackendEvent::Done { session_id: None, cost_usd: None, duration_ms: None },
            ])),
            Tts::disabled(),
        );
        let mut rx = rt.subscribe();
        let t = rt.submit("hello".into());
        let evs = collect_until_ended(&mut rx, t).await;
        assert_eq!(
            evs,
            vec![
                UiEvent::TurnStarted { turn: t, text: "hello".into() },
                UiEvent::AssistantDelta { turn: t, text: "Hi. ".into() },
                UiEvent::Activity { turn: t, text: "Read: a.txt".into() },
                UiEvent::AssistantDelta { turn: t, text: "Bye.".into() },
                UiEvent::TurnEnded { turn: t, outcome: "done".into() },
            ]
        );
        assert!(!rt.is_busy());
    }

    #[tokio::test]
    async fn stop_cancels_running_and_queued() {
        let rt = Runtime::start(Box::new(WaitsForCancel), Tts::disabled());
        let mut rx = rt.subscribe();
        let t1 = rt.submit("one".into());
        let t2 = rt.submit("two".into());
        assert!(rt.is_busy());
        rt.stop();
        let e1 = collect_until_ended(&mut rx, t1).await;
        assert_eq!(e1.last().unwrap(), &UiEvent::TurnEnded { turn: t1, outcome: "cancelled".into() });
        let e2 = collect_until_ended(&mut rx, t2).await;
        assert_eq!(e2, vec![UiEvent::TurnEnded { turn: t2, outcome: "cancelled".into() }]);
        assert!(!rt.is_busy());
    }

    /// Remembers every prompt; the first one runs until cancelled.
    struct Recorder(Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl Backend for Recorder {
        fn name(&self) -> &'static str {
            "recorder"
        }
        async fn ensure_ready(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send(&mut self, p: &str, tx: UnboundedSender<BackendEvent>, c: CancellationToken) -> anyhow::Result<()> {
            let n = {
                let mut v = self.0.lock().unwrap();
                v.push(p.to_string());
                v.len()
            };
            if n == 1 {
                let _ = tx.send(BackendEvent::ToolUse { name: "open_app".into(), summary: "Chrome".into() });
                c.cancelled().await;
                let _ = tx.send(BackendEvent::Cancelled);
            } else {
                let _ = tx.send(BackendEvent::Done { session_id: None, cost_usd: None, duration_ms: None });
            }
            Ok(())
        }
        async fn reset(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn speaking_again_redirects_the_turn_and_keeps_context() {
        let prompts = Arc::new(Mutex::new(vec![]));
        let rt = Runtime::start(Box::new(Recorder(prompts.clone())), Tts::disabled());
        let mut rx = rt.subscribe();
        let t1 = rt.submit_spoken("find flights to Delhi".into());
        // Wait until it is under way.
        while !matches!(rx.recv().await.unwrap(), UiEvent::Activity { .. }) {}
        assert!(rt.wants_barge(true), "a spoken request can be talked over");
        let t2 = rt.submit_spoken("for Friday".into());
        assert_eq!(collect_until_ended(&mut rx, t1).await.last().unwrap(), &UiEvent::TurnEnded { turn: t1, outcome: "cancelled".into() });
        let evs = collect_until_ended(&mut rx, t2).await;
        assert_eq!(evs[0], UiEvent::TurnStarted { turn: t2, text: "for Friday".into() }, "the note stays out of the UI");
        let t3 = rt.submit("thanks".into());
        collect_until_ended(&mut rx, t3).await;
        assert!(!rt.wants_barge(true), "typed requests never open the microphone");
        let p = prompts.lock().unwrap().clone();
        assert!(p[1].contains("find flights to Delhi") && p[1].contains("open_app: Chrome") && p[1].ends_with("for Friday"), "{}", p[1]);
        assert_eq!(p[2], "thanks", "nothing carried after a finished turn");
    }

    #[tokio::test]
    async fn missing_terminal_event_is_an_error() {
        let rt = Runtime::start(Box::new(Scripted(vec![])), Tts::disabled());
        let mut rx = rt.subscribe();
        let t = rt.submit("x".into());
        let evs = collect_until_ended(&mut rx, t).await;
        assert!(matches!(evs.last().unwrap(), UiEvent::TurnEnded { outcome, .. } if outcome.starts_with("error")));
    }
}

/// Emits `Speaking` when playback starts or stops.
async fn speaking_watch(rt: std::sync::Weak<Runtime>, tts: Tts) {
    let mut was = false;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let Some(rt) = rt.upgrade() else { return };
        let now = tts.is_speaking();
        if now != was {
            was = now;
            rt.emit(UiEvent::Speaking { active: now });
        }
    }
}
