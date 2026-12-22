//! The client's Mac half: VideoToolbox decoding, a Metal viewer.
mod decoder;
mod surface;
mod view;

pub use crate::player::Picture;
pub use decoder::Decoder;
pub use surface::Surface;
use swiftscreen_core::os::{native, wake};
use swiftscreen_core::ui::WindowId;
pub use view::run;

pub const AUTOSTART: &str = "Start when I log in";
pub const HINT: &str = "Control+Option+F: window or full screen     Control+Option+S: statistics     Control+Option+Q: disconnect";
/// Added to the message when the host can't be reached.
pub const NETWORK_HINT: &str = " If this Mac asked whether SwiftScreen may use the local network and the answer was no, allow it in System Settings, Privacy & Security, Local Network.";

/// Decoders find the graphics card by themselves here.
#[derive(Clone)]
pub struct Gpu;

pub fn start() {
    wake::quit_on_signals();
    native::start(crate::NAME);
}

pub fn stop() {}

pub fn decode_thread() {}

/// The viewer checks whether its session is over whenever it is woken.
pub fn close_window(_: isize) {
    wake::ring();
}

/// Size and refresh rate of the screen the window is on, as far as the picture
/// can cover it.
pub fn screen_mode(_: Option<WindowId>) -> (u32, u32, u32) {
    let (w, h, hz) = native::screen_mode().unwrap_or((1920, 1080, 60));
    (w & !1, h & !1, if hz < 30 { 60 } else { hz })
}
