//! Clock, sleeping, thread priority and other small things from Linux.
pub use crate::unix::sys::*;
use std::net::{Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Monotonic microseconds. Stands still while the PC sleeps.
pub fn now_us() -> u64 {
    clock(libc::CLOCK_MONOTONIC)
}

/// Total time this PC has spent asleep, in microseconds.
pub fn asleep_us() -> u64 {
    clock(libc::CLOCK_BOOTTIME).saturating_sub(now_us())
}

/// Sub-millisecond sleeps without spinning.
#[derive(Default)]
pub struct Sleeper;

impl Sleeper {
    pub fn new() -> Self {
        Self
    }

    pub fn sleep_us(&self, us: u64) {
        if us > 0 {
            // The default lets the kernel add 50 us; cheap to ask for less.
            unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1000 as libc::c_ulong) };
            std::thread::sleep(Duration::from_micros(us));
        }
    }
}

/// Raises the calling thread so short, latency-critical work is not delayed.
/// Quietly does nothing where ordinary users aren't allowed to.
pub fn boost_thread() {
    unsafe {
        let id = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, id, -10);
    }
}

/// The distribution and desktop, for the log.
pub fn about() -> String {
    let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = os.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux").trim_matches('"').to_owned();
    let var = |k| std::env::var(k).unwrap_or_else(|_| "unknown".into());
    format!("{name}, desktop {}, session {}", var("XDG_CURRENT_DESKTOP"), var("XDG_SESSION_TYPE"))
}

/// Opens a file in whatever the user has for it.
pub fn show_file(path: &Path) {
    use std::process::{Command, Stdio};
    let c = Command::new("xdg-open").arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut c) = c {
        std::thread::spawn(move || c.wait());
    }
}

pub fn computer_name() -> String {
    let s = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let s = s.trim();
    if s.is_empty() { "Linux PC".into() } else { s.into() }
}

fn config_home() -> Option<PathBuf> {
    let set = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    set.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

pub fn settings_dir() -> Option<PathBuf> {
    config_home().map(|d| d.join("SwiftScreen"))
}

pub fn autostart_dir() -> Option<PathBuf> {
    config_home().map(|d| d.join("autostart"))
}

/// Interfaces that lead to a router.
fn routed() -> Vec<String> {
    let t = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    t.lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (name, to) = (f.next()?, f.next()?);
            (to == "00000000").then(|| name.to_owned())
        })
        .collect()
}

/// This PC's IPv4 addresses, most useful first: real Ethernet and Wi-Fi
/// adapters with a router behind them, then VPNs and virtual switches.
pub fn local_addresses() -> Vec<Ipv4Addr> {
    let routed = routed();
    let rank = |(name, ip): (String, Ipv4Addr)| {
        // Only real hardware has a device behind it.
        let physical = Path::new("/sys/class/net").join(&name).join("device").exists();
        (!(physical && routed.contains(&name)), !physical, ip.is_link_local(), ip)
    };
    let mut found: Vec<_> = addresses().into_iter().map(rank).collect();
    found.sort();
    found.into_iter().map(|f| f.3).collect()
}

/// Being bound to an adapter's address is enough here to send through it.
pub fn stay_on(_: &UdpSocket, _: Ipv4Addr) {}
