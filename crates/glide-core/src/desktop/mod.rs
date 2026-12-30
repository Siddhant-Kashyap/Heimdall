//! Glide's eyes and hands on this computer: one implementation per desktop.
//!
//! The screen tools (`glide-mcp`) call [`Desktop::screen`] with a method name and JSON
//! parameters. Every implementation answers the same methods with the same shapes, so the
//! agent sees no difference between systems. Coordinates are screen pixels.
//!
//! | method | params | result |
//! |---|---|---|
//! | `focused` | `{}` | `{app, title, id, pid, buffer: {x, y, width, height}, frame: {…}}` (`{app: "", title: ""}` if none) |
//! | `screenshot` | `{monitor?}` | `{path (PNG), x, y, width, height, monitor, monitors, focused}` |
//! | `click` | `{x, y, button: left/middle/right, clicks}` | `{}` |
//! | `type` | `{text}` | `{method: keys/paste}` |
//! | `keys` | `{keys: "ctrl+shift+v"}` | `{}` |
//! | `scroll` | `{x, y, direction: up/down/left/right, amount}` | `{}` |
//! | `list_windows` | `{}` | `[{id, app, title, focused, minimized, monitor}]` |
//! | `focus_window` | `{id}` | `{title}` |
//! | `window` | `{window?, action, x?, y?, width?, height?}` | `{window, action, frame, screen}` |
//! | `open_app` | `{name}` | `{name}` |
//! | `read_screen` | `{}` | `{text, app, title}`: the focused window as numbered elements |
//! | `element` | `{id}` | `{name, role}` |
//! | `press_element` | `{id}` | `{done}` |
//!
//! Errors are short sentences for the agent ("no window matches …").

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

#[cfg(target_os = "linux")]
mod linux;

#[async_trait]
pub trait Desktop: Send + Sync {
    async fn screen(&self, method: &str, params: Value) -> Result<Value, String>;
}

/// This system's desktop. On Linux it drives GNOME through Glide's Shell extension; on macOS
/// and Windows it uses the system's own APIs (glide-desktop).
pub fn native(shell: Arc<crate::shell::ShellBridge>) -> Arc<dyn Desktop> {
    #[cfg(target_os = "linux")]
    return Arc::new(linux::Gnome::new(shell));
    #[cfg(any(target_os = "macos", windows))]
    {
        let _ = shell;
        Arc::new(System(glide_desktop::Native::start(crate::paths::runtime_dir())))
    }
}

#[cfg(any(target_os = "macos", windows))]
struct System(glide_desktop::Native);

#[cfg(any(target_os = "macos", windows))]
#[async_trait]
impl Desktop for System {
    async fn screen(&self, method: &str, params: Value) -> Result<Value, String> {
        let secs = if method == "type" { 60 } else { 10 };
        match tokio::time::timeout(std::time::Duration::from_secs(secs), self.0.call(method, params)).await {
            Ok(r) => r,
            Err(_) => Err(format!("{method} took too long")),
        }
    }
}

/// System permissions Glide lacks (name, how to allow it), asking the system to prompt for
/// them. Only macOS has any; call it from the daemon, which is what the permission is for.
pub fn missing_permissions() -> Vec<(&'static str, &'static str)> {
    #[cfg(any(target_os = "macos", windows))]
    return glide_desktop::request_permissions();
    #[cfg(not(any(target_os = "macos", windows)))]
    Vec::new()
}
