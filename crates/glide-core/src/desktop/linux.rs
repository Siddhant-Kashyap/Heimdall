//! GNOME on Wayland: input, screenshots and windows through Glide's Shell extension, and
//! the accessibility tree through AT-SPI.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::a11y::A11y;
use crate::shell::ShellBridge;

pub(super) struct Gnome {
    shell: Arc<ShellBridge>,
    a11y: A11y,
}

impl Gnome {
    pub(super) fn new(shell: Arc<ShellBridge>) -> Gnome {
        Gnome { shell, a11y: A11y::default() }
    }
}

#[async_trait]
impl super::Desktop for Gnome {
    async fn screen(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = params["id"].as_u64().unwrap_or(0) as usize;
        match method {
            "read_screen" => {
                // The shell knows exactly which window is focused; without it, ask AT-SPI.
                let f = self.shell.call("focused", json!({}), Duration::from_secs(3)).await.unwrap_or(Value::Null);
                let pid = f["pid"].as_u64().unwrap_or(0) as u32;
                let title = f["title"].as_str().unwrap_or("");
                match self.a11y.read(pid, title).await {
                    Ok(text) => Ok(json!({"text": text, "app": f["app"], "title": f["title"]})),
                    Err(e) => Err(format!("{e:#}")),
                }
            }
            "element" => self.a11y.element(id).map(|e| json!({"name": e.name, "role": e.role})).map_err(|e| format!("{e:#}")),
            "press_element" => match self.a11y.press(id).await {
                Ok(done) => Ok(json!({"done": done})),
                Err(e) => {
                    // No action: click the middle of it instead (needs the shell).
                    let (x, y, w, h) = self.a11y.extents(id).await.map_err(|_| format!("{e:#}"))?;
                    let f = self.shell.call("focused", json!({}), Duration::from_secs(3)).await?;
                    let (bx, by) = (f["buffer"]["x"].as_i64().unwrap_or(0), f["buffer"]["y"].as_i64().unwrap_or(0));
                    let p = json!({"x": bx + (x + w / 2) as i64, "y": by + (y + h / 2) as i64});
                    self.shell.call("click", p, Duration::from_secs(5)).await?;
                    Ok(json!({"done": "clicked it"}))
                }
            },
            _ => {
                let timeout = Duration::from_secs(if method == "type" { 60 } else { 10 });
                self.shell.call(method, params, timeout).await
            }
        }
    }
}
