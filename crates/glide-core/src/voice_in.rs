//! Voice input for the runtime: hotkey toggles listening; speech is
//! transcribed and submitted as a turn.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glide_voice::{record_utterance, utterance_from_samples, Chime, EndReason, ListenConfig, Stt, Utterance};
use tokio::sync::OnceCell;

use crate::runtime::{Runtime, UiEvent};

#[derive(Debug, Clone)]
pub struct VoiceSetup {
    pub stt_dir: PathBuf,
    pub stt_threads: i32,
    pub vad_model: PathBuf,
    pub listen: ListenConfig,
    pub wake_words: Vec<String>,
}

pub(crate) struct VoiceIn {
    setup: VoiceSetup,
    stt: OnceCell<Result<Arc<Stt>, String>>,
    listening: Mutex<Option<Arc<AtomicBool>>>,
}

const MIN_SPEECH_MS: u64 = 300;

const STOP_PHRASES: &[&str] = &[
    "stop", "stop it", "stop that", "cancel", "cancel that", "never mind", "nevermind", "shut up",
    "be quiet", "quiet", "enough", "stop talking",
];

/// "Stop." / "Cancel!" / "never mind" → true.
pub fn is_stop_phrase(text: &str) -> bool {
    let norm: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' })
        .collect();
    let norm = norm.split_whitespace().collect::<Vec<_>>().join(" ");
    let norm = norm.trim_start_matches("glide ").trim_start_matches("okay ").trim_start_matches("ok ");
    STOP_PHRASES.contains(&norm)
}

impl VoiceIn {
    pub(crate) fn new(setup: VoiceSetup) -> Arc<VoiceIn> {
        Arc::new(VoiceIn { setup, stt: OnceCell::new(), listening: Mutex::new(None) })
    }

    /// Loads the speech model (once). Safe to call many times.
    pub(crate) async fn stt(&self) -> Result<Arc<Stt>, String> {
        self.stt
            .get_or_init(|| async {
                let dir = self.setup.stt_dir.clone();
                let threads = self.setup.stt_threads;
                let t = Instant::now();
                let r = tokio::task::spawn_blocking(move || Stt::load(&dir, threads))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| format!("{e:#}")))
                    .map(Arc::new);
                match &r {
                    Ok(_) => tracing::info!("speech model ready in {:?}", t.elapsed()),
                    Err(e) => tracing::warn!("speech model failed: {e}"),
                }
                r
            })
            .await
            .clone()
    }

    pub(crate) fn is_listening(&self) -> bool {
        self.listening.lock().unwrap().is_some()
    }
}

impl Runtime {
    /// Hotkey action: start listening, or finish listening early if already listening.
    pub fn toggle(self: &Arc<Self>) {
        let Some(v) = self.voice_in() else {
            self.notice("Voice input is not available.");
            return;
        };
        let flag = {
            let mut l = v.listening.lock().unwrap();
            if let Some(flag) = l.as_ref() {
                flag.store(true, Ordering::SeqCst);
                return;
            }
            let flag = Arc::new(AtomicBool::new(false));
            *l = Some(flag.clone());
            flag
        };
        // Barge-in: hold what Glide was saying, start listening.
        self.tts().pause();
        self.tts().chime(Chime::Listen);
        self.emit(UiEvent::Listening { active: true });
        let rt = self.clone();
        tokio::spawn(async move { rt.listen_once(v, flag, None).await });
    }

    /// Like pressing the hotkey and saying `samples` (16 kHz mono). For testing without a mic.
    pub fn hear(self: &Arc<Self>, samples: Vec<f32>) {
        let Some(v) = self.voice_in() else {
            return self.notice("Voice input is not available.");
        };
        let flag = Arc::new(AtomicBool::new(false));
        *v.listening.lock().unwrap() = Some(flag.clone());
        self.tts().pause();
        self.emit(UiEvent::Listening { active: true });
        let rt = self.clone();
        tokio::spawn(async move { rt.listen_once(v, flag, Some(samples)).await });
    }

    pub fn is_listening(&self) -> bool {
        self.voice_in().is_some_and(|v| v.is_listening())
    }

