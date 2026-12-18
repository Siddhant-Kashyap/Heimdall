//! Reads what is on screen through the accessibility tree (AT-SPI) and acts on
//! elements directly: more exact and much cheaper than screenshots.

use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use atspi::connection::AccessibilityConnection;
use atspi::proxy::accessible::{AccessibleProxy, ObjectRefExt};
use atspi::proxy::proxy_ext::ProxyExt;
use atspi::{CoordType, Interface, ObjectRefOwned, State};
use futures_util::future::join_all;
use tokio::sync::OnceCell;

const MAX_NODES: usize = 4000;
const MAX_LINES: usize = 300;
const MAX_TEXT: usize = 300;

/// Roles that only group other things: not worth a line of their own.
const CONTAINERS: &[&str] = &[
    "filler", "panel", "generic", "section", "grouping", "scroll pane", "viewport", "layered pane", "split pane",
    "redundant object", "unknown", "invalid", "box", "landmark", "table row", "list", "tree", "form", "block quote",
    "article", "toolbar", "menu bar", "status bar", "tool bar", "page tab list", "internal frame",
];
/// Roles people act on. GTK 4 puts an Action interface on nearly everything, so the
/// interface alone is not enough.
const ACTION_ROLES: &[&str] = &[
    "button", "push button", "toggle button", "check box", "radio button", "menu item", "check menu item",
    "radio menu item", "link", "page tab", "combo box", "list item", "tree item", "switch", "spin button", "slider",
    "menu", "table cell", "icon", "tab", "toggle", "push button menu", "entry", "password text", "text box", "search box",
];
const TEXT_ROLES: &[&str] = &["label", "static", "text", "paragraph", "heading", "caption", "description value"];

#[derive(Debug, Clone)]
pub struct Element {
    pub obj: ObjectRefOwned,
    pub role: String,
    pub name: String,
}

/// Element numbers stay the same across reads of the same window, so a number the
/// model saw earlier still means the same button after the window changes.
#[derive(Default)]
struct Table {
    window: String,
    by_key: std::collections::HashMap<String, usize>,
    elements: std::collections::HashMap<usize, Element>,
    next: usize,
}

impl Table {
    fn reset_for(&mut self, window: &str) {
        if self.window != window {
            *self = Table { window: window.to_string(), ..Default::default() };
        }
    }

    fn id_for(&mut self, el: Element) -> usize {
        let key = format!("{}{}", el.obj.name().map(|n| n.as_str()).unwrap_or(""), el.obj.path().as_str());
        let id = *self.by_key.entry(key).or_insert_with(|| {
            self.next += 1;
            self.next
        });
        self.elements.insert(id, el);
        id
    }
}

#[derive(Default)]
pub struct A11y {
    conn: OnceCell<AccessibilityConnection>,
    table: Mutex<Table>,
}

struct Node {
    obj: ObjectRefOwned,
    role: String,
    name: String,
    states: atspi::StateSet,
    ifaces: atspi::InterfaceSet,
    text: Option<String>,
}

impl A11y {
    async fn conn(&self) -> Result<&zbus_conn::Connection> {
        let c = self
            .conn
            .get_or_try_init(|| async { AccessibilityConnection::new().await.context("accessibility bus unavailable") })
            .await?;
        Ok(c.connection())
    }

