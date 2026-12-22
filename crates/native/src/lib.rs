//! Thin safe layers over what each system brings: FFmpeg, EGL and Cairo on
//! Linux, Apple's own frameworks on the Mac. Empty on Windows.
#[cfg(unix)]
mod ffi;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(unix)]
mod paint;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(unix)]
pub use paint::{text_image, Canvas};
