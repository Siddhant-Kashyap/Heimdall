//! Screen tools: arguments and helpers. The tools live in `server.rs`.

use std::path::Path;

use base64::Engine;
use schemars::JsonSchema;
use serde::Deserialize;

/// Longest side of screenshots sent to the model. Keeps them cheap but readable.
pub const MAX_SIDE: u32 = 1366;

/// Where the last screenshot came from, to turn image coordinates into screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShotMap {
    pub x: i64,
    pub y: i64,
    /// screen pixels per image pixel
    pub scale: f64,
    pub img_w: u32,
    pub img_h: u32,
}

impl ShotMap {
    pub fn to_screen(&self, x: f64, y: f64) -> Result<(i64, i64), String> {
        if x < 0.0 || y < 0.0 || x > self.img_w as f64 || y > self.img_h as f64 {
            return Err(format!("({x}, {y}) is outside the {}x{} screenshot", self.img_w, self.img_h));
        }
        Ok((self.x + (x * self.scale).round() as i64, self.y + (y * self.scale).round() as i64))
    }
}

/// Loads a PNG, shrinks it to fit `MAX_SIDE`, returns (base64 JPEG, width, height, scale).
pub fn encode_for_model(path: &Path) -> Result<(String, u32, u32, f64), String> {
    let img = image::open(path).map_err(|e| format!("could not read screenshot: {e}"))?;
    let (w, h) = (img.width(), img.height());
    let scale = (w.max(h) as f64 / MAX_SIDE as f64).max(1.0);
    let img = if scale > 1.0 {
        img.resize_exact((w as f64 / scale).round() as u32, (h as f64 / scale).round() as u32, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 80)
        .encode_image(&img.to_rgb8())
        .map_err(|e| e.to_string())?;
    let real_scale = w as f64 / img.width() as f64;
    Ok((base64::engine::general_purpose::STANDARD.encode(buf.into_inner()), img.width(), img.height(), real_scale))
}

pub const TERMINALS: &[&str] = &[
    "terminal", "ptyxis", "console", "konsole", "alacritty", "kitty", "wezterm", "xterm", "tilix", "terminator",
    "foot", "ghostty", "warp",
    // macOS and Windows ("terminal" already covers Terminal and Windows Terminal).
    "iterm", "hyper", "tabby", "powershell", "command prompt", "cmd.exe", "windowsterminal", "pwsh",
];

pub fn is_terminal(app: &str) -> bool {
    let a = app.to_lowercase();
    TERMINALS.iter().any(|t| a.contains(t))
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScreenshotArgs {
    /// Monitor number (0 = primary). Default: the monitor with the focused window.
    #[serde(default)]
    pub monitor: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ClickArgs {
    /// X in the last screenshot's pixels.
    pub x: f64,
    /// Y in the last screenshot's pixels.
    pub y: f64,
    /// What you are clicking, as shown on screen (e.g. "Send button", "Inbox link").
    pub target: String,
    /// left (default), right or middle
    #[serde(default)]
    pub button: Option<String>,
    /// 2 for a double click.
    #[serde(default)]
    pub clicks: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TypeArgs {
    /// Text to type into the focused field. End it with a newline to press Enter.
    pub text: String,
}

/// Models sometimes write Enter as a literal backslash-n at the end; treat that as Enter.
pub fn normalize_typed(text: &str) -> String {
    match text.strip_suffix("\\n") {
        Some(rest) => format!("{rest}\n"),
        None => text.to_string(),
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct KeysArgs {
    /// A key or combination, e.g. "enter", "ctrl+l", "ctrl+shift+t", "alt+tab", "super", "pagedown".
    pub keys: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScrollArgs {
    /// X in the last screenshot's pixels (where to scroll).
    pub x: f64,
    /// Y in the last screenshot's pixels.
    pub y: f64,
    /// up, down, left or right
    pub direction: String,
    /// Wheel steps (default 5).
    #[serde(default)]
    pub amount: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ElementArgs {
    /// Element number from read_screen, e.g. 7 for [7].
    pub id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WindowArgs {
    /// Window id from list_windows.
    pub id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ManageWindowArgs {
    /// Which window: an app name ("chrome"), part of a title, or an id from list_windows. Omit for the focused window.
    #[serde(default)]
    pub window: Option<String>,
    /// close, minimize, maximize, restore, focus, move or resize.
    pub action: String,
    /// For move/resize: new top-left corner in screen pixels.
    #[serde(default)]
    pub x: Option<i64>,
    #[serde(default)]
    pub y: Option<i64>,
    /// For resize: new size in screen pixels.
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OpenAppArgs {
    /// App name, e.g. "Firefox", "Files", "Settings", "Text Editor".
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_coordinates() {
        let m = ShotMap { x: 1920, y: 0, scale: 1920.0 / 1366.0, img_w: 1366, img_h: 768 };
        assert_eq!(m.to_screen(0.0, 0.0).unwrap(), (1920, 0));
        let (x, y) = m.to_screen(1366.0, 768.0).unwrap();
        assert_eq!(x, 3840);
        assert!((y - 1080).abs() <= 1);
        assert!(m.to_screen(2000.0, 10.0).is_err());
    }

    #[test]
    fn literal_backslash_n_is_enter() {
        assert_eq!(normalize_typed("ls -la\\n"), "ls -la\n");
        assert_eq!(normalize_typed("ls\n"), "ls\n");
        assert_eq!(normalize_typed("printf('\\n') x"), "printf('\\n') x");
    }

    #[test]
    fn terminals() {
        assert!(is_terminal("Ptyxis"));
        assert!(is_terminal("GNOME Terminal"));
        assert!(!is_terminal("Firefox"));
    }

    #[test]
    fn shrinks_large_screens() {
        let dir = std::env::temp_dir().join(format!("glide-shot-{}.png", std::process::id()));
        image::RgbImage::new(1920, 1080).save(&dir).unwrap();
        let (b64, w, h, scale) = encode_for_model(&dir).unwrap();
        std::fs::remove_file(&dir).ok();
        assert_eq!((w, h), (1366, 768));
        assert!((scale - 1920.0 / 1366.0).abs() < 1e-9);
        assert!(b64.len() > 100);
    }
}
