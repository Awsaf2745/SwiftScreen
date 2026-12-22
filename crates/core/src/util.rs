//! Clock, logging, precise sleeping and thread priority.
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::*;

static FREQ: OnceLock<i64> = OnceLock::new();
static LOG: OnceLock<Mutex<File>> = OnceLock::new();

fn freq() -> i64 {
    *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { _ = QueryPerformanceFrequency(&mut f) };
        f.max(1)
    })
}

pub fn qpc_to_us(ticks: i64) -> u64 {
    (ticks as i128 * 1_000_000 / freq() as i128) as u64
}

/// Monotonic microseconds (QPC based, so comparable with DXGI present times).
pub fn now_us() -> u64 {
    let mut t = 0;
    unsafe { _ = QueryPerformanceCounter(&mut t) };
    qpc_to_us(t)
}

pub fn init_log(path: &str) {
    if let Ok(f) = File::create(path) {
        _ = LOG.set(Mutex::new(f));
    }
}

pub fn log_line(s: &str) {
    if let Some(l) = LOG.get() {
        if let Ok(mut f) = l.lock() {
            _ = writeln!(f, "[{:>10.3}] {s}", (now_us() / 1000) as f64 / 1000.0);
        }
    }
}

#[macro_export]
macro_rules! log {
    ($($a:tt)*) => { $crate::util::log_line(&format!($($a)*)) };
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn from_wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::getrandom(&mut b).expect("system random source");
    b
}

/// Sub-millisecond sleeps without spinning or raising the global timer rate.
pub struct Sleeper(HANDLE);
unsafe impl Send for Sleeper {} // a timer handle has no thread affinity

impl Default for Sleeper {
    fn default() -> Self {
        Self::new()
    }
}

impl Sleeper {
    pub fn new() -> Self {
        let h = unsafe {
            CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
        };
        Self(h.unwrap_or_default())
    }

    pub fn sleep_us(&self, us: u64) {
        if us == 0 {
            return;
        }
        let due = -((us * 10) as i64);
        unsafe {
            if !self.0.is_invalid() && SetWaitableTimer(self.0, &due, 0, None, None, false).is_ok() {
                WaitForSingleObject(self.0, INFINITE);
            } else {
                std::thread::sleep(std::time::Duration::from_micros(us));
            }
        }
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { _ = windows::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

/// Raises the calling thread so short, latency-critical work is not delayed.
pub fn boost_thread() {
    unsafe { _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into())
}

/// `--name value` from the command line.
pub fn arg(name: &str) -> Option<String> {
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == name {
            return it.next();
        }
    }
    None
}

pub fn flag(name: &str) -> bool {
    std::env::args().skip(1).any(|a| a == name)
}

/// Keeps DLLs that Windows components load later from being picked up out of
/// the app's own folder. The linker flag in `.cargo/config.toml` covers the
/// ones loaded before `main`. Call this first.
pub fn system_dlls_only() {
    use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    // Direct3D pulls in dxgi.dll without our linker flag. Importing it ourselves
    // means the System32 copy is already loaded by then.
    std::hint::black_box(CreateDXGIFactory1::<IDXGIFactory1> as unsafe fn() -> _);
    unsafe { _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}
