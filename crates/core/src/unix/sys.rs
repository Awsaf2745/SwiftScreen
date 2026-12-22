//! Small things that work the same on Linux and macOS.
use std::ffi::CStr;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// In microseconds.
pub(crate) fn clock(id: libc::clockid_t) -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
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

/// Pairing secrets live here, so other users of this PC must not read it.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    _ = std::fs::remove_file(path); // the mode below only applies to new files
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

pub(crate) fn set_option(s: &UdpSocket, level: libc::c_int, option: libc::c_int, value: libc::c_int) {
    unsafe { libc::setsockopt(s.as_raw_fd(), level, option, &value as *const libc::c_int as *const _, 4) };
}

/// Large buffers absorb keyframe bursts that arrive faster than we are scheduled.
pub fn tune_udp(s: &UdpSocket) {
    for option in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        set_option(s, libc::SOL_SOCKET, option, 4 << 20);
    }
}

/// Whether sending failed only because the adapter has too much waiting already.
/// macOS says so, where other systems let us wait.
pub fn queue_full(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENOBUFS)
}

/// Sends from that address of this PC.
pub(crate) fn send_as(s: &UdpSocket, from: Ipv4Addr, data: &[u8], to: SocketAddrV4) -> std::io::Result<usize> {
    let addr = |ip: Ipv4Addr| libc::in_addr { s_addr: u32::from(ip).to_be() };
    unsafe {
        let mut name: libc::sockaddr_in = std::mem::zeroed();
        name.sin_family = libc::AF_INET as _;
        name.sin_port = to.port().to_be();
        name.sin_addr = addr(*to.ip());
        let mut part = libc::iovec { iov_base: data.as_ptr() as *mut _, iov_len: data.len() };
        let mut space = [0u64; 8]; // more than enough, and aligned
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_name = &mut name as *mut _ as *mut _;
        m.msg_namelen = size_of_val(&name) as _;
        m.msg_iov = &mut part;
        m.msg_iovlen = 1;
        m.msg_control = space.as_mut_ptr() as *mut _;
        m.msg_controllen = libc::CMSG_SPACE(size_of::<libc::in_pktinfo>() as u32) as _;
        let c = libc::CMSG_FIRSTHDR(&m);
        (*c).cmsg_level = libc::IPPROTO_IP;
        (*c).cmsg_type = libc::IP_PKTINFO;
        (*c).cmsg_len = libc::CMSG_LEN(size_of::<libc::in_pktinfo>() as u32) as _;
        let info = libc::in_pktinfo { ipi_ifindex: 0, ipi_spec_dst: addr(from), ipi_addr: addr(Ipv4Addr::UNSPECIFIED) };
        (libc::CMSG_DATA(c) as *mut libc::in_pktinfo).write_unaligned(info);
        match libc::sendmsg(s.as_raw_fd(), &m, 0) {
            n if n >= 0 => Ok(n as usize),
            _ => Err(std::io::Error::last_os_error()),
        }
    }
}

/// The IPv4 addresses of all network adapters that are in use, with their names.
pub(crate) fn addresses() -> Vec<(String, Ipv4Addr)> {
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
            if !ip.is_loopback() {
                found.push((CStr::from_ptr(i.ifa_name).to_string_lossy().into_owned(), ip));
            }
        }
        libc::freeifaddrs(list);
    }
    found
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
