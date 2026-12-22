//! The client's Windows half: Media Foundation decoding, a Direct3D viewer.
mod decoder;
mod stream;

pub use decoder::{Decoder, Picture};
pub use stream::run;
pub use swiftscreen_core::gfx::Gpu;
use swiftscreen_core::ui::WindowId;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

pub const AUTOSTART: &str = "Start with Windows";
/// Added to the message when the host can't be reached.
pub const NETWORK_HINT: &str = "";

pub fn start() {
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        timeBeginPeriod(1);
    }
}

pub fn stop() {
    unsafe { timeEndPeriod(1) };
}

/// Prepares the thread that decodes.
pub fn decode_thread() {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
}

pub fn close_window(window: isize) {
    unsafe { _ = PostMessageW(Some(HWND(window as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

/// Size and refresh rate of the screen the window is on.
pub fn screen_mode(window: Option<WindowId>) -> (u32, u32, u32) {
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let m = MonitorFromWindow(window.unwrap_or_default(), MONITOR_DEFAULTTOPRIMARY);
        _ = GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO);
        let mut d = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut d).as_bool() {
            return (1920, 1080, 60);
        }
        // Windows truncates rates such as 119.88 Hz.
        let hz = match d.dmDisplayFrequency {
            h @ (59 | 74 | 89 | 119 | 143 | 164 | 239) => h + 1,
            h => h.max(30),
        };
        (d.dmPelsWidth, d.dmPelsHeight, hz)
    }
}
