//! A window that keeps changing, for measuring: `motion [seconds] [desktop x]`.
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;
/// On a Mac, `installer/mac/try.swift` does this.
#[cfg(target_os = "macos")]
mod os {
    pub fn main() {}
}

#[allow(clippy::let_unit_value)]
fn main() {
    _ = os::main();
}
