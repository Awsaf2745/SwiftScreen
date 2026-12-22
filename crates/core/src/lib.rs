//! Shared pieces of the SwiftScreen host and client.
pub mod config;
pub mod startup;
pub mod crypto;
pub mod discovery;
pub mod gfx;
pub mod link;
pub mod ui;
pub mod util;
pub mod video;
pub mod wire;

/// TCP control port, and UDP video + discovery port.
pub const PORT: u16 = 47800;
