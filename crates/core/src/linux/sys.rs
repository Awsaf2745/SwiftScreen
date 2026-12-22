//! Clock, sleeping, thread priority and other small things from Linux.
use std::ffi::CStr;
use std::io::Write;
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

fn clock(id: libc::clockid_t) -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
}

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

/// Wakes one waiting thread; stays set until someone has waited for it.
#[derive(Default)]
pub struct Signal(Mutex<bool>, Condvar);

impl Signal {
    pub fn new() -> Option<Self> {
        Some(Self::default())
    }

    pub fn set(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_one();
    }

    /// False if `ms` passed without a signal.
    pub fn wait(&self, ms: u32) -> bool {
        let g = self.0.lock().unwrap();
        let (mut g, _) = self.1.wait_timeout_while(g, Duration::from_millis(ms as u64), |set| !*set).unwrap();
        std::mem::take(&mut *g)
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

/// Pairing secrets live here, so other users of this PC must not read it.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    _ = std::fs::remove_file(path); // the mode below only applies to new files
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

/// Large buffers absorb keyframe bursts that arrive faster than we are scheduled.
pub fn tune_udp(s: &UdpSocket) {
    let size = 4 << 20 as libc::c_int;
    for opt in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        unsafe { libc::setsockopt(s.as_raw_fd(), libc::SOL_SOCKET, opt, &size as *const libc::c_int as *const _, 4) };
    }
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
    let mut found = vec![];
    unsafe {
        let mut list = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return vec![];
        }
        let mut a = list as *const libc::ifaddrs;
        while let Some(i) = a.as_ref() {
            a = i.ifa_next;
            let up = libc::IFF_UP | libc::IFF_RUNNING;
            if i.ifa_addr.is_null() || i.ifa_flags as i32 & up != up || (*i.ifa_addr).sa_family as i32 != libc::AF_INET {
                continue;
            }
            let ip = Ipv4Addr::from(u32::from_be((*(i.ifa_addr as *const libc::sockaddr_in)).sin_addr.s_addr));
            let name = CStr::from_ptr(i.ifa_name).to_string_lossy();
            // Only real hardware has a device behind it.
            let physical = Path::new("/sys/class/net").join(&*name).join("device").exists();
            if !ip.is_loopback() {
                found.push((!(physical && routed.iter().any(|r| *r == *name)), !physical, ip.is_link_local(), ip));
            }
        }
        libc::freeifaddrs(list);
    }
    found.sort();
    found.into_iter().map(|f| f.3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_files_and_signals() {
        use std::os::unix::fs::PermissionsExt;
        let p = std::env::temp_dir().join(format!("swiftscreen-test-{}", std::process::id()));
        std::fs::write(&p, "old").unwrap();
        write_private(&p, "secret").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "secret");
        std::fs::remove_file(&p).unwrap();

        let s = Signal::new().unwrap();
        assert!(!s.wait(1));
        s.set();
        assert!(s.wait(0) && !s.wait(1));
    }
}
