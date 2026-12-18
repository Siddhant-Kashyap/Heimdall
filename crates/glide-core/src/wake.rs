//! Always-on wake word listener (off unless the user sets `voice.wake_words`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use glide_voice::{Mic, MicRead, WakeWords};

use crate::runtime::Runtime;

pub struct WakeSetup {
    pub model_dir: PathBuf,
    pub phrases: Vec<String>,
    pub sensitivity: f32,
}

/// Stops the listener when dropped.
pub struct WakeHandle {
    stop: Arc<AtomicBool>,
}

impl Drop for WakeHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Starts listening for the wake phrases. A hit acts like pressing the hotkey.
pub fn start(setup: WakeSetup, rt: &Arc<Runtime>) -> anyhow::Result<WakeHandle> {
    // Load in the foreground so config mistakes surface at startup.
    let ww = WakeWords::load(&setup.model_dir, &setup.phrases, setup.sensitivity)?;
    let stop = Arc::new(AtomicBool::new(false));
    let (rt_weak, stop2) = (Arc::downgrade(rt), stop.clone());
    let handle = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("glide-wake".into())
        .spawn(move || run(ww, rt_weak, stop2, handle))?;
    tracing::info!("wake word on: {}", setup.phrases.join(", "));
    Ok(WakeHandle { stop })
}

fn run(mut ww: WakeWords, rt: Weak<Runtime>, stop: Arc<AtomicBool>, handle: tokio::runtime::Handle) {
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Ordering::SeqCst) {
        let mic = match Mic::open() {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("wake word: {e:#}; retrying");
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        backoff = Duration::from_secs(1);
        let mut cooldown_until = Instant::now();
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let chunk = match mic.read(Duration::from_millis(200)) {
                MicRead::Audio(c) => c,
                MicRead::Timeout => continue,
                MicRead::Closed => break, // device went away: reopen
            };
            let Some(rt) = rt.upgrade() else { return };
            // While Glide is already listening the phrase is irrelevant.
            if rt.is_listening() || Instant::now() < cooldown_until {
                continue;
            }
            if let Some(phrase) = ww.feed(&chunk) {
                tracing::info!("wake word: {phrase}");
                cooldown_until = Instant::now() + Duration::from_millis(1500);
                let rt2 = rt.clone();
                handle.spawn(async move { rt2.toggle() });
            }
        }
    }
}
