//! Plays the client's mouse and keyboard on this PC.
use std::collections::HashSet;
use swiftscreen_core::wire::Control;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Default)]
pub struct Injector {
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<u8>,
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) {
    let i = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, ..Default::default() } },
    };
    unsafe { SendInput(&[i], size_of::<INPUT>() as i32) };
}

fn key(scan: u16, extended: bool, down: bool) {
    let mut f = KEYEVENTF_SCANCODE;
    if extended {
        f |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        f |= KEYEVENTF_KEYUP;
    }
    let i = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wScan: scan, dwFlags: f, ..Default::default() } },
    };
    unsafe { SendInput(&[i], size_of::<INPUT>() as i32) };
}

fn button(b: u8, down: bool) {
    let (f, data) = match (b, down) {
        (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (0, false) => (MOUSEEVENTF_LEFTUP, 0),
        (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (3 | 4, true) => (MOUSEEVENTF_XDOWN, b as i32 - 2),
        (3 | 4, false) => (MOUSEEVENTF_XUP, b as i32 - 2),
        _ => return,
    };
    mouse(0, 0, data, f);
}

/// Maps 0..=65535 across `rect` to SendInput's virtual-desktop coordinates.
fn to_virtual(rect: RECT, desk: RECT, x: u16, y: u16) -> (i32, i32) {
    let axis = |v: u16, lo: i32, hi: i32, dlo: i32, dhi: i32| {
        let px = lo as i64 + v as i64 * (hi - lo - 1).max(0) as i64 / 65535 - dlo as i64;
        // Aim at the pixel's centre so rounding cannot land on its neighbour.
        ((px * 65536 + 32768) / (dhi - dlo).max(1) as i64) as i32
    };
    (axis(x, rect.left, rect.right, desk.left, desk.right), axis(y, rect.top, rect.bottom, desk.top, desk.bottom))
}

impl Injector {
    pub fn move_to(rect: RECT, x: u16, y: u16) {
        let desk = unsafe {
            let (l, t) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            RECT {
                left: l,
                top: t,
                right: l + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                bottom: t + GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        };
        let (dx, dy) = to_virtual(rect, desk, x, y);
        mouse(dx, dy, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
    }

    pub fn apply(&mut self, rect: RECT, m: &Control) {
        match *m {
            Control::Key { scan, extended, down } => {
                if down {
                    self.keys.insert((scan, extended));
                } else {
                    self.keys.remove(&(scan, extended));
                }
                key(scan, extended, down);
            }
            Control::Button { button: b, down, x, y } => {
                if down {
                    self.buttons.insert(b);
                } else {
                    self.buttons.remove(&b);
                }
                Self::move_to(rect, x, y);
                button(b, down);
            }
            Control::Wheel { delta, horizontal } => {
                mouse(0, 0, delta as i32, if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL });
            }
            _ => {}
        }
    }
}

/// Nothing stays held down if the connection drops mid-press.
impl Drop for Injector {
    fn drop(&mut self) {
        for (scan, ext) in self.keys.drain() {
            key(scan, ext, false);
        }
        for b in self.buttons.drain() {
            button(b, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_corners_to_exact_pixels() {
        let desk = RECT { left: -1920, top: 0, right: 2560, bottom: 1440 };
        let rect = RECT { left: -1920, top: 100, right: 0, bottom: 1180 };
        // Windows converts back with floor(v * size / 65536).
        let back = |(x, y): (i32, i32)| (x as i64 * 4480 / 65536 - 1920, y as i64 * 1440 / 65536);
        assert_eq!(back(to_virtual(rect, desk, 0, 0)), (-1920, 100));
        assert_eq!(back(to_virtual(rect, desk, 65535, 65535)), (-1, 1179));
    }
}
