//! Creates a real extra monitor through Parsec's signed Virtual Display Driver.
//! The driver removes the monitor by itself if this process stops pinging it,
//! so a crash can never leave a phantom screen behind.
use super::capture::{current_mode, monitors, primary_adapter_luid};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use swiftscreen_core::log;
use swiftscreen_core::util::wide;
use windows::core::{Error, Owned, Result, GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::IO::*;

const ADAPTER: GUID = GUID::from_u128(0x00b41627_04c4_429e_a26e_0265cf50c8fa);
const ADD: u32 = 0x0022e004;
const REMOVE: u32 = 0x0022a008;
const PING: u32 = 0x0022a00c;
const SET_GPU: u32 = 0x0022a014;
const MONITOR_ID: &str = "PSCCDD0";
const MODES_KEY: &str = r"SOFTWARE\Parsec\vdd";

struct Driver(Owned<HANDLE>);
unsafe impl Send for Driver {}
unsafe impl Sync for Driver {}

impl Driver {
    fn open() -> Result<Self> {
        unsafe {
            let flags = DIGCF_PRESENT | DIGCF_DEVICEINTERFACE;
            let set = Owned::new(SetupDiGetClassDevsW(Some(&ADAPTER), None, None, flags)?);
            let mut last = Error::from(ERROR_FILE_NOT_FOUND);
            for i in 0.. {
                let mut di = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
                if SetupDiEnumDeviceInterfaces(*set, None, &ADAPTER, i, &mut di).is_err() {
                    break;
                }
                let mut need = 0;
                _ = SetupDiGetDeviceInterfaceDetailW(*set, &di, None, 0, Some(&mut need), None);
                let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
                let d = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*d).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                SetupDiGetDeviceInterfaceDetailW(*set, &di, Some(d), need, None, None)?;
                match CreateFileW(
                    PCWSTR(&raw const (*d).DevicePath as *const u16),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
                    None,
                ) {
                    Ok(h) => return Ok(Self(Owned::new(h))),
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
    }

    fn call(&self, code: u32, data: &[u8]) -> Result<u32> {
        let mut input = [0u8; 32];
        input[..data.len()].copy_from_slice(data);
        let mut out = 0u32;
        unsafe {
            let event = Owned::new(CreateEventW(None, true, false, None)?);
            let mut ov = OVERLAPPED { hEvent: *event, ..Default::default() };
            let r = DeviceIoControl(*self.0, code, Some(input.as_ptr() as _), 32, Some(&mut out as *mut _ as _), 4, None, Some(&mut ov));
            if let Err(e) = r {
                if e.code() != ERROR_IO_PENDING.to_hresult() {
                    return Err(e);
                }
            }
            let mut n = 0;
            if let Err(e) = GetOverlappedResultEx(*self.0, &ov, &mut n, 5000, false) {
                // The kernel still owns `ov` and the buffers until this finishes.
                _ = CancelIoEx(*self.0, Some(&ov));
                _ = GetOverlappedResult(*self.0, &ov, &mut n, true);
                return Err(e);
            }
        }
        Ok(out)
    }
}

pub fn installed() -> bool {
    Driver::open().is_ok()
}

pub struct VirtualDisplay {
    driver: Arc<Driver>,
    index: u32,
    stop: Arc<AtomicBool>,
    pinger: Option<std::thread::JoinHandle<()>>,
    pub device: String,
}

impl VirtualDisplay {
    /// Plugs in a monitor and switches it to the closest mode to the request.
    pub fn create(width: u32, height: u32, hz: u32) -> std::result::Result<Self, String> {
        let driver = Arc::new(Driver::open().map_err(|e| {
            log!("driver: {e}");
            "The host needs the Virtual Display Driver to add a screen. Its window shows how to get it.".to_string()
        })?);
        if let Some(l) = primary_adapter_luid() {
            let mut b = [0u8; 9];
            b[1..5].copy_from_slice(&l.LowPart.to_le_bytes());
            b[5..9].copy_from_slice(&l.HighPart.to_le_bytes());
            _ = driver.call(SET_GPU, &b); // only newer drivers know this one
        }
        let ours = |m: &super::capture::Monitor| m.hardware.contains(MONITOR_ID);
        let before: Vec<String> = monitors().into_iter().filter(ours).map(|m| m.device).collect();
        let index = driver.call(ADD, &[]).map_err(|e| format!("The driver refused to add a display ({e})."))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (d, s) = (driver.clone(), stop.clone());
        let pinger = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                _ = d.call(PING, &[]);
                std::thread::sleep(Duration::from_millis(90));
            }
        });
        let mut me = Self { driver, index, stop, pinger: Some(pinger), device: String::new() };
        let start = Instant::now();
        let mut extended = false;
        while start.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(Duration::from_millis(100));
            let Some(m) = monitors().into_iter().find(|m| ours(m) && !before.contains(&m.device)) else { continue };
            if m.attached {
                me.device = m.device;
                let got = set_mode(&me.device, width, height, hz);
                log!("virtual display {} asked {width}x{height}@{hz}, got {got:?}", me.device);
                return Ok(me);
            }
            if !extended && start.elapsed() > Duration::from_millis(800) {
                extended = true;
                let r = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND) };
                log!("extend desktop: {r}");
            }
        }
        Err("Windows didn't bring up the new display.".into())
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.pinger.take() {
            _ = t.join();
        }
        // The driver wants the index as a big-endian u16.
        _ = self.driver.call(REMOVE, &(self.index as u16).to_be_bytes());
        _ = self.driver.call(PING, &[]);
    }
}

