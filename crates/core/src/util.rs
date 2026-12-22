//! Logging, command-line flags, and what each system provides differently.
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

pub use crate::os::sys::*;

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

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
