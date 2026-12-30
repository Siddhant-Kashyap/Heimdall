//! The daemon's side of the tray (macOS and Windows): what the icon shows, and what the
//! shortcuts and menu do.
#![cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]

use std::collections::HashSet;

use glide_core::UiEvent;
use glide_tray::State;

/// Follows the runtime's events and says what the tray should show.
#[derive(Default)]
pub struct Tracker {
    listening: bool,
    speaking: bool,
    turns: HashSet<u64>,
    asking: Option<(u64, String)>,
}

impl Tracker {
    /// The new state, if this event changed it.
    pub fn update(&mut self, ev: &UiEvent) -> Option<State> {
        let before = self.state();
        match ev {
            UiEvent::TurnStarted { turn, .. } => {
                self.turns.insert(*turn);
            }
            UiEvent::TurnEnded { turn, .. } => {
                self.turns.remove(turn);
            }
            UiEvent::Listening { active } => self.listening = *active,
            UiEvent::Speaking { active } => self.speaking = *active,
            UiEvent::ConfirmRequest { id, question } => self.asking = Some((*id, question.clone())),
            UiEvent::ConfirmResolved { id, .. } => {
                if self.asking.as_ref().is_some_and(|(a, _)| a == id) {
                    self.asking = None;
                }
            }
            _ => {}
        }
        let after = self.state();
        (after != before).then_some(after)
    }

    pub fn state(&self) -> State {
        if let Some((_, q)) = &self.asking {
            State::Asking(q.clone())
        } else if self.listening {
            State::Listening
        } else if self.speaking {
            State::Speaking
        } else if !self.turns.is_empty() {
            State::Thinking
        } else {
            State::Idle
        }
    }
}

/// The talk and stop shortcuts: from the config, else this system's defaults.
pub fn shortcuts(cfg: &glide_core::Config) -> (String, String) {
    let (talk, stop) = glide_tray::default_shortcuts();
    let pick = |s: &str, d: &str| if s.trim().is_empty() { d.to_string() } else { s.trim().to_string() };
    (pick(&cfg.voice.shortcut, talk), pick(&cfg.voice.stop_shortcut, stop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_turn() {
        let mut t = Tracker::default();
        assert_eq!(t.update(&UiEvent::Listening { active: true }), Some(State::Listening));
        assert_eq!(t.update(&UiEvent::Level { rms: 0.3 }), None);
        assert_eq!(t.update(&UiEvent::TurnStarted { turn: 1, text: "hi".into() }), None);
        assert_eq!(t.update(&UiEvent::Listening { active: false }), Some(State::Thinking));
        assert_eq!(
            t.update(&UiEvent::ConfirmRequest { id: 7, question: "Delete it?".into() }),
            Some(State::Asking("Delete it?".into()))
        );
        assert_eq!(t.update(&UiEvent::ConfirmResolved { id: 8, approved: true }), None, "another question");
        assert_eq!(t.update(&UiEvent::ConfirmResolved { id: 7, approved: true }), Some(State::Thinking));
        assert_eq!(t.update(&UiEvent::Speaking { active: true }), Some(State::Speaking));
        assert_eq!(t.update(&UiEvent::TurnEnded { turn: 1, outcome: "done".into() }), None);
        assert_eq!(t.update(&UiEvent::Speaking { active: false }), Some(State::Idle));
    }
}

/// The tray's channels into the daemon (macOS and Windows).
#[cfg(any(target_os = "macos", windows))]
pub struct Link {
    pub handle: glide_tray::Handle,
    pub actions: tokio::sync::mpsc::UnboundedReceiver<glide_tray::Action>,
}

/// No tray on Linux: GNOME's notch and shortcuts do this.
#[cfg(not(any(target_os = "macos", windows)))]
pub enum Link {}

impl Link {
    /// Shows the runtime's state on the icon and carries out the menu and shortcuts.
    /// Resolves the returned channel when the user picks Quit.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(unused_variables))]
    pub fn start(self, rt: &std::sync::Arc<glide_core::Runtime>) -> tokio::sync::oneshot::Receiver<()> {
        #[cfg(not(any(target_os = "macos", windows)))]
        match self {}
        #[cfg(any(target_os = "macos", windows))]
        {
            use glide_tray::Action;
            use tokio::sync::broadcast::error::RecvError;
            let (quit_tx, quit_rx) = tokio::sync::oneshot::channel();
            let (mut events, handle) = (rt.subscribe(), self.handle);
            tokio::spawn(async move {
                let mut t = Tracker::default();
                loop {
                    match events.recv().await {
                        Ok(ev) => {
                            if let Some(s) = t.update(&ev) {
                                handle.set(s);
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            });
            let (rt, mut actions) = (rt.clone(), self.actions);
            tokio::spawn(async move {
                let mut quit = Some(quit_tx);
                while let Some(a) = actions.recv().await {
                    match a {
                        Action::Toggle => rt.toggle(),
                        Action::Stop => rt.stop(),
                        Action::Answer(yes) => {
                            rt.answer(yes);
                        }
                        Action::Quit => {
                            if let Some(q) = quit.take() {
                                let _ = q.send(());
                            }
                        }
                    }
                }
            });
            quit_rx
        }
    }
}
