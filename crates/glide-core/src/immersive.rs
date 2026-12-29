//! Immersive mode: a full-screen camera view where you grab app orbs with your hand
//! and spread your fingers to open them. The page (../../../immersive/) runs in a
//! Chrome kiosk window with its own profile; hand tracking is MediaPipe, on-device.
//!
//! Two modes: the launcher (the camera view, full screen) and desktop mode, where
//! the page is tucked away but keeps tracking, and streams the hands to the GNOME
//! Shell extension, which draws them over the desktop and moves, resizes, minimizes
//! and closes windows.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::OnceCell;

use crate::runtime::Runtime;

const MP_VERSION: &str = "1.4.0";
const MODEL_URL: &str =
    "https://storage.googleapis.com/mediapipe-models/hand_landmarker/hand_landmarker/float16/1/hand_landmarker.task";
const ASSETS: &[&str] = &["vision_bundle.mjs", "wasm/vision_wasm_internal.js", "wasm/vision_wasm_internal.wasm", "hand_landmarker.task"];

const PAGE: &[(&str, &str, &str)] = &[
    ("index.html", "text/html; charset=utf-8", include_str!("../../../immersive/index.html")),
    ("style.css", "text/css; charset=utf-8", include_str!("../../../immersive/style.css")),
    ("app.mjs", "text/javascript; charset=utf-8", include_str!("../../../immersive/app.mjs")),
    ("gestures.mjs", "text/javascript; charset=utf-8", include_str!("../../../immersive/gestures.mjs")),
];

#[derive(Debug, Clone, Serialize)]
pub struct Tile {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip)]
    pub target: String,
    #[serde(skip)]
    pub icon_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Launcher,
    Desktop,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Launcher => "launcher",
            Mode::Desktop => "desktop",
        }
    }
}

/// What `glide immersive` / the hotkey / a gesture asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Start, or bring the launcher back if already running.
    #[default]
    Show,
    /// Off → launcher; launcher → off; desktop mode → launcher.
    Toggle,
    Off,
}

#[derive(Default)]
pub struct Immersive {
    server: OnceCell<(u16, String)>,
    browser: Mutex<Option<u32>>,
    tiles: Mutex<Vec<Tile>>,
    mode: Mutex<Mode>,
    /// Messages to the page over its WebSocket.
    page: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
}

#[derive(Clone)]
struct Ctx {
    rt: Weak<Runtime>,
    token: String,
}

#[derive(Deserialize)]
struct Tok {
    #[serde(default)]
    t: String,
}

impl Immersive {
    pub fn is_on(&self) -> bool {
        self.browser.lock().unwrap().is_some()
    }

    pub fn mode(&self) -> Mode {
        *self.mode.lock().unwrap()
    }

    /// Switches between the launcher and desktop mode.
    pub async fn set_mode(&self, rt: &Arc<Runtime>, mode: Mode) {
        if !self.is_on() {
            return;
        }
        if mode == Mode::Desktop && !rt.shell().available() {
            // Without the extension there is nothing to draw hands on or move windows with.
            rt.notice("Hand control on the desktop needs the Glide GNOME extension: log out and back in once.");
            self.stop();
            return;
        }
        *self.mode.lock().unwrap() = mode;
        self.to_page(&json!({"type": "mode", "mode": mode.as_str()}));
        if mode == Mode::Launcher {
            rt.shell().notify(&json!({"type": "hands", "hands": []}));
        }
        let shown = rt
            .shell()
            .call("immersive_window", json!({"show": mode == Mode::Launcher}), Duration::from_secs(3))
            .await;
        if let Err(e) = shown {
            tracing::warn!("immersive window: {e}");
        }
    }

    fn to_page(&self, msg: &Value) {
        if let Some(tx) = self.page.lock().unwrap().as_ref() {
            let _ = tx.send(msg.to_string());
        }
    }

