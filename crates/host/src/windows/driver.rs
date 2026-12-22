//! Installs Parsec's Virtual Display Driver, which lets Windows have a monitor
//! that isn't there. Parsec doesn't let others pass it on, so it comes straight
//! from Parsec's server and is run only if it is exactly the file we know.
use super::vdd::installed;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::time::{Duration, Instant};
use swiftscreen_core::config::{hex, unhex};
use swiftscreen_core::crypto::sha256;
use swiftscreen_core::log;
use swiftscreen_core::util::{random, wide, windows_build};
use windows::core::{w, Error, Result, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, ERROR_CANCELLED, HWND, WAIT_OBJECT_0};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const SERVER: PCWSTR = w!("builds.parsec.app");
const PATH: PCWSTR = w!("/vdd/parsec-vdd-0.45.0.0.exe");
const SHA256: &str = "e23332448fdaf5aa017cb308db5ef6855fac526a7ded05d80c039404126d5362";
const MOST: usize = 8 << 20;
/// Windows 10 21H2, the oldest that this version of the driver is for.
const OLDEST: u32 = 19044;

struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { _ = WinHttpCloseHandle(self.0) };
    }
}

fn open(h: *mut core::ffi::c_void) -> Result<Handle> {
    if h.is_null() { Err(Error::from_thread()) } else { Ok(Handle(h)) }
}

fn download() -> Result<Vec<u8>> {
    unsafe {
        let s = open(WinHttpOpen(w!("Mozilla/5.0"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(s.0, 10_000, 10_000, 15_000, 30_000)?;
        let c = open(WinHttpConnect(s.0, SERVER, INTERNET_DEFAULT_HTTPS_PORT as u16, 0))?;
        let r = open(WinHttpOpenRequest(c.0, w!("GET"), PATH, None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(r.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut())?;
        let (mut code, mut n) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        WinHttpQueryHeaders(r.0, what, None, Some(&mut code as *mut _ as _), &mut n, std::ptr::null_mut())?;
        if code != 200 {
            log!("driver download: status {code}");
            return Err(E_FAIL.into());
        }
        let (mut all, mut part) = (vec![], vec![0u8; 64 << 10]);
        loop {
            let mut got = 0;
            WinHttpReadData(r.0, part.as_mut_ptr() as _, part.len() as u32, &mut got)?;
            if got == 0 {
                return Ok(all);
            }
            all.extend_from_slice(&part[..got as usize]);
            if all.len() > MOST {
                return Err(E_FAIL.into());
            }
        }
    }
}

/// Runs a program as administrator and waits for it. `window` is who asks.
fn run_as_admin(program: &str, args: &str, window: isize) -> Result<u32> {
    let (f, a) = (wide(program), wide(args));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND(window as _),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(f.as_ptr()),
        lpParameters: PCWSTR(a.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut i)?;
        let done = WaitForSingleObject(i.hProcess, 180_000) == WAIT_OBJECT_0;
        let mut code = u32::MAX;
        if done {
            _ = GetExitCodeProcess(i.hProcess, &mut code);
        }
        _ = CloseHandle(i.hProcess);
        Ok(code)
    }
}

/// Does nothing if the driver is there already. Takes up to a few minutes.
pub fn install_driver(window: isize) -> std::result::Result<(), String> {
    if installed() {
        return Ok(());
    }
    if windows_build() < OLDEST {
        return Err("The Virtual Display Driver needs Windows 10 version 21H2 or newer. Sharing an existing monitor works without it.".into());
    }
    log!("downloading the display driver");
    let data = download().map_err(|e| {
        log!("driver download: {e}");
        "Couldn't download the driver from Parsec. Check this PC's internet connection and try again.".to_string()
    })?;
    // In a folder of its own, where nothing else can wait to be loaded with it.
    let dir = std::env::temp_dir().join(format!("swiftscreen-{}", hex(&random::<8>())));
    let r = check_and_run(&dir, &data, window);
    _ = std::fs::remove_dir_all(&dir);
    r?;
    let start = Instant::now();
    while !installed() {
        if start.elapsed() > Duration::from_secs(20) {
            return Err("The driver was installed, but Windows hasn't started it. Restart this PC.".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    log!("display driver installed");
    Ok(())
}

fn check_and_run(dir: &std::path::Path, data: &[u8], window: isize) -> std::result::Result<(), String> {
    let file = dir.join("parsec-vdd-0.45.0.0.exe");
    let write = || -> std::io::Result<(File, Vec<u8>)> {
        std::fs::create_dir(dir)?;
        std::fs::write(&file, data)?;
        // While this is open, nobody can swap the file for another.
        let mut f = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&file)?;
        let mut again = vec![];
        f.read_to_end(&mut again)?;
        Ok((f, again))
    };
    let (keep, on_disk) = write().map_err(|e| format!("Couldn't save the driver's installer ({e})."))?;
    if Some(sha256(&on_disk)) != unhex(SHA256) {
        log!("driver download: {} bytes with an unknown checksum {}", on_disk.len(), hex(&sha256(&on_disk)));
        return Err("Parsec's server sent something other than the expected driver, so it wasn't installed.".into());
    }
    let r = run_as_admin(&file.to_string_lossy(), "/S", window);
    drop(keep);
    match r {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!("The driver's installer failed (code {code}).")),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {
            Err("The driver wasn't installed, because Windows didn't get your permission.".into())
        }
        Err(e) => Err(format!("Couldn't start the driver's installer ({e}).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the internet: `cargo test -p swiftscreen-host parsec -- --ignored`
    #[test]
    #[ignore]
    fn parsec_still_has_the_file_we_know() {
        assert_eq!(hex(&sha256(&download().unwrap())), SHA256);
    }
}
