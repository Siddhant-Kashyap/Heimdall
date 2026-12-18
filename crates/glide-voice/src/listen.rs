//! Microphone capture and end-of-speech detection (Silero VAD).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use sherpa_onnx::{LinearResampler, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

use crate::stt::SAMPLE_RATE;

#[derive(Debug, Clone)]
pub struct ListenConfig {
    /// Silence after speech that ends the utterance.
    pub end_silence_ms: u32,
    /// Give up if no speech starts within this time.
    pub no_speech_timeout_ms: u32,
    /// Hard cap on one utterance.
    pub max_utterance_ms: u32,
    /// How sure the detector must be that a sound is speech (0..1).
    pub threshold: f32,
    /// Shorter sounds are ignored.
    pub min_speech_ms: u32,
}

impl Default for ListenConfig {
    fn default() -> Self {
        Self { end_silence_ms: 700, no_speech_timeout_ms: 6_000, max_utterance_ms: 30_000, threshold: 0.5, min_speech_ms: 200 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Speech, then silence.
    Silence,
    /// Nothing was said.
    NoSpeech,
    MaxLength,
    /// The user pressed the hotkey again.
    Stopped,
}

pub struct Utterance {
    /// The speech, with a little lead-in.
    pub samples: Vec<f32>,
    pub reason: EndReason,
    speech_samples: usize,
    /// Where the speech ended, in samples since the detector started.
    pub speech_end: usize,
}

impl Utterance {
    pub fn speech_ms(&self) -> u64 {
        self.speech_samples as u64 * 1000 / SAMPLE_RATE as u64
    }
}

/// Feeds 16 kHz audio through the VAD and decides when the user is done.
pub struct Endpointer {
    vad: VoiceActivityDetector,
    cfg: ListenConfig,
    /// Everything fed so far.
    audio: Vec<f32>,
    /// Where speech was found in `audio`: first start, last end.
    span: Option<(usize, usize)>,
    speech_samples: usize,
    heard_speech: bool,
}

/// The detector fires a moment late and would clip soft first sounds ("Hey" → "ey").
const LEAD_IN: usize = SAMPLE_RATE as usize * 4 / 10;
const TAIL: usize = SAMPLE_RATE as usize / 10;

impl Endpointer {
    pub fn new(vad_model: &Path, cfg: ListenConfig) -> Result<Endpointer> {
        if !vad_model.exists() {
            return Err(anyhow!("VAD model missing: {} (run `glide setup`)", vad_model.display()));
        }
        let config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(vad_model.display().to_string()),
                threshold: cfg.threshold,
                min_silence_duration: cfg.end_silence_ms as f32 / 1000.0,
                min_speech_duration: cfg.min_speech_ms as f32 / 1000.0,
                window_size: 512,
                max_speech_duration: cfg.max_utterance_ms as f32 / 1000.0,
            },
            sample_rate: SAMPLE_RATE,
            num_threads: 1,
            ..Default::default()
        };
        let buffer_s = cfg.max_utterance_ms as f32 / 1000.0 + 5.0;
        let vad = VoiceActivityDetector::create(&config, buffer_s).context("could not load the VAD model")?;
        Ok(Endpointer { vad, cfg, audio: Vec::new(), span: None, speech_samples: 0, heard_speech: false })
    }

    /// Returns `Some(reason)` once the utterance is over.
    pub fn feed(&mut self, samples: &[f32]) -> Option<EndReason> {
        self.vad.accept_waveform(samples);
        self.audio.extend_from_slice(samples);
        if self.vad.detected() {
            self.heard_speech = true;
        }
        let ended = self.collect();
        let ms = self.audio.len() as u64 * 1000 / SAMPLE_RATE as u64;
        if ended {
            Some(EndReason::Silence)
        } else if !self.heard_speech && ms >= self.cfg.no_speech_timeout_ms as u64 {
            Some(EndReason::NoSpeech)
        } else if ms >= self.cfg.max_utterance_ms as u64 + 1_000 {
            Some(EndReason::MaxLength)
        } else {
            None
        }
    }

    fn collect(&mut self) -> bool {
        let mut any = false;
        while let Some(seg) = self.vad.front() {
            let start = (seg.start().max(0) as usize).min(self.audio.len());
            let end = (start + seg.samples().len()).min(self.audio.len());
            self.span = Some((self.span.map_or(start, |s| s.0), end));
            self.speech_samples += seg.samples().len();
            self.vad.pop();
            any = true;
        }
        any
    }

    pub fn heard_speech(&self) -> bool {
        self.heard_speech
    }

    /// Collects any speech still in progress.
    pub fn finish(mut self, reason: EndReason) -> Utterance {
        self.vad.flush();
        self.collect();
        let samples = match self.span {
            Some((a, b)) => self.audio[a.saturating_sub(LEAD_IN)..(b + TAIL).min(self.audio.len())].to_vec(),
            None => Vec::new(),
        };
        Utterance { samples, reason, speech_samples: self.speech_samples, speech_end: self.span.map_or(0, |s| s.1) }
    }
}

/// The default microphone, delivering 16 kHz mono chunks. Closed on drop.
pub struct Mic {
    _source: Source,
    rx: mpsc::Receiver<Vec<f32>>,
    resampler: Option<LinearResampler>,
}