/// True if frames at `have` Hz can be thinned to `want` Hz with even spacing.
pub fn even(want: u32, have: u32) -> bool {
    have.abs_diff(want) <= 1 || have % want.max(1) == 0
}

/// Lower is better: size first, then refresh rate. An exact multiple beats a
/// nearer rate, because 240 to 120 is smooth while 144 to 120 stutters.
fn mismatch(want: (u32, u32, u32), have: (u32, u32, u32)) -> u64 {
    let (w, h) = (have.0 as f64 / want.0 as f64, have.1 as f64 / want.1 as f64);
    // Black bars are worse than a picture that is made a little larger or smaller.
    let size = ((1.0 - w.min(h) / w.max(h)) * 4.0 + w.max(h).ln().abs()) * 1e6;
    let gap = want.2.abs_diff(have.2) as u64;
    let hz = match () {
        _ if gap <= 1 => gap,
        _ if even(want.2, have.2) => 10 + gap,
        _ if have.2 > want.2 => 1_000 + gap,
        _ => 2_000 + gap,
    };
    size as u64 * 100_000 + hz
}

fn set_mode(device: &str, w: u32, h: u32, hz: u32) -> Option<(u32, u32, u32)> {
    let name = wide(device);
    let name = PCWSTR(name.as_ptr());
    let mut best: Option<(u64, DEVMODEW)> = None;
    for i in 0.. {
        let mut d = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !unsafe { EnumDisplaySettingsW(name, ENUM_DISPLAY_SETTINGS_MODE(i), &mut d) }.as_bool() {
            break;
        }
        let s = mismatch((w, h, hz), (d.dmPelsWidth, d.dmPelsHeight, d.dmDisplayFrequency));
        if best.as_ref().is_none_or(|b| s < b.0) {
            best = Some((s, d));
        }
    }
    let mut d = best?.1;
    d.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    let r = unsafe { ChangeDisplaySettingsExW(name, Some(&d), None, CDS_UPDATEREGISTRY, None) };
    if r != DISP_CHANGE_SUCCESSFUL {
        log!("mode change failed: {r:?}");
    }
    current_mode(device).map(|d| (d.dmPelsWidth, d.dmPelsHeight, d.dmDisplayFrequency))
}

