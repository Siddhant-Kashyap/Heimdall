//! Shortcuts like "ctrl+shift+v": the same names the GNOME extension accepts.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Ctrl,
    Alt,
    Shift,
    /// Command on a Mac, the Windows key on Windows.
    Super,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Menu,
    Print,
    F(u8),
    Char(char),
}

/// "ctrl+shift+v" → [Ctrl, Shift, Char('v')]. Keys are pressed in order, released in reverse.
pub fn parse(keys: &str) -> Result<Vec<Key>, String> {
    let parts: Vec<&str> = keys.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return Err("no keys given".into());
    }
    parts.into_iter().map(one).collect()
}

fn one(name: &str) -> Result<Key, String> {
    let n = name.to_lowercase();
    Ok(match n.as_str() {
        "ctrl" | "control" => Key::Ctrl,
        "alt" | "option" | "opt" => Key::Alt,
        "shift" => Key::Shift,
        "super" | "meta" | "win" | "cmd" | "command" => Key::Super,
        "enter" | "return" => Key::Enter,
        "esc" | "escape" => Key::Escape,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "menu" => Key::Menu,
        "print" => Key::Print,
        "plus" => Key::Char('+'),
        "minus" => Key::Char('-'),
        _ => {
            if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u8>().ok()).filter(|f| (1..=12).contains(f)) {
                return Ok(Key::F(f));
            }
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Char(c),
                _ => return Err(format!("unknown key \"{name}\"")),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        assert_eq!(parse("ctrl+shift+v").unwrap(), vec![Key::Ctrl, Key::Shift, Key::Char('v')]);
        assert_eq!(parse("Cmd+Tab").unwrap(), vec![Key::Super, Key::Tab]);
        assert_eq!(parse("alt+F4").unwrap(), vec![Key::Alt, Key::F(4)]);
        assert_eq!(parse("ctrl+plus").unwrap(), vec![Key::Ctrl, Key::Char('+')]);
        assert_eq!(parse("Return").unwrap(), vec![Key::Enter]);
        assert!(parse("ctrl+banana").is_err());
        assert!(parse("f13").is_err());
        assert!(parse("").is_err());
    }
}
