//! Socket protocol between `glide` commands and the running host.
//! One JSON request line from the client; JSON reply lines from the host.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Say { text: String },
    Stop,
    Status,
    Toggle,
    Answer { yes: bool },
    /// Stream every event (after a status line) until the client hangs up. Used by the notch UI.
    /// With `hands`, the client (the GNOME Shell extension) also serves screen requests.
    Watch {
        #[serde(default)]
        hands: bool,
    },
    /// Run one screen request through the shell extension (testing/debugging).
    Screen {
        method: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    /// Pair a phone. Replies with `PairEvent`s; the client sends one `PairAnswer` line back.
    Pair,
    Phones,
    Unpair { name: String },
    /// Switch voice: a preset name (andrew, ava, neerja, prabhat), "next", or an Edge voice id.
    Voice { name: String },
    /// Immersive mode: show (start or bring back the launcher), toggle, or off.
    Immersive {
        #[serde(default)]
        action: glide_core::immersive::Action,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    /// Nothing to act on (e.g. no open question).
    Nothing,
    Phones { phones: Vec<glide_core::phone::Phone> },
    Status {
        busy: bool,
        listening: bool,
        backend: String,
        #[serde(default)]
        voice: String,
        /// System permissions still to allow, each as "name: how".
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missing: Vec<String>,
    },
}

/// The user's answer to "Pair with …?".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairAnswer {
    pub yes: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse() {
        let r: Request = serde_json::from_str(r#"{"cmd":"say","text":"hi"}"#).unwrap();
        assert_eq!(r, Request::Say { text: "hi".into() });
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"stop"}"#).unwrap(), Request::Stop);
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"status"}"#).unwrap(), Request::Status);
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"toggle"}"#).unwrap(), Request::Toggle);
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"watch"}"#).unwrap(), Request::Watch { hands: false });
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"watch","hands":true}"#).unwrap(), Request::Watch { hands: true });
        let s = serde_json::to_string(&Reply::Status { busy: false, listening: true, backend: "claude".into(), voice: "ava".into(), missing: vec![] }).unwrap();
        assert_eq!(s, r#"{"type":"status","busy":false,"listening":true,"backend":"claude","voice":"ava"}"#);
    }
}
