//! Streamed Edge TTS: a persistent Python worker synthesizes sentences
//! concurrently; a player thread plays them strictly in order.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as stdmpsc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::json;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, watch};

const WORKER_SRC: &str = include_str!("tts_worker.py");
const PLAYER_TICK: Duration = Duration::from_millis(30);
const READY_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_WORKER_FAILURES: u32 = 3;

#[derive(Debug, Clone)]
pub struct TtsConfig {
    /// Python interpreter with the `edge_tts` package.
    pub python: PathBuf,
    /// Where to write the embedded worker script.
    pub worker_path: PathBuf,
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
    req_tx: mpsc::UnboundedSender<(u64, String)>,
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

    /// Starts the worker and the player. Must be called inside a tokio runtime.
    /// Problems (missing python, no audio device) degrade to text-only with a warning.
    pub fn start(cfg: TtsConfig) -> Tts {
        if !cfg.enabled {
            return Tts::disabled();
        }
        if !cfg.python.exists() {
            tracing::warn!(
                "voice offline: {} not found (run `glide setup`)",
                cfg.python.display()
            );
            return Tts::disabled();
        }
        if let Err(e) = write_worker(&cfg.worker_path) {
            tracing::warn!("voice offline: {e:#}");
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
        tokio::spawn(supervisor(cfg.clone(), req_rx, player_tx.clone()));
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
        let line = json!({"id": id, "text": sentence, "voice": voice, "rate": i.rate}).to_string();
        if i.req_tx.send((id, line)).is_err() {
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

fn write_worker(path: &PathBuf) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    if std::fs::read_to_string(path).ok().as_deref() != Some(WORKER_SRC) {
        std::fs::write(path, WORKER_SRC).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// Reads one reply frame. `Ok(None)` at end of stream. Skips READY and unknown lines.
pub async fn read_frame<R: AsyncBufRead + Unpin>(r: &mut R) -> std::io::Result<Option<PlayerMsg>> {
    let mut header = String::new();
    loop {
        header.clear();
        if r.read_line(&mut header).await? == 0 {
            return Ok(None);
        }
        let mut parts = header.trim_end().splitn(3, ' ');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("AUDIO"), Some(id), Some(len)) => {
                let (Ok(id), Ok(len)) = (id.parse::<u64>(), len.parse::<usize>()) else {
                    continue;
                };
                let mut buf = vec![0u8; len];
                r.read_exact(&mut buf).await?;
                return Ok(Some(if len == 0 { PlayerMsg::Skip(id) } else { PlayerMsg::Audio(id, buf) }));
            }
            (Some("ERR"), Some(id), msg) => {
                let Ok(id) = id.parse::<u64>() else { continue };
                tracing::warn!("tts failed for sentence {id}: {}", msg.unwrap_or(""));
                return Ok(Some(PlayerMsg::Skip(id)));
            }
            _ => continue,
        }
    }
}

struct Worker {
    _child: Child,
    stdin: ChildStdin,
    frames: mpsc::UnboundedReceiver<PlayerMsg>,
}

async fn spawn_worker(cfg: &TtsConfig) -> Result<Worker> {
    let mut child = Command::new(&cfg.python)
        .arg("-u")
        .arg(&cfg.worker_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", cfg.python.display()))?;
    let stdin = child.stdin.take().context("worker stdin")?;
    let mut stdout = BufReader::new(child.stdout.take().context("worker stdout")?);
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                tracing::debug!(target: "tts_worker", "{l}");
            }
        });
    }
    let mut first = String::new();
    match tokio::time::timeout(READY_TIMEOUT, stdout.read_line(&mut first)).await {
        Ok(Ok(n)) if n > 0 && first.trim() == "READY" => {}
        _ => bail!("tts worker did not start (is edge-tts installed? run `glide setup`)"),
    }
    let (ftx, frames) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(Some(msg)) = read_frame(&mut stdout).await {
            if ftx.send(msg).is_err() {
                break;
            }
        }
    });
    Ok(Worker { _child: child, stdin, frames })
}

async fn supervisor(
    cfg: TtsConfig,
    mut req_rx: mpsc::UnboundedReceiver<(u64, String)>,
    player: stdmpsc::Sender<PlayerMsg>,
) {
    let mut failures = 0u32;
    let mut outstanding: BTreeSet<u64> = BTreeSet::new();
    while failures < MAX_WORKER_FAILURES {
        let mut w = match spawn_worker(&cfg).await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!("{e:#}");
                failures += 1;
                tokio::time::sleep(Duration::from_millis(300)).await;
                continue;
            }
        };
        loop {
            tokio::select! {
                req = req_rx.recv() => match req {
                    None => return, // Tts handle dropped: shutting down
                    Some((id, mut line)) => {
                        outstanding.insert(id);
                        line.push('\n');
                        if w.stdin.write_all(line.as_bytes()).await.is_err() || w.stdin.flush().await.is_err() {
                            break;
                        }
                    }
                },
                frame = w.frames.recv() => match frame {
                    Some(msg) => {
                        let id = match &msg { PlayerMsg::Audio(id, _) | PlayerMsg::Skip(id) | PlayerMsg::Stop(id) => *id, PlayerMsg::Chime(_) | PlayerMsg::Pause(_) => continue };
                        if matches!(msg, PlayerMsg::Audio(..)) { failures = 0; }
                        outstanding.remove(&id);
                        let _ = player.send(msg);
                    }
                    None => break,
                },
            }
        }
        tracing::warn!("tts worker stopped; restarting");
        for id in std::mem::take(&mut outstanding) {
            let _ = player.send(PlayerMsg::Skip(id));
        }
        failures += 1;
    }
    tracing::warn!("voice offline: replies will be text only");
    for id in outstanding {
        let _ = player.send(PlayerMsg::Skip(id));
    }
    while let Some((id, _)) = req_rx.recv().await {
        let _ = player.send(PlayerMsg::Skip(id));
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

    #[tokio::test]
    async fn frames_parse() {
        let data: &[u8] = b"READY\nAUDIO 1 3\nabcERR 2 boom\nAUDIO 3 0\njunk\n";
        let mut r = BufReader::new(data);
        let mut got = vec![];
        while let Some(m) = read_frame(&mut r).await.unwrap() {
            got.push(m);
        }
        assert_eq!(
            got,
            vec![PlayerMsg::Audio(1, b"abc".to_vec()), PlayerMsg::Skip(2), PlayerMsg::Skip(3)]
        );
    }

    /// Needs network and an audio device. Run with
    /// `GLIDE_TTS_PYTHON=~/.local/share/glide/tts-venv/bin/python cargo test -p glide-voice -- --ignored`
    #[tokio::test]
    #[ignore = "needs network, audio and GLIDE_TTS_PYTHON"]
    async fn tts_live_speaks_two_sentences() {
        let python = std::env::var("GLIDE_TTS_PYTHON").expect("set GLIDE_TTS_PYTHON");
        let tts = Tts::start(TtsConfig {
            python: python.into(),
            worker_path: std::env::temp_dir().join("glide_tts_worker_test.py"),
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
