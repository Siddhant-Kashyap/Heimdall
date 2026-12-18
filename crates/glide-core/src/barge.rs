//! Talking over Glide: while it works on a spoken request or speaks, an echo-cancelled
//! microphone listens. Speech pauses Glide at once; what happens next depends on the
//! words (see `Runtime::heard_while_busy`).

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use glide_voice::echo::EchoCanceller;
use glide_voice::{EndReason, Endpointer, ListenConfig, Mic, MicRead, SAMPLE_RATE};

use crate::runtime::{Runtime, UiEvent};

/// Keep the microphone this long after Glide goes quiet, so a late start is not cut.
const LINGER: Duration = Duration::from_millis(600);
/// Start a fresh detector after this much quiet.
const WINDOW_MS: u32 = 15_000;
/// Audio replayed into a fresh detector, so speech at the seam is kept whole.
const OVERLAP: usize = SAMPLE_RATE as usize * 8 / 10;
/// While Glide speaks, quieter sounds are taken for what is left of its own voice. The
/// echo canceller needs a few seconds to adapt, so the bar starts higher. (RMS levels.)
const ADAPT: Duration = Duration::from_secs(3);
const FLOOR_ADAPTING: f32 = 0.045; // -27 dB
const FLOOR: f32 = 0.022; // -33 dB
/// After pausing for a sound, carry on if no speech is recognised in it by then.
const CONFIRM: Duration = Duration::from_millis(900);

/// What is left of Glide's voice ends when it pauses; a person talks on. Speech that does
/// not outlast the pause by this much can only be a "stop".
const OUTLAST: usize = SAMPLE_RATE as usize * 35 / 100;

pub(crate) struct BargeSetup {
    pub runtime_dir: PathBuf,
    pub vad_model: PathBuf,
    pub listen: ListenConfig,
}

