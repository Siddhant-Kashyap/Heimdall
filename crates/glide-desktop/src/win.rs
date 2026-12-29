//! Windows: windows through Win32, the element tree through UI Automation, apps through the
//! Start menu's list.

use std::os::windows::process::CommandExt;

use uiautomation::patterns::{UIExpandCollapsePattern, UIInvokePattern, UISelectionItemPattern, UITogglePattern, UIValuePattern};
use uiautomation::types::{ControlType, ToggleState};
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, WM_CLOSE,
};

use crate::text::{Kind, Node, MAX_NODES};
use crate::wins::{best_app, Op, WinInfo};

pub type Handle = UIElement;

pub const INPUT_HELP: &str = "Windows refused the input";
pub const SCREEN_HELP: &str = "Windows refused the screen capture";
pub const INSERT: Option<enigo::Key> = Some(enigo::Key::Insert);
pub const MENU: Option<enigo::Key> = Some(enigo::Key::Apps);
pub const PRINT: Option<enigo::Key> = Some(enigo::Key::PrintScr);

/// No console window for the helper processes Glide starts.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Default)]
pub struct State {
    uia: Option<UIAutomation>,
    /// The Start menu's apps: (name, AppID).
    apps: Option<Vec<(String, String)>>,
}

impl State {
    pub fn new() -> State {
        State::default()
    }

    fn uia(&mut self) -> Result<&UIAutomation, String> {
        if self.uia.is_none() {
            self.uia = Some(UIAutomation::new().map_err(|e| format!("UI Automation: {e}"))?);
        }
        Ok(self.uia.as_ref().expect("uia"))
    }
}

const SHELL_APPS: &[&str] = &["Program Manager", "Windows Input Experience", "Windows Shell Experience Host", "Microsoft Text Input Application"];

pub fn is_normal_window(w: &WinInfo) -> bool {
    !w.title.is_empty() && !SHELL_APPS.contains(&w.title.as_str()) && !SHELL_APPS.contains(&w.app.as_str()) && w.width >= 80 && w.height >= 60
}

fn hwnd(w: &WinInfo) -> HWND {
    HWND(w.id as usize as *mut core::ffi::c_void)
}

pub fn focus(_: &mut State, w: &WinInfo) -> Result<(), String> {
    let h = hwnd(w);
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        // Windows only lets the foreground app hand over focus; a tap of Alt counts as input
        // from us and lifts that lock.
        keybd_event(VK_MENU.0 as u8, 0, Default::default(), 0);
        let ok = SetForegroundWindow(h).as_bool();
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        if !ok {
            return Err(format!("Windows wouldn't bring {} to the front", w.label()));
        }
    }
    Ok(())
}