    pub async fn act(&self, rt: &Arc<Runtime>, action: Action, sites: &[(String, String, String)]) -> Result<()> {
        match (action, self.is_on(), self.mode()) {
            (Action::Off, _, _) | (Action::Toggle, true, Mode::Launcher) => {
                // Out of sight at once; Chrome can take a few seconds to quit.
                let _ = rt.shell().call("immersive_window", json!({"show": false}), Duration::from_millis(800)).await;
                self.stop();
                rt.shell().notify(&json!({"type": "hands", "hands": []}));
                Ok(())
            }
            (_, true, _) => {
                self.set_mode(rt, Mode::Launcher).await;
                Ok(())
            }
            (_, false, _) => self.start(rt, sites).await,
        }
    }

    /// Opens the immersive view. Returns once the browser is launched.
    pub async fn start(&self, rt: &Arc<Runtime>, sites: &[(String, String, String)]) -> Result<()> {
        if self.is_on() {
            return Ok(());
        }
        let assets = assets_dir();
        if !ASSETS.iter().all(|a| assets.join(a).exists()) {
            rt.notice("Getting hand tracking ready (one-time download, about 23 MB)…");
            download_assets(&assets).await?;
        }
        *self.tiles.lock().unwrap() = build_tiles(sites).await;
        *self.mode.lock().unwrap() = Mode::Launcher;
        let (port, token) = self
            .server
            .get_or_try_init(|| serve(Arc::downgrade(rt)))
            .await?
            .clone();
        let url = format!("http://127.0.0.1:{port}/index.html?t={token}");
        let pid = launch_browser(&url).await?;
        *self.browser.lock().unwrap() = Some(pid);
        // Forget the window if the user closes it some other way.
        let rt2 = Arc::downgrade(rt);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(rt) = rt2.upgrade() else { return };
                let mut b = rt.immersive_state().browser.lock().unwrap();
                match *b {
                    Some(p) if p == pid => {
                        if !Path::new(&format!("/proc/{pid}")).exists() {
                            *b = None;
                            drop(b);
                            rt.shell().notify(&json!({"type": "hands", "hands": []}));
                            return;
                        }
                    }
                    _ => return,
                }
            }
        });
        Ok(())
    }

    pub fn stop(&self) {
        *self.page.lock().unwrap() = None;
        if let Some(pid) = self.browser.lock().unwrap().take() {
            // The browser runs in its own process group: end all of it, forcefully if slow.
            let _ = std::process::Command::new("kill").args(["-TERM", &format!("-{pid}")]).status();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                if Path::new(&format!("/proc/{pid}")).exists() {
                    let _ = std::process::Command::new("kill").args(["-KILL", &format!("-{pid}")]).status();
                }
            });
        }
    }

    fn tile(&self, id: &str) -> Option<Tile> {
        self.tiles.lock().unwrap().iter().find(|t| t.id == id).cloned()
    }
}

fn assets_dir() -> PathBuf {
    crate::paths::data_dir().join("immersive")
}

async fn sh(script: &str) -> Result<()> {
    let st = tokio::process::Command::new("bash").args(["-c", script]).status().await?;
    if !st.success() {
        bail!("command failed: {script}");
    }
    Ok(())
}

pub async fn download_assets(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir.join("wasm"))?;
    let tmp = dir.join("dl");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let tgz = format!("https://registry.npmjs.org/@mediapipe/tasks-vision/-/tasks-vision-{MP_VERSION}.tgz");
    sh(&format!(
        "set -eo pipefail; cd '{t}'; curl -sSLf '{tgz}' | tar xz; \
         cp package/vision_bundle.mjs '{d}/'; cp package/wasm/vision_wasm_internal.js package/wasm/vision_wasm_internal.wasm '{d}/wasm/'; \
         curl -sSLf -o '{d}/hand_landmarker.task.part' '{MODEL_URL}' && mv '{d}/hand_landmarker.task.part' '{d}/hand_landmarker.task'",
        t = tmp.display(),
        d = dir.display()
    ))
    .await
    .context("downloading hand tracking")?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

// ---- tiles ------------------------------------------------------------------