/// Runs elevated: registers a custom mode with the driver and restarts it.
pub fn install_mode(w: u32, h: u32, hz: u32) -> Result<()> {
    unsafe {
        let read = |slot: u32, name: &str| -> Option<u32> {
            let (k, n) = (wide(&format!(r"{MODES_KEY}\{slot}")), wide(name));
            let (mut v, mut size) = (0u32, 4u32);
            RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut size))
                .is_ok()
                .then_some(v)
        };
        let mode = |s| Some((read(s, "width")?, read(s, "height")?, read(s, "hz")?));
        // Reuse a matching slot, else the first free one, else the last.
        let slot = (0..5).find(|&s| mode(s) == Some((w, h, hz))).or_else(|| (0..5).find(|&s| mode(s).is_none())).unwrap_or(4);
        let k = wide(&format!(r"{MODES_KEY}\{slot}"));
        for (name, v) in [("width", w), ("height", h), ("hz", hz)] {
            let n = wide(name);
            RegSetKeyValueW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), REG_DWORD.0, Some(&v as *const _ as _), 4).ok()?;
        }
        restart_adapter()
    }
}

unsafe fn restart_adapter() -> Result<()> {
    let set = Owned::new(SetupDiGetClassDevsW(Some(&ADAPTER), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)?);
    let mut dev = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
    SetupDiEnumDeviceInfo(*set, 0, &mut dev)?;
    let p = SP_PROPCHANGE_PARAMS {
        ClassInstallHeader: SP_CLASSINSTALL_HEADER {
            cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as u32,
            InstallFunction: DIF_PROPERTYCHANGE,
        },
        StateChange: DICS_PROPCHANGE,
        Scope: DICS_FLAG_CONFIGSPECIFIC,
        HwProfile: 0,
    };
    SetupDiSetClassInstallParamsW(*set, Some(&dev), Some(&p.ClassInstallHeader), size_of_val(&p) as u32)?;
    SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, *set, Some(&dev))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds a monitor for a moment, on a PC with the driver:
    /// `cargo test -p swiftscreen-host adds_a_screen -- --ignored`
    #[test]
    #[ignore]
    fn adds_a_screen() {
        let count = || monitors().iter().filter(|m| m.attached).count();
        let before = count();
        let v = VirtualDisplay::create(1920, 1080, 60).unwrap();
        let mode = current_mode(&v.device).unwrap();
        assert_eq!((mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency), (1920, 1080, 60));
        assert_eq!(count(), before + 1);
        drop(v);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(count(), before);
    }

    #[test]
    fn prefers_exact_then_multiple_then_faster_then_slower() {
        let want = (1920, 1080, 120);
        let pick = |v: &[(u32, u32, u32)]| *v.iter().min_by_key(|m| mismatch(want, **m)).unwrap();
        assert_eq!(pick(&[(1920, 1080, 60), (1920, 1080, 120), (1920, 1080, 144)]).2, 120);
        assert_eq!(pick(&[(1920, 1080, 60), (1920, 1080, 144), (1920, 1080, 240)]).2, 240);
        assert_eq!(pick(&[(1920, 1080, 60), (1920, 1080, 144)]).2, 144);
        assert_eq!(pick(&[(1920, 1080, 60), (1280, 720, 120)]), (1920, 1080, 60));
    }

    #[test]
    fn prefers_the_right_shape() {
        let all = [(3840, 2160), (3240, 2160), (3200, 1800), (3000, 2000), (2880, 1800), (2560, 1600), (2560, 1440), (1920, 1200), (1920, 1080), (1366, 768)];
        let pick = |w, h| all.into_iter().min_by_key(|m| mismatch((w, h, 60), (m.0, m.1, 60))).unwrap();
        assert_eq!(pick(3024, 1890), (2880, 1800)); // a MacBook, below the camera
        assert_eq!(pick(3420, 2148), (2880, 1800));
        assert_eq!(pick(2560, 1440), (2560, 1440));
        assert_eq!(pick(1360, 768), (1366, 768));
    }
}
