//! Always-on wake word listener (off unless the user sets `voice.wake_words`).
//!
//! Every stretch of speech is transcribed on this machine and compared, by sound, with
//! the wake phrases. Anything not meant for Glide is dropped right there: never sent,
//! stored or logged. "Hey Glide, what time is it?" works in one breath.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use glide_voice::{EndReason, Endpointer, ListenConfig, Mic, MicRead, SAMPLE_RATE};

use crate::runtime::Runtime;

pub struct WakeSetup {
    pub vad_model: PathBuf,
    /// Any clear speech recording (16 kHz), used as context for short phrases.
    pub context_wav: PathBuf,
    pub phrases: Vec<String>,
    pub sensitivity: f32,
}

/// Stops the listener when dropped.
pub struct WakeHandle {
    stop: Arc<AtomicBool>,
}

impl Drop for WakeHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

const LISTEN: ListenConfig =
    ListenConfig { end_silence_ms: 500, no_speech_timeout_ms: 15_000, max_utterance_ms: 45_000, threshold: 0.5, min_speech_ms: 200 };
/// Long speech is only transcribed in full if its opening has the wake phrase.
const OPENING: usize = SAMPLE_RATE as usize * 4;
/// A short phrase on its own is often misheard ("Hey Glide" → "Eight line"); with more
/// speech after it the model gets it right. So short ones are retried with some appended.
const SHORT: usize = SAMPLE_RATE as usize * 2;
const CONTEXT: usize = SAMPLE_RATE as usize * 3 / 2;
const OVERLAP: usize = SAMPLE_RATE as usize / 2;

/// Starts listening for the wake phrases.
pub fn start(setup: WakeSetup, rt: &Arc<Runtime>) -> anyhow::Result<WakeHandle> {
    let ep = Endpointer::new(&setup.vad_model, LISTEN)?;
    let stop = Arc::new(AtomicBool::new(false));
    let (rt_weak, stop2) = (Arc::downgrade(rt), stop.clone());
    let handle = tokio::runtime::Handle::current();
    let phrases = setup.phrases.join(", ");
    std::thread::Builder::new()
        .name("glide-wake".into())
        .spawn(move || run(ep, setup, rt_weak, stop2, handle))?;
    tracing::info!("wake word on: {phrases}");
    Ok(WakeHandle { stop })
}

fn run(mut ep: Endpointer, setup: WakeSetup, rt: Weak<Runtime>, stop: Arc<AtomicBool>, handle: tokio::runtime::Handle) {
    let mut backoff = Duration::from_secs(1);
    let context = glide_voice::read_wav(&setup.context_wav)
        .map(|mut w| {
            w.truncate(CONTEXT);
            w
        })
        .unwrap_or_default();
    let fresh = || Endpointer::new(&setup.vad_model, LISTEN);
    while !stop.load(Ordering::SeqCst) {
        let mic = match Mic::open() {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("wake word: {e:#}; retrying");
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        backoff = Duration::from_secs(1);
        let mut recent: Vec<f32> = Vec::new();
        let mut skipping = false;
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let chunk = match mic.read(Duration::from_millis(200)) {
                MicRead::Audio(c) => c,
                MicRead::Timeout => continue,
                MicRead::Closed => break, // device went away: reopen
            };
            let Some(rt) = rt.upgrade() else { return };
            // Someone else has the microphone: the hotkey, a yes/no question, or the
            // listener that lets you talk over Glide.
            let skip = rt.mic_taken() || rt.barge_covers();
            if skip != skipping || skip {
                if !skip {
                    match fresh() {
                        Ok(e) => ep = e,
                        Err(e) => return tracing::warn!("wake word: {e:#}"),
                    }
                    recent.clear();
                }
                skipping = skip;
                if skip {
                    continue;
                }
            }
            recent.extend_from_slice(&chunk);
            if recent.len() > OVERLAP * 2 {
                recent.drain(..recent.len() - OVERLAP);
            }
            let Some(reason) = ep.feed(&chunk) else { continue };
            let next = match fresh() {
                Ok(e) => e,
                Err(e) => return tracing::warn!("wake word: {e:#}"),
            };
            let done = std::mem::replace(&mut ep, next);
            if reason == EndReason::NoSpeech {
                let from = recent.len().saturating_sub(OVERLAP);
                ep.feed(&recent[from..]);
                continue;
            }
            let utt = done.finish(reason);
            let hear = |samples: Vec<f32>| handle.block_on(rt.hear_text(samples));
            let opening = utt.samples[..utt.samples.len().min(OPENING)].to_vec();
            let wake = |t: String| after_wake(&t, &setup.phrases, setup.sensitivity);
            let mut found = hear(opening).and_then(wake);
            if found.is_none() && utt.samples.len() <= SHORT + SAMPLE_RATE as usize / 2 && !context.is_empty() {
                // What follows the phrase in the second one is only the context.
                let quiet = vec![0.0; SAMPLE_RATE as usize / 2];
                found = hear([&quiet[..], &utt.samples, &quiet].concat())
                    .and_then(wake)
                    .or_else(|| hear([&utt.samples[..], &context].concat()).and_then(wake).map(|_| String::new()));
            }
            let Some(mut rest) = found else { continue };
            if utt.samples.len() > OPENING {
                let full = hear(utt.samples).unwrap_or_default();
                rest = after_wake(&full, &setup.phrases, setup.sensitivity).unwrap_or(full);
            }
            tracing::info!("wake word heard");
            // (Runtime calls need a tokio context.)
            let _in = handle.enter();
            rt.woken(rest);
        }
    }
}

