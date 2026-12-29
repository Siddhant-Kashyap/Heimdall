use std::cell::Cell;
use std::time::Duration;

use anyhow::anyhow;
use glide_link::proto::{read, write, ToLaptop, ToPhone};
use glide_link::{pair, Code, EndpointId, LinkConnection, LinkEndpoint, Net, SecretKey, LINK_ALPN};
use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use wasm_bindgen::prelude::*;

const CONNECT: Duration = Duration::from_secs(20);

fn js(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

fn key_from(hex: &str) -> Result<SecretKey, JsError> {
    hex.parse().map_err(|_| JsError::new("The saved key is damaged. Pair again."))
}

/// A fresh secret key for this remote, in hex.
#[wasm_bindgen(js_name = newKey)]
pub fn new_key() -> String {
    glide_link::new_key().to_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// Pairs with the computer showing `code` (four words). `name` is what the computer will
/// call this remote. Returns `{ id, name }` of the computer.
#[wasm_bindgen]
pub async fn pair(code: String, name: String, key: String) -> Result<JsValue, JsError> {
    let code = Code::parse(&code).map_err(js)?;
    let peer = pair::join(&Net::Internet, &code, key_from(&key)?, &name).await.map_err(js)?;
    let out = json!({ "id": peer.id.to_string(), "name": peer.name }).to_string();
    js_sys::JSON::parse(&out).map_err(|_| JsError::new("bad reply"))
}

/// An open link to the paired computer.
#[wasm_bindgen]
pub struct Remote {
    out: UnboundedSender<ToLaptop>,
    conn: LinkConnection,
    ep: LinkEndpoint,
    turn: Cell<u32>,
}

#[wasm_bindgen]
impl Remote {
    /// Connects to `computer` (its id from `pair`) and greets it as a remote.
    pub async fn connect(key: String, computer: String, on_message: js_sys::Function) -> Result<Remote, JsError> {
        let key = key_from(&key)?;
        let id: EndpointId = computer.parse().map_err(|_| JsError::new("The saved computer is damaged. Pair again."))?;
        let ep = Net::Internet.endpoint(key, LINK_ALPN).await.map_err(js)?;
        let greeted = n0_future::time::timeout(CONNECT, greet(&ep, id)).await;
        let (conn, mut send, mut recv) = match greeted {
            Ok(Ok(g)) => g,
            other => {
                let refused = matches!(&other, Ok(Err(e)) if format!("{e:#}").contains("not paired"));
                ep.close().await;
                return Err(JsError::new(if refused {
                    "This remote isn't paired with your computer any more. Pair it again."
                } else {
                    "I can't reach your computer. Check that it's on, awake and online."
                }));
            }
        };

        let (out, mut out_rx) = unbounded_channel::<ToLaptop>();
        n0_future::task::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if write(&mut send, &m).await.is_err() {
                    break;
                }
            }
        });
        let (c, e) = (conn.clone(), ep.clone());
        n0_future::task::spawn(async move {
            let tell = |s: String| {
                let _ = on_message.call1(&JsValue::NULL, &JsValue::from_str(&s));
            };
            let reason = loop {
                match read::<ToPhone>(&mut recv).await {
                    Ok(m) => tell(serde_json::to_string(&m).unwrap_or_default()),
                    Err(err) => break c.close_reason().map_or_else(|| format!("{err:#}"), |r| r.to_string()),
                }
            };
            c.close(0u32.into(), b"bye");
            e.close().await;
            tell(json!({ "t": "closed", "reason": reason }).to_string());
        });
        Ok(Remote { out, conn, ep, turn: Cell::new(0) })
    }

    /// Sends a request. Returns its turn number, which the replies carry.
    pub fn ask(&self, text: String) -> u32 {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let _ = self.out.send(ToLaptop::Ask { turn: turn.into(), text });
        turn
    }

    /// Stops that request.
    pub fn cancel(&self, turn: u32) {
        let _ = self.out.send(ToLaptop::Cancel { turn: turn.into() });
    }

    /// Answers a question (`{"t":"question","id":…}`). No answer counts as no.
    pub fn answer(&self, id: f64, yes: bool) {
        let _ = self.out.send(ToLaptop::Answer { id: id as u64, yes });
    }

    /// Starts a new conversation.
    pub fn reset(&self) {
        let _ = self.out.send(ToLaptop::Reset);
    }

    /// Hangs up.
    pub async fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
        self.ep.close().await;
    }
}

async fn greet(ep: &LinkEndpoint, id: EndpointId) -> anyhow::Result<(LinkConnection, iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
    // A computer that has just paired or woken up may not have published its address yet.
    let conn = loop {
        match ep.connect(id, LINK_ALPN).await {
            Ok(c) => break c,
            Err(e) if format!("{e:#}").contains("No addressing information") => n0_future::time::sleep(Duration::from_secs(2)).await,
            Err(e) => return Err(e.into()),
        }
    };
    let (mut send, mut recv) = conn.open_bi().await?;
    write(&mut send, &ToLaptop::Hello { tools: vec![] }).await?;
    match read(&mut recv).await {
        Ok(ToPhone::Ready { .. }) => Ok((conn, send, recv)),
        Ok(_) => Err(anyhow!("unexpected greeting")),
        // The computer's reason for hanging up is in the connection, not the stream.
        Err(e) => Err(conn.close_reason().map_or(e, |r| anyhow!("{r}"))),
    }
}
