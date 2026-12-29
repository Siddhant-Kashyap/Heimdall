//! Streamed Edge TTS: sentences are synthesized concurrently (see [`crate::edge`]);
//! a player thread plays them strictly in order.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as stdmpsc;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

const PLAYER_TICK: Duration = Duration::from_millis(30);
/// Longest wait for one sentence's audio before skipping it.
const SYNTH_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct TtsConfig {
    pub voice: String,
    pub rate: String,
    pub enabled: bool,
}

#[derive(Debug, PartialEq)]
pub enum PlayerMsg {
    Audio(u64, Vec<u8>),
    Skip(u64),
    Stop(u64),
    /// Hold (true) or continue (false) speech; chimes still play.
    Pause(bool),
    Chime(Chime),
}

/// Short tones that confirm listening started / ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chime {
    Listen,
    Heard,
}

/// Handle to the speech pipeline. Cheap to clone.
#[derive(Clone)]
pub struct Tts {
    inner: Option<Arc<Inner>>,
}

struct Inner {
    req_tx: mpsc::UnboundedSender<Request>,
    player_tx: stdmpsc::Sender<PlayerMsg>,
    next_id: Arc<AtomicU64>,
    /// (next id the player is waiting for, sink is empty)
    progress: watch::Receiver<(u64, bool)>,
    /// First sentence that is not yet playing.
    started: Arc<AtomicU64>,
    /// Recent sentences, for knowing what the user has heard.
    recent: std::sync::Mutex<std::collections::VecDeque<(u64, String)>>,
    voice: std::sync::Mutex<String>,
    rate: String,
}

/// Friendly voice presets: (name, Edge voice id, description).
pub const VOICES: &[(&str, &str, &str)] = &[
    ("andrew", "en-US-AndrewNeural", "US · male · warm"),
    ("ava", "en-US-AvaNeural", "US · female · friendly"),
    ("neerja", "en-IN-NeerjaNeural", "Indian · female"),
    ("prabhat", "en-IN-PrabhatNeural", "Indian · male"),
];

/// "andrew" / "Ava" / "en-US-AndrewNeural" → Edge voice id. Unknown names are passed through
/// only if they look like a full Edge id (xx-XX-NameNeural).
pub fn resolve_voice(name: &str) -> Option<String> {
    let n = name.trim();
    if let Some((_, id, _)) = VOICES.iter().find(|(k, id, _)| k.eq_ignore_ascii_case(n) || id.eq_ignore_ascii_case(n)) {
        return Some(id.to_string());
    }
    let parts: Vec<&str> = n.split('-').collect();
    (parts.len() == 3 && n.ends_with("Neural")).then(|| n.to_string())
}

/// Edge voice id → preset name (or the id itself).
pub fn voice_label(id: &str) -> String {
    VOICES.iter().find(|(_, v, _)| *v == id).map(|(k, _, _)| k.to_string()).unwrap_or_else(|| id.to_string())
}

impl Tts {
    /// A pipeline that speaks nothing.
    pub fn disabled() -> Tts {
        Tts { inner: None }
    }

    /// Starts the player. Must be called inside a tokio runtime.
    /// Problems (no network, no audio device) degrade to text-only with a warning.
    pub fn start(cfg: TtsConfig) -> Tts {
        if !cfg.enabled {
            return Tts::disabled();
        }
        let next_id = Arc::new(AtomicU64::new(0));
        let (player_tx, player_rx) = stdmpsc::channel();
        let (progress_tx, progress) = watch::channel((0u64, true));
        let started = Arc::new(AtomicU64::new(0));
        let started2 = started.clone();
        std::thread::Builder::new()
            .name("glide-player".into())
            .spawn(move || player_thread(player_rx, progress_tx, started2))
            .expect("spawn player thread");
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        tokio::spawn(synthesizer(req_rx, player_tx.clone()));
        Tts {
            inner: Some(Arc::new(Inner {
                req_tx,
                player_tx,
                next_id,
                progress,
                started,
                recent: Default::default(),
                voice: std::sync::Mutex::new(cfg.voice),
                rate: cfg.rate,
            })),
        }
    }

    /// Switch voice for everything spoken from now on.
    pub fn set_voice(&self, voice: &str) {
        if let Some(i) = &self.inner {
            *i.voice.lock().unwrap() = voice.to_string();
        }
    }

