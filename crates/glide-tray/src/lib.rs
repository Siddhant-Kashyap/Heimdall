//! Glide's tray icon (the menu bar on macOS, the notification area on Windows) and its global
//! shortcuts. Both need the main thread's event loop, so [`run`] takes over the main thread;
//! the rest of Glide runs on other threads and talks to it through [`Handle`] and the action
//! callback. Empty on Linux, where GNOME's notch and shortcuts do this job.

/// What Glide is doing, shown by the icon's colour, its tooltip and the menu.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Listening,
    Thinking,
    Speaking,
    /// Waiting for a yes or no to this question.
    Asking(String),
    /// Getting ready, e.g. downloading the speech model; the text says what is happening.
    Busy(String),
}

/// What the user chose, from a shortcut or the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Start listening, or stop listening (the main shortcut).
    Toggle,
    /// Stop whatever Glide is doing.
    Stop,
    Answer(bool),
    Quit,
}

/// The default shortcuts: (talk, stop). In global-hotkey's format.
pub fn default_shortcuts() -> (&'static str, &'static str) {
    if cfg!(target_os = "macos") {
        ("alt+Space", "shift+alt+Space")
    } else {
        ("ctrl+alt+KeyG", "shift+ctrl+alt+KeyG")
    }
}

/// How a shortcut reads in the menu: "⌥Space" on a Mac, "Ctrl+Alt+G" on Windows.
pub fn shortcut_label(shortcut: &str) -> String {
    let mac = cfg!(target_os = "macos");
    let parts: Vec<String> = shortcut
        .split('+')
        .map(|p| {
            let p = p.trim();
            let key = p.strip_prefix("Key").or_else(|| p.strip_prefix("Digit")).unwrap_or(p);
            match (key.to_ascii_lowercase().as_str(), mac) {
                ("alt" | "option", true) => "⌥".into(),
                ("ctrl" | "control", true) => "⌃".into(),
                ("shift", true) => "⇧".into(),
                ("cmd" | "command" | "super" | "meta", true) => "⌘".into(),
                ("alt" | "option", false) => "Alt".into(),
                ("ctrl" | "control", false) => "Ctrl".into(),
                ("shift", false) => "Shift".into(),
                ("cmd" | "command" | "super" | "meta", false) => "Win".into(),
                _ if key.len() == 1 => key.to_ascii_uppercase(),
                _ => key.to_string(),
            }
        })
        .collect();
    parts.join(if mac { "" } else { "+" })
}

/// The icon's colour for a state (RGB).
pub fn colour(state: &State) -> [u8; 3] {
    match state {
        State::Idle => [0x9a, 0x9a, 0xa0],
        State::Listening => [0x4f, 0x8c, 0xff],
        State::Thinking => [0xf2, 0xb1, 0x34],
        State::Speaking => [0x3c, 0xc4, 0x7c],
        State::Asking(_) => [0xff, 0x7a, 0x45],
        State::Busy(_) => [0x8f, 0x7c, 0xff],
    }
}

/// A filled disc with a soft edge, `size`×`size` RGBA.
pub fn disc(rgb: [u8; 3], size: u32) -> Vec<u8> {
    let mut px = Vec::with_capacity((size * size * 4) as usize);
    let c = (size as f32 - 1.0) / 2.0;
    let r = size as f32 * 0.36;
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], (a * 255.0) as u8]);
        }
    }
    px
}

#[cfg(any(target_os = "macos", windows))]
mod imp;
#[cfg(any(target_os = "macos", windows))]
pub use imp::{run, Handle};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        let (talk, stop) = default_shortcuts();
        if cfg!(target_os = "macos") {
            assert_eq!(shortcut_label(talk), "⌥Space");
            assert_eq!(shortcut_label(stop), "⇧⌥Space");
        } else {
            assert_eq!(shortcut_label(talk), "Ctrl+Alt+G");
            assert_eq!(shortcut_label(stop), "Shift+Ctrl+Alt+G");
        }
    }

    #[test]
    fn disc_is_round() {
        let px = disc([1, 2, 3], 32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0, "corner is clear");
        let mid = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(&px[mid..mid + 4], &[1, 2, 3, 255]);
    }
}
