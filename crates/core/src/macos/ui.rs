//! The app's window and its icon in the menu bar.
use super::native::{self, flags, Canvas, Event, Window};
use super::wake;
use crate::ui::{frame, App, Exit, Focus, Input, Options, Outcome, BG};
use std::time::{Duration, Instant};

/// There is only ever one window, so there is nothing to tell apart.
pub type WindowId = isize;
const WINDOW: WindowId = 1;

/// As a number, which any thread may hold.
pub fn raw(w: WindowId) -> isize {
    w
}

/// Lets any thread ask the window to repaint (or close).
#[derive(Clone, Copy, Default)]
pub struct Waker;
impl Waker {
    pub fn wake(&self) {
        wake::tick();
    }
}

/// How to get at the app once its window is closed.
pub const TRAY_HINT: &str = "Click its icon in the menu bar to open or quit it.";

pub(crate) fn clipboard(_: WindowId) -> String {
    native::clipboard()
}

mod key {
    pub const RETURN: u16 = 0x24;
    pub const TAB: u16 = 0x30;
    pub const DELETE: u16 = 0x33;
    pub const ENTER: u16 = 0x4c;
}

struct Win<'a> {
    app: &'a mut dyn App,
    window: Window,
    size: (i32, i32),
    input: Input,
    focus: Focus,
    hand: bool,
    visible: bool,
    dirty: bool,
    display_on: bool,
}

impl Win<'_> {
    fn paint(&mut self) {
        self.dirty = false;
        let k = self.window.scale();
        let pixels = |v: i32| (v as f64 * k).round() as u32;
        let Some(mut c) = Canvas::new(pixels(self.size.0), pixels(self.size.1), k) else { return };
        c.clear(BG);
        let (again, hand) = frame(self.app, &mut c, &mut self.input, &mut self.focus, self.size.0 as f32, WINDOW);
        self.window.paint(&c);
        if hand != std::mem::replace(&mut self.hand, hand) {
            self.window.hand(hand);
        }
        self.dirty |= again;
    }

    fn show(&mut self) {
        self.window.show(true);
        self.appeared();
    }

    fn appeared(&mut self) {
        self.dirty = true;
        if !std::mem::replace(&mut self.visible, true) {
            self.app.visible(true);
        }
    }

    /// Clicks and keys are drawn one by one, or several would become one.
    fn paint_now(&mut self) {
        self.dirty = true;
        if self.visible {
            self.paint();
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Closed => {
                self.visible = false;
                self.app.visible(false);
                if let Some(n) = self.app.first_hide() {
                    native::notice(&n);
                }
            }
            Event::Front => self.appeared(),
            Event::Layout => self.dirty = true,
            Event::Move { x, y } => {
                self.input.mouse = (x as f32, y as f32);
                self.dirty = true;
            }
            Event::Leave => {
                self.input.mouse = (-1.0, -1.0);
                self.dirty = true;
            }
            Event::Button { button: 0, down, x, y } => {
                self.input.mouse = (x as f32, y as f32);
                self.input.clicked = !down && self.input.down;
                self.input.down = down;
                self.paint_now();
            }
            Event::Key { code, down: true, flags, text } => {
                match code {
                    key::TAB => self.input.tab = if flags & flags::SHIFT != 0 { -1 } else { 1 },
                    key::RETURN | key::ENTER => self.input.activate = true,
                    key::DELETE => self.input.backspace = true,
                    // Keys such as the arrows come as characters set aside for that.
                    _ if flags & (flags::CONTROL | flags::COMMAND) == 0 => {
                        self.input.typed.extend(text.chars().filter(|c| !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(c)))
                    }
                    _ => {}
                }
                self.paint_now();
            }
            Event::Paste => {
                self.input.paste = true;
                self.paint_now();
            }
            _ => {}
        }
    }

    fn run(&mut self) -> Exit {
        let mut next_check = Instant::now();
        loop {
            if wake::quitting() {
                return Exit::Quit;
            }
            if wake::take_show() {
                self.show();
            }
            if wake::take_tick() {
                if !self.app.tick(WINDOW) {
                    return Exit::App;
                }
                self.dirty = true;
            }
            if Instant::now() >= next_check {
                next_check = Instant::now() + Duration::from_secs(2);
                let on = native::display_on();
                if on != std::mem::replace(&mut self.display_on, on) {
                    self.app.display(on);
                }
            }
            // Handle everything that has arrived before painting once.
            let mut any = false;
            while let Some(e) = wake::next(0) {
                self.event(e);
                any = true;
            }
            if self.dirty && self.visible {
                self.paint();
            } else if !any {
                let ms = next_check.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
                if let Some(e) = wake::next(ms) {
                    self.event(e);
                }
            }
        }
    }
}

/// Opens a fixed-size window that lives in the menu bar when closed.
pub fn run(o: Options, app: &mut dyn App) -> Result<Outcome, String> {
    native::start(o.title);
    let mut win = Win {
        app,
        window: Window::open(o.width, o.height),
        size: (o.width, o.height),
        input: Input { mouse: (-1.0, -1.0), ..Default::default() },
        focus: Focus::default(),
        hand: false,
        visible: false,
        dirty: true,
        display_on: true,
    };
    win.app.started(Waker);
    if o.hidden {
        win.window.show(false);
        win.app.visible(false);
        if let Some(n) = &o.notice {
            native::notice(n);
        }
    } else {
        win.show();
    }
    let exit = win.run();
    Ok(Outcome { exit, hidden: !win.visible })
}
