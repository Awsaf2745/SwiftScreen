//! Plays the client's mouse and keyboard on this Mac.
use std::sync::Mutex;
use std::time::{Duration, Instant};
use swiftscreen_core::geom::Rect;
use swiftscreen_core::os::keys::to_code;
use swiftscreen_core::os::native::input::{self, Mouse};
use swiftscreen_core::os::native::pointer;
use swiftscreen_core::wire::Control;

/// What is held down, and the like. One for all, as movement comes in on
/// another thread than the rest.
struct State {
    keys: Vec<u16>,
    buttons: Vec<u8>,
    clicks: Clicks,
    /// Scrolling too small for a point so far: vertical, horizontal.
    wheel: [i32; 2],
}

static STATE: Mutex<State> = Mutex::new(State { keys: vec![], buttons: vec![], clicks: Clicks { count: 0, last: None }, wheel: [0; 2] });

/// Tells double clicks from single ones, which the Mac leaves to us.
struct Clicks {
    count: i32,
    last: Option<(u8, Instant, (f64, f64))>,
}

impl Clicks {
    fn press(&mut self, button: u8, at: (f64, f64), now: Instant, soon: Duration) -> i32 {
        let again = self.last.is_some_and(|(b, t, p)| b == button && now - t <= soon && (p.0 - at.0).abs() < 5.0 && (p.1 - at.1).abs() < 5.0);
        self.count = if again { self.count + 1 } else { 1 };
        self.last = Some((button, now, at));
        self.count
    }
}

/// Every event says which modifier keys are down: once for the kind of key, and
/// once for the very one.
fn modifier(code: u16) -> u64 {
    match code {
        0x38 => 0x02_0002, // Shift, left and right
        0x3c => 0x02_0004,
        0x3b => 0x04_0001, // Control
        0x3e => 0x04_2000,
        0x3a => 0x08_0020, // Option
        0x3d => 0x08_0040,
        0x37 => 0x10_0008, // Command
        0x36 => 0x10_0010,
        _ => 0,
    }
}
const CAPS_LOCK: u16 = 0x39;
const CAPS_LOCK_ON: u64 = 0x01_0000;

/// The keys for sound and playback, which the Mac numbers separately.
fn media(scan: u16, extended: bool) -> Option<u8> {
    Some(match (scan, extended) {
        (0x30, true) => 0, // louder
        (0x2e, true) => 1,
        (0x20, true) => 7, // mute
        (0x22, true) => 16, // play or pause
        (0x19, true) => 17, // next
        (0x10, true) => 18,
        _ => return None,
    })
}

/// From the middle of the first point to the middle of the last.
fn at(r: Rect, x: u16, y: u16) -> (f64, f64) {
    let f = |v: u16, lo: i32, hi: i32| lo as f64 + 0.5 + v as f64 / 65535.0 * (hi - lo - 1).max(0) as f64;
    (f(x, r.left, r.right), f(y, r.top, r.bottom))
}

/// In points: 48 for a notch of 120, which is also what the client on a Mac
/// makes of a trackpad's points.
fn points(rest: &mut i32, delta: i16) -> i32 {
    *rest += delta as i32 * 48;
    let n = *rest / 120;
    *rest %= 120;
    n
}

impl State {
    fn flags(&self) -> u64 {
        let caps = if input::caps_lock() { CAPS_LOCK_ON } else { 0 };
        self.keys.iter().fold(caps, |f, k| f | modifier(*k))
    }

    fn go(&self, to: (f64, f64)) {
        let from = pointer();
        let by = (to.0 - from.0, to.1 - from.1);
        if by.0.abs() + by.1.abs() < 0.01 {
            return;
        }
        let (what, button) = self.buttons.first().map_or((Mouse::Moved, 0), |b| (Mouse::Dragged, *b));
        input::mouse(what, button, to, by, self.clicks.count, self.flags());
    }

    fn button(&mut self, button: u8, down: bool, to: (f64, f64)) {
        self.go(to);
        self.buttons.retain(|b| *b != button);
        if down {
            self.buttons.push(button);
            self.clicks.press(button, to, Instant::now(), Duration::from_secs_f64(input::double_click().clamp(0.1, 5.0)));
        }
        input::mouse(if down { Mouse::Pressed } else { Mouse::Released }, button, to, (0.0, 0.0), self.clicks.count, self.flags());
    }

