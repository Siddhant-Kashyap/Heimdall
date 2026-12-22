//! Logic the laptop and the phone share. No platform dependencies.

pub mod convo;
mod splitter;

pub use splitter::{clean_for_speech, SentenceSplitter};
