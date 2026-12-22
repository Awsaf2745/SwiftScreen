//! A very small immediate-mode UI. It repaints only on input or when
//! `Waker::wake` is called, so an idle window uses no CPU or GPU. The widgets
//! are shared; `os::ui` supplies the window, the painter and the tray icon.
pub use crate::os::ui::*;

pub const BG: u32 = 0x15181d;
pub const PANEL: u32 = 0x1f242b;
pub const LINE: u32 = 0x343b45;
pub const TEXT: u32 = 0xe9edf2;
pub const MUTED: u32 = 0x9aa5b3;
pub const ACCENT: u32 = 0x4cc2a0;
pub const WARN: u32 = 0xf0a35e;
const ON_ACCENT: u32 = 0x08231b;
const MARGIN: f32 = 24.0;

pub trait App {
    fn started(&mut self, _waker: Waker) {}
    /// Draw everything.
    fn ui(&mut self, ui: &mut Ui);
    /// Runs on every wake, visible or not. Return false to close the window.
    fn tick(&mut self, _window: WindowId) -> bool {
        true
    }
    /// The window was shown, or hidden in the notification area.
    fn visible(&mut self, _on: bool) {}
    /// Text for a notification the first time the window is closed.
    fn first_hide(&mut self) -> Option<String> {
        None
    }
    /// This PC's screen turned on or off.
    fn display(&mut self, _on: bool) {}
}

pub struct Options<'a> {
    pub title: &'a str,
    pub width: i32,
    pub height: i32,
    /// Start in the notification area, with an optional message there.
    pub hidden: bool,
    pub notice: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Exit {
    /// The user chose Quit, or the system is shutting down.
    Quit,
    /// `App::tick` returned false.
    App,
}

pub struct Outcome {
    pub exit: Exit,
    pub hidden: bool,
}

/// What a system has to be able to draw. Sizes are in 1/96 inch units.
pub(crate) trait Paint {
    fn fill(&mut self, r: Rect, radius: f32, c: u32);
    fn stroke(&mut self, r: Rect, radius: f32, c: u32, w: f32);
    /// Draws text wrapped to `w` and returns its (width, height).
    fn text(&mut self, s: &str, at: (f32, f32), w: f32, size: f32, bold: bool, c: u32) -> (f32, f32);
    fn measure(&mut self, s: &str, size: f32, bold: bool) -> (f32, f32);
}

#[derive(Default, Clone)]
pub(crate) struct Input {
    pub mouse: (f32, f32),
    pub down: bool,
    pub clicked: bool,
    pub typed: String,
    pub backspace: bool,
    pub paste: bool,
    pub activate: bool,
    pub tab: i32,
}

/// Keyboard focus, kept between frames.
#[derive(Default)]
pub(crate) struct Focus {
    at: usize,
    count: usize,
}

pub struct Ui<'a> {
    p: &'a mut dyn Paint,
    input: Input,
    focus: &'a mut usize,
    count: usize,
    pub window: WindowId,
    pub width: f32,
    pub y: f32,
    x: f32,
    right: f32,
    changed: bool,
    hand: bool,
}

/// Runs the app's drawing once. Returns (draw again, show a hand pointer).
pub(crate) fn frame(app: &mut dyn App, p: &mut dyn Paint, input: &mut Input, focus: &mut Focus, width: f32, window: WindowId) -> (bool, bool) {
    let now = std::mem::take(input);
    input.mouse = now.mouse;
    input.down = now.down;
    if now.tab != 0 && focus.count > 0 {
        focus.at = ((focus.at as i32 - 1 + now.tab).rem_euclid(focus.count as i32) + 1) as usize;
    }
    let mut ui = Ui {
        p,
        input: now,
        focus: &mut focus.at,
        count: 0,
        window,
        width,
        y: MARGIN,
        x: MARGIN,
        right: width - MARGIN,
        changed: false,
        hand: false,
    };
    app.ui(&mut ui);
    let (changed, hand, count) = (ui.changed, ui.hand, ui.count);
    focus.count = count;
    (changed, hand)
}

pub(crate) type Rect = (f32, f32, f32, f32); // x, y, w, h