    fn key(&mut self, scan: u16, extended: bool, down: bool) {
        if let Some(k) = media(scan, extended) {
            return input::media(k, down);
        }
        let Some(code) = to_code(scan, extended) else { return };
        let held = self.keys.contains(&code);
        if held && down && modifier(code) != 0 {
            return;
        }
        self.keys.retain(|k| *k != code);
        if down {
            self.keys.push(code);
        }
        if code == CAPS_LOCK {
            if down && !held {
                input::set_caps_lock(!input::caps_lock());
            }
        } else if down || held {
            input::key(code, down, held, self.flags());
        }
    }
}

#[derive(Default)]
pub struct Injector;

impl Injector {
    pub fn move_to(r: Rect, x: u16, y: u16) {
        STATE.lock().unwrap().go(at(r, x, y));
    }

    pub fn apply(&mut self, r: Rect, m: &Control) {
        let mut s = STATE.lock().unwrap();
        match *m {
            Control::Key { scan, extended, down } => s.key(scan, extended, down),
            Control::Button { button: button @ 0..=4, down, x, y } => s.button(button, down, at(r, x, y)),
            Control::Wheel { delta, horizontal } => {
                let n = points(&mut s.wheel[horizontal as usize], delta);
                if n != 0 {
                    let (up, right) = if horizontal { (0, n) } else { (n, 0) };
                    input::wheel(up, right, s.flags());
                }
            }
            _ => {}
        }
    }
}

/// Nothing stays held down if the connection drops mid-press.
impl Drop for Injector {
    fn drop(&mut self) {
        let mut s = STATE.lock().unwrap();
        while let Some(code) = s.keys.pop() {
            if code != CAPS_LOCK {
                input::key(code, false, false, s.flags());
            }
        }
        while let Some(&b) = s.buttons.first() {
            s.button(b, false, pointer());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_point_can_be_reached() {
        let r = Rect { left: -1512, top: 100, right: 0, bottom: 1082 };
        assert_eq!((at(r, 0, 0), at(r, 65535, 65535)), ((-1511.5, 100.5), (-0.5, 1081.5)));
        // As the client sends them, with one or two pixels to a point.
        for px in 0..1512i64 {
            let v = (px * 65535 / 1511) as u16;
            assert_eq!((at(r, v, 0).0 + 1512.0).floor() as i64, px);
        }
        for px in 0..3024i64 {
            let v = (px * 65535 / 3023) as u16;
            assert!(((at(r, v, 0).0 + 1512.0) * 2.0 - px as f64 - 0.5).abs() <= 0.6, "{px}");
        }
    }

    #[test]
    fn scrolling_and_clicks() {
        let mut rest = 0;
        assert_eq!([120, -120, 1, 1, 1, -3].map(|d| points(&mut rest, d)), [48, -48, 0, 0, 1, -1]);
        let (mut c, t, soon) = (Clicks { count: 0, last: None }, Instant::now(), Duration::from_millis(500));
        let after = |ms| t + Duration::from_millis(ms);
        assert_eq!(c.press(0, (5.0, 5.0), t, soon), 1);
        assert_eq!(c.press(0, (6.0, 5.0), after(300), soon), 2);
        assert_eq!(c.press(0, (6.0, 5.0), after(600), soon), 3);
        assert_eq!(c.press(0, (6.0, 5.0), after(1200), soon), 1);
        assert_eq!(c.press(1, (6.0, 5.0), after(1300), soon), 1);
        assert_eq!(c.press(1, (60.0, 5.0), after(1400), soon), 1);
    }

    #[test]
    fn modifiers_have_their_flags() {
        let all = [0x38, 0x3c, 0x3b, 0x3e, 0x3a, 0x3d, 0x37, 0x36].map(modifier);
        assert_eq!(all.iter().fold(0, |a, b| a | b).count_ones(), 12);
        assert_eq!(modifier(to_code(0x5b, true).unwrap()), 0x10_0008); // the Windows key is Command
        assert_eq!(modifier(0), 0);
    }
}
