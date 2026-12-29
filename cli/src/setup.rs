//! `glide setup`: config, models, backend check.

use anyhow::Result;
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

    // Speech-to-text + voice activity models.
    let models = paths::models_dir();
    std::fs::create_dir_all(&models)?;
    let vad = paths::vad_model();
    if !vad.exists() {
        println!("… downloading voice detector (0.6 MB)");
        crate::download::file(&format!("{MODELS_URL}/silero_vad.onnx"), &vad).await?;
    }
    println!("✓ voice detector");
    let stt_dir = cfg.stt_model_dir();
    if !stt_dir.join("tokens.txt").exists() {
        println!("… downloading speech model {} (~480 MB, one time)", cfg.voice.stt_model);
        crate::download::tar_bz2(&format!("{MODELS_URL}/{}.tar.bz2", cfg.voice.stt_model), &models).await?;
    }
    println!("✓ speech model ({})", cfg.voice.stt_model);

    // Backends.
    match tokio::process::Command::new(glide_backends::find_program(&cfg.backend.codex.bin)).arg("--version").output().await {
        Ok(o) if o.status.success() => println!("✓ Codex {}", String::from_utf8_lossy(&o.stdout).trim()),
        _ => println!("· Codex not found (optional)"),
    }

    match tokio::process::Command::new(glide_backends::find_program(&cfg.backend.claude.bin)).arg("--version").output().await {
        Ok(o) if o.status.success() => {
            println!("✓ Claude Code {}", String::from_utf8_lossy(&o.stdout).trim())
        }
        _ => println!("✗ Claude Code not found. Install it, then run `claude` once to log in."),
    }
    if cfg!(target_os = "linux") {
        println!("\nNext:  glide hotkeys   (then start `glide daemon` and press {})", cfg.voice.hotkey);
    } else {
        let (talk, _) = crate::tray::shortcuts(&cfg);
        println!("\nNext:  glide install   (Glide starts now and at every sign-in; press {} to talk)", glide_tray::shortcut_label(&talk));
    }
    Ok(())
}
