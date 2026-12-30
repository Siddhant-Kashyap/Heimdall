//! The macOS/Windows implementation. One worker thread owns the input device, the element
//! table and the system's accessibility objects (none of which may cross threads), and
//! answers one request at a time; [`Native`] is the async handle to it.

use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use xcap::{Monitor, Window};

use crate::keys::{self, Key};
use crate::plat;
use crate::text::Table;
use crate::wins::{self, WinInfo};

type Reply = Result<Value, String>;
type Job = (String, Value, oneshot::Sender<Reply>);

/// Screen control on this computer. Cheap to clone.
#[derive(Clone)]
pub struct Native {
    jobs: std_mpsc::Sender<Job>,
}

impl Native {
    /// `shots`: where screenshots are written (a private folder).
    pub fn start(shots: PathBuf) -> Native {
        let (jobs, rx) = std_mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("glide-desktop".into())
            .spawn(move || {
                let mut w = Worker::new(shots);
                for (method, params, reply) in rx {
                    let _ = reply.send(w.handle(&method, &params));
                }
            })
            .expect("desktop thread");
        Native { jobs }
    }

    pub async fn call(&self, method: &str, params: Value) -> Reply {
        let (tx, rx) = oneshot::channel();
        self.jobs.send((method.to_string(), params, tx)).map_err(|_| "screen control stopped".to_string())?;
        rx.await.map_err(|_| "screen control stopped".to_string())?
    }
}

struct Worker {
    input: Option<Enigo>,
    plat: plat::State,
    table: Table<plat::Handle>,
    shots: PathBuf,
}

impl Worker {
    fn new(shots: PathBuf) -> Worker {
        Worker { input: None, plat: plat::State::new(), table: Table::default(), shots }
    }

    fn input(&mut self) -> Result<&mut Enigo, String> {
        if self.input.is_none() {
            let e = Enigo::new(&Settings::default()).map_err(|e| format!("{e}. {}", plat::INPUT_HELP))?;
            self.input = Some(e);
        }
        Ok(self.input.as_mut().expect("input"))
    }

    fn handle(&mut self, method: &str, p: &Value) -> Reply {
        let id = p["id"].as_u64().unwrap_or(0) as usize;
        let int = |k: &str| p[k].as_i64();
        match method {
            "focused" => Ok(match windows()?.into_iter().find(|w| w.focused) {
                Some(w) => json!({"app": w.app, "title": w.title, "id": w.id, "pid": w.pid, "buffer": w.frame(), "frame": w.frame()}),
                None => json!({"app": "", "title": ""}),
            }),
            "screenshot" => self.screenshot(p["monitor"].as_u64().map(|m| m as usize)),
            "click" => {
                let (x, y) = (need(int("x"), "x")?, need(int("y"), "y")?);
                let button = match p["button"].as_str().unwrap_or("left") {
                    "left" => Button::Left,
                    "middle" => Button::Middle,
                    "right" => Button::Right,
                    b => return Err(format!("unknown button {b}")),
                };
                self.click(x, y, button, p["clicks"].as_u64().unwrap_or(1).clamp(1, 3))?;
                Ok(json!({}))
            }
            "type" => {
                let text = p["text"].as_str().unwrap_or("");
                self.input()?.text(text).map_err(|e| format!("typing: {e}"))?;
                Ok(json!({"method": "keys"}))
            }
            "keys" => {
                let ks = keys::parse(p["keys"].as_str().unwrap_or(""))?;
                self.keys(&ks)?;
                Ok(json!({}))
            }
            "scroll" => {
                let (x, y) = (need(int("x"), "x")?, need(int("y"), "y")?);
                let amount = p["amount"].as_i64().unwrap_or(5).clamp(1, 30) as i32;
                let (len, axis) = match p["direction"].as_str().unwrap_or("down") {
                    "down" => (amount, Axis::Vertical),
                    "up" => (-amount, Axis::Vertical),
                    "right" => (amount, Axis::Horizontal),
                    "left" => (-amount, Axis::Horizontal),
                    d => return Err(format!("unknown direction {d}")),
                };
                let input = self.input()?;
                input.move_mouse(x as i32, y as i32, Coordinate::Abs).map_err(|e| e.to_string())?;
                sleep(30);
                input.scroll(len, axis).map_err(|e| e.to_string())?;
                Ok(json!({}))
            }
            "list_windows" => Ok(Value::Array(windows()?.iter().map(WinInfo::listing).collect())),
            "focus_window" => {
                let all = windows()?;
                let w = wins::find(&all, &p["id"]).ok_or_else(|| format!("no window with id {}", p["id"]))?;
                plat::focus(&mut self.plat, w)?;
                Ok(json!({"title": w.title}))
            }
            "window" => self.window(p),
            "open_app" => {
                let name = p["name"].as_str().unwrap_or("").trim();
                if name.is_empty() {
                    return Err("which app?".into());
                }
                Ok(json!({"name": plat::open_app(&mut self.plat, name)?}))
            }
            "read_screen" => {
                let all = windows()?;
                let w = all.iter().find(|w| w.focused).ok_or("no window is focused")?;
                let (key, nodes) = plat::read(&mut self.plat, w)?;
                Ok(json!({"text": self.table.render(&key, nodes), "app": w.app, "title": w.title}))
            }
            "element" => {
                let e = self.table.get(id)?;
                Ok(json!({"name": e.name, "role": e.role}))
            }
            "press_element" => {
                let handle = self.table.get(id)?.handle.clone();
                match plat::press(&mut self.plat, &handle) {
                    Ok(done) => Ok(json!({"done": done})),
                    Err(e) => {
                        // No action to perform: click the middle of it instead.
                        let (x, y, w, h) = plat::bounds(&mut self.plat, &handle).map_err(|_| e)?;
                        self.click(x + w / 2, y + h / 2, Button::Left, 1)?;
                        Ok(json!({"done": "clicked it"}))
                    }
                }
            }
            _ => Err(format!("unknown method {method}")),
        }
    }

