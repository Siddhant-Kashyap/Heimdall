use std::str::FromStr;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::{colour, disc, shortcut_label, Action, State};

enum Msg {
    State(State),
    Menu(tray_icon::menu::MenuId),
    Key(u32),
    Quit,
}

/// Updates the tray from any thread.
#[derive(Clone)]
pub struct Handle(EventLoopProxy<Msg>);

impl Handle {
    pub fn set(&self, state: State) {
        let _ = self.0.send_event(Msg::State(state));
    }

    /// Ends the event loop, and with it the process.
    pub fn quit(&self) {
        let _ = self.0.send_event(Msg::Quit);
    }
}

struct Items {
    status: MenuItem,
    talk: MenuItem,
    stop: MenuItem,
    yes: MenuItem,
    no: MenuItem,
    quit: MenuItem,
}

/// Runs the tray and shortcuts on this (the main) thread until Quit. `start` is called once,
/// with a [`Handle`], before the loop begins: start the rest of Glide from it. `on_action`
/// is called on the main thread; keep it quick (send it to a channel).
pub fn run(
    talk: &str,
    stop: &str,
    start: impl FnOnce(Handle),
    on_action: impl Fn(Action) + 'static,
) -> Result<std::convert::Infallible, String> {
    let talk_key = HotKey::from_str(talk).map_err(|e| format!("shortcut `{talk}`: {e}"))?;
    let stop_key = HotKey::from_str(stop).map_err(|e| format!("shortcut `{stop}`: {e}"))?;

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<Msg>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        // A menu-bar app: no Dock icon, no app menu.
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }

    let proxy = event_loop.create_proxy();
    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        let _ = p.send_event(Msg::Menu(e.id));
    })));
    let p = proxy.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state == HotKeyState::Pressed {
            let _ = p.send_event(Msg::Key(e.id));
        }
    }));

    let keys = GlobalHotKeyManager::new().map_err(|e| format!("shortcuts: {e}"))?;
    let mut registered = Vec::new();
    for k in [talk_key, stop_key] {
        match keys.register(k) {
            Ok(()) => registered.push(k.id()),
            // Taken by another app: the menu still works.
            Err(e) => eprintln!("shortcut {}: {e}", shortcut_label(&k.to_string())),
        }
    }

    let items = Items {
        status: MenuItem::new("Glide is ready", false, None),
        talk: MenuItem::new(format!("Talk\t{}", shortcut_label(talk)), true, None),
        stop: MenuItem::new(format!("Stop\t{}", shortcut_label(stop)), true, None),
        yes: MenuItem::new("Yes", false, None),
        no: MenuItem::new("No", false, None),
        quit: MenuItem::new("Quit Glide", true, None),
    };
    let menu = Menu::new();
    let sep = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    for item in [&items.status as &dyn tray_icon::menu::IsMenuItem, &sep, &items.talk, &items.stop, &items.yes, &items.no, &sep2, &items.quit] {
        menu.append(item).map_err(|e| format!("menu: {e}"))?;
    }

    start(Handle(proxy));

    let mut tray: Option<TrayIcon> = None;
    let mut menu = Some(menu);
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let _ = &keys; // keep the shortcuts registered for as long as the loop runs
        match event {
            // The icon must be made once the loop is running (macOS needs that).
            Event::NewEvents(StartCause::Init) => {
                let built = TrayIconBuilder::new()
                    .with_menu(Box::new(menu.take().expect("menu")))
                    .with_tooltip("Glide")
                    .with_icon(icon(&State::Idle))
                    .build();
                match built {
                    Ok(t) => tray = Some(t),
                    Err(e) => eprintln!("tray icon: {e}"),
                }
            }
            Event::UserEvent(Msg::State(s)) => show(&tray, &items, &s),
            Event::UserEvent(Msg::Key(id)) => {
                if id == talk_key.id() {
                    on_action(Action::Toggle);
                } else if id == stop_key.id() {
                    on_action(Action::Stop);
                }
            }
            Event::UserEvent(Msg::Menu(id)) => {
                let action = if id == *items.talk.id() {
                    Some(Action::Toggle)
                } else if id == *items.stop.id() {
                    Some(Action::Stop)
                } else if id == *items.yes.id() {
                    Some(Action::Answer(true))
                } else if id == *items.no.id() {
                    Some(Action::Answer(false))
                } else if id == *items.quit.id() {
                    Some(Action::Quit)
                } else {
                    None
                };
                if let Some(a) = action {
                    on_action(a);
                }
            }
            Event::UserEvent(Msg::Quit) => {
                tray = None;
                *flow = ControlFlow::Exit;
            }
            _ => {}
        }
    })
}

fn icon(state: &State) -> Icon {
    Icon::from_rgba(disc(colour(state), 32), 32, 32).expect("icon")
}

fn show(tray: &Option<TrayIcon>, items: &Items, state: &State) {
    let text = match state {
        State::Idle => "Glide is ready".to_string(),
        State::Listening => "Listening…".to_string(),
        State::Thinking => "Working…".to_string(),
        State::Speaking => "Speaking…".to_string(),
        State::Asking(q) => {
            let q: String = q.chars().take(60).collect();
            format!("Asks: {q}")
        }
        State::Busy(what) => what.clone(),
    };
    items.status.set_text(&text);
    let asking = matches!(state, State::Asking(_));
    items.yes.set_enabled(asking);
    items.no.set_enabled(asking);
    if let Some(t) = tray {
        let _ = t.set_icon(Some(icon(state)));
        let _ = t.set_tooltip(Some(format!("Glide · {text}")));
    }
}
