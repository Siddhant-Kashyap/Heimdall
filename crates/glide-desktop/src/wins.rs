//! Finding the window the agent means: by id, app name or part of the title (the same order
//! the GNOME extension uses).

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct WinInfo {
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub focused: bool,
    pub minimized: bool,
    pub monitor: usize,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl WinInfo {
    /// "App — Title", as the agent sees it.
    pub fn label(&self) -> String {
        format!("{} — {}", self.app, self.title)
    }

    pub fn frame(&self) -> Value {
        json!({"x": self.x, "y": self.y, "width": self.width, "height": self.height})
    }

    /// One `list_windows` entry.
    pub fn listing(&self) -> Value {
        json!({"id": self.id, "app": self.app, "title": self.title, "focused": self.focused, "minimized": self.minimized, "monitor": self.monitor})
    }
}

/// What to do to a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Close,
    Minimize,
    Maximize,
    Restore,
    Focus,
    Frame { x: i64, y: i64, width: i64, height: i64 },
}

/// The installed app that best matches what the user said (the GNOME extension's scoring):
/// exact name, then a name that starts with it or has it as a word, then one that contains it.
pub fn best_app<'a>(query: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let score = |n: &str| {
        let n = n.to_lowercase();
        if n == q {
            3
        } else if n.starts_with(&q) || n.split(|c: char| !c.is_alphanumeric()).any(|w| w == q) {
            2
        } else if n.contains(&q) {
            1
        } else {
            0
        }
    };
    let mut best: Option<(i32, usize, &str)> = None;
    for n in names {
        let s = score(n);
        // Prefer the higher score, then the shorter name ("Notes" over "Notes Helper").
        if s > 0 && best.is_none_or(|(bs, bl, _)| s > bs || (s == bs && n.len() < bl)) {
            best = Some((s, n.len(), n));
        }
    }
    best.map(|(_, _, n)| n)
}

/// `query`: null or "" for the focused window, a number for an id, else an app name (exact,
/// then partial) or part of a title.
pub fn find<'a>(all: &'a [WinInfo], query: &Value) -> Option<&'a WinInfo> {
    let q = match query {
        Value::Null => String::new(),
        Value::Number(n) => return n.as_u64().and_then(|id| all.iter().find(|w| w.id == id)),
        Value::String(s) => s.trim().to_string(),
        _ => return None,
    };
    if q.is_empty() {
        return all.iter().find(|w| w.focused);
    }
    if let Ok(id) = q.parse::<u64>() {
        return all.iter().find(|w| w.id == id);
    }
    let q = q.to_lowercase();
    all.iter()
        .find(|w| w.app.to_lowercase() == q)
        .or_else(|| all.iter().find(|w| w.app.to_lowercase().contains(&q)))
        .or_else(|| all.iter().find(|w| w.title.to_lowercase().contains(&q)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(id: u64, app: &str, title: &str, focused: bool) -> WinInfo {
        WinInfo { id, pid: 1, app: app.into(), title: title.into(), focused, minimized: false, monitor: 0, x: 0, y: 0, width: 800, height: 600 }
    }

    #[test]
    fn finds() {
        let all = vec![w(1, "Safari", "Apple", false), w(2, "Notes", "Shopping list", true), w(3, "Microsoft Edge", "Docs", false)];
        assert_eq!(find(&all, &Value::Null).unwrap().id, 2);
        assert_eq!(find(&all, &json!("")).unwrap().id, 2);
        assert_eq!(find(&all, &json!(3)).unwrap().id, 3);
        assert_eq!(find(&all, &json!("1")).unwrap().id, 1);
        assert_eq!(find(&all, &json!("safari")).unwrap().id, 1);
        assert_eq!(find(&all, &json!("edge")).unwrap().id, 3);
        assert_eq!(find(&all, &json!("shopping")).unwrap().id, 2);
        assert!(find(&all, &json!("zoom")).is_none());
        assert_eq!(all[1].label(), "Notes — Shopping list");
    }

    #[test]
    fn picks_apps() {
        let apps = ["Notes", "Notes Helper", "Microsoft Edge", "Visual Studio Code", "Calculator", "Edge Remover"];
        assert_eq!(best_app("notes", apps), Some("Notes"));
        assert_eq!(best_app("edge", apps), Some("Edge Remover"), "starts with beats has-a-word");
        assert_eq!(best_app("microsoft edge", apps), Some("Microsoft Edge"));
        assert_eq!(best_app("code", apps), Some("Visual Studio Code"));
        assert_eq!(best_app("calc", apps), Some("Calculator"));
        assert_eq!(best_app("photoshop", apps), None);
        assert_eq!(best_app(" ", apps), None);
    }
}
