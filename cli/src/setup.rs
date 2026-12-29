//! `glide setup`: config, speech models, and the agent (see `agents`).

use anyhow::Result;
use glide_core::{paths, Config};

const MODELS_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";

/// `agent`: ask which agent to use even if the current one works.
pub async fn run(agent: bool) -> Result<()> {
    let cfg_file = paths::config_file();
    if !cfg_file.exists() {
        std::fs::create_dir_all(paths::config_dir())?;
        std::fs::write(&cfg_file, Config::default_toml())?;
        println!("✓ wrote default config to {}", cfg_file.display());
    } else {
        println!("✓ config at {}", cfg_file.display());
    }
    let mut cfg = Config::load()?;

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

    // The agent.
    let found = crate::agents::find(&cfg).await;
    for (name, v) in [("Claude Code", &found.claude), ("Codex", &found.codex)] {
        match v {
            Some(v) => println!("✓ {name} {v}"),
            None => println!("· {name} not found"),
        }
    }
    let ready = crate::agents::ready(&cfg, &found);
    if ready && !agent {
        println!("✓ Glide uses {}  (to change: glide setup --agent)", cfg.backend.active);
    } else if crate::agents::interactive() {
        if !ready {
            println!("✗ the chosen agent ({}) can't run yet", cfg.backend.active);
        }
        crate::agents::choose(&mut cfg, &found).await?;
    } else {
        println!("✗ the chosen agent ({}) can't run yet; run `glide setup` in a terminal to pick one", cfg.backend.active);
    }
    if cfg!(target_os = "linux") {
        println!("\nNext:  glide hotkeys   (then start `glide daemon` and press {})", cfg.voice.hotkey);
    } else {
        let (talk, _) = crate::tray::shortcuts(&cfg);
        println!("\nNext:  glide install   (Glide starts now and at every sign-in; press {} to talk)", glide_tray::shortcut_label(&talk));
    }
    Ok(())
}