    /// Finds the window of process `pid` (titled `title` if several) and returns a readable outline.
    pub async fn read(&self, pid: u32, title: &str) -> Result<String> {
        let conn = self.conn().await?.clone();
        let a11y = self.conn.get().unwrap();
        let root = a11y.root_accessible_on_registry().await?;
        let dbus = zbus_conn::fdo::DBusProxy::new(&conn).await?;
        let mut app = None;
        let apps = root.get_children().await?;
        if pid != 0 {
            for a in &apps {
                let Some(bus) = a.name() else { continue };
                if dbus.get_connection_unix_process_id(bus.clone().into()).await.ok() == Some(pid) {
                    app = Some(a.clone());
                    break;
                }
            }
        } else {
            // No shell to ask: find the app with the active window.
            'apps: for a in &apps {
                let Ok(ap) = a.as_accessible_proxy(&conn).await else { continue };
                for w in ap.get_children().await.unwrap_or_default() {
                    let Ok(wp) = w.as_accessible_proxy(&conn).await else { continue };
                    if wp.get_state().await.unwrap_or_default().contains(State::Active) {
                        app = Some(a.clone());
                        break 'apps;
                    }
                }
            }
        }
        let app = app.ok_or_else(|| anyhow!("this app does not expose its contents to accessibility tools; use a screenshot instead"))?;
        let app_p = app.as_accessible_proxy(&conn).await?;
        let windows = app_p.get_children().await?;
        let mut window = None;
        for w in &windows {
            let p = w.as_accessible_proxy(&conn).await?;
            let name = p.name().await.unwrap_or_default();
            let st = p.get_state().await.unwrap_or_default();
            if (!title.is_empty() && name == title) || st.contains(State::Active) {
                window = Some(w.clone());
                if name == title {
                    break;
                }
            }
        }
        let window = window.or_else(|| windows.first().cloned()).ok_or_else(|| anyhow!("the app has no windows"))?;

        let key = format!("{}{}", window.name().map(|n| n.as_str()).unwrap_or(""), window.path().as_str());
        let mut nodes = Vec::new();
        collect(&conn, window, 0, &mut nodes).await;
        Ok(self.render(&key, nodes))
    }

    fn render(&self, window_key: &str, nodes: Vec<Node>) -> String {
        let mut out = Vec::new();
        let mut table = self.table.lock().unwrap();
        table.reset_for(window_key);
        let mut last_name = String::new();
        let mut truncated = false;
        for n in nodes {
            if out.len() >= MAX_LINES {
                truncated = true;
                break;
            }
            let role = n.role.as_str();
            let editable = n.ifaces.contains(Interface::EditableText) && n.states.contains(State::Editable);
            let actionable = ACTION_ROLES.contains(&role) && (n.ifaces.contains(Interface::Action) || role.contains("text") || role == "entry");
            let mut flags = vec![];
            for (s, label) in [(State::Focused, "focused"), (State::Checked, "checked"), (State::Selected, "selected"), (State::Pressed, "pressed")] {
                if n.states.contains(s) {
                    flags.push(label);
                }
            }
            // No "disabled" flag: GTK 4 doesn't report enabled/sensitive reliably.
            let flags = if flags.is_empty() { String::new() } else { format!(" ({})", flags.join(", ")) };
            let value = n.text.as_deref().filter(|t| !t.is_empty() && *t != n.name);
            if actionable || editable {
                let id = table.id_for(Element { obj: n.obj.clone(), role: n.role.clone(), name: n.name.clone() });
                last_name = n.name.clone();
                let v = value.map(|v| format!(" = {}", quote(v))).unwrap_or_default();
                out.push(format!("[{id}] {role} {}{v}{flags}", quote(&n.name)));
            } else if role == "window" || role == "frame" || role == "dialog" || role == "alert" {
                out.push(format!("{role} {}", quote(&n.name)));
            } else if TEXT_ROLES.contains(&role) || (!n.name.is_empty() && !CONTAINERS.contains(&role)) {
                let t = value.unwrap_or(&n.name);
                // A button's own label repeats the button: skip it.
                let repeat = last_name.trim() == t.trim();
                if !t.trim().is_empty() && !repeat {
                    out.push(format!("{role}: {}", quote(t)));
                }
            }
        }
        drop(table);
        if truncated {
            out.push("… (more not shown: scroll or take a screenshot)".into());
        }
        if out.is_empty() {
            return "The window exposes no readable elements; take a screenshot instead.".into();
        }
        out.join("\n")
    }

    pub fn element(&self, id: usize) -> Result<Element> {
        let t = self.table.lock().unwrap();
        t.elements.get(&id).cloned().ok_or_else(|| anyhow!("no element [{id}]; call read_screen again"))
    }

    /// Performs the element's main action (press/click/activate/toggle), or focuses it
    /// if it has none (text fields). Returns what was done.
    pub async fn press(&self, id: usize) -> Result<String> {
        let el = self.element(id)?;
        let conn = self.conn().await?.clone();
        let p = el.obj.as_accessible_proxy(&conn).await?;
        let proxies = p.proxies().await?;
        if let Ok(action) = proxies.action().await {
            let actions = action.get_actions().await.unwrap_or_default();
            let pick = ["click", "press", "activate", "jump", "toggle", "open", "select"]
                .iter()
                .find_map(|want| actions.iter().position(|a| a.name.eq_ignore_ascii_case(want)))
                .or(if actions.is_empty() { None } else { Some(0) });
            if let Some(i) = pick {
                if action.do_action(i as i32).await? {
                    return Ok(format!("{} {:?}", actions[i].name, el.name));
                }
            }
        }
        if let Ok(c) = proxies.component().await {
            if c.grab_focus().await.unwrap_or(false) {
                return Ok(format!("focused {:?}", el.name));
            }
        }
        bail!("[{id}] can't be pressed directly; click it using a screenshot")
    }

    /// The element's box relative to its window (for clicking it when it has no action).
    pub async fn extents(&self, id: usize) -> Result<(i32, i32, i32, i32)> {
        let el = self.element(id)?;
        let conn = self.conn().await?.clone();
        let p = el.obj.as_accessible_proxy(&conn).await?;
        let c = p.proxies().await?.component().await?;
        Ok(c.get_extents(CoordType::Window).await?)
    }
}