    async fn listen_once(self: Arc<Self>, v: Arc<VoiceIn>, flag: Arc<AtomicBool>, audio: Option<Vec<f32>>) {
        let vad = v.setup.vad_model.clone();
        let cfg = v.setup.listen.clone();
        let rt = self.clone();
        let res = tokio::task::spawn_blocking(move || match audio {
            Some(samples) => utterance_from_samples(&vad, cfg, &samples),
            None => {
                // Peak loudness per 50 ms, mapped so normal speech fills most of the range.
                let (mut peak, mut last) = (0f32, Instant::now());
                record_utterance(&vad, cfg, flag, || {}, |rms| {
                    peak = peak.max(rms);
                    if last.elapsed().as_millis() >= 50 {
                        let level = ((peak * 8.0).sqrt()).clamp(0.0, 1.0);
                        rt.emit(UiEvent::Level { rms: level });
                        peak = 0.0;
                        last = Instant::now();
                    }
                })
            }
        })
        .await;
        *v.listening.lock().unwrap() = None;
        self.emit(UiEvent::Listening { active: false });
        let utt = match res {
            Ok(Ok(u)) => u,
            Ok(Err(e)) => return self.unheard(&format!("Microphone problem: {e:#}")),
            Err(e) => return self.unheard(&format!("Listening failed: {e}")),
        };
        if utt.reason == EndReason::NoSpeech || utt.speech_ms() < MIN_SPEECH_MS {
            return self.unheard("Didn't catch that.");
        }
        self.tts().chime(Chime::Heard);
        let (text, stt_ms) = match self.transcribe(&v, utt).await {
            Ok(Some(t)) => t,
            Ok(None) => return self.unheard("Didn't catch that."),
            Err(e) => return self.unheard(&e),
        };
        self.act_on(text, stt_ms);
    }

    /// Nothing usable was said: tell the user, and carry on speaking if there was more.
    fn unheard(&self, why: &str) {
        self.tts().resume();
        self.notice(why);
    }

    /// `Ok(None)` if there were no words.
    async fn transcribe(&self, v: &VoiceIn, utt: Utterance) -> Result<Option<(String, u64)>, String> {
        let stt = v.stt().await.map_err(|e| format!("Speech model unavailable: {e}"))?;
        let t = Instant::now();
        let samples = utt.samples;
        let text = tokio::task::spawn_blocking(move || stt.transcribe(&samples)).await.unwrap_or_default();
        let words = text.chars().filter(|c| c.is_alphanumeric()).count() >= 2;
        Ok(words.then(|| (text, t.elapsed().as_millis() as u64)))
    }

    fn act_on(self: &Arc<Self>, text: String, stt_ms: u64) {
        self.emit(UiEvent::Heard { text: text.clone(), stt_ms });
        if self.pending_id().is_some() {
            self.tts().stop();
            if self.answer_by_voice(&text) {
                return;
            }
        }
        if is_stop_phrase(&text) {
            self.stop();
            self.tts().stop();
            return self.notice("Stopped.");
        }
        self.submit_spoken(text);
        // Nothing is held back any more, even if Glide was idle.
        self.tts().resume();
    }

    /// Transcribes one stretch of speech (None: no words, or no speech model).
    pub(crate) async fn hear_text(&self, samples: Vec<f32>) -> Option<String> {
        let stt = self.voice_in()?.stt().await.ok()?;
        tokio::task::spawn_blocking(move || stt.transcribe(&samples)).await.ok().filter(|t| !t.trim().is_empty())
    }

