//! The phone's end: the laptop's AI, used like any other backend.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use glide_backends::{Backend, BackendEvent, Part, ToolHost};
use iroh::{Endpoint, EndpointId, SecretKey};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;

use crate::proto::{read, write, ToLaptop, ToPhone};
use crate::{Net, LINK_ALPN};

const CONNECT: Duration = Duration::from_secs(12);
/// Hang up after this long without a request, to save the phone's battery.
const IDLE: Duration = Duration::from_secs(180);
const LOST: &str = "I lost the connection to your laptop. It may have done part of the job.";

/// What the laptop wants besides reporting progress.
#[derive(Debug, Clone, PartialEq)]
pub enum Side {
    Say(String),
    Question { id: u64, text: String },
    QuestionOver { id: u64 },
}

struct Conn {
    out: UnboundedSender<ToLaptop>,
    inbox: UnboundedReceiver<ToPhone>,
    used: Arc<Mutex<Instant>>,
    /// Cancelled when the connection is gone; cancelling it hangs up.
    gone: CancellationToken,
}

pub struct LaptopBackend {
    net: Net,
    key: SecretKey,
    laptop: EndpointId,
    host: Arc<dyn ToolHost>,
    side: Arc<dyn Fn(Side) + Send + Sync>,
    conn: Option<Conn>,
    turn: u64,
    /// For answers, which must get through while a turn is running.
    line: Arc<Mutex<Option<UnboundedSender<ToLaptop>>>>,
}

/// Sends the user's answers to the laptop.
#[derive(Clone)]
pub struct Answers(Arc<Mutex<Option<UnboundedSender<ToLaptop>>>>);

impl Answers {
    pub fn send(&self, id: u64, yes: bool) {
        if let Some(out) = &*self.0.lock().unwrap() {
            let _ = out.send(ToLaptop::Answer { id, yes });
        }
    }
}

impl LaptopBackend {
    pub fn new(net: Net, key: SecretKey, laptop: EndpointId, host: Arc<dyn ToolHost>, side: Arc<dyn Fn(Side) + Send + Sync>) -> Self {
        Self { net, key, laptop, host, side, conn: None, turn: 0, line: Default::default() }
    }

    pub fn answers(&self) -> Answers {
        Answers(self.line.clone())
    }

    async fn connect(&mut self) -> Result<()> {
        if self.conn.as_ref().is_some_and(|c| !c.gone.is_cancelled()) {
            return Ok(());
        }
        self.conn = None;
        // A new endpoint each time: the phone may have changed networks since the last one.
        let ep = self.net.endpoint(self.key.clone(), LINK_ALPN).await?;
        match tokio::time::timeout(CONNECT, self.greet(&ep)).await {
            Ok(Ok(c)) => {
                *self.line.lock().unwrap() = Some(c.out.clone());
                self.conn = Some(c);
                Ok(())
            }
            other => {
                if let Ok(Err(e)) = &other {
                    tracing::info!("laptop link: {e:#}");
                }
                let refused = matches!(&other, Ok(Err(e)) if format!("{e:#}").contains("not paired"));
                tokio::spawn(async move { ep.close().await });
                Err(anyhow!(if refused {
                    "This phone isn't paired with your laptop any more. Pair it again in Glide's settings."
                } else {
                    "I can't reach your laptop. Check that it's on, awake and online."
                }))
            }
        }
    }