pub fn window(state: &mut State, w: &WinInfo, op: Op) -> Result<(), String> {
    let h = hwnd(w);
    unsafe {
        match op {
            // Like the close button: apps still ask about unsaved work.
            Op::Close => PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).map_err(|e| e.to_string())?,
            Op::Minimize => {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
            Op::Maximize => {
                let _ = ShowWindow(h, SW_MAXIMIZE);
            }
            Op::Restore => {
                let _ = ShowWindow(h, SW_RESTORE);
                focus(state, w)?;
            }
            Op::Focus => focus(state, w)?,
            Op::Frame { x, y, width, height } => {
                let _ = ShowWindow(h, SW_RESTORE);
                SetWindowPos(h, None, x as i32, y as i32, width as i32, height as i32, SWP_NOZORDER | SWP_NOACTIVATE)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct StartApp {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "AppID")]
    app_id: String,
}

pub fn open_app(state: &mut State, name: &str) -> Result<String, String> {
    if state.apps.is_none() {
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Get-StartApps | Select-Object Name, AppID | ConvertTo-Json -Compress"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("listing apps: {e}"))?;
        let list: Vec<StartApp> = serde_json::from_slice(&out.stdout).map_err(|e| format!("listing apps: {e}"))?;
        state.apps = Some(list.into_iter().map(|a| (a.name, a.app_id)).collect());
    }
    let apps = state.apps.as_ref().expect("apps");
    let pick = best_app(name, apps.iter().map(|(n, _)| n.as_str())).ok_or_else(|| format!("no installed app matches \"{name}\""))?;
    let id = &apps.iter().find(|(n, _)| n == pick).expect("picked from the list").1;
    std::process::Command::new("explorer.exe")
        .arg(format!("shell:AppsFolder\\{id}"))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("could not open {pick}: {e}"))?;
    Ok(pick.to_string())
}

pub fn read(state: &mut State, w: &WinInfo) -> Result<(String, Vec<Node<Handle>>), String> {
    let uia = state.uia()?;
    let root = uia.element_from_handle((w.id as isize).into()).map_err(|e| format!("reading {}: {e}", w.label()))?;
    let walker = uia.get_control_view_walker().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    walk(&walker, &root, 0, &mut out);
    Ok((format!("{}", w.id), out))
}

fn walk(walker: &uiautomation::UITreeWalker, el: &UIElement, depth: usize, out: &mut Vec<Node<Handle>>) {
    if out.len() >= MAX_NODES || depth > 40 {
        return;
    }
    if el.is_offscreen().unwrap_or(false) && depth > 0 {
        return;
    }
    let ct = el.get_control_type().unwrap_or(ControlType::Custom);
    let (kind, role) = describe(ct, el);
    let name = el.get_name().unwrap_or_default();
    let value = el.get_pattern::<UIValuePattern>().ok().and_then(|v| v.get_value().ok()).filter(|v| !v.is_empty());
    let mut states = vec![];
    if el.has_keyboard_focus().unwrap_or(false) {
        states.push("focused");
    }
    if el.get_pattern::<UITogglePattern>().ok().and_then(|t| t.get_toggle_state().ok()) == Some(ToggleState::On) {
        states.push("checked");
    }
    if el.get_pattern::<UISelectionItemPattern>().ok().and_then(|s| s.is_selected().ok()) == Some(true) {
        states.push("selected");
    }
    if !el.is_enabled().unwrap_or(true) {
        states.push("disabled");
    }
    let key = el.get_runtime_id().map(|id| id.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(".")).unwrap_or_default();
    out.push(Node { handle: el.clone(), key, kind, role, name, value, states });
    let mut child = walker.get_first_child(el).ok();
    while let Some(c) = child {
        walk(walker, &c, depth + 1, out);
        if out.len() >= MAX_NODES {
            return;
        }
        child = walker.get_next_sibling(&c).ok();
    }
}

fn describe(ct: ControlType, el: &UIElement) -> (Kind, String) {
    let action = |n: &str| (Kind::Action, n.to_string());
    match ct {
        ControlType::Button => action("button"),
        ControlType::SplitButton => action("split button"),
        ControlType::CheckBox => action("check box"),
        ControlType::RadioButton => action("radio button"),
        ControlType::ComboBox => action("combo box"),
        ControlType::Edit => action("text box"),
        ControlType::Hyperlink => action("link"),
        ControlType::ListItem => action("list item"),
        ControlType::MenuItem => action("menu item"),
        ControlType::TabItem => action("tab"),
        ControlType::TreeItem => action("tree item"),
        ControlType::DataItem => action("row"),
        ControlType::Slider => action("slider"),
        ControlType::Spinner => action("spinner"),
        ControlType::Window => (Kind::Window, "window".into()),
        ControlType::Text => (Kind::Text, "text".into()),
        ControlType::Image => (Kind::Text, "image".into()),
        ControlType::Document => (Kind::Text, "document".into()),
        ControlType::Header | ControlType::HeaderItem => (Kind::Text, "heading".into()),
        _ => (Kind::Group, el.get_localized_control_type().unwrap_or_else(|_| "group".into())),
    }
}

pub fn press(_: &mut State, el: &Handle) -> Result<String, String> {
    let name = el.get_name().unwrap_or_default();
    if let Ok(p) = el.get_pattern::<UIInvokePattern>() {
        if p.invoke().is_ok() {
            return Ok(format!("pressed {name:?}"));
        }
    }
    if let Ok(p) = el.get_pattern::<UITogglePattern>() {
        if p.toggle().is_ok() {
            return Ok(format!("toggled {name:?}"));
        }
    }
    if let Ok(p) = el.get_pattern::<UISelectionItemPattern>() {
        if p.select().is_ok() {
            return Ok(format!("selected {name:?}"));
        }
    }
    if let Ok(p) = el.get_pattern::<UIExpandCollapsePattern>() {
        if p.expand().is_ok() {
            return Ok(format!("opened {name:?}"));
        }
    }
    if el.set_focus().is_ok() {
        return Ok(format!("focused {name:?}"));
    }
    Err("it can't be pressed directly".into())
}

pub fn bounds(_: &mut State, el: &Handle) -> Result<(i64, i64, i64, i64), String> {
    let r = el.get_bounding_rectangle().map_err(|e| e.to_string())?;
    Ok((r.get_left() as i64, r.get_top() as i64, r.get_width() as i64, r.get_height() as i64))
}
