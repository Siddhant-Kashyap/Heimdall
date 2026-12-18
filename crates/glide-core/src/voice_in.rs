//! Voice input for the runtime: hotkey toggles listening; speech is
//! transcribed and submitted as a turn.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glide_voice::{record_utterance, utterance_from_samples, Chime, EndReason, ListenConfig, Stt};
use tokio::sync::OnceCell;

use crate::runtime::{Runtime, UiEvent};

#[derive(Debug, Clone)]
pub struct VoiceSetup {
    pub stt_dir: PathBuf,
    pub stt_threads: i32,
    pub vad_model: PathBuf,
    pub listen: ListenConfig,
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
        // Barge-in: stop talking, start listening.
        self.tts().stop();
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
        self.tts().stop();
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
            Ok(Err(e)) => return self.notice(&format!("Microphone problem: {e:#}")),
            Err(e) => return self.notice(&format!("Listening failed: {e}")),
        };
        if utt.reason == EndReason::NoSpeech || utt.speech_ms() < MIN_SPEECH_MS {
            return self.notice("Didn't catch that.");
        }
        self.tts().chime(Chime::Heard);
        let stt = match v.stt().await {
            Ok(s) => s,
            Err(e) => return self.notice(&format!("Speech model unavailable: {e}")),
        };
        let t = Instant::now();
        let samples = utt.samples;
        let text = tokio::task::spawn_blocking(move || stt.transcribe(&samples)).await.unwrap_or_default();
        let stt_ms = t.elapsed().as_millis() as u64;
        if text.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
            return self.notice("Didn't catch that.");
        }
        self.emit(UiEvent::Heard { text: text.clone(), stt_ms });
        if self.answer_by_voice(&text) {
            return;
        }
        if is_stop_phrase(&text) {
            self.stop();
            return self.notice("Stopped.");
        }
        self.submit(text);
    }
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
}