/// Letters only, with spelling variants that sound alike made equal.
fn sound(words: &[(usize, String)]) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    let joined: String = words.iter().map(|(_, w)| w.replace("gh", "").replace("ph", "f")).collect();
    for c in joined.chars() {
        let c = match c {
            'y' => 'i',
            'c' | 'q' => 'k',
            'z' => 's',
            c => c,
        };
        if out.last() != Some(&c) {
            out.push(c);
        }
    }
    out
}

/// Consonants only, in classes the speech model mixes up in a lone word: "Jarvis" comes
/// out as "John this", "John Wiss" or "Char this", all J-N-B-S here ("Travis" is T-N-B-S).
fn skeleton(words: &[(usize, String)]) -> String {
    let mut out = String::new();
    for (_, w) in words {
        let w = w.replace("th", "v").replace("ph", "v").replace("ch", "j").replace("sh", "j");
        let c: Vec<char> = w.chars().collect();
        for (i, ch) in c.iter().enumerate() {
            let soft = matches!(c.get(i + 1), Some('e' | 'i' | 'y'));
            let class = match ch {
                'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h' | '\'' => continue,
                'b' | 'f' | 'v' | 'w' | 'p' => 'B',
                'r' | 'n' | 'l' => 'N',
                'g' if soft => 'J',
                'c' if soft => 'S',
                's' | 'z' | 'x' => 'S',
                'c' | 'k' | 'q' | 'g' => 'K',
                'd' | 't' => 'T',
                other => other.to_ascii_uppercase(),
            };
            if !out.ends_with(class) {
                out.push(class);
            }
        }
    }
    out
}

fn similarity(a: &[char], b: &[char]) -> f32 {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = (diag + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
            diag = row[j + 1];
            row[j + 1] = cost;
        }
    }
    1.0 - row[b.len()] as f32 / a.len().max(b.len()).max(1) as f32
}

