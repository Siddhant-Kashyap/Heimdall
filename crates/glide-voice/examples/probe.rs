//! Tuning aid: what the microphone triggers, live. Nothing is recorded.
//! probe stt SECONDS | probe echo SECONDS
use std::time::{Duration, Instant};

use glide_voice::{echo::EchoCanceller, Mic, MicRead, SAMPLE_RATE};
use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

fn vad(path: &str, threshold: f32, min_speech: f32) -> VoiceActivityDetector {
    let c = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(path.into()),
            threshold,
            min_silence_duration: 0.5,
            min_speech_duration: min_speech,
            window_size: 512,
            max_speech_duration: 30.0,
        },
        sample_rate: SAMPLE_RATE,
        num_threads: 1,
        ..Default::default()
    };
    VoiceActivityDetector::create(&c, 60.0).unwrap()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let secs: u64 = a[2].parse().unwrap();
    let models = dirs_models();
    let t = Instant::now();
    let until = |t: Instant| t.elapsed() < Duration::from_secs(secs);
    if a[1] == "files" {
        // probe files 0 SUFFIX.f32 A.f32 … : transcribe as is, padded, and with SUFFIX appended
        let read = |p: &str| -> Vec<f32> {
            std::fs::read(p).unwrap().chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
        };
        let stt = glide_voice::Stt::load(format!("{models}/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8").as_ref(), 4).unwrap();
        let suffix = match a[3].as_str() {
            "model" => {
                let mut c = glide_voice::read_wav(format!("{models}/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8/test_wavs/0.wav").as_ref()).unwrap();
                c.truncate(24_000);
                c
            }
            p => read(p),
        };
        for f in &a[4..] {
            let x = read(f);
            let pad = vec![0.0f32; 8000];
            let padded = [pad.clone(), x.clone(), pad.clone()].concat();
            let ctx = [x.clone(), suffix.clone()].concat();
            println!("{f:>14}  plain {:?}  padded {:?}  context {:?}", stt.transcribe(&x), stt.transcribe(&padded), stt.transcribe(&ctx));
        }
    } else if a[1] == "stt" {
        let stt = glide_voice::Stt::load(format!("{models}/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8").as_ref(), 4).unwrap();
        let m = format!("{models}/silero_vad.onnx");
        let new = || glide_voice::Endpointer::new(m.as_ref(), glide_voice::ListenConfig { end_silence_ms: 450, ..Default::default() }).unwrap();
        let mut v = new();
        let mic = Mic::open().unwrap();
        println!("ready");
        let t = Instant::now();
        while until(t) {
            let MicRead::Audio(c) = mic.read(Duration::from_millis(200)) else { continue };
            if let Some(r) = v.feed(&c) {
                let seg = std::mem::replace(&mut v, new()).finish(r);
                let t1 = Instant::now();
                let text = stt.transcribe(&seg.samples);
                let c = glide_voice::read_wav(format!("{models}/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8/test_wavs/0.wav").as_ref()).unwrap();
                let c = &c[..c.len().min(24_000)];
                let x = &seg.samples;
                let peak = x.iter().fold(1e-4f32, |p, v| p.max(v.abs()));
                let loud: Vec<f32> = x.iter().map(|v| v * 0.6 / peak).collect();
                let pad = vec![0.0f32; 8000];
                let tries = [
                    ("after", [x, c].concat()),
                    ("loud", loud.clone()),
                    ("loud+pad", [&pad[..], &loud, &pad].concat()),
                    ("loud+after", [&loud[..], c].concat()),
                    ("twice", [&loud[..], &loud].concat()),
                ];
                print!("{} ms peak {peak:.2} ", x.len() / 16);
                for (n, t) in &tries {
                    print!(" {n}={:?}", stt.transcribe(t));
                }
                println!("{:6.2} {text:?} ({} ms)", t.elapsed().as_secs_f32(), t1.elapsed().as_millis());
            }
        }
    } else {
        let mic_node = std::env::var("GLIDE_MIC_NODE").ok();
        let ec = EchoCanceller::start(&std::env::temp_dir(), mic_node.as_deref()).unwrap();
        let path = format!("{models}/silero_vad.onnx");
        let mut vs: Vec<_> = [(0.5, 0.2), (0.6, 0.15), (0.6, 0.2), (0.7, 0.1), (0.7, 0.15), (0.7, 0.2), (0.7, 0.35), (0.85, 0.15)]
            .iter()
            .map(|(a, b)| (format!("{a}/{b}"), vad(&path, *a, *b), false))
            .collect();
        let mic = ec.open().unwrap();
        println!("ready");
        let mut peak = 0f32;
        let (mut slot, mut top) = (0u64, 0f32);
        while until(t) {
            let MicRead::Audio(c) = mic.read(Duration::from_millis(200)) else { continue };
            let rms = (c.iter().map(|x| x * x).sum::<f32>() / c.len().max(1) as f32).sqrt();
            peak = (peak * 0.97).max(rms);
            top = top.max(rms);
            if t.elapsed().as_millis() as u64 / 500 > slot {
                slot = t.elapsed().as_millis() as u64 / 500;
                print!("{:.0} ", 20.0 * top.max(1e-6).log10());
                top = 0.0;
            }
            for (n, v, on) in vs.iter_mut() {
                v.accept_waveform(&c);
                while v.front().is_some() {
                    v.pop();
                }
                let d = v.detected();
                if d != *on {
                    *on = d;
                    if d {
                        println!("\n{:6.2} speech [{n}] peak {:.0} dB", t.elapsed().as_secs_f32(), 20.0 * peak.max(1e-6).log10());
                    }
                }
            }
        }
    }
}

fn dirs_models() -> String {
    format!("{}/.local/share/glide/models", std::env::var("HOME").unwrap())
}
