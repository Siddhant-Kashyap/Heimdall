//! The focused window as numbered text, the format `read_screen` gives the agent on every
//! system: `[12] button "Save"`, `text box "To" = "ana@…" (focused)`, `heading: "Inbox"`.
//! Numbers stay the same across reads of one window, so a number the agent saw earlier still
//! means the same element.

use std::collections::HashMap;

pub const MAX_NODES: usize = 4000;
const MAX_LINES: usize = 300;

/// How an element shows up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something to press or type into: gets a number.
    Action,
    /// A window, dialog or sheet: a heading line.
    Window,
    /// Readable text.
    Text,
    /// Only groups other things: a line only if it has a name.
    Group,
}

/// One element of the tree, in reading order. `H` is the system's handle to it.
#[derive(Debug, Clone)]
pub struct Node<H> {
    pub handle: H,
    /// Identifies the element across reads (for keeping its number).
    pub key: String,
    pub kind: Kind,
    /// Readable role: "button", "text box", "link"…
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    /// "focused", "checked", "selected"…
    pub states: Vec<&'static str>,
}

pub struct Element<H> {
    pub handle: H,
    pub role: String,
    pub name: String,
}

pub struct Table<H> {
    window: String,
    by_key: HashMap<String, usize>,
    elements: HashMap<usize, Element<H>>,
    next: usize,
}

impl<H> Default for Table<H> {
    fn default() -> Self {
        Table { window: String::new(), by_key: HashMap::new(), elements: HashMap::new(), next: 0 }
    }
}

impl<H> Table<H> {
    pub fn get(&self, id: usize) -> Result<&Element<H>, String> {
        self.elements.get(&id).ok_or_else(|| format!("no element [{id}]; call read_screen again"))
    }

    fn reset_for(&mut self, window: &str) {
        if self.window != window {
            *self = Table { window: window.to_string(), ..Default::default() };
        }
    }

    fn id_for(&mut self, key: &str, el: Element<H>) -> usize {
        let next = &mut self.next;
        let id = *self.by_key.entry(key.to_string()).or_insert_with(|| {
            *next += 1;
            *next
        });
        self.elements.insert(id, el);
        id
    }

    /// Renders `nodes` (the window identified by `window_key`) and numbers what can be acted on.
    pub fn render(&mut self, window_key: &str, nodes: Vec<Node<H>>) -> String {
        self.reset_for(window_key);
        let mut out = Vec::new();
        let mut last_name = String::new();
        let mut truncated = false;
        for n in nodes {
            if out.len() >= MAX_LINES {
                truncated = true;
                break;
            }
            let flags = if n.states.is_empty() { String::new() } else { format!(" ({})", n.states.join(", ")) };
            let value = n.value.as_deref().filter(|v| !v.is_empty() && *v != n.name);
            match n.kind {
                Kind::Action => {
                    let v = value.map(|v| format!(" = {}", quote(v))).unwrap_or_default();
                    let line = format!("{} {}{v}{flags}", n.role, quote(&n.name));
                    last_name = n.name.clone();
                    let id = self.id_for(&n.key, Element { handle: n.handle, role: n.role, name: n.name });
                    out.push(format!("[{id}] {line}"));
                }
                Kind::Window => out.push(format!("{} {}", n.role, quote(&n.name))),
                Kind::Text | Kind::Group => {
                    let t = value.unwrap_or(&n.name);
                    // A button's own label repeats the button: skip it.
                    if !t.trim().is_empty() && last_name.trim() != t.trim() {
                        out.push(format!("{}: {}", n.role, quote(t)));
                    }
                }
            }
        }
        if truncated {
            out.push("… (more not shown: scroll or take a screenshot)".into());
        }
        if out.is_empty() {
            return "The window exposes no readable elements; take a screenshot instead.".into();
        }
        out.join("\n")
    }
}

/// "text" with invisible marks removed and quotes made safe.
pub fn quote(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffc}'))
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    format!("\"{}\"", clean.trim().replace('"', "'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(key: &str, kind: Kind, role: &str, name: &str) -> Node<u32> {
        Node { handle: 0, key: key.into(), kind, role: role.into(), name: name.into(), value: None, states: vec![] }
    }

    #[test]
    fn renders_and_keeps_numbers() {
        let mut t = Table::default();
        let mut field = n("to", Kind::Action, "text box", "To");
        field.value = Some("ana@example.com".into());
        field.states = vec!["focused"];
        let nodes = vec![
            n("w", Kind::Window, "window", "New Message"),
            n("send", Kind::Action, "button", "Send"),
            n("send-label", Kind::Text, "text", "Send"),
            field,
            n("g", Kind::Group, "group", ""),
            n("h", Kind::Text, "heading", "Draft"),
        ];
        let text = t.render("mail", nodes.clone());
        assert_eq!(
            text,
            "window \"New Message\"\n[1] button \"Send\"\n[2] text box \"To\" = \"ana@example.com\" (focused)\nheading: \"Draft\""
        );
        assert_eq!(t.get(2).unwrap().name, "To");
        // Same window, elements in another order: same numbers.
        let again = t.render("mail", vec![nodes[3].clone(), nodes[1].clone()]);
        assert!(again.starts_with("[2] text box"), "{again}");
        // Another window starts over.
        t.render("other", vec![n("x", Kind::Action, "link", "Home")]);
        assert_eq!(t.get(1).unwrap().name, "Home");
        assert!(t.get(2).is_err());
    }

    #[test]
    fn empty_window() {
        let mut t: Table<u32> = Table::default();
        assert!(t.render("w", vec![]).contains("take a screenshot"));
        assert_eq!(quote("a\u{200e}\"b\"\nc"), "\"a'b' c\"");
    }
}
