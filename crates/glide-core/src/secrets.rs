//! API keys, kept in the system's keychain (Keychain on macOS, Credential Manager on
//! Windows, the Secret Service on Linux), or in a file only the user can read when there is
//! no keychain. Keyed by the API's address, so a key only ever goes to the service it is for.
//! The daemon starts at login without the user's shell, so environment variables set in a
//! terminal never reach it; this does.

use std::path::PathBuf;

use anyhow::{Context, Result};

const SERVICE: &str = "glide";

fn account(base_url: &str) -> String {
    format!("api-key {}", base_url.trim_end_matches('/'))
}

/// Keyring calls may block on D-Bus: keep them off the async runtime's threads.
fn off_thread<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| s.spawn(f).join().expect("keyring thread"))
}

fn file(base_url: &str) -> PathBuf {
    let safe: String = base_url.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    crate::paths::config_dir().join("keys").join(safe)
}

/// The stored key for this API, if any.
pub fn api_key(base_url: &str) -> Option<String> {
    let acct = account(base_url);
    let from_keychain = off_thread(|| keyring::Entry::new(SERVICE, &acct).ok()?.get_password().ok());
    from_keychain.or_else(|| std::fs::read_to_string(file(base_url)).ok().map(|k| k.trim().to_string())).filter(|k| !k.is_empty())
}

/// Stores the key. Returns where it went, for telling the user.
pub fn set_api_key(base_url: &str, key: &str) -> Result<String> {
    let acct = account(base_url);
    let key = key.trim().to_string();
    let k = key.clone();
    let stored = off_thread(move || keyring::Entry::new(SERVICE, &acct).and_then(|e| e.set_password(&k)));
    match stored {
        Ok(()) => {
            let _ = std::fs::remove_file(file(base_url));
            Ok(if cfg!(target_os = "macos") {
                "your Keychain".into()
            } else if cfg!(windows) {
                "Windows Credential Manager".into()
            } else {
                "your keyring".into()
            })
        }
        Err(_) => {
            let path = file(base_url);
            std::fs::create_dir_all(path.parent().expect("keys folder"))?;
            crate::write_private(&path, &key).with_context(|| format!("writing {}", path.display()))?;
            Ok(path.display().to_string())
        }
    }
}

pub fn clear_api_key(base_url: &str) {
    let acct = account(base_url);
    off_thread(|| {
        if let Ok(e) = keyring::Entry::new(SERVICE, &acct) {
            let _ = e.delete_credential();
        }
    });
    let _ = std::fs::remove_file(file(base_url));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real keychain. `cargo test -p glide-core secrets -- --ignored`
    /// Removes keys named in GLIDE_CLEAR_KEYS (comma-separated base URLs).
    #[test]
    #[ignore = "touches the system keychain"]
    fn clear_named_keys() {
        for url in std::env::var("GLIDE_CLEAR_KEYS").unwrap_or_default().split(',').filter(|u| !u.is_empty()) {
            clear_api_key(url);
            assert_eq!(api_key(url), None, "{url}");
        }
    }

    #[test]
    #[ignore = "touches the system keychain"]
    fn stores_reads_and_clears() {
        let url = "test://glide-check/";
        clear_api_key(url);
        assert_eq!(api_key(url), None);
        let place = set_api_key(url, " sk-test-123 \n").unwrap();
        eprintln!("stored in {place}");
        assert_eq!(api_key("test://glide-check").as_deref(), Some("sk-test-123"), "trailing slash doesn't matter");
        assert_eq!(api_key("test://other"), None, "keys belong to one service");
        clear_api_key(url);
        assert_eq!(api_key(url), None);
    }
}
