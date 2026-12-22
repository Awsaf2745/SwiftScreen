//! What other threads, other copies of the app and the system ask of the main
//! thread. It looks here whenever it is woken.
use crate::os::wake::ring;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

static TICK: AtomicBool = AtomicBool::new(false);
static SHOW: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);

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