fn app_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home();
    vec![
        home.join(".local/share/applications"),
        home.join(".local/share/flatpak/exports/share/applications"),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
        PathBuf::from("/var/lib/snapd/desktop/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from("/usr/share/applications"),
    ]
}

/// Name and Icon from a .desktop file's main section.
pub fn parse_desktop(text: &str) -> (Option<String>, Option<String>, bool) {
    let (mut name, mut icon, mut hidden, mut in_main) = (None, None, false, false);
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_main = l == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some(v) = l.strip_prefix("Name=") {
            name.get_or_insert(v.to_string());
        } else if let Some(v) = l.strip_prefix("Icon=") {
            icon.get_or_insert(v.to_string());
        } else if l == "NoDisplay=true" || l == "Hidden=true" {
            hidden = true;
        }
    }
    (name, icon, hidden)
}

fn find_desktop(id: &str) -> Option<PathBuf> {
    let file = if id.ends_with(".desktop") { id.to_string() } else { format!("{id}.desktop") };
    app_dirs().into_iter().map(|d| d.join(&file)).find(|p| p.exists())
}

/// Finds an icon file for an icon name, preferring large PNGs and SVGs.
pub fn find_icon(icon: &str) -> Option<PathBuf> {
    let p = Path::new(icon);
    if p.is_absolute() {
        return p.exists().then(|| p.to_path_buf());
    }
    let home = crate::paths::home();
    let roots = [
        home.join(".local/share/icons"),
        home.join(".icons"),
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
        PathBuf::from("/usr/share/icons"),
    ];
    let sizes = ["512x512", "256x256", "scalable", "128x128", "96x96", "64x64", "48x48"];
    for root in &roots {
        for theme in ["hicolor", "Yaru", "Adwaita"] {
            for size in sizes {
                for ext in ["png", "svg"] {
                    let f = root.join(theme).join(size).join("apps").join(format!("{icon}.{ext}"));
                    if f.exists() {
                        return Some(f);
                    }
                }
            }
        }
    }
    for dir in ["/var/lib/snapd/desktop/icons", "/usr/share/pixmaps"] {
        for ext in ["png", "svg"] {
            let f = Path::new(dir).join(format!("{icon}.{ext}"));
            if f.exists() {
                return Some(f);
            }
        }
    }
    None
}

async fn favorite_apps() -> Vec<String> {
    let out = tokio::process::Command::new("gsettings").args(["get", "org.gnome.shell", "favorite-apps"]).output().await;
    let Ok(out) = out else { return vec![] };
    String::from_utf8_lossy(&out.stdout)
        .split('\'')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

async fn build_tiles(sites: &[(String, String, String)]) -> Vec<Tile> {
    let mut ids = favorite_apps().await;
    // Chrome is the classic thing to grab.
    for extra in ["google-chrome.desktop", "com.google.Chrome.desktop", "chromium.desktop"] {
        if ids.iter().any(|i| i.contains("hrom")) {
            break;
        }
        if find_desktop(extra).is_some() {
            ids.insert(0, extra.to_string());
        }
    }
    let mut tiles = Vec::new();
    for id in ids.iter().take(8) {
        let Some(path) = find_desktop(id) else { continue };
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let (Some(name), icon, false) = parse_desktop(&text) else { continue };
        let icon_path = icon.as_deref().and_then(find_icon);
        let n = tiles.len();
        tiles.push(Tile {
            id: format!("app{n}"),
            name,
            kind: "app",
            icon: icon_path.as_ref().map(|_| format!("api/icon/app{n}")),
            glyph: None,
            color: None,
            target: id.trim_end_matches(".desktop").to_string(),
            icon_path,
        });
    }
    for (i, (name, url, glyph)) in sites.iter().enumerate() {
        tiles.push(Tile {
            id: format!("site{i}"),
            name: name.clone(),
            kind: "site",
            icon: None,
            glyph: Some(glyph.clone()),
            color: None,
            target: url.clone(),
            icon_path: None,
        });
    }
    tiles
}

// ---- browser ----------------------------------------------------------------

fn which(bin: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|d| Path::new(d).join(bin))
        .find(|p| p.is_file())
}