pub(crate) fn start(rt: &Arc<Runtime>, setup: BargeSetup) {
    let (rt, handle) = (Arc::downgrade(rt), tokio::runtime::Handle::current());
    let spawned = std::thread::Builder::new().name("glide-barge".into()).spawn(move || {
        // Test hook: capture from a given PipeWire node.
        let mic = std::env::var("GLIDE_MIC_NODE").ok();
        let mut ec = match EchoCanceller::start(&setup.runtime_dir, mic.as_deref()) {
            Ok(ec) => {
                tracing::info!("you can talk over Glide (echo cancellation on)");
                Some(ec)
            }
            Err(e) => {
                tracing::warn!("{e:#}: you can interrupt Glide while it thinks, but not while it speaks");
                None
            }
        };
        if let Some(r) = rt.upgrade() {
            r.barge.store(if ec.is_some() { 2 } else { 1 }, std::sync::atomic::Ordering::SeqCst);
        }
        let mut retry_at = Instant::now();
        let mut adapted = Duration::ZERO; // how much of Glide's speech the canceller has had
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let Some(r) = rt.upgrade() else { return };
            if !r.wants_barge(ec.is_some()) || Instant::now() < retry_at {
                continue;
            }
            drop(r);
            if ec.as_mut().is_some_and(|e| !e.alive()) {
                ec = EchoCanceller::start(&setup.runtime_dir, mic.as_deref()).ok();
                adapted = Duration::ZERO;
                if let Some(r) = rt.upgrade() {
                    r.barge.store(if ec.is_some() { 2 } else { 1 }, std::sync::atomic::Ordering::SeqCst);
                }
                continue;
            }
            let opened = match &ec {
                Some(e) => e.open(),
                None => Mic::open(),
            };
            let result = opened.and_then(|m| watch(&rt, &setup, m, ec.is_some(), &mut adapted, &handle));
            if let Err(e) = result {
                tracing::warn!("listening while busy: {e:#}");
                retry_at = Instant::now() + Duration::from_secs(5);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot listen while busy: {e}");
    }
}

/// Listens until Glide is idle or one utterance was heard.
pub(crate) fn watch(
    rt: &Weak<Runtime>,
    setup: &BargeSetup,
    mic: Mic,
    echo_free: bool,
    adapted: &mut Duration,
    handle: &tokio::runtime::Handle,
) -> anyhow::Result<()> {
    let cfg = ListenConfig {
        no_speech_timeout_ms: WINDOW_MS,
        max_utterance_ms: setup.listen.max_utterance_ms + WINDOW_MS,
        ..setup.listen.clone()
    };
    // While both talk, the canceller leaves only scraps of the user (0.2 s or so). So Glide
    // pauses on the first scrap; the microphone is then clean, and `CONFIRM` decides.
    let eager = ListenConfig { min_speech_ms: 100, ..cfg.clone() };
    let mut ep = Endpointer::new(&setup.vad_model, eager.clone())?;
    let mut recent: Vec<f32> = Vec::new();
    let mut quiet_since: Option<Instant> = None;
    let mut speaking_over: Option<(String, Instant)> = None; // Some once the user talks
    let mut talked_on_at = 0; // where speech must reach to count as a request
    let mut loud = 0f32; // recent loudness
    let (mut peak, mut last_level) = (0f32, Instant::now());
    loop {
        let chunk = match mic.read(Duration::from_millis(100)) {
            MicRead::Audio(c) => Some(c),
            MicRead::Timeout => None,
            MicRead::Closed => {
                if let (Some(_), Some(r)) = (&speaking_over, rt.upgrade()) {
                    r.carry_on();
                }
                anyhow::bail!("the microphone stream ended");
            }
        };
        let Some(r) = rt.upgrade() else { return Ok(()) };
        if speaking_over.is_none() {
            if r.wants_barge(echo_free) {
                quiet_since = None;
            } else if r.mic_taken() || quiet_since.get_or_insert_with(Instant::now).elapsed() > LINGER {
                return Ok(());
            }
        } else if r.mic_taken() {
            // The hotkey or a yes/no question took over.
            return Ok(());
        }
        let Some(chunk) = chunk else { continue };
        recent.extend_from_slice(&chunk);
        if recent.len() > OVERLAP * 2 && speaking_over.is_none() {
            recent.drain(..recent.len() - OVERLAP);
        }
        let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
        // Fades over about half a second.
        loud = (loud * (-(chunk.len() as f32) / (SAMPLE_RATE as f32 * 0.25)).exp()).max(rms);
        let mut end = ep.feed(&chunk);
        if speaking_over.is_none() {
            let speaking = r.is_speaking();
            if speaking {
                *adapted += Duration::from_secs_f32(chunk.len() as f32 / SAMPLE_RATE as f32);
            }
            let floor = match speaking {
                false => 0.0,
                true if *adapted < ADAPT => FLOOR_ADAPTING,
                true => FLOOR,
            };
            if ep.heard_speech() && loud >= floor {
                speaking_over = Some((r.hush(), Instant::now()));
                if speaking {
                    // Start clean, without the leftovers of Glide's voice before this.
                    ep = Endpointer::new(&setup.vad_model, cfg.clone())?;
                    let replay = &recent[recent.len().saturating_sub(OVERLAP)..];
                    talked_on_at = replay.len() + OUTLAST;
                    end = ep.feed(replay);
                }
            } else if end.is_some() {
                end = Some(EndReason::NoSpeech);
            }
        } else if !ep.heard_speech() && speaking_over.as_ref().is_some_and(|(_, t)| t.elapsed() > CONFIRM) {
            let spoken = speaking_over.map(|(s, _)| s).unwrap_or_default();
            handle.block_on(r.heard_scrap(recent, &spoken));
            return Ok(());
        }
        if speaking_over.is_some() {
            peak = chunk.iter().fold(peak, |p, x| p.max(x.abs() * 0.5));
            if last_level.elapsed() >= Duration::from_millis(50) {
                r.emit(UiEvent::Level { rms: (peak * 8.0).sqrt().clamp(0.0, 1.0) });
                (peak, last_level) = (0.0, Instant::now());
            }
        }
        match end {
            None => {}
            Some(EndReason::NoSpeech) => {
                ep = Endpointer::new(&setup.vad_model, eager.clone())?;
                let from = recent.len().saturating_sub(OVERLAP);
                ep.feed(&recent[from..]);
            }
            Some(reason) => {
                let spoken = speaking_over.map(|(s, _)| s).unwrap_or_default();
                let utt = ep.finish(reason);
                // Wait for the decision: the next watch must see its effect.
                if utt.speech_end < talked_on_at {
                    handle.block_on(r.heard_scrap(utt.samples, &spoken));
                } else {
                    handle.block_on(r.heard_while_busy(utt, spoken));
                }
                return Ok(());
            }
        }
    }
}
