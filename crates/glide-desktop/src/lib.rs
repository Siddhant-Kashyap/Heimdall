//! Glide's eyes and hands on macOS and Windows: what the GNOME Shell extension and AT-SPI do
//! on Linux, answering the same methods with the same JSON (see glide-core's `desktop`).
//!
//! The shared parts build on every system and are tested on Linux: the numbered-element text
//! the agent reads ([`text`]), shortcut parsing ([`keys`]) and finding windows ([`wins`]).

pub mod keys;
pub mod text;
pub mod wins;

#[cfg(any(target_os = "macos", windows))]
mod native;
#[cfg(any(target_os = "macos", windows))]
pub use native::Native;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as plat;
#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as plat;
