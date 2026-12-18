//! Needs the downloaded models (`glide setup`). Run:
//! cargo test -p glide-voice --release --test stt_models -- --ignored --nocapture

use std::path::PathBuf;
use std::time::Instant;

use glide_voice::{EndReason, Endpointer, ListenConfig, Stt};

fn models() -> PathBuf {
    dirs_home().join(".local/share/glide/models")
}

fn dirs_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap())
}

fn parakeet() -> PathBuf {
    models().join("sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8")
}

fn test_wav() -> Vec<f32> {
    let w = sherpa_onnx::Wave::read(parakeet().join("test_wavs/0.wav").to_str().unwrap()).unwrap();
    assert_eq!(w.sample_rate(), 16_000);
    w.samples().to_vec()
}

#[test]
#[ignore = "needs models"]
fn parakeet_transcribes_and_is_fast() {
    let t = Instant::now();
    let stt = Stt::load(&parakeet(), 4).unwrap();
    eprintln!("model load: {:?}", t.elapsed());
    let audio = test_wav();
    let secs = audio.len() as f32 / 16_000.0;
    let t = Instant::now();
    let text = stt.transcribe(&audio);
    let took = t.elapsed();
    eprintln!("{secs:.1}s audio transcribed in {took:?}: {text}");
    assert!(text.split_whitespace().count() > 3);
}

#[test]
#[ignore = "needs models"]
fn endpointer_finds_speech_between_silences() {
    let speech = test_wav();
    let mut audio = vec![0.0f32; 16_000]; // 1 s silence
    audio.extend_from_slice(&speech);
    audio.extend(vec![0.0f32; 24_000]); // 1.5 s silence
    let mut ep = Endpointer::new(&models().join("silero_vad.onnx"), ListenConfig::default()).unwrap();
    let mut reason = None;
    let mut fed = 0usize;
    for chunk in audio.chunks(1_600) {
        fed += chunk.len();
        if let Some(r) = ep.feed(chunk) {
            reason = Some(r);
            break;
        }
    }
    assert_eq!(reason, Some(EndReason::Silence));
    let after_speech_ms = (fed as i64 - 16_000 - speech.len() as i64) * 1000 / 16_000;
    eprintln!("ended {after_speech_ms} ms after speech stopped");
    assert!((0..900).contains(&after_speech_ms), "cut mid-sentence or too slow: {after_speech_ms}");
    let utt = ep.finish(EndReason::Silence);
    assert!(utt.speech_ms() > 1_000);
}

#[test]
#[ignore = "needs models"]
fn endpointer_times_out_on_silence() {
    let mut ep = Endpointer::new(&models().join("silero_vad.onnx"), ListenConfig::default()).unwrap();
    let silence = vec![0.0f32; 1_600];
    let mut reason = None;
    for _ in 0..100 {
        if let Some(r) = ep.feed(&silence) {
            reason = Some(r);
            break;
        }
    }
    assert_eq!(reason, Some(EndReason::NoSpeech));
}

fn kws_dir() -> PathBuf {
    models().join("sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01")
}

fn detect(phrases: &[&str], wav: &std::path::Path) -> Option<String> {
    let mut ww = glide_voice::WakeWords::load(&kws_dir(), &phrases.iter().map(|s| s.to_string()).collect::<Vec<_>>(), 0.5).unwrap();
    let w = sherpa_onnx::Wave::read(wav.to_str().unwrap()).unwrap();
    let mut audio = w.samples().to_vec();
    audio.extend(vec![0.0f32; 16_000]);
    for chunk in audio.chunks(1_600) {
        if let Some(k) = ww.feed(chunk) {
            return Some(k);
        }
    }
    None
}

#[test]
#[ignore = "needs models"]
fn wake_word_from_plain_text_phrase() {
    let wav = kws_dir().join("test_wavs/0.wav"); // "... lamps would light up here ..."
    assert_eq!(detect(&["light up"], &wav).as_deref(), Some("light up"));
    assert_eq!(detect(&["hey glide"], &wav), None);
}

#[test]
#[ignore = "needs models and GLIDE_WAKE_WAV"]
fn wake_word_custom_recording() {
    let Ok(p) = std::env::var("GLIDE_WAKE_WAV") else { return };
    let got = detect(&["hey glide", "okay computer"], std::path::Path::new(&p));
    eprintln!("detected: {got:?}");
    assert_eq!(got.as_deref(), Some("hey glide"));
}
