//! Plays the client's mouse and keyboard on this PC, through the XTEST extension.
use std::collections::HashSet;
use std::sync::OnceLock;
use swiftscreen_core::geom::Rect;
use swiftscreen_core::os::keys::to_code;
use swiftscreen_core::os::x::X;
use swiftscreen_core::wire::Control;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;

#[derive(Default)]
pub struct Injector {
    keys: HashSet<u8>,
    buttons: HashSet<u8>,
    /// Wheel movement too small for a click so far: vertical, horizontal.
    wheel: [i32; 2],
}

fn send(events: &[(u8, u8, i32, i32)]) {
    static SHARED: OnceLock<Option<X>> = OnceLock::new();
    let Some(x) = SHARED.get_or_init(|| X::open().ok()) else { return };
    for &(kind, detail, px, py) in events {
        _ = x.c.xtest_fake_input(kind, detail, 0, x.root, px as i16, py as i16, 0);
    }
    _ = x.c.flush();
}

fn at(r: Rect, x: u16, y: u16) -> (i32, i32) {
    let f = |v: u16, lo: i32, hi: i32| lo + ((v as i64 * (hi - lo - 1).max(0) as i64 + 32767) / 65535) as i32;
    (f(x, r.left, r.right), f(y, r.top, r.bottom))
}

fn number(button: u8) -> Option<u8> {
    [1, 3, 2, 8, 9].get(button as usize).copied()
}

impl Injector {
    pub fn move_to(r: Rect, x: u16, y: u16) {
        let (x, y) = at(r, x, y);
        send(&[(MOTION_NOTIFY_EVENT, 0, x, y)]);
    }

    pub fn apply(&mut self, r: Rect, m: &Control) {
        match *m {
            Control::Key { scan, extended, down } => {
                let Some(code) = to_code(scan, extended) else { return };
                // The X server repeats held keys itself.
                let changed = if down { self.keys.insert(code) } else { self.keys.remove(&code) };
                if changed {
                    send(&[(if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT }, code, 0, 0)]);
                }
            }
            Control::Button { button, down, x, y } => {
                let Some(n) = number(button) else { return };
                if down {
                    self.buttons.insert(n);
                } else {
                    self.buttons.remove(&n);
                }
                let (x, y) = at(r, x, y);
                send(&[(MOTION_NOTIFY_EVENT, 0, x, y), (if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT }, n, 0, 0)]);
            }
            Control::Wheel { delta, horizontal } => {
                for n in clicks(&mut self.wheel[horizontal as usize], delta, horizontal) {
                    send(&[(BUTTON_PRESS_EVENT, n, 0, 0), (BUTTON_RELEASE_EVENT, n, 0, 0)]);
                }
            }
            _ => {}
        }
    }
}

/// X11 scrolls by pressing buttons 4 to 7, once per notch of 120.
fn clicks(rest: &mut i32, delta: i16, horizontal: bool) -> Vec<u8> {
    if *rest != 0 && (*rest > 0) != (delta > 0) {
        *rest = 0; // turned around
    }
    *rest += delta as i32;
    let n = (*rest / 120).abs().min(20);
    *rest %= 120;
    let button = match (horizontal, delta > 0) {
        (false, true) => 4,
        (false, false) => 5,
        (true, false) => 6,
        (true, true) => 7,
    };
    vec![button; n as usize]
}

/// Nothing stays held down if the connection drops mid-press.
impl Drop for Injector {
    fn drop(&mut self) {
        let keys = self.keys.drain().map(|k| (KEY_RELEASE_EVENT, k, 0, 0));
        let all: Vec<_> = keys.chain(self.buttons.drain().map(|b| (BUTTON_RELEASE_EVENT, b, 0, 0))).collect();
        send(&all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_and_wheel() {
        let r = Rect { left: -1920, top: 100, right: 0, bottom: 1180 };
        assert_eq!((at(r, 0, 0), at(r, 65535, 65535)), ((-1920, 100), (-1, 1179)));
        // Every pixel comes back exactly from the client's 0..=65535 scale.
        for px in 0..1920i64 {
            let v = (px * 65535 / 1919) as u16;
            assert!((at(r, v, 0).0 as i64 + 1920 - px).abs() <= 0, "{px}");
        }
        let mut rest = 0;
        assert_eq!(clicks(&mut rest, 120, false), [4]);
        assert_eq!(clicks(&mut rest, 60, false), [0u8; 0]);
        assert_eq!(clicks(&mut rest, 60, false), [4]);
        assert_eq!(clicks(&mut rest, -240, false), [5, 5]);
        assert_eq!((clicks(&mut rest, 120, true), clicks(&mut rest, -120, true)), (vec![7], vec![6]));
    }
}
