//! Speech-to-text with NVIDIA Parakeet TDT (int8) through sherpa-onnx.

use std::path::Path;

use anyhow::{bail, Context, Result};
use sherpa_onnx::{OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig};

pub const SAMPLE_RATE: i32 = 16_000;

pub struct Stt {
    rec: OfflineRecognizer,
}

impl Stt {
    /// Loads a sherpa-onnx NeMo transducer model directory
    /// (encoder/decoder/joiner `.int8.onnx` + `tokens.txt`).
    pub fn load(model_dir: &Path, threads: i32) -> Result<Stt> {
        let file = |stem: &str| -> Result<String> {
            for name in [format!("{stem}.int8.onnx"), format!("{stem}.onnx")] {
                let p = model_dir.join(&name);
                if p.exists() {
                    return Ok(p.display().to_string());
                }
            }
            bail!("speech model file `{stem}` missing in {} (run `glide setup`)", model_dir.display())
        };
        let tokens = model_dir.join("tokens.txt");
        if !tokens.exists() {
            bail!("speech model not found in {} (run `glide setup`)", model_dir.display());
        }
        let config = OfflineRecognizerConfig {
            model_config: OfflineModelConfig {
                transducer: OfflineTransducerModelConfig {
                    encoder: Some(file("encoder")?),
                    decoder: Some(file("decoder")?),
                    joiner: Some(file("joiner")?),
                },
                tokens: Some(tokens.display().to_string()),
                num_threads: threads,
                model_type: Some("nemo_transducer".into()),
                ..Default::default()
            },
            decoding_method: Some("greedy_search".into()),
            ..Default::default()
        };
        let rec = OfflineRecognizer::create(&config).context("could not load the speech model")?;
        Ok(Stt { rec })
    }

    /// Transcribes 16 kHz mono samples.
    pub fn transcribe(&self, samples: &[f32]) -> String {
        if samples.is_empty() {
            return String::new();
        }
        let stream = self.rec.create_stream();
        stream.accept_waveform(SAMPLE_RATE, samples);
        self.rec.decode(&stream);
        stream.get_result().map(|r| r.text.trim().to_string()).unwrap_or_default()
    }
}

/// Reads a 16 kHz mono WAV file (None if missing or another format).
pub fn read_wav(path: &std::path::Path) -> Option<Vec<f32>> {
    let w = sherpa_onnx::Wave::read(path.to_str()?)?;
    (w.sample_rate() == SAMPLE_RATE).then(|| w.samples().to_vec())
}