#[allow(dead_code)] // held only to keep the capture running
enum Source {
    Device(cpal::Stream),
    Process(crate::echo::Proc),
    Channel,
}

pub enum MicRead {
    Audio(Vec<f32>),
    Timeout,
    Closed,
}

impl Mic {
    pub fn open() -> Result<Mic> {
        // Test hook: a given PipeWire node instead of the default microphone.
        if let Ok(node) = std::env::var("GLIDE_MIC_NODE") {
            return crate::echo::record_from(&node);
        }
        let host = cpal::default_host();
        let device = host.default_input_device().context("no microphone found")?;
        let supported = device.default_input_config().context("microphone has no usable format")?;
        let channels = supported.channels() as usize;
        let in_rate = supported.sample_rate().0 as i32;
        let (tx, rx) = mpsc::channel::<Vec<f32>>();
        let err_fn = |e| tracing::warn!("microphone error: {e}");
        let config: cpal::StreamConfig = supported.clone().into();
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _: &_| {
                    let _ = tx.send(downmix(data, channels));
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _: &_| {
                    let f: Vec<f32> = data.iter().map(|s| *s as f32 / 32768.0).collect();
                    let _ = tx.send(downmix(&f, channels));
                },
                err_fn,
                None,
            ),
            other => return Err(anyhow!("unsupported microphone sample format {other:?}")),
        }
        .context("could not open the microphone")?;
        stream.play().context("could not start the microphone")?;
        let resampler = if in_rate != SAMPLE_RATE {
            Some(LinearResampler::create(in_rate, SAMPLE_RATE).context("resampler")?)
        } else {
            None
        };
        Ok(Mic { _source: Source::Device(stream), rx, resampler })
    }

    /// Raw 16 kHz mono f32 from a capture process; it is ended when the `Mic` is dropped.
    pub(crate) fn from_reader(mut r: impl std::io::Read + Send + 'static, proc: crate::echo::Proc) -> Mic {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 512 * 4];
            while r.read_exact(&mut buf).is_ok() {
                let chunk = buf.chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]])).collect();
                if tx.send(chunk).is_err() {
                    break;
                }
            }
        });
        Mic { _source: Source::Process(proc), rx, resampler: None }
    }

    /// 16 kHz mono chunks from a channel (for tests).
    pub fn from_channel(rx: mpsc::Receiver<Vec<f32>>) -> Mic {
        Mic { _source: Source::Channel, rx, resampler: None }
    }

    pub fn read(&self, timeout: Duration) -> MicRead {
        match self.rx.recv_timeout(timeout) {
            Ok(c) => MicRead::Audio(match &self.resampler {
                Some(r) => r.resample(&c, false),
                None => c,
            }),
            Err(mpsc::RecvTimeoutError::Timeout) => MicRead::Timeout,
            Err(mpsc::RecvTimeoutError::Disconnected) => MicRead::Closed,
        }
    }
}

/// Opens the default microphone and records one utterance. Blocking.
/// `stop` ends recording early (keeps what was said). `on_speech` fires once when speech starts;
/// `on_level` gets the loudness (RMS) of every chunk.
pub fn record_utterance(
    vad_model: &Path,
    cfg: ListenConfig,
    stop: Arc<AtomicBool>,
    mut on_speech: impl FnMut(),
    mut on_level: impl FnMut(f32),
) -> Result<Utterance> {
    let mut ep = Endpointer::new(vad_model, cfg)?;
    let mic = Mic::open()?;
    let mut announced = false;
    let reason = loop {
        if stop.load(Ordering::SeqCst) {
            break EndReason::Stopped;
        }
        let chunk = match mic.read(Duration::from_millis(100)) {
            MicRead::Audio(c) => c,
            MicRead::Timeout => continue,
            MicRead::Closed => break EndReason::Stopped,
        };
        if !chunk.is_empty() {
            let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32).sqrt();
            on_level(rms);
        }
        let end = ep.feed(&chunk);
        if !announced && ep.heard_speech() {
            announced = true;
            on_speech();
        }
        if let Some(r) = end {
            break r;
        }
    };
    drop(mic);
    Ok(ep.finish(reason))
}

/// Runs 16 kHz audio (e.g. a WAV file) through the same endpointing as the
/// microphone, as if it were spoken live. Used for testing without a mic.
pub fn utterance_from_samples(vad_model: &Path, cfg: ListenConfig, samples: &[f32]) -> Result<Utterance> {
    let mut ep = Endpointer::new(vad_model, cfg)?;
    let lead = vec![0.0f32; SAMPLE_RATE as usize / 2];
    let tail = vec![0.0f32; SAMPLE_RATE as usize * 2];
    for chunk in lead.chunks(1_600).chain(samples.chunks(1_600)).chain(tail.chunks(1_600)) {
        if let Some(r) = ep.feed(chunk) {
            return Ok(ep.finish(r));
        }
    }
    Ok(ep.finish(EndReason::Silence))
}

fn downmix(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_stereo() {
        assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(downmix(&[0.1, 0.2], 1), vec![0.1, 0.2]);
    }
}
