//! Shared pieces of the SwiftScreen host and client.
pub mod config;
pub mod crypto;
pub mod discovery;
pub mod geom;
pub mod link;
pub mod ui;
pub mod util;
pub mod video;
pub mod wire;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
pub mod os;
#[cfg(windows)]
#[path = "windows/mod.rs"]
pub mod os;

#[cfg(windows)]
pub use os::gfx;
pub use os::startup;

/// TCP control port, and UDP video + discovery port.
pub const PORT: u16 = 47800;