    async fn greet(&self, ep: &Endpoint) -> Result<Conn> {
        let conn = ep.connect(self.net.addr(self.laptop), LINK_ALPN).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        write(&mut send, &ToLaptop::Hello { tools: self.host.tools().into_iter().map(Into::into).collect() }).await?;
        match read(&mut recv).await {
            Ok(ToPhone::Ready { .. }) => {}
            Ok(_) => return Err(anyhow!("unexpected greeting")),
            // The laptop's reason for hanging up is in the connection, not the stream.
            Err(e) => return Err(conn.close_reason().map_or(e, |r| anyhow!("{r}"))),
        }

        let (out, mut out_rx) = unbounded_channel::<ToLaptop>();
        let (in_tx, inbox) = unbounded_channel();
        let gone = CancellationToken::new();
        let used = Arc::new(Mutex::new(Instant::now()));
        let g = gone.clone();
        tokio::spawn(async move {
            while let Some(m) = tokio::select! { m = out_rx.recv() => m, _ = g.cancelled() => None } {
                if write(&mut send, &m).await.is_err() {
                    break;
                }
            }
            g.cancel();
        });
        let (g, u, ep) = (gone.clone(), used.clone(), ep.clone());
        tokio::spawn(async move {
            let reading = async {
                while let Ok(m) = read::<ToPhone>(&mut recv).await {
                    *u.lock().unwrap() = Instant::now();
                    if in_tx.send(m).is_err() {
                        break;
                    }
                }
            };
            let idle = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    if u.lock().unwrap().elapsed() > IDLE {
                        break;
                    }
                }
            };
            tokio::select! { _ = reading => {}, _ = idle => {}, _ = g.cancelled() => {} }
            g.cancel();
            conn.close(0u32.into(), b"bye");
            ep.close().await;
        });
        Ok(Conn { out, inbox, used, gone })
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.gone.cancel();
    }
}

#[async_trait]
impl Backend for LaptopBackend {
    fn name(&self) -> &'static str {
        "laptop"
    }

    async fn ensure_ready(&mut self) -> Result<()> {
        self.connect().await
    }

    async fn send(&mut self, text: &str, tx: UnboundedSender<BackendEvent>, cancel: CancellationToken) -> Result<()> {
        let end = |e| {
            let _ = tx.send(e);
            Ok(())
        };
        tokio::select! {
            r = self.connect() => if let Err(e) = r {
                return end(BackendEvent::Error { message: e.to_string() });
            },
            _ = cancel.cancelled() => return end(BackendEvent::Cancelled),
        }
        self.turn += 1;
        let (now, host, side) = (self.turn, self.host.clone(), self.side.clone());
        let c = self.conn.as_mut().expect("just connected");
        let _ = c.out.send(ToLaptop::Ask { turn: now, text: text.into() });
        // A long job with no news is still a connection in use.
        let mut busy = tokio::time::interval(Duration::from_secs(30));
        loop {
            let m = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = c.out.send(ToLaptop::Cancel { turn: now });
                    return end(BackendEvent::Cancelled);
                }
                _ = busy.tick() => { *c.used.lock().unwrap() = Instant::now(); continue }
                m = c.inbox.recv() => m,
            };
            match m {
                None => return end(BackendEvent::Error { message: LOST.into() }),
                Some(ToPhone::Event { turn, event }) if turn == now => {
                    let last = event.is_terminal();
                    let _ = tx.send(event);
                    if last {
                        return Ok(());
                    }
                }
                Some(ToPhone::Event { .. } | ToPhone::Ready { .. }) => {}
                Some(ToPhone::Say { text }) => side(Side::Say(text)),
                Some(ToPhone::Question { id, text }) => side(Side::Question { id, text }),
                Some(ToPhone::QuestionOver { id }) => side(Side::QuestionOver { id }),
                Some(ToPhone::Tool { id, name, args }) => {
                    // Only what this phone offers, whatever the laptop asks for.
                    let known = host.tools().iter().any(|t| t.name == name);
                    let (host, out) = (host.clone(), c.out.clone());
                    tokio::spawn(async move {
                        let (parts, is_error) =
                            if known { host.call(&name, &args).await } else { (vec![Part::Text("there is no such tool".into())], true) };
                        let (mut texts, mut image) = (vec![], None);
                        for p in parts {
                            match p {
                                Part::Text(t) => texts.push(t),
                                Part::Image { data, .. } => image = Some(data),
                            }
                        }
                        let _ = out.send(ToLaptop::ToolResult { id, text: texts.join("\n"), is_error, image });
                    });
                }
            }
        }
    }

    async fn reset(&mut self) -> Result<()> {
        // Without a connection there may still be a conversation on the laptop.
        self.connect().await?;
        if let Some(c) = &self.conn {
            let _ = c.out.send(ToLaptop::Reset);
        }
        Ok(())
    }
}
