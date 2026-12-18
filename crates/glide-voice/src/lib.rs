//! Glide's voice pipeline: microphone, end-of-speech detection, speech-to-text,
//! sentence splitting and streamed text-to-speech.

pub mod listen;
pub mod splitter;
pub mod stt;
pub mod tts;

pub use listen::{record_utterance, utterance_from_samples, EndReason, Endpointer, ListenConfig, Utterance};
pub use splitter::{clean_for_speech, SentenceSplitter};
pub use stt::Stt;
pub use tts::{Chime, Tts, TtsConfig};