    fn click(&mut self, x: i64, y: i64, button: Button, clicks: u64) -> Result<(), String> {
        let input = self.input()?;
        // Arrive like a real pointer (a step short, then on target) and hover a moment,
        // so widgets see the pointer enter before the press.
        let (cx, cy) = input.location().unwrap_or((x as i32, y as i32));
        let near = |c: i32, t: i64| c + ((t as i32 - c) as f32 * 0.9) as i32;
        input.move_mouse(near(cx, x), near(cy, y), Coordinate::Abs).map_err(|e| e.to_string())?;
        sleep(30);
        input.move_mouse(x as i32, y as i32, Coordinate::Abs).map_err(|e| e.to_string())?;
        sleep(90);
        for _ in 0..clicks {
            input.button(button, Direction::Press).map_err(|e| e.to_string())?;
            sleep(25);
            input.button(button, Direction::Release).map_err(|e| e.to_string())?;
            sleep(60);
        }
        Ok(())
    }

    fn keys(&mut self, ks: &[Key]) -> Result<(), String> {
        let input = self.input()?;
        let ek = ks.iter().map(|k| enigo_key(*k)).collect::<Result<Vec<_>, _>>()?;
        for k in &ek {
            input.key(*k, Direction::Press).map_err(|e| e.to_string())?;
            sleep(15);
        }
        for k in ek.iter().rev() {
            input.key(*k, Direction::Release).map_err(|e| e.to_string())?;
            sleep(15);
        }
        Ok(())
    }

    fn screenshot(&mut self, monitor: Option<usize>) -> Reply {
        let monitors = Monitor::all().map_err(|e| format!("listing screens: {e}. {}", plat::SCREEN_HELP))?;
        if monitors.is_empty() {
            return Err("no screen found".into());
        }
        let idx = match monitor {
            Some(i) if i < monitors.len() => i,
            Some(i) => return Err(format!("there is no monitor {i} (there are {})", monitors.len())),
            None => windows()
                .ok()
                .and_then(|all| all.into_iter().find(|w| w.focused))
                .map(|w| w.monitor)
                .or_else(|| monitors.iter().position(|m| m.is_primary().unwrap_or(false)))
                .unwrap_or(0),
        };
        let m = &monitors[idx];
        let (x, y) = (m.x().unwrap_or(0) as i64, m.y().unwrap_or(0) as i64);
        let (w, h) = (m.width().unwrap_or(0), m.height().unwrap_or(0));
        let mut img = m.capture_image().map_err(|e| format!("capturing the screen: {e}. {}", plat::SCREEN_HELP))?;
        // Clicks use screen coordinates: on a high-density screen, scale the picture to match.
        if w > 0 && h > 0 && (img.width() != w || img.height() != h) {
            img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
        }
        let _ = std::fs::create_dir_all(&self.shots);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let path = self.shots.join(format!("glide-shot-{stamp}.png"));
        img.save(&path).map_err(|e| format!("saving the screenshot: {e}"))?;
        let focused = windows().ok().and_then(|all| all.into_iter().find(|w| w.focused)).map(|w| w.label());
        Ok(json!({
            "path": path, "x": x, "y": y, "width": w, "height": h, "monitor": idx,
            "monitors": monitors.len(), "focused": focused.unwrap_or_else(|| "none".into()),
        }))
    }

