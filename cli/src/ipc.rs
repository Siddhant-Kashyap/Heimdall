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
    Watch,
    /// Switch voice: a preset name (andrew, ava, neerja, prabhat), "next", or an Edge voice id.
    Voice { name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    /// Nothing to act on (e.g. no open question).
    Nothing,
    Status { busy: bool, listening: bool, backend: String, #[serde(default)] voice: String },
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
        let s = serde_json::to_string(&Reply::Status { busy: false, listening: true, backend: "claude".into(), voice: "ava".into() }).unwrap();
        assert_eq!(s, r#"{"type":"status","busy":false,"listening":true,"backend":"claude","voice":"ava"}"#);
    }
}
