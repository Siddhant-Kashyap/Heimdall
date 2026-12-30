//! macOS: windows and the element tree through the Accessibility API (AXUIElement).
//! Glide needs Accessibility (to act and read) and Screen Recording (to see) permission.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
use objc2_application_services::{AXError, AXIsProcessTrustedWithOptions, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType, CGPoint, CGSize};

use crate::text::{Kind, Node, MAX_NODES};
use crate::wins::{best_app, Op, WinInfo};

pub type Handle = CFRetained<AXUIElement>;

pub const INPUT_HELP: &str =
    "Allow Glide in System Settings → Privacy & Security → Accessibility, then try again";
pub const SCREEN_HELP: &str =
    "Allow Glide in System Settings → Privacy & Security → Screen & System Audio Recording, then try again";
pub const INSERT: Option<enigo::Key> = Some(enigo::Key::Help);
pub const MENU: Option<enigo::Key> = None;
pub const PRINT: Option<enigo::Key> = None;

pub struct State;

impl State {
    pub fn new() -> State {
        State
    }
}

const SYSTEM_APPS: &[&str] =
    &["Window Server", "Dock", "SystemUIServer", "Control Center", "Notification Center", "Spotlight", "WindowManager", "TextInputMenuAgent"];

pub fn is_normal_window(w: &WinInfo) -> bool {
    !SYSTEM_APPS.contains(&w.app.as_str()) && w.width >= 80 && w.height >= 60 && !(w.app.is_empty() && w.title.is_empty())
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// Accessibility and Screen Recording: whether each is allowed, asking macOS to show its
/// prompt (once; it remembers) for any that isn't. They belong to the program that runs,
/// so this must run in the daemon itself, not in a command typed in Terminal.
pub fn request_permissions() -> Vec<(&'static str, bool, &'static str)> {
    use objc2_application_services::kAXTrustedCheckOptionPrompt;
    use objc2_core_foundation::CFDictionary;
    let prompt = unsafe { kAXTrustedCheckOptionPrompt };
    let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[prompt], &[CFBoolean::new(true)]);
    let access = unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
    let screen = unsafe { CGPreflightScreenCaptureAccess() } || unsafe { CGRequestScreenCaptureAccess() };
    vec![("Accessibility", access, INPUT_HELP), ("Screen Recording", screen, SCREEN_HELP)]
}

fn trusted() -> Result<(), String> {
    if unsafe { AXIsProcessTrustedWithOptions(None) } {
        Ok(())
    } else {
        Err(INPUT_HELP.to_string())
    }
}

// ---------- AX helpers ----------

fn attr(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let mut v: *const CFType = std::ptr::null();
    let err = unsafe { el.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut v)) };
    if err != AXError::Success {
        return None;
    }
    NonNull::new(v as *mut CFType).map(|p| unsafe { CFRetained::from_raw(p) })
}

fn string(el: &AXUIElement, name: &str) -> Option<String> {
    let s = attr(el, name)?.downcast::<CFString>().ok()?.to_string();
    (!s.is_empty()).then_some(s)
}

fn boolean(el: &AXUIElement, name: &str) -> bool {
    attr(el, name).and_then(|v| v.downcast::<CFBoolean>().ok()).is_some_and(|b| b.as_bool())
}

/// A CF array's items as CF objects (checked one by one when downcast).
fn items(arr: CFRetained<CFArray>) -> Vec<CFRetained<CFType>> {
    // SAFETY: every element of a CFArray is a CF object.
    let arr: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(arr) };
    (0..arr.len()).filter_map(|i| arr.get(i)).collect()
}

fn elements(el: &AXUIElement, name: &str) -> Vec<Handle> {
    let Some(arr) = attr(el, name).and_then(|v| v.downcast::<CFArray>().ok()) else { return vec![] };
    items(arr).into_iter().filter_map(|v| v.downcast::<AXUIElement>().ok()).collect()
}

fn element(el: &AXUIElement, name: &str) -> Option<Handle> {
    attr(el, name)?.downcast::<AXUIElement>().ok()
}

fn set(el: &AXUIElement, name: &str, value: &CFType) -> Result<(), String> {
    let err = unsafe { el.set_attribute_value(&CFString::from_str(name), value) };
    if err == AXError::Success {
        Ok(())
    } else {
        Err(format!("the app refused to change {name} (error {})", err.0))
    }
}

fn perform(el: &AXUIElement, action: &str) -> bool {
    let err = unsafe { el.perform_action(&CFString::from_str(action)) };
    err == AXError::Success
}

fn actions(el: &AXUIElement) -> Vec<String> {
    let mut v: *const CFArray = std::ptr::null();
    if unsafe { el.copy_action_names(NonNull::from(&mut v)) } != AXError::Success {
        return vec![];
    }
    let Some(arr) = NonNull::new(v as *mut CFArray).map(|p| unsafe { CFRetained::<CFArray>::from_raw(p) }) else { return vec![] };
    items(arr)
        .into_iter()
        .filter_map(|v| v.downcast::<CFString>().ok())
        .map(|s| s.to_string())
        .collect()
}