    /// The wake phrase was said, maybe with a request right after it.
    pub(crate) fn woken(self: &Arc<Self>, request: String) {
        if self.mic_taken() {
            return;
        }
        if request.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
            return self.toggle();
        }
        self.tts().chime(Chime::Heard);
        self.act_on(request, 0);
    }

    /// The user started talking over Glide: go quiet. Returns what Glide was just saying.
    pub(crate) fn hush(&self) -> String {
        let speaking = self.tts().is_speaking();
        self.tts().pause();
        self.emit(UiEvent::Listening { active: true });
        if !speaking {
            return String::new();
        }
        let mark = self.convo.lock().unwrap().mark().unwrap_or(0);
        self.tts().heard_since(mark)
    }

    /// False alarm: continue as if nothing happened.
    pub(crate) fn carry_on(&self) {
        self.emit(UiEvent::Listening { active: false });
        self.unheard("Carrying on…");
    }

    /// Too little was heard to be a request. It may still be a short "Stop!", the one
    /// thing that must not be missed; anything else was a false alarm.
    pub(crate) async fn heard_scrap(self: &Arc<Self>, samples: Vec<f32>, spoken: &str) {
        let text = self.hear_text(samples).await.unwrap_or_default();
        let text = crate::convo::without_echo(&text, spoken);
        tracing::debug!("scrap heard while busy: {text:?}");
        if self.mic_taken() || !ends_with_stop(text, spoken) {
            return self.carry_on();
        }
        self.emit(UiEvent::Listening { active: false });
        self.act_on("Stop.".into(), 0);
    }

    /// The user finished an utterance while Glide was busy.
    pub(crate) async fn heard_while_busy(self: &Arc<Self>, utt: Utterance, spoken: String) {
        let Some(v) = self.voice_in() else { return self.carry_on() };
        if utt.speech_ms() < MIN_SPEECH_MS {
            return self.heard_scrap(utt.samples, &spoken).await;
        }
        let (text, stt_ms) = match self.transcribe(&v, utt).await {
            Ok(Some(t)) => t,
            _ => return self.carry_on(),
        };
        // A yes/no question opened meanwhile: it has its own listening step, and stray
        // words must never answer it.
        if self.mic_taken() {
            return self.carry_on();
        }
        let called = crate::wake::after_wake(&text, &v.setup.wake_words, 0.5);
        let by_name = called.is_some();
        let text = called.unwrap_or(text);
        if text.is_empty() {
            // Just "hey Glide": they want Glide's attention.
            self.emit(UiEvent::Listening { active: false });
            return self.toggle();
        }
        let text = crate::convo::without_echo(&text, &spoken).to_string();
        if !is_stop_phrase(&text) && ((!by_name && is_stray(&text)) || crate::convo::is_echo(&text, &spoken)) {
            tracing::info!("ignored while busy: {text}");
            return self.carry_on();
        }
        self.emit(UiEvent::Listening { active: false });
        self.act_on(text, stt_ms);
    }
}

/// A stop phrase, perhaps after a leftover word or two of Glide's own speech. Glide
/// saying "stop" itself does not count.
fn ends_with_stop(text: &str, spoken: &str) -> bool {
    let w = words(text);
    let own = words(spoken);
    let stops = (w.len().saturating_sub(3)..w.len()).any(|i| is_stop_phrase(&w[i..].join(" ")));
    stops && w.len() <= 5 && !w.last().is_some_and(|l| own.contains(l))
}

fn words(text: &str) -> Vec<String> {
    let clean: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    clean.split_whitespace().map(str::to_string).collect()
}

/// Not worth interrupting work for: "mm-hmm", "okay", or a word or two, which is mostly
/// noise misheard as speech. ("Hey Glide, louder" still works: it is said by name.)
fn is_stray(text: &str) -> bool {
    words(text).len() < 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_phrases() {
        assert!(is_stop_phrase("Stop."));
        assert!(is_stop_phrase("  Cancel! "));
        assert!(is_stop_phrase("Never mind."));
        assert!(is_stop_phrase("Okay, stop."));
        assert!(!is_stop_phrase("Stop the music player"));
        assert!(!is_stop_phrase("Open Firefox"));
    }

    #[test]
    fn stop_in_a_scrap() {
        assert!(ends_with_stop("Stop.", "It was a fox."));
        assert!(ends_with_stop("It was stop", "It was a fox."));
        assert!(!ends_with_stop("It was a", "It was a fox."));
        assert!(!ends_with_stop("", ""));
        assert!(!ends_with_stop("the next stop", "Get off at the next stop."));
    }

    #[test]
    fn stray_words_do_not_interrupt() {
        for t in ["Mm-hmm.", "Okay.", "I think.", "I pulled.", ""] {
            assert!(is_stray(t), "{t}");
        }
        assert!(!is_stray("Make it shorter."));
        assert!(!is_stray("No, the other one."));
    }
}
