//! Logging, command-line flags, and what each system provides differently.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub use crate::os::sys::*;

/// Answers from the address that the other side has called. If this PC has two
/// ways into the network, the system might pick the other one, and a firewall
/// over there would drop what comes from where it hasn't called.
pub fn send_from(s: &UdpSocket, from: Option<IpAddr>, data: &[u8], to: SocketAddr) -> std::io::Result<usize> {
    if let (Some(IpAddr::V4(from)), SocketAddr::V4(to)) = (from, to) {
        match send_as(s, from, data, to) {
            Err(e) if !queue_full(&e) => {} // the address may be gone
            r => return r,
        }
    }
    s.send_to(data, to)
}

struct Log {
    path: PathBuf,
    file: File,
    /// Bytes until the file is put aside and a new one started.
    room: usize,
    all: bool,
}

const LOG_SIZE: usize = 300_000;
static LOG: OnceLock<Mutex<Log>> = OnceLock::new();

/// Starts the log: in full in the file named after `--log`, or else a short one
/// beside the settings, so there is something to go by when things go wrong.
pub fn start_log(kind: &str) {
    let (all, path) = match arg("--log") {
        Some(p) => (true, PathBuf::from(p)),
        None => (false, crate::config::folder().join(format!("{kind}.log"))),
    };
    let size = std::fs::metadata(&path).map_or(0, |m| m.len() as usize);
    let file = if all { File::create(&path) } else { OpenOptions::new().create(true).append(true).open(&path) };
    if let Ok(file) = file {
        let room = if all { usize::MAX } else { LOG_SIZE.saturating_sub(size) };
        _ = LOG.set(Mutex::new(Log { path, file, room, all }));
        log_line(&format!("---- SwiftScreen {kind} {} on {}, {}", env!("CARGO_PKG_VERSION"), about(), date()));
    }
}

/// Whether to log things that happen all the time.
pub fn log_all() -> bool {
    LOG.get().is_some_and(|l| l.lock().is_ok_and(|l| l.all))
}

pub fn log_path() -> Option<PathBuf> {
    LOG.get()?.lock().ok().map(|l| l.path.clone())
}

pub fn log_line(s: &str) {
    let Some(Ok(mut l)) = LOG.get().map(|l| l.lock()) else { return };
    let line = format!("[{:>10.3}] {s}\n", (now_us() / 1000) as f64 / 1000.0);
    if l.room < line.len() {
        if let Ok(f) = put_aside(&l.path) {
            l.file = f;
        }
        l.room = LOG_SIZE;
    }
    l.room = l.room.saturating_sub(line.len());
    _ = l.file.write_all(line.as_bytes());
}

/// Copies, because Windows doesn't rename files that are open.
fn put_aside(path: &Path) -> std::io::Result<File> {
    std::fs::copy(path, path.with_extension("old.log"))?;
    File::create(path)
}

#[macro_export]
macro_rules! log {
    ($($a:tt)*) => { $crate::util::log_line(&format!($($a)*)) };
}

/// Now, as "2026-01-31 23:59:59 UTC".
fn date() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = civil(s / 86400);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", s / 3600 % 24, s / 60 % 60, s % 60)
}

/// Days since 1970 as year, month and day. Counts in years that start in
/// March, so that a leap day comes last.
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as u64, m, doy - (153 * mp + 2) / 5 + 1)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::getrandom(&mut b).expect("system random source");
    b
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_from_the_address_that_was_called() {
        let (here, there) = (UdpSocket::bind("0.0.0.0:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
        let usual: IpAddr = [127, 0, 0, 1].into();
        // Another address of this PC that can reach the usual one, if there is any.
        let other = match () {
            _ if cfg!(target_os = "linux") => [127, 0, 0, 2].into(),
            _ if cfg!(target_os = "macos") => local_addresses().first().map_or(usual, |a| (*a).into()),
            _ => usual,
        };
        there.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let SocketAddr::V4(to) = there.local_addr().unwrap() else { panic!() };
        assert!(send_as(&here, [127, 0, 0, 1].into(), b"hello", to).is_ok());
        _ = there.recv_from(&mut [0; 9]);
        let mut cases = vec![(Some(other), other), (None, usual)];
        // An address that isn't ours. macOS wouldn't mind.
        if !cfg!(target_os = "macos") {
            assert!(send_as(&here, [203, 0, 113, 7].into(), b"hello", to).is_err());
            cases.push((Some([203, 0, 113, 7].into()), usual));
        }
        for (from, want) in cases {
            assert_eq!(send_from(&here, from, b"hello", there.local_addr().unwrap()).unwrap(), 5);
            let mut b = [0; 9];
            let (n, sender) = there.recv_from(&mut b).unwrap();
            assert_eq!((&b[..n], sender.ip(), sender.port()), (&b"hello"[..], want, here.local_addr().unwrap().port()));
        }
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_782), (2024, 2, 29));
        assert_eq!(civil(20_810), (2026, 12, 23));
    }
}
