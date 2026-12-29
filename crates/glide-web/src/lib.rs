//! Glide Remote's link to the computer, for the web app (`site/remote/`).
//!
//! The same pairing and the same end-to-end encrypted iroh link as the Android app, but the
//! remote offers no tools of its own: it says `Hello { tools: [] }`, and the computer's agent
//! works only on the computer. In the browser iroh goes through relays, which cannot read
//! the traffic.
//!
//! Only built for the browser. JavaScript sees:
//! - `newKey()`: a fresh secret key (hex), to keep in IndexedDB.
//! - `pair(code, name, key)`: `{ id, name }` of the computer that showed the code.
//! - `Remote.connect(key, computer, onMessage)`: then `ask`, `cancel`, `answer`, `reset`, `close`.
//!   `onMessage` gets each message from the computer as JSON (see `glide_link::proto::ToPhone`),
//!   and `{"t":"closed","reason":…}` once when the link ends.

#[cfg(target_arch = "wasm32")]
mod web;
