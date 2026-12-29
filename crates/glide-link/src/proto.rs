//! Messages between phone and laptop: a 4-byte length, then JSON.

use anyhow::{bail, Context, Result};
#[cfg(not(wasm_browser))]
use glide_backends::HostTool;
use glide_shared::event::BackendEvent;
use iroh::endpoint::{RecvStream, SendStream};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

const MAX: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[cfg(not(wasm_browser))]
impl From<HostTool> for Tool {
    fn from(t: HostTool) -> Self {
        Tool { name: t.name, description: t.description, schema: t.schema }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToLaptop {
    /// First message: what the AI may do on this phone.
    Hello { tools: Vec<Tool> },
    Ask { turn: u64, text: String },
    Cancel { turn: u64 },
    Reset,
    ToolResult {
        id: u64,
        text: String,
        is_error: bool,
        /// A JPEG picture, in base64.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<String>,
    },
    Answer { id: u64, yes: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToPhone {
    Ready { backend: String },
    Event { turn: u64, event: BackendEvent },
    /// A progress line, to be spoken.
    Say { text: String },
    Tool { id: u64, name: String, args: Value },
    /// A risky step needs a yes. No answer means no.
    Question { id: u64, text: String },
    QuestionOver { id: u64 },
}

pub async fn write<T: Serialize>(s: &mut SendStream, m: &T) -> Result<()> {
    let b = serde_json::to_vec(m)?;
    if b.len() > MAX {
        bail!("message too long");
    }
    s.write_all(&(b.len() as u32).to_be_bytes()).await?;
    s.write_all(&b).await?;
    Ok(())
}

pub async fn read<T: DeserializeOwned>(r: &mut RecvStream) -> Result<T> {
    let mut n = [0u8; 4];
    r.read_exact(&mut n).await?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MAX {
        bail!("message too long");
    }
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).await?;
    serde_json::from_slice(&b).context("unknown message; is Glide up to date on both sides?")
}