impl Ui<'_> {
    fn hover(&self, r: Rect) -> bool {
        let (x, y) = self.input.mouse;
        x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
    }

    fn fill(&mut self, r: Rect, radius: f32, c: u32) {
        self.p.fill(r, radius, c);
    }

    fn stroke(&mut self, r: Rect, radius: f32, c: u32, w: f32) {
        self.p.stroke(r, radius, c, w);
    }

    /// Draws text and returns its (width, height).
    #[allow(clippy::too_many_arguments)]
    fn text_at(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, bold: bool, c: u32) -> (f32, f32) {
        self.p.text(s, (x, y), w, size, bold, c)
    }

    fn centered(&mut self, s: &str, r: Rect, size: f32, bold: bool, c: u32) {
        let m = self.p.measure(s, size, bold);
        self.text_at(s, r.0 + (r.2 - m.0) / 2.0, r.1 + (r.3 - m.1) / 2.0, 4000.0, size, bold, c);
    }

    /// Registers a focusable control: (hovered, focused, activated).
    fn control(&mut self, r: Rect) -> (bool, bool, bool) {
        self.count += 1;
        let hover = self.hover(r);
        if hover {
            self.hand = true;
            if self.input.clicked {
                *self.focus = 0;
            }
        }
        let focused = *self.focus == self.count;
        let hit = (hover && self.input.clicked) || (focused && self.input.activate);
        self.changed |= hit;
        (hover, focused, hit)
    }

    pub fn space(&mut self, h: f32) {
        self.y += h;
    }

    pub fn text(&mut self, s: &str, size: f32, bold: bool, c: u32) {
        let (_, h) = self.text_at(s, self.x, self.y, self.right - self.x, size, bold, c);
        self.y += h;
    }

    pub fn title(&mut self, s: &str) {
        self.text(s, 22.0, true, TEXT);
    }

    pub fn label(&mut self, s: &str) {
        self.space(18.0);
        self.text(s, 13.0, true, TEXT);
        self.space(6.0);
    }

    pub fn note(&mut self, s: &str) {
        self.text(s, 12.5, false, MUTED);
    }

    fn outline(&mut self, r: Rect, focused: bool) {
        if focused {
            self.stroke((r.0 - 2.0, r.1 - 2.0, r.2 + 4.0, r.3 + 4.0), 9.0, TEXT, 1.5);
        }
    }

    pub fn button(&mut self, s: &str, primary: bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 38.0);
        self.y += 38.0;
        let (hover, focused, hit) = self.control(r);
        let press = hover && self.input.down;
        let (bg, fg) = match (primary, hover, press) {
            (true, false, _) => (ACCENT, ON_ACCENT),
            (true, true, false) => (0x63d6b4, ON_ACCENT),
            (true, true, true) => (0x3ba987, ON_ACCENT),
            (false, false, _) => (PANEL, TEXT),
            (false, true, false) => (0x2a313a, TEXT),
            (false, true, true) => (LINE, TEXT),
        };
        self.fill(r, 7.0, bg);
        self.outline(r, focused);
        self.centered(s, r, 14.0, true, fg);
        hit
    }

    /// A small text to click, for things few people need.
    pub fn link(&mut self, s: &str) -> bool {
        let (w, h) = self.p.measure(s, 12.5, false);
        let r = (self.x, self.y, w, h);
        self.y += h;
        let (hover, focused, hit) = self.control(r);
        self.text_at(s, r.0, r.1, 4000.0, 12.5, false, if hover { TEXT } else { ACCENT });
        self.outline(r, focused);
        hit
    }

    /// Row of mutually exclusive options.
    pub fn choice(&mut self, options: &[&str], selected: &mut usize) -> bool {
        let r = (self.x, self.y, self.right - self.x, 34.0);
        self.y += 34.0;
        self.fill(r, 7.0, PANEL);
        let w = r.2 / options.len() as f32;
        let mut any = false;
        for (i, o) in options.iter().enumerate() {
            let c = (r.0 + w * i as f32 + 3.0, r.1 + 3.0, w - 6.0, r.3 - 6.0);
            let (hover, focused, hit) = self.control(c);
            if hit && *selected != i {
                *selected = i;
                any = true;
            }
            let on = *selected == i;
            if on || hover {
                self.fill(c, 5.0, if on { 0x3a4450 } else { 0x2a313a });
            }
            self.outline(c, focused);
            self.centered(o, c, 13.0, on, if on { TEXT } else { MUTED });
        }
        any
    }

    pub fn toggle(&mut self, s: &str, value: &mut bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 30.0);
        self.y += 30.0;
        let (_, focused, hit) = self.control(r);
        if hit {
            *value = !*value;
        }
        self.text_at(s, r.0, r.1 + 6.0, r.2 - 60.0, 13.5, false, TEXT);
        let t = (r.0 + r.2 - 40.0, r.1 + 5.0, 40.0, 20.0);
        self.fill(t, 10.0, if *value { ACCENT } else { LINE });
        let knob = if *value { t.0 + 22.0 } else { t.0 + 2.0 };
        self.fill((knob, t.1 + 2.0, 16.0, 16.0), 8.0, if *value { ON_ACCENT } else { MUTED });
        self.outline(t, focused);
        hit
    }

    /// A clickable two-line entry.
    pub fn item(&mut self, title: &str, detail: &str, selected: bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 54.0);
        self.y += 60.0;
        let (hover, focused, hit) = self.control(r);
        self.fill(r, 8.0, if hover { 0x2a313a } else { PANEL });
        if selected {
            self.stroke(r, 8.0, ACCENT, 1.5);
        }
        self.outline(r, focused);
        self.text_at(title, r.0 + 14.0, r.1 + 8.0, r.2 - 28.0, 14.5, true, TEXT);
        self.text_at(detail, r.0 + 14.0, r.1 + 29.0, r.2 - 28.0, 12.0, false, MUTED);
        hit
    }

    /// Single-line text box. Returns true when Enter is pressed in it.
    pub fn field(&mut self, value: &mut String, placeholder: &str, max: usize, allowed: fn(char) -> bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 38.0);
        self.y += 38.0;
        let (_, _, _) = self.control(r);
        if self.hover(r) && self.input.clicked {
            *self.focus = self.count;
        }
        let focused = *self.focus == self.count;
        if focused {
            let mut add = std::mem::take(&mut self.input.typed);
            if std::mem::take(&mut self.input.paste) {
                add.push_str(clipboard(self.window).trim());
            }
            for c in add.chars().filter(|c| allowed(*c)) {
                if value.chars().count() < max {
                    value.push(c);
                }
            }
            if self.input.backspace {
                value.pop();
            }
        }
        self.fill(r, 7.0, 0x0f1216);
        self.stroke(r, 7.0, if focused { ACCENT } else { LINE }, 1.0);
        let (s, c) = if value.is_empty() { (placeholder, 0x77828f) } else { (value.as_str(), TEXT) };
        let s = s.to_owned();
        let (w, h) = self.text_at(&s, r.0 + 12.0, r.1 + 9.0, r.2 - 24.0, 14.5, false, c);
        if focused {
            let x = r.0 + 12.0 + if value.is_empty() { 0.0 } else { w };
            self.fill((x, r.1 + 9.0, 1.5, h), 0.0, TEXT);
        }
        focused && self.input.activate
    }

    /// Big, easily read digits.
    pub fn code(&mut self, s: &str) {
        let r = (self.x, self.y, self.right - self.x, 76.0);
        self.y += 76.0;
        self.fill(r, 10.0, PANEL);
        self.centered(s, r, 40.0, true, TEXT);
    }

    /// Key figures side by side: (value, caption).
    pub fn figures(&mut self, items: &[(String, &str)]) {
        let r = (self.x, self.y, self.right - self.x, 64.0);
        self.y += 64.0;
        self.fill(r, 10.0, PANEL);
        let w = r.2 / items.len() as f32;
        for (i, (v, caption)) in items.iter().enumerate() {
            let x = r.0 + w * i as f32;
            self.centered(v, (x, r.1 + 8.0, w, 28.0), 19.0, true, TEXT);
            self.centered(caption, (x, r.1 + 38.0, w, 16.0), 11.5, false, MUTED);
        }
    }
}