use atspi::zbus as zbus_conn;

/// "text" with invisible marks removed and quotes made safe.
fn quote(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffc}'))
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    format!("\"{}\"", clean.trim().replace('"', "'"))
}

/// Depth-first walk of visible nodes; children are fetched concurrently.
fn collect<'a>(
    conn: &'a zbus_conn::Connection,
    obj: ObjectRefOwned,
    depth: usize,
    out: &'a mut Vec<Node>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
        if out.len() >= MAX_NODES || depth > 60 {
            return;
        }
        let Ok(p) = obj.as_accessible_proxy(conn).await else { return };
        let Some((node, children)) = describe(&p, obj.clone(), depth).await else { return };
        out.push(node);
        // Prefetch children's proxies concurrently, then recurse in order.
        let kids: Vec<ObjectRefOwned> = children;
        let _ = join_all(kids.iter().map(|k| k.as_accessible_proxy(conn))).await;
        for k in kids {
            collect(conn, k, depth + 1, out).await;
        }
    })
}

async fn describe(p: &AccessibleProxy<'_>, obj: ObjectRefOwned, depth: usize) -> Option<(Node, Vec<ObjectRefOwned>)> {
    let (role, name, states, ifaces) =
        tokio::join!(p.get_role_name(), p.name(), p.get_state(), p.get_interfaces());
    let states = states.ok()?;
    // Skip what isn't on screen (big win for browsers and long lists).
    if depth > 0 && !states.contains(State::Showing) {
        return None;
    }
    let ifaces = ifaces.unwrap_or_default();
    let role = role.unwrap_or_default();
    let mut text = None;
    if ifaces.contains(Interface::Text) && (TEXT_ROLES.contains(&role.as_str()) || ifaces.contains(Interface::EditableText)) {
        if let Ok(tp) = p.proxies().await.ok()?.text().await {
            let n = tp.character_count().await.unwrap_or(0).min(MAX_TEXT as i32 * 4);
            if n > 0 {
                let mut t: String = tp.get_text(0, n).await.unwrap_or_default();
                if t.chars().count() > MAX_TEXT {
                    t = t.chars().take(MAX_TEXT).collect::<String>() + "…";
                }
                text = Some(t.replace('\u{fffc}', "").trim().to_string());
            }
        }
    }
    let children = p.get_children().await.unwrap_or_default();
    Some((
        Node { obj, role, name: name.unwrap_or_default().trim().to_string(), states, ifaces, text },
        children,
    ))
}