    fn window(&mut self, p: &Value) -> Reply {
        let action = p["action"].as_str().unwrap_or("");
        let all = windows()?;
        let w = wins::find(&all, &p["window"]).ok_or_else(|| format!("no window matches \"{}\"", p["window"].as_str().unwrap_or("")))?;
        let op = match action {
            "close" => wins::Op::Close,
            "minimize" => wins::Op::Minimize,
            "maximize" => wins::Op::Maximize,
            "restore" => wins::Op::Restore,
            "focus" => wins::Op::Focus,
            "move" | "resize" => {
                let g = |k: &str, d: i64| p[k].as_i64().unwrap_or(d);
                wins::Op::Frame { x: g("x", w.x), y: g("y", w.y), width: g("width", w.width), height: g("height", w.height) }
            }
            a => return Err(format!("unknown action {a}")),
        };
        plat::window(&mut self.plat, w, op)?;
        sleep(150);
        let now = windows()?.into_iter().find(|x| x.id == w.id).unwrap_or_else(|| w.clone());
        let screen = Monitor::all()
            .ok()
            .and_then(|ms| ms.into_iter().nth(now.monitor))
            .map(|m| json!({"x": m.x().unwrap_or(0), "y": m.y().unwrap_or(0), "width": m.width().unwrap_or(0), "height": m.height().unwrap_or(0)}))
            .unwrap_or(Value::Null);
        Ok(json!({"window": w.label(), "action": action, "frame": now.frame(), "screen": screen}))
    }
}

/// Normal windows, front to back.
fn windows() -> Result<Vec<WinInfo>, String> {
    let monitors = Monitor::all().unwrap_or_default();
    let monitor_of = |x: i64, y: i64, w: i64, h: i64| {
        let (cx, cy) = (x + w / 2, y + h / 2);
        monitors
            .iter()
            .position(|m| {
                let (mx, my) = (m.x().unwrap_or(0) as i64, m.y().unwrap_or(0) as i64);
                let (mw, mh) = (m.width().unwrap_or(0) as i64, m.height().unwrap_or(0) as i64);
                cx >= mx && cx < mx + mw && cy >= my && cy < my + mh
            })
            .unwrap_or(0)
    };
    let mut out = Vec::new();
    for w in Window::all().map_err(|e| format!("listing windows: {e}. {}", plat::SCREEN_HELP))? {
        let info = WinInfo {
            id: w.id().unwrap_or(0) as u64,
            pid: w.pid().unwrap_or(0),
            app: w.app_name().unwrap_or_default(),
            title: w.title().unwrap_or_default(),
            focused: w.is_focused().unwrap_or(false),
            minimized: w.is_minimized().unwrap_or(false),
            monitor: 0,
            x: w.x().unwrap_or(0) as i64,
            y: w.y().unwrap_or(0) as i64,
            width: w.width().unwrap_or(0) as i64,
            height: w.height().unwrap_or(0) as i64,
        };
        if plat::is_normal_window(&info) {
            out.push(WinInfo { monitor: monitor_of(info.x, info.y, info.width, info.height), ..info });
        }
    }
    Ok(out)
}

fn enigo_key(k: Key) -> Result<enigo::Key, String> {
    use enigo::Key as E;
    Ok(match k {
        Key::Ctrl => E::Control,
        Key::Alt => E::Alt,
        Key::Shift => E::Shift,
        Key::Super => E::Meta,
        Key::Enter => E::Return,
        Key::Escape => E::Escape,
        Key::Tab => E::Tab,
        Key::Backspace => E::Backspace,
        Key::Delete => E::Delete,
        Key::Space => E::Space,
        Key::Up => E::UpArrow,
        Key::Down => E::DownArrow,
        Key::Left => E::LeftArrow,
        Key::Right => E::RightArrow,
        Key::Home => E::Home,
        Key::End => E::End,
        Key::PageUp => E::PageUp,
        Key::PageDown => E::PageDown,
        Key::Insert => return plat::INSERT.ok_or_else(|| "this keyboard has no Insert key".into()),
        Key::Menu => return plat::MENU.ok_or_else(|| "this keyboard has no Menu key".into()),
        Key::Print => return plat::PRINT.ok_or_else(|| "this keyboard has no Print Screen key".into()),
        Key::F(n) => [E::F1, E::F2, E::F3, E::F4, E::F5, E::F6, E::F7, E::F8, E::F9, E::F10, E::F11, E::F12][(n.clamp(1, 12) - 1) as usize],
        Key::Char(c) => E::Unicode(c),
    })
}

fn need(v: Option<i64>, name: &str) -> Result<i64, String> {
    v.ok_or_else(|| format!("missing {name}"))
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
