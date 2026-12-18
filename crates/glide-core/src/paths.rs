//! Where Glide keeps its files.

use std::path::PathBuf;

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("glide")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| home().join(".local/share")).join("glide")
}

pub fn models_dir() -> PathBuf {
    data_dir().join("models")
}

pub fn vad_model() -> PathBuf {
    models_dir().join("silero_vad.onnx")
}

pub fn tts_venv() -> PathBuf {
    data_dir().join("tts-venv")
}

pub fn tts_venv_python() -> PathBuf {
    tts_venv().join("bin/python")
}

/// Private per-user runtime directory (created with mode 0700 when using the /tmp fallback).
pub fn runtime_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let dir = PathBuf::from(format!("/tmp/glide-{user}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new().mode(0o700).recursive(true).create(&dir);
    }
    dir
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("glide.sock")
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}
