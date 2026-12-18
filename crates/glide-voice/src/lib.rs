//! Glide's voice pipeline: microphone, end-of-speech detection, speech-to-text,
//! sentence splitting and streamed text-to-speech.

pub mod echo;
pub mod listen;
pub mod splitter;
pub mod stt;
pub mod tts;

pub use listen::{record_utterance, utterance_from_samples, EndReason, Endpointer, ListenConfig, Utterance, Mic, MicRead};
pub use splitter::{clean_for_speech, SentenceSplitter};
pub use stt::{read_wav, Stt, SAMPLE_RATE};
pub use tts::{resolve_voice, voice_label, Chime, Tts, TtsConfig, VOICES};
