//! Remembers what was going on when the user interrupts, so the next message carries
//! it along. Works with every backend, including ones that forget a cancelled turn.

struct Turn {
    id: u64,
    text: String,
    steps: Vec<String>,
    done: bool,
    /// Where this turn's speech begins (see `Tts::mark`).
    mark: u64,
}

#[derive(Default)]
pub(crate) struct Convo {
    last: Option<Turn>,
    /// Interrupted turns since the last one that finished, oldest first.
    carry: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cut {
    /// The user started talking.
    Interrupted,
    /// The user asked Glide to stop.
    Stopped,
}

const MAX_CARRY: usize = 4;
const MAX_STEPS: usize = 8;

fn clip(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

impl Convo {
    pub fn started(&mut self, id: u64, text: &str, mark: u64) {
        self.last = Some(Turn { id, text: text.into(), steps: vec![], done: false, mark });
    }

    pub fn step(&mut self, id: u64, step: &str) {
        if let Some(t) = self.last.as_mut().filter(|t| t.id == id) {
            t.steps.push(clip(step, 120));
            if t.steps.len() > MAX_STEPS {
                t.steps.remove(0);
            }
        }
    }

    pub fn finished(&mut self, id: u64, ok: bool) {
        if let Some(t) = self.last.as_mut().filter(|t| t.id == id) {
            if ok {
                t.done = true;
                self.carry.clear();
            }
        }
    }

    pub fn mark(&self) -> Option<u64> {
        self.last.as_ref().map(|t| t.mark)
    }

    /// The current turn is being cut off; `heard` is what the user heard of the reply.
    pub fn cut(&mut self, how: Cut, heard: &str) {
        let Some(t) = self.last.take() else { return };
        let mut s = format!("- The user asked: \"{}\". ", clip(&t.text, 600));
        s += if t.done { "You finished the work and were reading out the answer. " } else { "You had not finished. " };
        if !t.done && !t.steps.is_empty() {
            s += &format!("Steps you had started: {}. ", t.steps.join("; "));
        }
        s += &match heard.trim() {
            "" => "They had not heard any of your reply yet. ".to_string(),
            h => format!("They had heard you say: \"{}\". ", clip(h, 600)),
        };
        s += match how {
            Cut::Interrupted => "Then they started talking.",
            Cut::Stopped => "Then they told you to stop: do not continue this unless they ask.",
        };
        self.carry.push(s);
        if self.carry.len() > MAX_CARRY {
            self.carry.remove(0);
        }
    }

    /// A request that never got to start.
    pub fn skipped(&mut self, text: &str) {
        self.carry.push(format!("- The user asked: \"{}\". You had not started on it.", clip(text, 600)));
    }

    /// What to send the agent for the user's words `text`.
    pub fn compose(&self, text: &str) -> String {
        if self.carry.is_empty() {
            return text.to_string();
        }
        format!(
            "[Note from Glide, not spoken by the user. The conversation was interrupted:\n{}\n\
             Take the new message below together with this. If it continues or corrects an interrupted request, treat them as one. \
             If it is a side question, answer it, then carry on with the unfinished request. \
             If it replaces the request, drop the old one. Check what is already done before repeating a step, \
             and don't mention this note.]\n\n{text}",
            self.carry.join("\n")
        )
    }
}

/// Drops Glide's own words from the front of `heard` ("Once there was wait, stop that" →
/// "wait, stop that"), when at least three in a row match what it was just saying.
pub(crate) fn without_echo<'a>(heard: &'a str, spoken: &str) -> &'a str {
    let norm = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let s: Vec<String> = spoken.split_whitespace().map(norm).collect();
    let h: Vec<&str> = heard.split_whitespace().collect();
    let hn: Vec<String> = h.iter().map(|w| norm(w)).collect();
    let run = (0..s.len()).map(|i| hn.iter().zip(&s[i..]).take_while(|(a, b)| a == b).count()).max().unwrap_or(0);
    if run < 3 || run == h.len() {
        return heard;
    }
    // Safe: `h[run]` is a slice of `heard`.
    &heard[h[run].as_ptr() as usize - heard.as_ptr() as usize..]
}

/// True if `heard` is just Glide's own recent speech picked up by the microphone.
pub(crate) fn is_echo(heard: &str, spoken: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !(c.is_alphanumeric() || c == '\''))
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (h, s) = (words(heard), words(spoken));
    if h.is_empty() {
        return true;
    }
    // Longest run of words that appears in both, in order and without gaps.
    let mut best = 0;
    let mut prev = vec![0usize; s.len() + 1];
    for a in &h {
        let mut cur = vec![0usize; s.len() + 1];
        for (j, b) in s.iter().enumerate() {
            if a == b {
                cur[j + 1] = prev[j] + 1;
                best = best.max(cur[j + 1]);
            }
        }
        prev = cur;
    }
    best == h.len() || (best >= 4 && best * 10 >= h.len() * 6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_request_is_carried_until_a_turn_finishes() {
        let mut c = Convo::default();
        assert_eq!(c.compose("hi"), "hi");
        c.started(1, "open Chrome and find flights to Delhi", 0);
        c.step(1, "open_app: Chrome");
        c.cut(Cut::Interrupted, "Opening Chrome.");
        let p = c.compose("for Friday");
        for part in ["find flights to Delhi", "open_app: Chrome", "Opening Chrome.", "had not finished"] {
            assert!(p.contains(part), "{part} missing in {p}");
        }
        assert!(p.ends_with("\n\nfor Friday"));
        // Interrupted again: both are carried.
        c.started(2, "for Friday", 3);
        c.finished(1, false);
        c.cut(Cut::Interrupted, "");
        let p = c.compose("morning please");
        assert!(p.contains("Delhi") && p.contains("for Friday"));
        // Once a turn completes, the agent has it all.
        c.started(3, "morning please", 5);
        c.finished(3, true);
        assert_eq!(c.compose("thanks"), "thanks");
        // Talking over a finished answer still says how far it got.
        c.cut(Cut::Interrupted, "There are three");
        assert!(c.compose("which is cheapest").contains("There are three"));
    }

    #[test]
    fn stopped_turn_is_not_resumed() {
        let mut c = Convo::default();
        c.started(1, "delete old logs", 0);
        c.cut(Cut::Stopped, "");
        assert!(c.compose("what time is it").contains("do not continue this unless they ask"));
    }

    #[test]
    fn leading_echo_is_removed() {
        let spoken = "Once there was a fox named Rowan. He lived by a river.";
        assert_eq!(without_echo("Once there was wait, make it an elephant.", spoken), "wait, make it an elephant.");
        assert_eq!(without_echo("Make the fox an elephant.", spoken), "Make the fox an elephant.");
        assert_eq!(without_echo("He lived where?", spoken), "He lived where?");
        assert_eq!(without_echo("", spoken), "");
    }

    #[test]
    fn echo() {
        let spoken = "Your Downloads folder is four gigabytes. Most of it is two video files.";
        assert!(is_echo("downloads folder is four gigabytes", spoken));
        assert!(is_echo("Most of it is two video fires.", spoken));
        assert!(!is_echo("delete the video files", spoken));
        assert!(!is_echo("No, I meant the documents folder", spoken));
        assert!(!is_echo("what's the weather tomorrow", ""));
    }
}
