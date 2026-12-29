//! Where Glide keeps its files.

use std::path::PathBuf;

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("glide")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

/// Models and logs: the same folder as data_dir on Linux and macOS, %LOCALAPPDATA% (not the
/// roaming profile) on Windows.
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| home().join(".local/share")).join("glide")
}

pub fn models_dir() -> PathBuf {
    data_dir().join("models")
}

pub fn vad_model() -> PathBuf {
    models_dir().join("silero_vad.onnx")
}

/// Private per-user directory for sockets and other files that live only while Glide runs.
/// Linux: `$XDG_RUNTIME_DIR`. macOS: a folder in the per-user temp directory. Windows: a
/// folder in the user's local app data. Created with mode 0700 on Unix.
pub fn runtime_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    #[cfg(windows)]
    let dir = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("glide").join("run");
    #[cfg(target_os = "macos")]
    let dir = std::env::temp_dir().join("glide");
    #[cfg(not(any(windows, target_os = "macos")))]
    let dir = PathBuf::from(format!("/tmp/glide-{}", std::env::var("USER").unwrap_or_else(|_| "user".into())));
    #[cfg(windows)]
    let _ = std::fs::create_dir_all(&dir);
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
