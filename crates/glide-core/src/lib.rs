//! Glide core: configuration and the runtime that ties voice and agents together.

pub mod config;
pub mod paths;
pub mod prompt;
pub mod runtime;

use std::sync::Arc;

use glide_backends::{ClaudeCode, ClaudeConfig};
use glide_voice::{Tts, TtsConfig};

pub use config::Config;
pub use runtime::{Runtime, UiEvent};

/// Builds a runtime from the user's config. `voice = false` forces text-only.
pub fn build_runtime(cfg: &Config, voice: bool) -> anyhow::Result<Arc<Runtime>> {
    let backend: Box<dyn glide_backends::Backend> = match cfg.backend.active.as_str() {
        "claude" => Box::new(ClaudeCode::new(ClaudeConfig {
            bin: cfg.backend.claude.bin.clone(),
            model: cfg.backend.claude.model.clone(),
            effort: cfg.backend.claude.effort.clone(),
            allowed_tools: prompt::READ_ONLY_TOOLS.iter().map(|s| s.to_string()).collect(),
            append_system_prompt: prompt::VOICE_PROMPT.to_string(),
            cwd: paths::home(),
            extra_args: vec![],
        })),
        other => anyhow::bail!("backend `{other}` is not available yet (supported: claude)"),
    };
    let tts = Tts::start(TtsConfig {
        python: cfg.tts_python(),
        worker_path: paths::data_dir().join("tts_worker.py"),
        voice: cfg.voice.tts_voice.clone(),
        rate: cfg.voice.tts_rate.clone(),
        enabled: voice && cfg.voice.tts,
    });
    Ok(Runtime::start(backend, tts))
}
