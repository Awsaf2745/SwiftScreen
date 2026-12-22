//! The client's Linux half: FFmpeg decoding, an OpenGL viewer on X11.
mod decoder;
mod stream;

pub use decoder::{Decoder, Picture};
pub use stream::run;
use swiftscreen_core::os::{wake, x::X};
use swiftscreen_core::ui::WindowId;

pub const AUTOSTART: &str = "Start when I sign in";

/// Decoders find the graphics card by themselves here.
#[derive(Clone)]
pub struct Gpu;

pub fn start() {
    wake::quit_on_signals();
}

pub fn stop() {}

pub fn decode_thread() {}

/// The viewer checks whether its session is over whenever it is woken.
pub fn close_window(_: isize) {
    wake::ring();
}

/// Size and refresh rate of the screen the window is on.
pub fn screen_mode(window: Option<WindowId>) -> (u32, u32, u32) {
    let m = X::open().and_then(|x| x.monitor_of(window)).unwrap_or_default();
    match (m.width, m.height, m.hz) {
        (0, ..) | (_, 0, _) => (1920, 1080, 60),
        (w, h, 0) => (w, h, 60),
        (w, h, hz) => (w, h, hz.max(30)),
    }
}
