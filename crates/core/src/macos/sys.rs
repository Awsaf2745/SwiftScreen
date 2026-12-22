//! Clock, sleeping, thread priority and other small things from macOS.
use super::native;
pub use crate::unix::sys::*;
use std::ffi::{CStr, CString};
use std::net::{Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Monotonic microseconds, on the clock that frames are stamped with. Stands
/// still while the Mac sleeps.
pub fn now_us() -> u64 {
    clock(libc::CLOCK_UPTIME_RAW)
}

/// Total time this Mac has spent asleep, in microseconds.
pub fn asleep_us() -> u64 {
    clock(libc::CLOCK_MONOTONIC_RAW).saturating_sub(now_us())
}

/// Short sleeps. Threads that were boosted wake up on time.
#[derive(Default)]
pub struct Sleeper;

impl Sleeper {
    pub fn new() -> Self {
        Self
    }

    pub fn sleep_us(&self, us: u64) {
        if us > 0 {
            std::thread::sleep(Duration::from_micros(us));
        }
    }
}

/// Raises the calling thread so short, latency-critical work is not delayed.
pub fn boost_thread() {
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0) };
}

fn sysctl(name: &CStr) -> String {
    let (mut b, mut n) = ([0u8; 128], 128);
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), b.as_mut_ptr() as _, &mut n, std::ptr::null_mut(), 0) };
    let s = CStr::from_bytes_until_nul(&b).ok().filter(|_| r == 0);
    s.map_or("unknown".into(), |s| s.to_string_lossy().into_owned())
}

/// The version of macOS and the kind of Mac, for the log.
pub fn about() -> String {
    format!("macOS {}, {}, {}", sysctl(c"kern.osproductversion"), sysctl(c"hw.model"), sysctl(c"machdep.cpu.brand_string"))
}

/// Opens a file in whatever the user has for it.
pub fn show_file(path: &Path) {
    native::open(&path.to_string_lossy());
}

pub fn computer_name() -> String {
    let s = native::computer_name();
    if s.is_empty() { "Mac".into() } else { s }
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute())
}

pub fn settings_dir() -> Option<PathBuf> {
    home().map(|h| h.join("Library/Application Support/SwiftScreen"))
}

/// This Mac's IPv4 addresses, most useful first: the one that leads out, then
/// other Ethernet and Wi-Fi adapters, then VPNs and virtual ones.
pub fn local_addresses() -> Vec<Ipv4Addr> {
    // Connecting sends nothing, it only picks the way. The address is one that
    // is set aside for examples.
    let main = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()));
    let main = main.ok().map(|a| a.ip());
    let rank = |(name, ip): (String, Ipv4Addr)| (Some(ip.into()) != main, !name.starts_with("en"), ip.is_link_local(), ip);
    let mut found: Vec<_> = addresses().into_iter().map(rank).collect();
    found.sort();
    found.into_iter().map(|f| f.3).collect()
}

/// Makes a socket send through the adapter that has this address, whatever the
/// Mac would otherwise prefer.
pub fn stay_on(s: &UdpSocket, ip: Ipv4Addr) {
    let Some((name, _)) = addresses().into_iter().find(|a| a.1 == ip) else { return };
    let index = CString::new(name).map_or(0, |n| unsafe { libc::if_nametoindex(n.as_ptr()) });
    if index != 0 {
        set_option(s, libc::IPPROTO_IP, libc::IP_BOUND_IF, index as _);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_and_names() {
        let (a, asleep) = (now_us(), asleep_us());
        Sleeper::new().sleep_us(3_000);
        assert!((3_000..500_000).contains(&(now_us() - a)));
        assert!(asleep_us().abs_diff(asleep) < 100_000);
        println!("{} is {}", computer_name(), about());
        assert!(!computer_name().is_empty() && !about().contains("unknown"));
    }
}
