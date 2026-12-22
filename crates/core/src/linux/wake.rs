//! One process-wide way to interrupt whichever window loop is waiting.
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::OnceLock;

static FD: OnceLock<RawFd> = OnceLock::new();
static TICK: AtomicBool = AtomicBool::new(false);
static SHOW: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);

pub fn fd() -> RawFd {
    *FD.get_or_init(|| unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })
}

/// Makes the current or next `poll` on `fd` return. Safe in a signal handler
/// once `fd` has been called.
pub fn ring() {
    let one = 1u64;
    unsafe { libc::write(fd(), &one as *const u64 as *const _, 8) };
}

pub fn drain() {
    let mut n = 0u64;
    unsafe { libc::read(fd(), &mut n as *mut u64 as *mut _, 8) };
}

pub fn tick() {
    TICK.store(true, SeqCst);
    ring();
}
pub fn show() {
    SHOW.store(true, SeqCst);
    ring();
}
pub fn quit() {
    QUIT.store(true, SeqCst);
    ring();
}
pub fn take_tick() -> bool {
    TICK.swap(false, SeqCst)
}
pub fn take_show() -> bool {
    SHOW.swap(false, SeqCst)
}
/// Stays set: once asked to quit, every later window should close as well.
pub fn quitting() -> bool {
    QUIT.load(SeqCst)
}

/// Waits for a file descriptor or a ring, whichever comes first.
pub fn wait(other: Option<RawFd>, ms: i32) {
    let mut p = [libc::pollfd { fd: fd(), events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: other.unwrap_or(-1), events: libc::POLLIN, revents: 0 }];
    unsafe { libc::poll(p.as_mut_ptr(), 2, ms) };
    if p[0].revents != 0 {
        drain();
    }
}

/// Signing out or Ctrl+C ends the app the same way as choosing Quit, so a
/// virtual screen is always taken down again.
pub fn quit_on_signals() {
    extern "C" fn on(_: libc::c_int) {
        quit();
    }
    fd();
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(s, on as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
}
