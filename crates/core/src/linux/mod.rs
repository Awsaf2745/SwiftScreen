//! Everything the shared code needs from Linux, for desktops running on X11.
pub mod autostart;
pub mod keys;
pub mod sys;
pub mod ui;
pub mod wake;
pub mod x;
pub use swiftscreen_native as native;
