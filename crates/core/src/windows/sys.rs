//! Clock, sleeping, thread priority and other small things from Windows.
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::path::PathBuf;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Networking::WinSock::{setsockopt, SOCKET, SOL_SOCKET, SO_RCVBUF, SO_SNDBUF, WSAENOBUFS};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::*;

static FREQ: OnceLock<i64> = OnceLock::new();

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

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn from_wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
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
            unsafe { _ = CloseHandle(self.0) };
        }
    }
}

/// Wakes one waiting thread; stays set until someone has waited for it.
pub struct Signal(HANDLE);
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new() -> Option<Self> {
        unsafe { CreateEventW(None, false, false, None) }.ok().map(Self)
    }

    pub fn set(&self) {
        unsafe { _ = SetEvent(self.0) };
    }

    /// False if `ms` passed without a signal.
    pub fn wait(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        unsafe { _ = CloseHandle(self.0) };
    }
}

/// Raises the calling thread so short, latency-critical work is not delayed.
pub fn boost_thread() {
    unsafe { _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

fn version(name: PCWSTR) -> Option<String> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let (mut buf, key) = ([0u16; 64], w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"));
    let mut size = size_of_val(&buf) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) };
    r.is_ok().then(|| from_wide(&buf))
}

/// Such as 19045 for Windows 10 22H2.
pub fn windows_build() -> u32 {
    version(w!("CurrentBuild")).and_then(|b| b.parse().ok()).unwrap_or(0)
}

/// The version of Windows, for the log.
pub fn about() -> String {
    format!("Windows {} build {}", version(w!("DisplayVersion")).unwrap_or_default(), windows_build())
}

/// Opens a file in whatever the user has for it.
pub fn show_file(path: &std::path::Path) {
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let p = wide(&path.to_string_lossy());
    unsafe { ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), None, None, SW_SHOWNORMAL) };
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into())
}

pub fn settings_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("SwiftScreen"))
}

/// The settings folder is already private to the user on Windows.
pub fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

/// Large buffers absorb keyframe bursts that arrive faster than we are scheduled.
pub fn tune_udp(s: &UdpSocket) {
    let size = (4i32 << 20).to_ne_bytes();
    for opt in [SO_RCVBUF, SO_SNDBUF] {
        unsafe { setsockopt(SOCKET(s.as_raw_socket() as usize), SOL_SOCKET, opt, Some(&size)) };
    }
}

/// Whether sending failed only because the adapter has too much waiting already.
pub fn queue_full(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(WSAENOBUFS.0)
}

/// Sends from that address of this PC.
pub(crate) fn send_as(s: &UdpSocket, from: Ipv4Addr, data: &[u8], to: SocketAddrV4) -> std::io::Result<usize> {
    use windows::core::PSTR;
    use windows::Win32::Networking::WinSock::{WSASendMsg, AF_INET, IN_PKTINFO, IPPROTO_IP, IP_PKTINFO, SOCKADDR_IN, WSABUF, WSAMSG};
    /// A WSACMSGHDR with what belongs to it.
    #[repr(C)]
    struct Extra {
        len: usize,
        level: i32,
        kind: i32,
        info: IN_PKTINFO,
    }
    let info = IN_PKTINFO { ipi_addr: from.into(), ipi_ifindex: 0 };
    let mut extra = Extra { len: size_of::<Extra>(), level: IPPROTO_IP.0, kind: IP_PKTINFO, info };
    let mut name = SOCKADDR_IN { sin_family: AF_INET, sin_port: to.port().to_be(), sin_addr: (*to.ip()).into(), ..Default::default() };
    let mut part = WSABUF { len: data.len() as u32, buf: PSTR(data.as_ptr() as *mut _) };
    let m = WSAMSG {
        name: &mut name as *mut _ as *mut _,
        namelen: size_of::<SOCKADDR_IN>() as i32,
        lpBuffers: &mut part,
        dwBufferCount: 1,
        Control: WSABUF { len: size_of::<Extra>() as u32, buf: PSTR(&mut extra as *mut _ as *mut _) },
        dwFlags: 0,
    };
    let mut sent = 0;
    match unsafe { WSASendMsg(SOCKET(s.as_raw_socket() as usize), &m, 0, Some(&mut sent), None, None) } {
        0 => Ok(sent as usize),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Being bound to an adapter's address is enough here to send through it.
pub fn stay_on(_: &UdpSocket, _: Ipv4Addr) {}

/// This PC's IPv4 addresses, most useful first: real Ethernet and Wi-Fi
/// adapters with a router behind them, then VPNs and virtual switches.
pub fn local_addresses() -> Vec<Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 32 * 1024u32;
    let mut buf: Vec<u64> = vec![];
    for _ in 0..3 {
        buf.resize(size as usize / 8 + 1, 0);
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        match unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(first), &mut size) } {
            0 => {}
            111 => continue, // ERROR_BUFFER_OVERFLOW: `size` now says how much
            _ => return vec![],
        }
        let mut found = vec![];
        let mut a = first as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(ad) = unsafe { a.as_ref() } {
            a = ad.Next;
            if ad.OperStatus != IfOperStatusUp {
                continue;
            }
            let physical = matches!(ad.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211);
            let routed = !ad.FirstGatewayAddress.is_null();
            let mut u = ad.FirstUnicastAddress as *const IP_ADAPTER_UNICAST_ADDRESS_LH;
            while let Some(un) = unsafe { u.as_ref() } {
                u = un.Next;
                let sa = un.Address.lpSockaddr as *const SOCKADDR_IN;
                let ip = Ipv4Addr::from(u32::from_be(unsafe { (*sa).sin_addr.S_un.S_addr }));
                if !ip.is_loopback() {
                    found.push((!(physical && routed), !physical, ip.is_link_local(), ip));
                }
            }
        }
        found.sort();
        return found.into_iter().map(|f| f.3).collect();
    }
    vec![]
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
