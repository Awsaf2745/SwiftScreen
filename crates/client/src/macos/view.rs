//! The full-screen viewer window, and the mouse and keyboard in it.
use super::Surface;
use crate::player::{self, Input, Player, Shared};
use crate::session::{Connected, End};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};
use swiftscreen_core::log;
use swiftscreen_core::os::keys::to_scan;
use swiftscreen_core::os::native::{self, flags, Awake, Event, Viewer};
use swiftscreen_core::os::sys::asleep_us;
use swiftscreen_core::os::wake;

const F11: u16 = 0x67;

struct View {
    viewer: Viewer,
    shared: Arc<Shared>,
    input: Input,
    /// Scrolling too small to be sent so far: up, right.
    wheel: [f64; 2],
    cursor_hidden: bool,
}

/// The whole steps in what has been scrolled. What is left counts next time.
fn steps(rest: &mut f64, by: f64) -> i16 {
    *rest += by;
    let n = rest.trunc().clamp(-32000.0, 32000.0);
    *rest -= n;
    n as i16
}

impl View {
    /// Returns false once the user wants to leave.
    fn key(&mut self, code: u16, down: bool, state: u32, text: &str) -> bool {
        let both = flags::CONTROL | flags::OPTION;
        let command = (down && state & both == both).then(|| text.to_lowercase());
        match command.as_deref() {
            Some("q") => return false,
            Some("s") => self.shared.toggle_stats(),
            Some("f") => self.viewer.toggle(),
            _ if code == F11 && down => self.viewer.toggle(),
            _ if code == F11 => {}
            _ => self.input.key(code, to_scan(code), down),
        }
        true
    }

    fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Closed => return false,
            Event::Layout => {
                let (size, scale) = self.viewer.size();
                self.shared.resize(size, scale as f32);
            }
            Event::Blur => self.input.release_all(),
            Event::Move { x, y } => self.input.moved(x as i32, y as i32),
            Event::Button { button: button @ 0..=4, down, x, y } => self.input.button(button, down, x as i32, y as i32),
            Event::Wheel { up, right } => {
                for (i, by) in [up, right].into_iter().enumerate() {
                    match steps(&mut self.wheel[i], by) {
                        0 => {}
                        n => self.input.wheel(n, i == 1),
                    }
                }
            }
            Event::Key { code, down, flags, text } => return self.key(code, down, flags, &text),
            _ => {}
        }
        true
    }

    fn run(&mut self) {
        let session = self.shared.session.clone();
        let slept = asleep_us();
        let was_on = native::display_on();
        let mut next_check = Instant::now();
        while session.alive.load(Relaxed) {
            if wake::quitting() {
                session.end(End::Quit);
                break;
            }
            if wake::take_show() {
                self.viewer.front();
            }
            if Instant::now() >= next_check {
                next_check = Instant::now() + Duration::from_secs(1);
                if asleep_us() > slept + 1_000_000 || was_on && !native::display_on() {
                    log!("screen off");
                    session.end(End::ScreenOff);
                    break;
                }
                // The host's cursor is drawn in the picture instead of ours.
                let hide = self.shared.has_picture();
                if hide != std::mem::replace(&mut self.cursor_hidden, hide) {
                    self.viewer.hide_cursor(hide);
                }
            }
            while let Some(e) = wake::next(0) {
                if !self.event(e) {
                    return;
                }
            }
            self.input.send_move();
            let ms = next_check.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
            if let Some(e) = wake::next(ms) {
                if !self.event(e) {
                    return;
                }
            }
        }
    }
}

/// Shows the stream until it ends, and says why it did.
pub fn run(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> End {
    player::watch(connected, |c| view(c, smooth, windowed, stats))
}

fn view(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> Result<(), String> {
    let session = connected.session.clone();
    let title = format!("{} - SwiftScreen", session.host_name);
    let viewer = Viewer::open(&title, windowed).ok_or("this Mac has no screen")?;
    let (size, scale) = viewer.size();
    let mode = native::screen_mode().unwrap_or_default();
    log!("viewer: {}x{}, {scale} pixels to a point, on a screen of {}x{} at {} Hz", size.0, size.1, mode.0, mode.1, mode.2);
    let shared = Shared::new(&session, size, scale as f32, smooth, stats);
    let _awake = Awake::new();
    session.window.store(1, Relaxed);
    let layer = viewer.layer();
    let player = Player::start(connected, &shared, move || Surface::open(layer));
    let input = Input::new(&shared);
    let mut view = View { viewer, shared, input, wheel: [0.0; 2], cursor_hidden: false };
    view.run();
    view.input.release_all();
    player.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn slow_scrolling_adds_up() {
        let mut rest = 0.0;
        assert_eq!([0.4, 0.4, 0.4, -0.2, -3.0].map(|v| super::steps(&mut rest, v)), [0, 0, 1, 0, -3]);
    }
}
