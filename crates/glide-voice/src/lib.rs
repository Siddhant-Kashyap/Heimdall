//! Glide's voice pipeline: sentence splitting and streamed text-to-speech.

pub mod splitter;
pub mod tts;

pub use splitter::{clean_for_speech, SentenceSplitter};
pub use tts::{Tts, TtsConfig};
