//! One running copy per user, and starting with Windows.
use crate::config::Config;
use super::ui::{CLASS, VIEW_CLASS, WM_QUIT_APP, WM_SHOW_APP};
use crate::util::{arg, flag, from_wide, wide};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::*;

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

/// Test runs use their own settings folder and must not touch the real setup.
fn testing() -> bool {
    arg("--config-dir").is_some()
}

fn mutex_name(app: &str) -> Vec<u16> {
    wide(&format!("Local\\{app}{}", if testing() { " test" } else { "" }))
}

fn post(app: &str, msg: u32) {
    let title = wide(app);
    unsafe {
        // While the client is streaming, its viewer is the only window.
        let h = FindWindowW(PCWSTR(CLASS.as_ptr()), PCWSTR(title.as_ptr()))
            .or_else(|_| if app.ends_with("Client") { FindWindowW(PCWSTR(VIEW_CLASS.as_ptr()), None) } else { Err(E_FAIL.into()) });
        if let Ok(h) = h {
            _ = AllowSetForegroundWindow(ASFW_ANY);
            _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Returns false if this process should exit: either another copy is running
/// (it is brought forward), or we were only asked to close it (`--quit`).
pub fn claim(app: &str) -> bool {
    let name = mutex_name(app);
    if flag("--quit") {
        post(app, WM_QUIT_APP);
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) } {
                Ok(h) => unsafe { _ = CloseHandle(h) },
                Err(_) => break,
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return false;
    }
    unsafe {
        // Deliberately never closed: it lives as long as the process.
        let h = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
        if h.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            if !flag("--tray") {
                post(app, WM_SHOW_APP);
            }
            return false;
        }
    }
    true
}

fn registered(app: &str) -> Option<String> {
    let name = wide(app);
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN, PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size))
            .is_ok()
            .then(|| from_wide(&buf))
    }
}

fn register(app: &str, on: bool) {
    let name = wide(app);
    unsafe {
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let v = wide(&format!("\"{}\" --tray", exe.display()));
            _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, PCWSTR(name.as_ptr()), REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2);
        } else {
            _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, PCWSTR(name.as_ptr()));
        }
    }
}

/// The program inside a Run entry such as `"C:\x\app.exe" --tray`.
fn program(entry: &str) -> &str {
    entry.strip_prefix('"').and_then(|e| e.split('"').next()).unwrap_or(entry)
}

/// On unless turned off in settings.
pub fn enabled(config: &Config) -> bool {
    config.number("autostart", 1) != 0
}

pub fn set(app: &str, config: &mut Config, on: bool) {
    config.set("autostart", on as u8);
    if !testing() {
        register(app, on);
    }
}

/// Call at launch. Registers this copy if none is, if the registered one has
/// been deleted or moved, or if this is the properly installed one.
pub fn refresh(app: &str, config: &mut Config) {
    if testing() || !enabled(config) {
        return;
    }
    let installed = std::env::current_exe().is_ok_and(|e| e.with_file_name("Uninstall.exe").exists());
    let stale = registered(app).is_none_or(|e| !std::path::Path::new(program(&e)).exists());
    if installed || stale {
        register(app, true);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_program_from_a_run_entry() {
        assert_eq!(super::program(r#""C:\a b\x.exe" --tray"#), r"C:\a b\x.exe");
        assert_eq!(super::program(r"C:\x.exe"), r"C:\x.exe");
    }
}
