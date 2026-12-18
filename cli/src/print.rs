//! Terminal rendering of runtime events.

use std::io::Write;

use glide_core::UiEvent;

#[derive(Default)]
pub struct Printer {
    mid_line: bool,
}

impl Printer {
    pub fn print(&mut self, ev: &UiEvent) {
        let mut out = std::io::stdout().lock();
        match ev {
            UiEvent::TurnStarted { text, .. } => {
                let _ = writeln!(out, "\x1b[1m› {text}\x1b[0m");
                self.mid_line = false;
            }
            UiEvent::AssistantDelta { text, .. } => {
                let _ = write!(out, "{text}");
                self.mid_line = !text.ends_with('\n');
            }
            UiEvent::Activity { text, .. } => {
                self.end_line(&mut out);
                let _ = writeln!(out, "\x1b[2m  ⚙ {text}\x1b[0m");
            }
            UiEvent::TurnEnded { outcome, .. } => {
                self.end_line(&mut out);
                if outcome != "done" {
                    let _ = writeln!(out, "\x1b[31m  ✗ {outcome}\x1b[0m");
                }
                let _ = writeln!(out);
            }
            UiEvent::Listening { active: true } => {
                self.end_line(&mut out);
                let _ = writeln!(out, "\x1b[36m🎙  listening…\x1b[0m");
            }
            UiEvent::Listening { active: false } | UiEvent::Level { .. } | UiEvent::Speaking { .. } => {}
            UiEvent::Voice { name } => eprintln!("\x1b[2m  🔊 voice: {name}\x1b[0m"),
            UiEvent::Heard { stt_ms, .. } => {
                self.end_line(&mut out);
                let _ = writeln!(out, "\x1b[2m   (understood in {stt_ms} ms)\x1b[0m");
            }
            UiEvent::ConfirmRequest { question, .. } => {
                self.end_line(&mut out);
                let _ = writeln!(out, "\x1b[1;33m  ❓ {question}\x1b[0m \x1b[2m(say yes/no · or `glide confirm yes|no`)\x1b[0m");
            }
            UiEvent::ConfirmResolved { approved, .. } => {
                self.end_line(&mut out);
                let (c, t) = if *approved { ("32", "✓ approved") } else { ("31", "✗ declined") };
                let _ = writeln!(out, "\x1b[{c}m  {t}\x1b[0m");
            }
            UiEvent::Notice { text } => {
                self.end_line(&mut out);
                let _ = writeln!(out, "\x1b[33m  {text}\x1b[0m");
            }
        }
        let _ = out.flush();
    }

    fn end_line(&mut self, out: &mut impl Write) {
        if self.mid_line {
            let _ = writeln!(out);
            self.mid_line = false;
        }
    }
}
