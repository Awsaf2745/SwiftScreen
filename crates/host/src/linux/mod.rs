//! The host's Linux half, for desktops running on X11.
mod capture;
mod encoder;
mod inject;
mod stream;
mod vdd;

pub use inject::Injector;
use std::process::{Command, Stdio};
use swiftscreen_core::os::x::{KeepAwake, X};
use swiftscreen_core::os::wake;
pub use vdd::VirtualDisplay;

pub const AUTOSTART: &str = "Start when I sign in";

pub struct Monitor {
    pub device: String,
    pub primary: bool,
    pub attached: bool,
}

pub fn monitors() -> Vec<Monitor> {
    let all = X::open().and_then(|x| x.monitors()).unwrap_or_default();
    all.into_iter().map(|m| Monitor { device: m.name, primary: m.primary, attached: true }).collect()
}

/// Nothing extra has to be installed for a second screen here.
pub fn installed() -> bool {
    true
}
pub fn install_driver(_: isize) -> Result<(), String> {
    Ok(())
}
pub fn open_driver_page() {}
pub fn add_mode(_: (u32, u32, u32)) {}

pub fn start() -> Result<(), String> {
    wake::quit_on_signals();
    X::open().map(|_| ()).map_err(|e| format!("SwiftScreen Host needs a desktop to share, and couldn't reach one ({e})."))
}

pub fn stop() {}

pub fn wait_for_quit() {
    while !wake::quitting() {
        wake::wait(None, -1);
    }
}

pub fn keep_awake() -> KeepAwake {
    KeepAwake::new()
}

pub fn show_error(s: &str) {
    eprintln!("{s}");
    // One of these is part of practically every desktop.
    for (tool, args) in [("zenity", &["--error", "--title=SwiftScreen Host", "--no-markup", "--text"][..]), ("xmessage", &["-center"][..])] {
        let r = Command::new(tool).args(args).arg(s).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        if r.is_ok() {
            return;
        }
    }
}

pub fn run_as_helper() -> Option<Result<(), String>> {
    None
}
