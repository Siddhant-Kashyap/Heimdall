//! Pairing, once per phone. The laptop waits at an address derived from the code; the
//! phone goes there and proves it knows the code; the laptop's user says yes; then each
//! side remembers the other's permanent key.

#[cfg(not(wasm_browser))]
use std::future::Future;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
#[cfg(not(wasm_browser))]
use iroh::Endpoint;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};

use crate::proto::{read, write};
use crate::{clean_name, Code, Net, PAIR_ALPN};

/// How long a code works.
pub const CODE_LIFE: Duration = Duration::from_secs(300);
const CONNECT: Duration = Duration::from_secs(25);
/// Wrong attempts before the code is thrown away.
#[cfg(not(wasm_browser))]
const TRIES: usize = 5;

#[derive(Serialize, Deserialize)]
struct Knock {
    proof: [u8; 32],
    name: String,
}

#[derive(Serialize, Deserialize)]
struct Welcome {
    accepted: bool,
    id: String,
    name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub id: EndpointId,
    pub name: String,
}

/// Laptop: waits for one phone that knows the code. `ask` puts the question to the user.
/// `me` is this laptop's permanent identity.
#[cfg(not(wasm_browser))]
pub async fn host<F, Fut>(ep: &Endpoint, proof: [u8; 32], me: Peer, ask: F) -> Result<Peer>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..TRIES {
        let attempt = async {
            let conn = ep.accept().await.ok_or_else(|| anyhow!("closed"))?.await?;
            let (send, mut recv) = conn.accept_bi().await?;
            let knock: Knock = tokio::time::timeout(Duration::from_secs(10), read(&mut recv)).await??;
            anyhow::Ok((conn, send, knock))
        };
        let (conn, mut send, knock) = match attempt.await {
            Ok(a) => a,
            Err(_) if ep.is_closed() => bail!("pairing was closed"),
            Err(e) => {
                tracing::debug!("pairing attempt: {e:#}");
                continue;
            }
        };
        if knock.proof != proof {
            conn.close(1u32.into(), b"wrong code");
            continue;
        }
        let peer = Peer { id: conn.remote_id(), name: clean_name(&knock.name) };
        let accepted = tokio::select! {
            yes = ask(peer.name.clone()) => yes,
            _ = conn.closed() => bail!("The phone stopped waiting."),
        };
        write(&mut send, &Welcome { accepted, id: me.id.to_string(), name: me.name }).await?;
        let _ = send.finish();
        // Let the answer arrive before the endpoint goes away.
        let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
        if !accepted {
            bail!("Not paired.");
        }
        return Ok(peer);
    }
    bail!("Too many failed attempts. Run `glide pair` again for a new code.")
}

/// Phone: pairs with the laptop showing this code. `me` is this phone's permanent key.
pub async fn join(net: &Net, code: &Code, me: SecretKey, my_name: &str) -> Result<Peer> {
    let c = code.clone();
    // Slow on purpose (about 0.3 s). Natively it runs off the async threads; the browser has no others.
    #[cfg(not(wasm_browser))]
    let keys = tokio::task::spawn_blocking(move || c.keys()).await??;
    #[cfg(wasm_browser)]
    let keys = c.keys()?;
    tracing::info!("pairing: opening the network");
    let ep = net.endpoint(me, PAIR_ALPN).await.context("I can't use the network.")?;
    tracing::info!("pairing: looking for the laptop");
    let result = async {
        let conn = n0_future::time::timeout(CONNECT, ep.connect(net.addr(keys.meeting.public()), PAIR_ALPN))
            .await
            .ok()
            .and_then(|r| r.map_err(|e| tracing::info!("pairing: {e:#}")).ok())
            .ok_or_else(|| anyhow!("I can't find your laptop. Check the words, and that both devices are online."))?;
        let (mut send, mut recv) = conn.open_bi().await?;
        write(&mut send, &Knock { proof: keys.proof, name: my_name.into() }).await?;
        let w: Welcome = n0_future::time::timeout(CODE_LIFE, read(&mut recv))
            .await
            .ok()
            .and_then(|r| r.ok())
            .ok_or_else(|| anyhow!("The laptop didn't answer. Get a new code and try again."))?;
        conn.close(0u32.into(), b"done");
        if !w.accepted {
            bail!("The laptop said no.");
        }
        Ok(Peer { id: w.id.parse().map_err(|_| anyhow!("The laptop's answer made no sense."))?, name: clean_name(&w.name) })
    }
    .await;
    ep.close().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_key;

    async fn meet(typed: &Code, real: &Code, yes: bool) -> (Result<Peer>, Result<Peer>, EndpointId, EndpointId) {
        let keys = real.keys().unwrap();
        let laptop = new_key();
        let me = Peer { id: laptop.public(), name: "Laptop".into() };
        let ep = Net::Direct(None).endpoint(keys.meeting.clone(), PAIR_ALPN).await.unwrap();
        let net = Net::Direct(Some(ep.addr()));
        let phone = new_key();
        let pid = phone.public();
        let lid = me.id;
        let h = async {
            tokio::time::timeout(Duration::from_secs(8), host(&ep, keys.proof, me, |name| async move {
                assert_eq!(name, "Pixel");
                yes
            }))
            .await
            .unwrap_or_else(|_| Err(anyhow!("nobody came")))
        };
        let j = async {
            tokio::time::timeout(Duration::from_secs(8), join(&net, typed, phone, "Pix\u{7}el")).await.unwrap_or_else(|_| Err(anyhow!("timed out")))
        };
        let (h, j) = tokio::join!(h, j);
        (h, j, lid, pid)
    }

    #[tokio::test]
    async fn right_code_and_yes() {
        let c = Code::random().unwrap();
        let (h, j, lid, pid) = meet(&c, &c, true).await;
        assert_eq!(h.unwrap(), Peer { id: pid, name: "Pixel".into() });
        assert_eq!(j.unwrap(), Peer { id: lid, name: "Laptop".into() });
    }

    #[tokio::test]
    async fn no_means_no() {
        let c = Code::random().unwrap();
        let (h, j, ..) = meet(&c, &c, false).await;
        assert!(h.is_err());
        assert!(j.unwrap_err().to_string().contains("said no"));
    }

    #[tokio::test]
    async fn wrong_code_never_asks() {
        let (h, j, ..) = meet(&Code::parse("abandon ability able about").unwrap(), &Code::parse("zoo zone zero year").unwrap(), true).await;
        assert!(h.is_err() && j.is_err());
    }

    /// Someone who learned the address, but not the code, gets nowhere.
    #[tokio::test]
    async fn address_alone_is_not_enough() {
        let laptop = new_key();
        let meeting = new_key();
        let ep = Net::Direct(None).endpoint(meeting.clone(), PAIR_ALPN).await.unwrap();
        let addr = ep.addr();
        let thief = async {
            let e = Net::Direct(None).endpoint(new_key(), PAIR_ALPN).await.unwrap();
            for _ in 0..TRIES {
                let c = e.connect(addr.clone(), PAIR_ALPN).await.unwrap();
                let (mut s, mut r) = c.open_bi().await.unwrap();
                write(&mut s, &Knock { proof: [0; 32], name: "Your phone".into() }).await.unwrap();
                assert!(read::<Welcome>(&mut r).await.is_err());
            }
        };
        let me = Peer { id: laptop.public(), name: "L".into() };
        let (h, _) = tokio::join!(host(&ep, [7; 32], me, |_| async { panic!("asked the user") }), thief);
        assert!(h.unwrap_err().to_string().contains("Too many"));
    }
}