async fn launch_browser(url: &str) -> Result<u32> {
    let profile = crate::paths::data_dir().join("immersive-profile");
    std::fs::create_dir_all(&profile)?;
    let chrome = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].iter().find_map(|b| which(b));
    let Some(chrome) = chrome else {
        bail!("Immersive mode needs Google Chrome or Chromium installed.");
    };
    let mut cmd = tokio::process::Command::new(chrome);
    // Its own process group, so stopping it takes its helpers too.
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd
        .args([
            &format!("--app={url}"),
            "--kiosk",
            &format!("--user-data-dir={}", profile.display()),
            "--no-first-run",
            "--no-default-browser-check",
            // Camera permission is granted only inside this private profile.
            "--use-fake-ui-for-media-stream",
            // Keep tracking hands while the window is tucked away (desktop mode).
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows",
            "--disable-background-media-suspend",
            "--autoplay-policy=no-user-gesture-required",
            "--password-store=basic",
            "--disable-session-crashed-bubble",
            "--ozone-platform-hint=auto",
            "--enable-gpu-rasterization",
        ])
        // Extra flags, e.g. a fake camera when testing.
        .args(std::env::var("GLIDE_IMMERSIVE_CHROME_ARGS").unwrap_or_default().split_whitespace())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("could not start Chrome")?;
    child.id().ok_or_else(|| anyhow!("Chrome exited immediately"))
}

// ---- web server -------------------------------------------------------------

async fn serve(rt: Weak<Runtime>) -> Result<(u16, String)> {
    let token = random_token();
    let ctx = Ctx { rt, token: token.clone() };
    let app = Router::new()
        .route("/{file}", get(page))
        .route("/assets/{*path}", get(asset))
        .route("/api/tiles", get(tiles))
        .route("/api/icon/{id}", get(icon))
        .route("/api/open", post(open))
        .route("/api/exit", post(exit))
        .route("/api/mode", post(set_mode))
        .route("/api/ws", get(ws))
        .with_state(ctx);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((port, token))
}

