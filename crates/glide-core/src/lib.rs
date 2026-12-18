//! Glide core: configuration and the runtime that ties voice and agents together.

pub mod confirm;
pub mod config;
pub mod paths;
pub mod prompt;
pub mod runtime;
pub mod voice_in;

use std::sync::Arc;

use glide_backends::{ClaudeCode, ClaudeConfig};
use glide_voice::{ListenConfig, Tts, TtsConfig};

pub use config::Config;
pub use runtime::{Runtime, UiEvent};
pub use voice_in::{is_stop_phrase, VoiceSetup};

/// Builds a runtime from the user's config.
/// `speak`: reply out loud. `listen`: enable the microphone (hotkey / `toggle`).
pub async fn build_runtime(cfg: &Config, speak: bool, listen: bool) -> anyhow::Result<Arc<Runtime>> {
    let host = Arc::new(confirm::RuntimeHost::default());
    let mcp = glide_mcp::start(host.clone(), glide_mcp::Rules::new(paths::home())).await?;
    let mcp_config = write_private(
        &paths::runtime_dir().join(format!("glide-mcp-{}.json", std::process::id())),
        &mcp.claude_config().to_string(),
    )?;
    let backend: Box<dyn glide_backends::Backend> = match cfg.backend.active.as_str() {
        "claude" => Box::new(ClaudeCode::new(ClaudeConfig {
            bin: cfg.backend.claude.bin.clone(),
            model: cfg.backend.claude.model.clone(),
            effort: cfg.backend.claude.effort.clone(),
            allowed_tools: prompt::ALLOWED_TOOLS.iter().map(|s| s.to_string()).collect(),
            append_system_prompt: prompt::VOICE_PROMPT.to_string(),
            cwd: paths::home(),
            extra_args: vec![],
            mcp_config: Some(mcp_config),
            permission_tool: Some(prompt::PERMISSION_TOOL.to_string()),
        })),
        other => anyhow::bail!("backend `{other}` is not available yet (supported: claude)"),
    };
    let tts = Tts::start(TtsConfig {
        python: cfg.tts_python(),
        worker_path: paths::data_dir().join("tts_worker.py"),
        voice: cfg.voice.tts_voice.clone(),
        rate: cfg.voice.tts_rate.clone(),
        enabled: speak && cfg.voice.tts,
    });
    let voice = listen.then(|| VoiceSetup {
        stt_dir: cfg.stt_model_dir(),
        stt_threads: cfg.voice.stt_threads,
        vad_model: paths::vad_model(),
        listen: ListenConfig { end_silence_ms: cfg.voice.end_silence_ms, ..ListenConfig::default() },
    });
    let rt = Runtime::start_with_voice(backend, tts, voice);
    host.attach(&rt);
    rt.keep_mcp(mcp);
    Ok(rt)
}

/// Writes a file only the current user can read.
fn write_private(path: &std::path::Path, contents: &str) -> anyhow::Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?;
    f.write_all(contents.as_bytes())?;
    Ok(path.to_path_buf())
}
