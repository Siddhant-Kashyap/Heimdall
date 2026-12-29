//! Glide core: configuration and the runtime that ties voice and agents together.

#[cfg(target_os = "linux")]
pub mod a11y;
mod barge;
pub mod confirm;
pub mod immersive;
pub mod config;
pub mod desktop;
use glide_shared::convo;
pub mod paths;
pub mod phone;
pub mod prompt;
pub mod runtime;
pub mod secrets;
pub mod shell;
pub mod voice_in;
pub mod wake;

use std::sync::Arc;

use glide_backends::{ApiConfig, ApiKind, ApiLoop, ClaudeCode, ClaudeConfig, Codex, CodexConfig};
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
    let backend = make_backend(cfg, &mcp, &mcp_config, host.clone(), prompt::VOICE_PROMPT, &[])?;
    let tts = Tts::start(TtsConfig {
        voice: cfg.voice.tts_voice.clone(),
        rate: cfg.voice.tts_rate.clone(),
        enabled: speak && cfg.voice.tts,
    });
    let voice = listen.then(|| VoiceSetup {
        stt_dir: cfg.stt_model_dir(),
        stt_threads: cfg.voice.stt_threads,
        vad_model: paths::vad_model(),
        listen: ListenConfig { end_silence_ms: cfg.voice.end_silence_ms, ..ListenConfig::default() },
        wake_words: cfg.voice.wake_words.clone(),
    });
    let rt = Runtime::start_with_voice(backend, tts, voice);
    host.attach(&rt);
    rt.keep_mcp(mcp);
    // Talking over Glide needs PipeWire's echo canceller: Linux only.
    if listen && cfg.voice.barge_in && cfg!(target_os = "linux") {
        barge::start(
            &rt,
            barge::BargeSetup {
                runtime_dir: paths::runtime_dir(),
                vad_model: paths::vad_model(),
                listen: ListenConfig { end_silence_ms: cfg.voice.end_silence_ms, ..ListenConfig::default() },
            },
        );
    }
    Ok(rt)
}

/// The agent chosen in the config, connected to Glide's tools.
fn make_backend(
    cfg: &Config,
    mcp: &glide_mcp::McpServer,
    mcp_config: &std::path::Path,
    host: Arc<dyn glide_mcp::Host>,
    system_prompt: &str,
    more_tools: &[String],
) -> anyhow::Result<Box<dyn glide_backends::Backend>> {
    let approver: Arc<dyn glide_backends::Approver> =
        Arc::new(confirm::RuleApprover { rules: glide_mcp::Rules::new(paths::home()), host });
    Ok(match cfg.backend.active.as_str() {
        "claude" => Box::new(ClaudeCode::new(ClaudeConfig {
            bin: cfg.backend.claude.bin.clone(),
            model: cfg.backend.claude.model.clone(),
            effort: cfg.backend.claude.effort.clone(),
            allowed_tools: prompt::ALLOWED_TOOLS.iter().map(|s| s.to_string()).chain(more_tools.iter().cloned()).collect(),
            append_system_prompt: system_prompt.to_string(),
            cwd: paths::home(),
            extra_args: vec![],
            mcp_config: Some(mcp_config.to_path_buf()),
            permission_tool: Some(prompt::PERMISSION_TOOL.to_string()),
        })),
        "codex" => Box::new(Codex::new(
            CodexConfig {
                bin: cfg.backend.codex.bin.clone(),
                model: cfg.backend.codex.model.clone(),
                effort: cfg.backend.codex.effort.clone(),
                developer_instructions: system_prompt.to_string(),
                cwd: paths::home(),
                mcp: Some((mcp.url.clone(), mcp.token.clone())),
            },
            approver,
        )),
        "api" => {
            let a = &cfg.backend.api;
            let kind = match a.kind.as_str() {
                "anthropic" => ApiKind::Anthropic,
                "openai" | "" => ApiKind::OpenAi,
                other => anyhow::bail!("unknown api kind `{other}` (choose: openai, anthropic)"),
            };
            // A variable named in the config wins; otherwise the key stored by `glide setup`.
            let api_key = if a.api_key_env.is_empty() {
                secrets::api_key(&a.base_url)
            } else {
                Some(std::env::var(&a.api_key_env).map_err(|_| {
                    anyhow::anyhow!("environment variable {} (the API key) is not set", a.api_key_env)
                })?)
            };
            Box::new(ApiLoop::new(
                ApiConfig {
                    kind,
                    base_url: a.base_url.clone(),
                    model: a.model.clone(),
                    api_key,
                    system_prompt: system_prompt.to_string(),
                    home: paths::home(),
                    max_steps: a.max_steps,
                    mcp: Some((mcp.url.clone(), mcp.token.clone())),
                },
                approver,
            ))
        }
        other => anyhow::bail!("unknown backend `{other}` (choose: claude, codex, api)"),
    })
}

/// Writes a file only the current user can read.
pub(crate) fn write_private(path: &std::path::Path, contents: &str) -> anyhow::Result<std::path::PathBuf> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    // On Windows, files under the user's profile are already theirs alone.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(path)?;
    f.write_all(contents.as_bytes())?;
    Ok(path.to_path_buf())
}
