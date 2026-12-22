//! The host's Windows half: capture, encoding, input and the virtual monitor.
mod capture;
mod driver;
mod encoder;
mod inject;
mod stream;
mod vdd;

pub use capture::{monitors, Monitor};
pub use driver::install_driver;
pub use inject::Injector;
use swiftscreen_core::util::{arg, wide};
pub use vdd::{installed, VirtualDisplay};
use windows::core::{w, PCWSTR};
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, SW_HIDE, SW_SHOWNORMAL};

pub const AUTOSTART: &str = "Start with Windows";
/// Added to the message when nothing can be sent.
pub const NETWORK_HINT: &str = "";
const DRIVER_PAGE: &str = "https://support.parsec.app/hc/en-us/sections/32361161093780-Virtual-Display-Driver-VDD";

pub fn start() -> Result<(), String> {
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
            return Err("Windows' media components are missing. On Windows N editions, install the Media Feature Pack.".into());
        }
        timeBeginPeriod(1);
    }
    Ok(())
}

pub fn stop() {
    unsafe { timeEndPeriod(1) };
}

/// Runs until the process is ended from outside.
pub fn wait_for_quit() {
    loop {
        std::thread::park();
    }
}

/// Lasts as long as the calling thread, which is the streaming one.
pub struct Awake;

pub fn keep_awake() -> Awake {
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
    Awake
}

pub fn show_error(s: &str) {
    let s = wide(s);
    unsafe { MessageBoxW(None, PCWSTR(s.as_ptr()), w!("SwiftScreen Host"), MB_ICONERROR) };
}

fn open(verb: &str, file: &str, args: &str) {
    let (v, f, a) = (wide(verb), wide(file), wide(args));
    let show = if verb == "runas" { SW_HIDE } else { SW_SHOWNORMAL };
    unsafe { ShellExecuteW(None, PCWSTR(v.as_ptr()), PCWSTR(f.as_ptr()), PCWSTR(a.as_ptr()), None, show) };
}

pub fn open_driver_page() {
    open("open", DRIVER_PAGE, "");
}

/// The system leaves nothing for the user to allow first.
pub fn advice(_: bool) -> Option<crate::Advice> {
    None
}
pub fn ready() -> std::result::Result<(), String> {
    Ok(())
}

/// Starts this program again as administrator to add a display mode.
pub fn add_mode((w, h, hz): (u32, u32, u32)) {
    let exe = std::env::current_exe().unwrap_or_default();
    open("runas", &exe.to_string_lossy(), &format!("--install-mode {w}x{h}x{hz}"));
}

/// Handles `--install-mode`, and `--install-driver <window>` for the installer.
/// None if that isn't what we were started for.
pub fn run_as_helper() -> Option<Result<(), String>> {
    if let Some(w) = arg("--install-driver") {
        return Some(install_driver(w.parse().unwrap_or(0)));
    }
    let v: Vec<u32> = arg("--install-mode")?.split('x').filter_map(|n| n.parse().ok()).collect();
    Some(match v[..] {
        [w @ 640..=7680, h @ 480..=4320, hz @ 24..=240] => {
            vdd::install_mode(w, h, hz).map_err(|e| format!("Couldn't add that display mode: {e}"))
        }
        _ => Ok(()),
    })
}
