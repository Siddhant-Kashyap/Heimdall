//! `~/.config/glide/config.toml`. Every field has a default, so a partial file is fine.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};


#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub backend: BackendConfig,
    pub voice: VoiceConfig,
    pub session: SessionConfig,
    pub immersive: ImmersiveConfig,
}

/// Immersive mode: favourite apps plus these web shortcuts float as orbs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ImmersiveConfig {
    pub hotkey: String,
    pub sites: Vec<Site>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Site {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub glyph: String,
}

impl Default for ImmersiveConfig {
    fn default() -> Self {
        let site = |name: &str, url: &str, glyph: &str| Site { name: name.into(), url: url.into(), glyph: glyph.into() };
        Self {
            hotkey: "<Shift><Super>i".into(),
            sites: vec![
                site("X", "https://x.com", "𝕏"),
                site("YouTube", "https://youtube.com", "▶"),
                site("Gmail", "https://mail.google.com", "✉"),
            ],
        }
    }
}

impl ImmersiveConfig {
    pub fn site_tuples(&self) -> Vec<(String, String, String)> {
        self.sites
            .iter()
            .map(|s| (s.name.clone(), s.url.clone(), if s.glyph.is_empty() { s.name.chars().take(1).collect() } else { s.glyph.clone() }))
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BackendConfig {
    /// claude | codex | gemini | api
    pub active: String,
    pub claude: ClaudeSection,
    pub codex: CodexSection,
    pub api: ApiSection,
}

impl Default for BackendConfig {
    fn default() -> Self {
        Self {
            active: "claude".into(),
            claude: ClaudeSection::default(),
            codex: CodexSection::default(),
            api: ApiSection::default(),
        }
    }
}

/// A model reached over HTTP: local (Ollama, LM Studio, llama.cpp) or hosted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ApiSection {
    /// "openai" (any OpenAI-compatible endpoint) or "anthropic".
    pub kind: String,
    pub base_url: String,
    pub model: String,
    /// Name of an environment variable holding the API key. Empty = the key `glide setup`
    /// stored in the keychain for this base_url, if any (none for Ollama).
    pub api_key_env: String,
    pub max_steps: usize,
}

impl Default for ApiSection {
    fn default() -> Self {
        Self {
            kind: "openai".into(),
            base_url: "http://localhost:11434/v1".into(),
            model: "qwen3:8b".into(),
            api_key_env: String::new(),
            max_steps: 25,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CodexSection {
    pub bin: String,
    /// Empty = Codex's default model.
    pub model: String,
    /// low | medium | high. Low keeps voice replies fast.
    pub effort: String,
}

impl Default for CodexSection {
    fn default() -> Self {
        Self { bin: "codex".into(), model: String::new(), effort: "low".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClaudeSection {
    pub bin: String,
    pub model: String,
    /// low | medium | high (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Default for ClaudeSection {
    fn default() -> Self {
        Self { bin: "claude".into(), model: "sonnet".into(), effort: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceConfig {
    /// Listen hotkey (GNOME accelerator syntax).
    pub hotkey: String,
    /// Stop hotkey.
    pub stop_hotkey: String,
    /// macOS and Windows: the talk shortcut, e.g. "alt+Space" or "ctrl+alt+KeyG".
    /// Empty = Option+Space on a Mac, Ctrl+Alt+G on Windows.
    pub shortcut: String,
    /// macOS and Windows: the stop shortcut. Empty = the talk shortcut with Shift.
    pub stop_shortcut: String,
    /// Speech model folder name inside the models directory.
    pub stt_model: String,
    pub stt_threads: i32,
    /// Silence that ends an utterance.
    pub end_silence_ms: u32,
    /// Listen while Glide works on a spoken request or speaks, so you can talk over it.
    pub barge_in: bool,
    pub tts: bool,
    pub tts_voice: String,
    pub tts_rate: String,
    /// Wake phrases, e.g. ["hey glide"]. Empty = wake word off (the default).
    /// Note: keeps the microphone open, which switches Bluetooth headsets to call quality.
    pub wake_words: Vec<String>,
    /// 0..1, higher triggers more easily (and falsely).
    pub wake_sensitivity: f32,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            hotkey: "<Super>g".into(),
            stop_hotkey: "<Shift><Super>g".into(),
            shortcut: String::new(),
            stop_shortcut: String::new(),
            stt_model: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8".into(),
            stt_threads: 4,
            end_silence_ms: 700,
            barge_in: true,
            tts: true,
            tts_voice: "en-IN-NeerjaNeural".into(),
            tts_rate: "+10%".into(),
            wake_words: Vec::new(),
            wake_sensitivity: 0.5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SessionConfig {
    pub idle_reset_min: u64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self { idle_reset_min: 10 }
    }
}

impl Config {
    /// Loads the user's config, or defaults when there is no file.
    /// `GLIDE_BACKEND` overrides `backend.active` (handy for trying another agent).
    pub fn load() -> Result<Config> {
        let path = crate::paths::config_file();
        let mut cfg: Config = match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("invalid config in {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        if let Ok(b) = std::env::var("GLIDE_BACKEND") {
            if !b.is_empty() {
                cfg.backend.active = b;
            }
        }
        Ok(cfg)
    }

    /// Saves to the user's config file.
    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(crate::paths::config_dir())?;
        std::fs::write(crate::paths::config_file(), toml::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn default_toml() -> String {
        toml::to_string_pretty(&Config::default()).expect("default config serializes")
    }

    pub fn stt_model_dir(&self) -> PathBuf {
        crate::paths::models_dir().join(&self.voice.stt_model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_fills_defaults() {
        let c: Config = toml::from_str("[backend.claude]\nmodel = \"haiku\"\n").unwrap();
        assert_eq!(c.backend.claude.model, "haiku");
        assert_eq!(c.backend.claude.bin, "claude");
        assert_eq!(c.backend.active, "claude");
        assert_eq!(c.voice.tts_voice, "en-IN-NeerjaNeural");
        assert!(c.voice.tts);
    }

    #[test]
    fn default_round_trips() {
        let c: Config = toml::from_str(&Config::default_toml()).unwrap();
        assert_eq!(c, Config::default());
    }
}
