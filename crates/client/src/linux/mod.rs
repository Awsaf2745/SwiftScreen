//! The client's Linux half: FFmpeg decoding, an OpenGL viewer on X11.
mod decoder;
mod surface;
mod view;

pub use crate::player::Picture;
pub use decoder::Decoder;
pub use surface::Surface;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use swiftscreen_core::config::Config;
use swiftscreen_core::log;
use swiftscreen_core::os::wake;
use swiftscreen_core::os::x::{Monitor, Res, X};
use swiftscreen_core::ui::WindowId;
use swiftscreen_core::util::flag;
pub use view::run;

pub const AUTOSTART: &str = "Start when I sign in";
pub const HINT: &str = "F11: window or full screen     Ctrl+Alt+S: statistics     Ctrl+Alt+Q: disconnect";
/// Added to the message when the host can't be reached.
pub const NETWORK_HINT: &str = "";

/// Decoders find the graphics card by themselves here.
#[derive(Clone)]
pub struct Gpu;

/// Whether to leave the graphics card alone, because its driver is at fault.
static ONLY_CPU: AtomicBool = AtomicBool::new(false);

pub fn start() {
    wake::quit_on_signals();
    // Either one holds from then on, as the app is mostly started at sign-in.
    let mut c = Config::load("client");
    for (name, on) in [("--cpu", 1), ("--gpu", 0)] {
        if flag(name) {
            c.set("cpu", on);
        }
    }
    if c.number("cpu", 0) != 0 {
        log!("leaving the graphics card alone, until started with --gpu");
        ONLY_CPU.store(true, Relaxed);
        surface::draw_on_cpu();
    }
}

pub fn stop() {}

pub fn decode_thread() {}

/// The viewer checks whether its session is over whenever it is woken.
pub fn close_window(_: isize) {
    wake::ring();
}

/// The screen that `screen_mode` last told about.
static ASKED: Mutex<Option<Monitor>> = Mutex::new(None);

/// Size and refresh rate of the screen the window is on.
pub fn screen_mode(window: Option<WindowId>) -> (u32, u32, u32) {
    let m = X::open().and_then(|x| x.monitor_of(window));
    *ASKED.lock().unwrap() = m.as_ref().ok().cloned();
    let m = m.unwrap_or_default();
    match (m.width, m.height, m.hz) {
        (0, ..) | (_, 0, _) => (1920, 1080, 60),
        (w, h, 0) => (w, h, 60),
        (w, h, hz) => (w, h, hz.max(30)),
    }
}

/// The screen to show the picture on: the one whose size the host was asked for.
fn viewer_screen(x: &X) -> Res<Monitor> {
    let asked = ASKED.lock().unwrap().clone();
    let there = x.monitors()?;
    match asked.filter(|m| there.contains(m)) {
        Some(m) => Ok(m),
        None => x.monitor_of(None),
    }
}