fn random_token() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn check(ctx: &Ctx, t: &Tok) -> Result<(), StatusCode> {
    if !t.t.is_empty() && t.t == ctx.token {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn page(UrlPath(file): UrlPath<String>) -> Response {
    let Some((name, mime, body)) = PAGE.iter().find(|(n, _, _)| *n == file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Developing the page: GLIDE_IMMERSIVE_DEV=<repo>/immersive serves it from disk.
    let body = match std::env::var_os("GLIDE_IMMERSIVE_DEV") {
        Some(dir) => tokio::fs::read_to_string(Path::new(&dir).join(name)).await.unwrap_or_else(|_| body.to_string()),
        None => body.to_string(),
    };
    ([(header::CONTENT_TYPE, *mime), (header::CACHE_CONTROL, "no-store")], body).into_response()
}

async fn asset(UrlPath(path): UrlPath<String>) -> Response {
    if !ASSETS.contains(&path.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mime = match path.rsplit('.').next() {
        Some("mjs") | Some("js") => "text/javascript",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    };
    match tokio::fs::read(assets_dir().join(&path)).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn tiles(State(ctx): State<Ctx>, Query(t): Query<Tok>) -> Result<Json<Vec<Tile>>, StatusCode> {
    check(&ctx, &t)?;
    let rt = ctx.rt.upgrade().ok_or(StatusCode::GONE)?;
    let tiles = rt.immersive_state().tiles.lock().unwrap().clone();
    Ok(Json(tiles))
}

async fn icon(State(ctx): State<Ctx>, UrlPath(id): UrlPath<String>, Query(t): Query<Tok>) -> Response {
    if let Err(s) = check(&ctx, &t) {
        return s.into_response();
    }
    let Some(rt) = ctx.rt.upgrade() else { return StatusCode::GONE.into_response() };
    let Some(path) = rt.immersive_state().tile(&id).and_then(|t| t.icon_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if path.extension().is_some_and(|e| e == "svg") { "image/svg+xml" } else { "image/png" };
    match tokio::fs::read(&path).await {
        Ok(b) => ([(header::CONTENT_TYPE, mime)], b).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct OpenReq {
    id: String,
}

async fn open(State(ctx): State<Ctx>, Query(t): Query<Tok>, Json(req): Json<OpenReq>) -> Result<Json<Value>, StatusCode> {
    check(&ctx, &t)?;
    let rt = ctx.rt.upgrade().ok_or(StatusCode::GONE)?;
    let tile = rt.immersive_state().tile(&req.id).ok_or(StatusCode::NOT_FOUND)?;
    let opened = match tile.kind {
        "app" => match rt.screen("open_app", json!({"name": tile.target})).await {
            Ok(_) => true,
            Err(_) => spawn_detached("gtk-launch", &[&tile.target]),
        },
        _ => spawn_detached("xdg-open", &[&tile.target]),
    };
    tracing::info!("immersive: open {} ({})", tile.name, if opened { "ok" } else { "failed" });
    // Let the launch animation play, then step aside: hands keep working on the desktop.
    let rt2 = rt.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(650)).await;
        rt2.immersive_state().set_mode(&rt2, Mode::Desktop).await;
    });
    Ok(Json(json!({"opened": opened})))
}

async fn exit(State(ctx): State<Ctx>, Query(t): Query<Tok>) -> Result<Json<Value>, StatusCode> {
    check(&ctx, &t)?;
    if let Some(rt) = ctx.rt.upgrade() {
        rt.immersive_state().stop();
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
}

async fn set_mode(State(ctx): State<Ctx>, Query(t): Query<Tok>, Json(req): Json<ModeReq>) -> Result<Json<Value>, StatusCode> {
    check(&ctx, &t)?;
    let rt = ctx.rt.upgrade().ok_or(StatusCode::GONE)?;
    let mode = if req.mode == "desktop" { Mode::Desktop } else { Mode::Launcher };
    rt.immersive_state().set_mode(&rt, mode).await;
    Ok(Json(json!({})))
}

/// The page's live channel: hands up (forwarded to the shell in desktop mode), mode down.
async fn ws(
    State(ctx): State<Ctx>,
    Query(t): Query<Tok>,
    upgrade: axum::extract::ws::WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    use axum::extract::ws::Message;
    use futures_util::{SinkExt, StreamExt};
    check(&ctx, &t)?;
    let rt = ctx.rt.upgrade().ok_or(StatusCode::GONE)?;
    Ok(upgrade.on_upgrade(move |socket| async move {
        let (mut sink, mut stream) = socket.split();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let im = rt.immersive_state();
        let _ = tx.send(json!({"type": "mode", "mode": im.mode().as_str()}).to_string());
        *im.page.lock().unwrap() = Some(tx);
        let down = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if sink.send(Message::Text(m.into())).await.is_err() {
                    break;
                }
            }
        });
        while let Some(Ok(msg)) = stream.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
            if v["type"] == "hands" && im.mode() == Mode::Desktop {
                rt.shell().notify(&json!({"type": "hands", "hands": v["hands"]}));
            }
        }
        down.abort();
    }))
}

fn spawn_detached(bin: &str, args: &[&str]) -> bool {
    std::process::Command::new("setsid")
        .arg("-f")
        .arg(bin)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_main_section_only() {
        let t = "[Desktop Entry]\nName=Google Chrome\nIcon=google-chrome\n\n[Desktop Action new]\nName=New Window\n";
        assert_eq!(parse_desktop(t), (Some("Google Chrome".into()), Some("google-chrome".into()), false));
        let hidden = "[Desktop Entry]\nName=X\nNoDisplay=true\n";
        assert!(parse_desktop(hidden).2);
    }
}
