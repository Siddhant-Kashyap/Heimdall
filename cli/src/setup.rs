//! `glide setup`: config, speech engine, models, backend check.

use std::path::Path;

use anyhow::{bail, Result};
use glide_core::{paths, Config};

const MODELS_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";

pub async fn run() -> Result<()> {
    let cfg_file = paths::config_file();
    if !cfg_file.exists() {
        std::fs::create_dir_all(paths::config_dir())?;
        std::fs::write(&cfg_file, Config::default_toml())?;
        println!("✓ wrote default config to {}", cfg_file.display());
    } else {
        println!("✓ config at {}", cfg_file.display());
    }
    let cfg = Config::load()?;

    // Text-to-speech engine.
    let venv = paths::tts_venv();
    if which("uv").is_none() {
        println!("✗ `uv` not found. Install it: curl -LsSf https://astral.sh/uv/install.sh | sh");
    } else {
        if !paths::tts_venv_python().exists() {
            run_cmd("uv", &["venv", "-q", &venv.display().to_string()]).await?;
        }
        run_cmd("uv", &["pip", "install", "-q", "-p", &venv.display().to_string(), "edge-tts"]).await?;
        println!("✓ speech output ready ({})", venv.display());
    }

    // Speech-to-text + voice activity models.
    let models = paths::models_dir();
    std::fs::create_dir_all(&models)?;
    let vad = paths::vad_model();
    if !vad.exists() {
        println!("… downloading voice detector (0.6 MB)");
        let tmp = vad.with_extension("part");
        run_cmd("curl", &["-sSLf", "-o", &tmp.display().to_string(), &format!("{MODELS_URL}/silero_vad.onnx")]).await?;
        std::fs::rename(&tmp, &vad)?;
    }
    println!("✓ voice detector");
    let stt_dir = cfg.stt_model_dir();
    if !stt_dir.join("tokens.txt").exists() {
        println!("… downloading speech model {} (~480 MB, one time)", cfg.voice.stt_model);
        let url = format!("{MODELS_URL}/{}.tar.bz2", cfg.voice.stt_model);
        let script = format!(
            "set -o pipefail; curl -SLf --progress-bar '{url}' | tar xj -C '{}'",
            models.display()
        );
        run_cmd("bash", &["-c", &script]).await?;
    }
    println!("✓ speech model ({})", cfg.voice.stt_model);
    let wake_dir = cfg.wake_model_dir();
    if !wake_dir.join("tokens.txt").exists() {
        println!("… downloading wake word model (3 MB)");
        let url = "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2";
        let script = format!("set -o pipefail; curl -sSLf '{url}' | tar xj -C '{}'", models.display());
        run_cmd("bash", &["-c", &script]).await?;
    }
    println!("✓ wake word model{}", if cfg.voice.wake_words.is_empty() { " (wake word off; set voice.wake_words to turn on)" } else { "" });

    // Backends.
    match tokio::process::Command::new(&cfg.backend.codex.bin).arg("--version").output().await {
        Ok(o) if o.status.success() => println!("✓ Codex {}", String::from_utf8_lossy(&o.stdout).trim()),
        _ => println!("· Codex not found (optional)"),
    }

    match tokio::process::Command::new(&cfg.backend.claude.bin).arg("--version").output().await {
        Ok(o) if o.status.success() => {
            println!("✓ Claude Code {}", String::from_utf8_lossy(&o.stdout).trim())
        }
        _ => println!("✗ Claude Code not found. Install it, then run `claude` once to log in."),
    }
    println!("\nNext:  glide hotkeys   (then start `glide daemon` and press {})", cfg.voice.hotkey);
    Ok(())
}

pub fn which(bin: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|d| Path::new(d).join(bin))
        .find(|p| p.is_file())
}

async fn run_cmd(bin: &str, args: &[&str]) -> Result<()> {
    let st = tokio::process::Command::new(bin).args(args).status().await?;
    if !st.success() {
        bail!("`{bin}` failed");
    }
    Ok(())
}
