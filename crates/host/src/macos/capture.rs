//! Copies one display as it changes. The cursor comes separately so that moving
//! it never costs an encoded frame.
use super::fit;
use crate::stream::{Pointer, Update};
use std::time::{Duration, Instant};
use swiftscreen_core::geom::Rect;
use swiftscreen_core::os::native::{self, Frame, Recorder, Screen, Taken};
use swiftscreen_core::util::now_us;
use swiftscreen_core::wire::Control;

pub struct Capture {
    recorder: Recorder,
    screen: Screen,
    /// The display's place on the desktop, in points.
    pub rect: Rect,
    /// How often it may change at most.
    pub hz: u32,
    /// Even width and height of the picture.
    pub size: (u32, u32),
    /// Pixels of the picture to a point of the desktop.
    scale: f64,
    /// The current picture.
    frame: Option<Frame>,
    hot: (i32, i32),
    pointer: (i32, i32, bool),
    moved: Instant,
    next_check: Instant,
}

impl Capture {
    /// The display's own rhythm decides when there is a new picture.
    pub const KEEPS_TIME: bool = true;

    pub fn open(device: &str, want: (u32, u32, u32), _is_virtual: bool) -> Result<Self, String> {
        let screen = native::screens().into_iter().find(|s| s.id.to_string() == device).ok_or("the display isn't there")?;
        let hz = if screen.hz < 1.0 { want.2 } else { (screen.hz.round() as u32).min(want.2) };
        // More pixels than the other PC can show would only slow things down.
        let size = fit(screen.pixels, (want.0, want.1));
        let (l, t, w, h) = screen.at;
        Ok(Self {
            recorder: Recorder::new(screen.id, size, hz.max(24))?,
            rect: Rect { left: l as i32, top: t as i32, right: (l + w) as i32, bottom: (t + h) as i32 },
            hz,
            size,
            scale: size.0 as f64 / w.max(1.0),
            frame: None,
            hot: (0, 0),
            pointer: (i32::MIN, 0, false),
            moved: Instant::now(),
            next_check: Instant::now(),
            screen,
        })
    }

    /// Only once `next` has reported one.
    pub fn picture(&self) -> &Frame {
        self.frame.as_ref().unwrap()
    }

    /// An error means the display changed and must be opened again.
    fn check(&mut self) -> Result<(), String> {
        if Instant::now() < self.next_check {
            return Ok(());
        }
        self.next_check = Instant::now() + Duration::from_millis(500);
        let s = &self.screen;
        match native::screens().iter().any(|n| (n.id, n.pixels, n.at) == (s.id, s.pixels, s.at)) {
            true => Ok(()),
            false => Err("the display changed".into()),
        }
    }

    /// Waits for the next change.
    pub fn next(&mut self, timeout: Duration) -> Result<Update, String> {
        let end = Instant::now() + timeout;
        let mut up = Update::default();
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            // Nobody tells when the mouse moves, so we keep looking; not quite
            // as often once it has been still for a while.
            let pause = if self.moved.elapsed() < Duration::from_secs(2) { 8 } else { 16 };
            let ms = if left.is_zero() { 0 } else { (left.as_millis() as u32 + 1).min(pause) };
            match self.recorder.next(ms)? {
                Taken::Picture(f, at) => {
                    self.frame = Some(f);
                    let now = now_us();
                    up.frame = Some(if at == 0 { now } else { at.min(now) });
                }
                Taken::Nothing => {}
                Taken::Stopped => {
                    up.stopped = true;
                    return Ok(up);
                }
            }
            if let Some(c) = self.recorder.cursor(self.scale) {
                self.hot = c.hot;
                let edge = |v: i32| v.clamp(0, 511) as u16;
                up.shape = Some(Control::CursorShape {
                    hot_x: edge(c.hot.0),
                    hot_y: edge(c.hot.1),
                    width: c.size.0 as u16,
                    height: c.size.1 as u16,
                    bgra: c.bgra,
                });
            }
            up.pointer = self.read_pointer();
            if up.frame.is_some() || up.pointer.is_some() || up.shape.is_some() || left.is_zero() {
                return Ok(up);
            }
        }
    }

    fn read_pointer(&mut self) -> Option<Pointer> {
        let (x, y) = native::pointer();
        let (l, t, w, h) = self.screen.at;
        let visible = x >= l && x < l + w && y >= t && y < t + h;
        let pixel = |v: f64| (v * self.scale).floor() as i32;
        let now = (pixel(x - l) - self.hot.0, pixel(y - t) - self.hot.1, visible);
        // Movement on other displays is of no interest.
        if now == self.pointer || !visible && !self.pointer.2 && self.pointer.0 != i32::MIN {
            return None;
        }
        self.moved = Instant::now();
        self.pointer = now;
        Some(Pointer { x: now.0, y: now.1, visible })
    }
}
