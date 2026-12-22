//! The main thread's one way to wait: for events, and for whoever wakes it.
pub use crate::unix::wake::*;
use super::native::{self, Event};
use std::sync::Once;

/// Ends the current or next `next`. For any thread.
pub fn ring() {
    native::ring();
}

/// Waits up to `ms`, or forever if that is negative. What concerns the whole app
/// is noted for `quitting` and `take_show`, everything else is returned.
pub fn next(ms: i32) -> Option<Event> {
    match native::next(ms)? {
        Event::Quit => quit(),
        Event::Show => show(),
        e => return Some(e),
    }
    None
}

/// Signing out or Ctrl+C ends the app the same way as choosing Quit, so a
/// virtual screen is always taken down again.
pub fn quit_on_signals() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        // Blocked here and in every thread to come, so that they all go to the
        // one that waits for them.
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        std::thread::spawn(move || {
            let mut s = 0;
            while libc::sigwait(&set, &mut s) == 0 {
                quit();
            }
        });
    });
}
