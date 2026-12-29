//! Logic the laptop, the phone and the browser remote share. No platform dependencies.

pub mod convo;
pub mod event;
mod splitter;

pub use splitter::{clean_for_speech, SentenceSplitter};