    pub fn voice(&self) -> Option<String> {
        self.inner.as_ref().map(|i| i.voice.lock().unwrap().clone())
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// Queue one sentence. Sentences play in the order they were queued.
    pub fn speak(&self, sentence: &str) {
        let Some(i) = &self.inner else { return };
        let id = i.next_id.fetch_add(1, Ordering::SeqCst);
        {
            let mut r = i.recent.lock().unwrap();
            r.push_back((id, sentence.to_string()));
            while r.len() > 40 {
                r.pop_front();
            }
        }
        let voice = i.voice.lock().unwrap().clone();
        let req = Request { id, text: sentence.to_string(), voice, rate: i.rate.clone() };
        if i.req_tx.send(req).is_err() {
            let _ = i.player_tx.send(PlayerMsg::Skip(id));
        }
    }

    /// Silence now and drop everything queued.
    pub fn stop(&self) {
        let Some(i) = &self.inner else { return };
        let floor = i.next_id.load(Ordering::SeqCst);
        let _ = i.player_tx.send(PlayerMsg::Stop(floor));
    }

    /// Hold speech where it is. New sentences queue up behind it.
    pub fn pause(&self) {
        if let Some(i) = &self.inner {
            let _ = i.player_tx.send(PlayerMsg::Pause(true));
        }
    }

    /// Continue after [`Tts::pause`].
    pub fn resume(&self) {
        if let Some(i) = &self.inner {
            let _ = i.player_tx.send(PlayerMsg::Pause(false));
        }
    }

    /// Marks a point in the speech queue, for [`Tts::heard_since`].
    pub fn mark(&self) -> u64 {
        self.inner.as_ref().map_or(0, |i| i.next_id.load(Ordering::SeqCst))
    }

    /// What has been spoken aloud since `mark`, including the sentence playing now.
    pub fn heard_since(&self, mark: u64) -> String {
        let Some(i) = &self.inner else { return String::new() };
        let started = i.started.load(Ordering::SeqCst);
        let r = i.recent.lock().unwrap();
        r.iter().filter(|(id, _)| *id >= mark && *id < started).map(|(_, s)| s.trim()).collect::<Vec<_>>().join(" ")
    }

    /// Play a short tone now (does not wait for queued speech).
    pub fn chime(&self, chime: Chime) {
        if let Some(i) = &self.inner {
            let _ = i.player_tx.send(PlayerMsg::Chime(chime));
        }
    }

    pub fn is_speaking(&self) -> bool {
        let Some(i) = &self.inner else { return false };
        let (next_play, empty) = *i.progress.borrow();
        !(next_play >= i.next_id.load(Ordering::SeqCst) && empty)
    }

    /// Resolves once everything queued so far has been played (or skipped).
    pub async fn wait_idle(&self) {
        let Some(i) = &self.inner else { return };
        let target = i.next_id.load(Ordering::SeqCst);
        let mut rx = i.progress.clone();
        let _ = rx.wait_for(|(next_play, empty)| *next_play >= target && *empty).await;
    }
}

struct Request {
    id: u64,
    text: String,
    voice: String,
    rate: String,
}

/// Synthesizes every sentence at once as it arrives; the player puts them in order.
async fn synthesizer(mut req_rx: mpsc::UnboundedReceiver<Request>, player: stdmpsc::Sender<PlayerMsg>) {
    // Warn once per run of failures, not once per sentence.
    let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    while let Some(r) = req_rx.recv().await {
        let (player, failing) = (player.clone(), failing.clone());
        tokio::spawn(async move {
            let msg = match tokio::time::timeout(SYNTH_TIMEOUT, crate::edge::synth(&r.text, &r.voice, &r.rate)).await {
                Ok(Ok(mp3)) => {
                    failing.store(false, Ordering::Relaxed);
                    if mp3.is_empty() { PlayerMsg::Skip(r.id) } else { PlayerMsg::Audio(r.id, mp3) }
                }
                Ok(Err(e)) => {
                    if !failing.swap(true, Ordering::Relaxed) {
                        tracing::warn!("voice: {e:#}; replies are text only until it works again");
                    }
                    PlayerMsg::Skip(r.id)
                }
                Err(_) => {
                    if !failing.swap(true, Ordering::Relaxed) {
                        tracing::warn!("voice: the voice service is too slow; skipping");
                    }
                    PlayerMsg::Skip(r.id)
                }
            };
            let _ = player.send(msg);
        });
    }
}

fn player_thread(rx: stdmpsc::Receiver<PlayerMsg>, progress: watch::Sender<(u64, bool)>, started: Arc<AtomicU64>) {
    let output = rodio::OutputStream::try_default()
        .map_err(|e| e.to_string())
        .and_then(|(stream, handle)| {
            let sinks = rodio::Sink::try_new(&handle).and_then(|s| Ok((s, rodio::Sink::try_new(&handle)?)));
            sinks.map(|s| (stream, s)).map_err(|e| e.to_string())
        });
    // Chimes get their own sink so they sound even while speech is paused.
    let (_stream, sink, chimes) = match output {
        Ok((o, (speech, chimes))) => (Some(o), Some(speech), Some(chimes)),
        Err(e) => {
            tracing::warn!("no audio output ({e}); voice disabled");
            (None, None, None)
        }
    };
    let mut next_play = 0u64;
    let mut pending: BTreeMap<u64, Option<Vec<u8>>> = BTreeMap::new();
    loop {
        match rx.recv_timeout(PLAYER_TICK) {
            Ok(PlayerMsg::Audio(id, bytes)) if id >= next_play => {
                pending.insert(id, Some(bytes));
            }
            Ok(PlayerMsg::Skip(id)) if id >= next_play => {
                pending.insert(id, None);
            }
            Ok(PlayerMsg::Stop(floor)) => {
                if let Some(s) = &sink {
                    s.clear();
                    s.play();
                }
                pending.retain(|k, _| *k >= floor);
                next_play = next_play.max(floor);
            }
            Ok(PlayerMsg::Pause(p)) => {
                if let Some(s) = &sink {
                    if p { s.pause() } else { s.play() }
                }
            }
            Ok(PlayerMsg::Chime(c)) => {
                if let Some(s) = &chimes {
                    use rodio::Source;
                    let (freq, ms) = match c {
                        Chime::Listen => (880.0, 90),
                        Chime::Heard => (587.0, 70),
                    };
                    s.append(
                        rodio::source::SineWave::new(freq)
                            .take_duration(Duration::from_millis(ms))
                            .fade_in(Duration::from_millis(10))
                            .amplify(0.12),
                    );
                }
            }
            Ok(_) => {} // late audio for a stopped sentence
            Err(stdmpsc::RecvTimeoutError::Timeout) => {}
            Err(stdmpsc::RecvTimeoutError::Disconnected) => break,
        }
        while let Some(entry) = pending.remove(&next_play) {
            if let (Some(bytes), Some(s)) = (entry, &sink) {
                match rodio::Decoder::new(Cursor::new(bytes)) {
                    Ok(src) => s.append(src),
                    Err(e) => tracing::warn!("could not decode speech audio: {e}"),
                }
            }
            next_play += 1;
        }
        let empty = sink.as_ref().map_or(true, |s| s.empty());
        // Everything handed over except what still waits behind the one playing.
        let waiting = sink.as_ref().map_or(0, |s| s.len().saturating_sub(1)) as u64;
        started.store(next_play.saturating_sub(waiting), Ordering::SeqCst);
        progress.send_if_modified(|p| {
            let new = (next_play, empty);
            let changed = *p != new;
            *p = new;
            changed
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs network and an audio device. `cargo test -p glide-voice tts_live -- --ignored`
    #[tokio::test]
    #[ignore = "needs network and audio"]
    async fn tts_live_speaks_two_sentences() {
        let tts = Tts::start(TtsConfig {
            voice: "en-IN-NeerjaNeural".into(),
            rate: "+10%".into(),
            enabled: true,
        });
        assert!(tts.is_enabled());
        let t = std::time::Instant::now();
        tts.speak("Testing one.");
        tts.speak("Testing two.");
        assert!(tts.is_speaking());
        tokio::time::timeout(Duration::from_secs(20), tts.wait_idle()).await.unwrap();
        assert!(!tts.is_speaking());
        eprintln!("spoke two sentences in {:?}", t.elapsed());
    }
}

#[cfg(test)]
mod voice_tests {
    use super::*;
    #[test]
    fn resolves_presets() {
        assert_eq!(resolve_voice("Andrew").as_deref(), Some("en-US-AndrewNeural"));
        assert_eq!(resolve_voice("ava").as_deref(), Some("en-US-AvaNeural"));
        assert_eq!(resolve_voice("en-GB-SoniaNeural").as_deref(), Some("en-GB-SoniaNeural"));
        assert_eq!(resolve_voice("bob"), None);
        assert_eq!(voice_label("en-IN-NeerjaNeural"), "neerja");
    }
}