fn point(el: &AXUIElement) -> Option<(f64, f64)> {
    let v = attr(el, "AXPosition")?.downcast::<AXValue>().ok()?;
    let mut p = CGPoint { x: 0.0, y: 0.0 };
    unsafe { v.value(AXValueType::CGPoint, NonNull::from(&mut p).cast::<c_void>()) }.then_some((p.x, p.y))
}

fn size(el: &AXUIElement) -> Option<(f64, f64)> {
    let v = attr(el, "AXSize")?.downcast::<AXValue>().ok()?;
    let mut s = CGSize { width: 0.0, height: 0.0 };
    unsafe { v.value(AXValueType::CGSize, NonNull::from(&mut s).cast::<c_void>()) }.then_some((s.width, s.height))
}

fn set_frame(el: &AXUIElement, x: f64, y: f64, w: f64, h: f64) -> Result<(), String> {
    let mut p = CGPoint { x, y };
    let mut s = CGSize { width: w, height: h };
    let pv = unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut p).cast::<c_void>()) }.ok_or("bad position")?;
    let sv = unsafe { AXValue::new(AXValueType::CGSize, NonNull::from(&mut s).cast::<c_void>()) }.ok_or("bad size")?;
    // Position, size, then position again: a window clamped by the screen edge settles right.
    set(el, "AXPosition", &pv)?;
    set(el, "AXSize", &sv)?;
    set(el, "AXPosition", &pv)
}

/// The app's AX window for a window from the window list (matched by title, then frame).
fn ax_window(w: &WinInfo) -> Result<Handle, String> {
    trusted()?;
    let app = unsafe { AXUIElement::new_application(w.pid as libc::pid_t) };
    let all = elements(&app, "AXWindows");
    let by_title = all.iter().find(|x| string(x, "AXTitle").as_deref() == Some(w.title.as_str()) && !w.title.is_empty());
    let by_frame = || {
        all.iter().find(|x| point(x).is_some_and(|(px, py)| (px as i64 - w.x).abs() <= 2 && (py as i64 - w.y).abs() <= 2))
    };
    by_title
        .or_else(by_frame)
        .cloned()
        .or_else(|| element(&app, "AXFocusedWindow"))
        .ok_or_else(|| format!("{} doesn't expose its windows", w.app))
}

fn activate(pid: u32) {
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid as libc::pid_t) {
        #[allow(deprecated)]
        app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    }
}

// ---------- the methods ----------

pub fn focus(_: &mut State, w: &WinInfo) -> Result<(), String> {
    let win = ax_window(w)?;
    if boolean(&win, "AXMinimized") {
        let _ = set(&win, "AXMinimized", CFBoolean::new(false));
    }
    perform(&win, "AXRaise");
    activate(w.pid);
    Ok(())
}

pub fn window(state: &mut State, w: &WinInfo, op: Op) -> Result<(), String> {
    let win = ax_window(w)?;
    match op {
        Op::Close => {
            let button = element(&win, "AXCloseButton").ok_or("this window has no close button")?;
            if !perform(&button, "AXPress") {
                return Err("the close button didn't respond".into());
            }
        }
        Op::Minimize => set(&win, "AXMinimized", CFBoolean::new(true))?,
        Op::Restore => {
            if boolean(&win, "AXFullScreen") {
                set(&win, "AXFullScreen", CFBoolean::new(false))?;
            }
            if boolean(&win, "AXMinimized") {
                set(&win, "AXMinimized", CFBoolean::new(false))?;
            }
            focus(state, w)?;
        }
        Op::Maximize => {
            // The green button's zoom: fills the screen without a separate full-screen space.
            let button = element(&win, "AXZoomButton").ok_or("this window can't be maximized")?;
            if !perform(&button, "AXPress") {
                return Err("the zoom button didn't respond".into());
            }
        }
        Op::Focus => focus(state, w)?,
        Op::Frame { x, y, width, height } => set_frame(&win, x as f64, y as f64, width as f64, height as f64)?,
    }
    Ok(())
}

pub fn open_app(_: &mut State, name: &str) -> Result<String, String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut apps: Vec<(String, std::path::PathBuf)> = Vec::new();
    for dir in ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities", &format!("{home}/Applications")] {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "app") {
                if let Some(stem) = p.file_stem() {
                    apps.push((stem.to_string_lossy().into_owned(), p));
                }
            }
        }
    }
    let pick = best_app(name, apps.iter().map(|(n, _)| n.as_str())).ok_or_else(|| format!("no installed app matches \"{name}\""))?.to_string();
    let path = &apps.iter().find(|(n, _)| *n == pick).expect("picked from the list").1;
    let st = std::process::Command::new("open").arg(path).status().map_err(|e| format!("could not open {pick}: {e}"))?;
    if !st.success() {
        return Err(format!("could not open {pick}"));
    }
    Ok(pick)
}

pub fn read(_: &mut State, w: &WinInfo) -> Result<(String, Vec<Node<Handle>>), String> {
    let win = ax_window(w)?;
    let mut out = Vec::new();
    walk(&win, String::new(), 0, &mut out);
    Ok((format!("{}:{}", w.pid, w.id), out))
}