/// If `text` opens with one of the wake phrases (as it might be misheard), returns what
/// follows it, e.g. "Hey Glyde, what time is it?" → "what time is it?".
pub(crate) fn after_wake(text: &str, phrases: &[String], sensitivity: f32) -> Option<String> {
    // (end offset, lowercase word)
    let split = |s: &str| -> Vec<(usize, String)> {
        let mut v: Vec<(usize, String)> = Vec::new();
        let mut cur = String::new();
        for (i, c) in s.char_indices().chain([(s.len(), ' ')]) {
            if c.is_alphanumeric() || c == '\'' {
                cur.extend(c.to_lowercase());
            } else if !cur.is_empty() {
                v.push((i, std::mem::take(&mut cur)));
            }
        }
        v
    };
    let words = split(text);
    let s = sensitivity.clamp(0.0, 1.0);
    let mut best: Option<(f32, usize)> = None;
    for p in phrases {
        let pw = split(p);
        if pw.is_empty() {
            continue;
        }
        let target = sound(&pw);
        // Only for a one-word phrase said alone, and only if it is distinctive enough.
        if pw.len() == 1 && words.len() <= 2 {
            let bones = skeleton(&pw);
            if bones.len() >= 4 && skeleton(&words) == bones {
                return Some(String::new());
            }
        }
        for n in 1..=(pw.len() + 1).min(words.len()) {
            let heard = &words[..n];
            // Said alone, it is almost certainly meant for Glide: allow more slack. But
            // "hey guys" and the like are greetings to someone else.
            let alone = n == words.len();
            let other = ["guys", "guy", "girl", "girls", "dude", "there", "man"].contains(&heard[n - 1].1.as_str());
            // A one-word phrase has too many neighbours for that ("Jarvis", "Travis").
            let slack = if alone && !other && pw.len() > 1 { 0.16 } else { 0.0 };
            let need = 0.88 - 0.2 * s - slack;
            let sim = similarity(&sound(heard), &target);
            if sim >= need && best.is_none_or(|(b, _)| sim > b) {
                best = Some((sim, words[n - 1].0));
            }
        }
    }
    let (_, end) = best?;
    Some(text[end..].trim_start_matches(|c: char| !c.is_alphanumeric()).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(text: &str) -> Option<String> {
        after_wake(text, &["hey glide".to_string()], 0.5)
    }

    #[test]
    fn variants_from_real_microphone_tests() {
        for t in ["Hey glide.", "Hey, glide.", "Hey Glyde", "Hey Dryde", "Eight line.", "Hey Clyde!"] {
            assert_eq!(after(t).as_deref(), Some(""), "{t}");
        }
        assert_eq!(after("Hey Glyde, what time is it?").as_deref(), Some("what time is it?"));
        assert_eq!(after("Hey Clyde, what time is it?").as_deref(), Some("what time is it?"));
        assert_eq!(after("Hey Glide, open Chrome.").as_deref(), Some("open Chrome."));
    }

    #[test]
    fn other_speech_is_ignored() {
        for t in [
            "Hey guys, how are you?", "Hey guys.", "The glider was flying high.", "A. Slide over a little.", "Okay.", "",
            "Yes.", "Hello.", "Hey there.", "I like it.", "Headlights are on", "Hey, can you pass the salt?", "Hey Google, play music",
            "Eight lines of code", "Good night.", "He lied to me", "Thank you.",
        ] {
            assert_eq!(after(t), None, "{t}");
        }
    }

    #[test]
    fn one_word_phrase() {
        let p = ["jarvis".to_string()];
        let after = |t: &str| after_wake(t, &p, 0.5);
        // The last ones are real mishearings of "Jarvis" from microphone tests.
        for t in ["Jarvis", "Jarvis?", "Jervis.", "Jarvis!", "John Bis", "John Wiss.", "John this", "John Fiss", "Char this."] {
            assert_eq!(after(t).as_deref(), Some(""), "{t}");
        }
        assert_eq!(after("Jarvis, what time is it?").as_deref(), Some("what time is it?"));
        for t in ["Travis.", "Travis is here.", "The service was great.", "Service.", "Harvest season", "Can this", "Nervous.", "Java is slow", "Just this", "Charles", "Canvas", "James", "So", "John", "Join us.", "John said this was fine", "Journalist."] {
            assert_eq!(after(t), None, "{t}");
        }
    }

    #[test]
    fn other_phrases_work() {
        let p = ["jarvis".to_string(), "ok computer".to_string()];
        assert_eq!(after_wake("Jarvis, open Files.", &p, 0.5).as_deref(), Some("open Files."));
        assert_eq!(after_wake("OK, computer.", &p, 0.5).as_deref(), Some(""));
        assert_eq!(after_wake("The computer is slow", &p, 0.5), None);
    }
}
