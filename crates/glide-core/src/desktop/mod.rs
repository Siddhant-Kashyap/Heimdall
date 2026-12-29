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

/// This system's desktop. On Linux it drives GNOME through Glide's Shell extension.
pub fn native(shell: Arc<crate::shell::ShellBridge>) -> Arc<dyn Desktop> {
    #[cfg(target_os = "linux")]
    return Arc::new(linux::Gnome::new(shell));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = shell;
        Arc::new(Unsupported)
    }
}

/// Until this system has its own implementation.
#[cfg(not(target_os = "linux"))]
struct Unsupported;

#[cfg(not(target_os = "linux"))]
#[async_trait]
impl Desktop for Unsupported {
    async fn screen(&self, _: &str, _: Value) -> Result<Value, String> {
        Err("Screen control isn't available on this system yet. Use shell commands.".into())
    }
}
