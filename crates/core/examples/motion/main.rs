//! A window that keeps changing, for measuring: `motion [seconds] [desktop x]`.
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;
#[cfg(windows)]
#[path = "windows.rs"]
mod os;

#[allow(clippy::let_unit_value)]
fn main() {
    _ = os::main();
}