fn walk(el: &Handle, path: String, depth: usize, out: &mut Vec<Node<Handle>>) {
    if out.len() >= MAX_NODES || depth > 40 {
        return;
    }
    let role = string(el, "AXRole").unwrap_or_default();
    let subrole = string(el, "AXSubrole").unwrap_or_default();
    let (kind, name_of_role) = describe(&role, &subrole);
    let name = string(el, "AXTitle").or_else(|| string(el, "AXDescription")).or_else(|| string(el, "AXPlaceholderValue")).unwrap_or_default();
    let value = match role.as_str() {
        "AXCheckBox" | "AXRadioButton" => None,
        _ => string(el, "AXValue"),
    };
    let mut states = vec![];
    if boolean(el, "AXFocused") {
        states.push("focused");
    }
    if matches!(role.as_str(), "AXCheckBox" | "AXRadioButton") {
        let on = attr(el, "AXValue").and_then(|v| v.downcast::<objc2_core_foundation::CFNumber>().ok()).and_then(|n| n.as_i64()).unwrap_or(0) == 1;
        if on {
            states.push("checked");
        }
    }
    if boolean(el, "AXSelected") {
        states.push("selected");
    }
    if attr(el, "AXEnabled").and_then(|v| v.downcast::<CFBoolean>().ok()).is_some_and(|b| !b.as_bool()) {
        states.push("disabled");
    }
    out.push(Node { handle: el.clone(), key: format!("{path}/{role}/{name}"), kind, role: name_of_role, name, value, states });
    for (i, child) in elements(el, "AXChildren").iter().enumerate() {
        walk(child, format!("{path}/{i}"), depth + 1, out);
    }
}

/// AX role → how it shows and what to call it.
fn describe(role: &str, subrole: &str) -> (Kind, String) {
    let action = |n: &str| (Kind::Action, n.to_string());
    match (role, subrole) {
        ("AXTextField", "AXSearchField") => action("search box"),
        ("AXTextField", "AXSecureTextField") => action("password box"),
        ("AXTextField", _) => action("text box"),
        ("AXTextArea", _) => action("text area"),
        ("AXButton", _) => action("button"),
        ("AXCheckBox", "AXSwitch") => action("switch"),
        ("AXCheckBox", _) => action("check box"),
        ("AXRadioButton", "AXTabButton") => action("tab"),
        ("AXRadioButton", _) => action("radio button"),
        ("AXPopUpButton", _) => action("pop-up button"),
        ("AXMenuButton", _) => action("menu button"),
        ("AXMenuItem", _) => action("menu item"),
        ("AXMenuBarItem", _) => action("menu"),
        ("AXLink", _) => action("link"),
        ("AXComboBox", _) => action("combo box"),
        ("AXSlider", _) => action("slider"),
        ("AXIncrementor", _) => action("stepper"),
        ("AXDisclosureTriangle", _) => action("disclosure triangle"),
        ("AXRow", _) | ("AXOutlineRow", _) => action("row"),
        ("AXCell", _) => action("cell"),
        ("AXDockItem", _) => action("dock item"),
        ("AXWindow", "AXDialog") | ("AXWindow", "AXSystemDialog") => (Kind::Window, "dialog".into()),
        ("AXWindow", _) => (Kind::Window, "window".into()),
        ("AXSheet", _) => (Kind::Window, "sheet".into()),
        ("AXDrawer", _) => (Kind::Window, "drawer".into()),
        ("AXStaticText", _) => (Kind::Text, "text".into()),
        ("AXHeading", _) => (Kind::Text, "heading".into()),
        ("AXImage", _) => (Kind::Text, "image".into()),
        (r, _) => (Kind::Group, r.trim_start_matches("AX").to_lowercase()),
    }
}

pub fn press(_: &mut State, el: &Handle) -> Result<String, String> {
    trusted()?;
    let name = string(el, "AXTitle").or_else(|| string(el, "AXDescription")).unwrap_or_default();
    let acts = actions(el);
    for want in ["AXPress", "AXConfirm", "AXPick", "AXOpen", "AXShowMenu"] {
        if acts.iter().any(|a| a == want) && perform(el, want) {
            return Ok(format!("{} {name:?}", want.trim_start_matches("AX").to_lowercase()));
        }
    }
    let role = string(el, "AXRole").unwrap_or_default();
    if matches!(role.as_str(), "AXRow" | "AXOutlineRow" | "AXCell") && set(el, "AXSelected", CFBoolean::new(true)).is_ok() {
        return Ok(format!("selected {name:?}"));
    }
    if set(el, "AXFocused", CFBoolean::new(true)).is_ok() {
        return Ok(format!("focused {name:?}"));
    }
    Err("it can't be pressed directly".into())
}

pub fn bounds(_: &mut State, el: &Handle) -> Result<(i64, i64, i64, i64), String> {
    let (x, y) = point(el).ok_or("it has no position")?;
    let (w, h) = size(el).ok_or("it has no size")?;
    Ok((x as i64, y as i64, w as i64, h as i64))
}
