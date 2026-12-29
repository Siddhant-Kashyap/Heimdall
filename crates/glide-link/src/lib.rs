//! The private link between a phone and the laptop it is paired with.
//!
//! Peers are known by public key and all traffic is encrypted end to end. iroh connects
//! them directly when it can and through a relay when it can't; a relay cannot read anything.

mod code;
pub mod pair;
// The phone app's side, which runs the laptop's AI as a backend. Not in the browser remote.
#[cfg(not(wasm_browser))]
mod phone;
pub mod proto;

use std::time::Duration;

use anyhow::Result;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode};

pub use code::Code;
pub use iroh::endpoint::Connection as LinkConnection;
pub use iroh::{Endpoint as LinkEndpoint, EndpointId, SecretKey};
#[cfg(not(wasm_browser))]
pub use phone::{Answers, LaptopBackend, Side};

pub const PAIR_ALPN: &[u8] = b"glide/pair/1";
pub const LINK_ALPN: &[u8] = b"glide/link/1";

const BIND: Duration = Duration::from_secs(5);

/// How peers find each other.
#[derive(Clone, Default)]
pub enum Net {
    /// Anywhere, with iroh's public lookup and relays.
    #[default]
    Internet,
    /// Only this known address, without any outside service (tests).
    Direct(Option<EndpointAddr>),
}

impl Net {
    pub async fn endpoint(&self, key: SecretKey, alpn: &[u8]) -> Result<Endpoint> {
        // On Android, iroh runs the `ip` command here, and starting a process can block its
        // thread for good (seen under the emulator's ARM translation). So this runs in a task
        // of its own, which can be left behind.
        for _ in 0..3 {
            let b = match self {
                Net::Internet => Endpoint::builder(presets::N0),
                Net::Direct(_) => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
            };
            let bind = n0_future::task::spawn(b.secret_key(key.clone()).alpns(vec![alpn.to_vec()]).bind());
            match n0_future::time::timeout(BIND, bind).await {
                Ok(r) => return Ok(r??),
                Err(_) => tracing::warn!("opening the network is stuck; trying again"),
            }
        }
        anyhow::bail!("the network did not respond")
    }

    fn addr(&self, id: EndpointId) -> EndpointAddr {
        match self {
            Net::Direct(Some(a)) => EndpointAddr { id, addrs: a.addrs.clone() },
            _ => id.into(),
        }
    }
}

pub fn new_key() -> SecretKey {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the system has random numbers");
    SecretKey::from_bytes(&b)
}

/// A name another device sent, made safe to show.
pub fn clean_name(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    let t = t.trim();
    if t.is_empty() { "A phone".into() } else { t.to_string() }
}
