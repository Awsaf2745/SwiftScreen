//! The full-screen viewer window, and the mouse and keyboard in it.
use super::Surface;
use crate::player::{self, Input, Player, Shared};
use crate::session::{Connected, End};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};
use swiftscreen_core::log;
use swiftscreen_core::os::keys::to_scan;
use swiftscreen_core::os::sys::asleep_us;
use swiftscreen_core::os::ui::icon_png;
use swiftscreen_core::os::wake;
use swiftscreen_core::os::x::{key, KeepAwake, Keyboard, Monitor, Res, X};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification::UserSpecified};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

struct View {
    x: X,
    window: Window,
    shared: Arc<Shared>,
    input: Input,
    scale: f32,
    keyboard: Keyboard,
    hidden_cursor: Cursor,
    cursor_hidden: bool,
    /// When to see whether the window really fills its screen, and which that is.
    check_full: Option<Instant>,
    screen: Monitor,
    /// Whether it has been an ordinary window yet.
    was_window: bool,
}

impl View {
    fn fullscreen(&self, how: u32) -> Res<()> {
        let a = &self.x.atoms;
        self.x.ask_wm(self.window, a._NET_WM_STATE, [how, a._NET_WM_STATE_FULLSCREEN, 0, 1, 0])
    }

    fn is_full(&self) -> Res<bool> {
        let a = &self.x.atoms;
        let r = self.x.c.get_property(false, self.window, a._NET_WM_STATE, AtomEnum::ATOM, 0, 64)?.reply()?;
        Ok(r.value32().is_some_and(|mut v| v.any(|s| s == a._NET_WM_STATE_FULLSCREEN)))
    }

    fn put(&self, x: i32, y: i32, width: u32, height: u32) -> Res<()> {
        let aux = ConfigureWindowAux::new().x(x).y(y).width(width).height(height);
        self.x.c.configure_window(self.window, &aux)?;
        Ok(())
    }

    fn toggle_full_screen(&mut self) -> Res<()> {
        self.check_full = None;
        if !self.is_full()? {
            return self.fullscreen(1);
        }
        self.fullscreen(0)?;
        if !std::mem::replace(&mut self.was_window, true) {
            // It is still as large as the screen, with the title bar out of sight.
            let m = self.x.monitor_of(Some(self.window))?;
            let (w, h) = (1280.min(m.width * 4 / 5), 720.min(m.height * 4 / 5));
            self.put(m.x + (m.width - w) as i32 / 2, m.y + (m.height - h) as i32 / 2, w, h)?;
        }
        Ok(())
    }

    /// A window manager can miss what a window wants to be when it appears, put
    /// it on another screen, or leave it behind other windows. Then ask again.
    fn insist_on_full_screen(&self) -> Res<()> {
        let (c, a, m) = (&self.x.c, &self.x.atoms, &self.screen);
        let g = c.get_geometry(self.window)?.reply()?;
        let p = c.translate_coordinates(self.window, self.x.root, 0, 0)?.reply()?;
        let (x, y) = (p.dst_x as i32, p.dst_y as i32);
        let full = self.is_full()?;
        let r = c.get_property(false, self.x.root, a._NET_ACTIVE_WINDOW, AtomEnum::WINDOW, 0, 1)?.reply()?;
        let behind = r.value32().and_then(|mut v| v.next()).is_some_and(|w| w != self.window);
        let what = [if full { ", full screen" } else { "" }, if behind { ", another one is active" } else { "" }].concat();
        log!("the window is {}x{} at {x},{y}{what}", g.width, g.height);
        if !m.has((x + g.width as i32 / 2, y + g.height as i32 / 2)) {
            self.fullscreen(0)?;
            self.put(m.x, m.y, m.width, m.height)?;
            self.fullscreen(1)?;
        } else if !full {
            self.fullscreen(1)?;
        }
        if behind {
            self.x.ask_wm(self.window, a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0])?;
        }
        Ok(())
    }

    /// Returns false once the user wants to leave.
    fn key(&mut self, e: &KeyPressEvent, down: bool) -> Res<bool> {
        let state = u16::from(e.state);
        let sym = self.keyboard.sym(e.detail, state & 0x6000); // the group, but no modifiers
        if sym == key::F11 {
            if down {
                self.toggle_full_screen()?;
            }
            return Ok(true);
        }
        let (ctrl, alt) = (state & 4 != 0, state & 8 != 0);
        if down && ctrl && alt && (sym == 'q' as u32 || sym == 's' as u32) {
            if sym == 'q' as u32 {
                return Ok(false);
            }
            self.shared.toggle_stats();
            return Ok(true);
        }
        self.input.key(e.detail as u16, to_scan(e.detail), down);
        Ok(true)
    }

    fn event(&mut self, e: Event) -> Res<bool> {
        match e {
            Event::ConfigureNotify(e) if e.window == self.window => self.shared.resize((e.width as u32, e.height as u32), self.scale),
            Event::Expose(_) => self.shared.session.redraw(),
            Event::UnmapNotify(e) if e.window == self.window => self.shared.resize((0, 0), self.scale),
            Event::MapNotify(e) if e.window == self.window => {
                let g = self.x.c.get_geometry(self.window)?.reply()?;
                self.shared.resize((g.width as u32, g.height as u32), self.scale);
            }
            Event::MotionNotify(e) => self.input.moved(e.event_x as i32, e.event_y as i32),
            Event::ButtonPress(ButtonPressEvent { detail, event_x, event_y, .. })
            | Event::ButtonRelease(ButtonReleaseEvent { detail, event_x, event_y, .. }) => {
                let down = matches!(e, Event::ButtonPress(_));
                match detail {
                    4..=7 if down => self.input.wheel(if matches!(detail, 4 | 7) { 120 } else { -120 }, detail > 5),
                    4..=7 => {}
                    _ => {
                        let button = match detail {
                            1 => 0,
                            3 => 1,
                            2 => 2,
                            8 => 3,
                            9 => 4,
                            _ => return Ok(true),
                        };
                        self.input.button(button, down, event_x as i32, event_y as i32);
                    }
                }
            }
            Event::KeyPress(e) => return self.key(&e, true),
            Event::KeyRelease(e) => return self.key(&e, false),
            Event::MappingNotify(_) => self.keyboard = Keyboard::load(&self.x)?,
            Event::FocusOut(_) => self.input.release_all(),
            Event::ClientMessage(e) if e.format == 32 && e.data.as_data32()[0] == self.x.atoms.WM_DELETE_WINDOW => return Ok(false),
            _ => {}
        }
        Ok(true)
    }

    fn run(&mut self) -> Res<()> {
        let session = self.shared.session.clone();
        let slept = asleep_us();
        // Some systems call the screen off all the time.
        let was_on = self.x.display_on();
        let mut next_check = Instant::now();
        while session.alive.load(Relaxed) {
            if wake::quitting() {
                session.end(End::Quit);
                break;
            }
            if wake::take_show() {
                self.x.ask_wm(self.window, self.x.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0])?;
            }
            if Instant::now() >= next_check {
                next_check = Instant::now() + Duration::from_secs(1);
                if asleep_us() > slept + 1_000_000 || was_on && !self.x.display_on() {
                    log!("screen off");
                    session.end(End::ScreenOff);
                    break;
                }
                if self.check_full.is_some_and(|t| Instant::now() >= t) {
                    self.check_full = None;
                    self.insist_on_full_screen()?;
                }
                // The host's cursor is drawn in the picture instead of ours.
                let hide = self.shared.has_picture();
                if hide != self.cursor_hidden {
                    self.cursor_hidden = hide;
                    let aux = ChangeWindowAttributesAux::new().cursor(if hide { self.hidden_cursor } else { 0 });
                    self.x.c.change_window_attributes(self.window, &aux)?;
                }
            }
            while let Some(e) = self.x.next(0)? {
                if !self.event(e)? {
                    return Ok(());
                }
            }
            self.input.send_move();
            let ms = next_check.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
            if let Some(e) = self.x.next(ms)? {
                if !self.event(e)? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

/// Shows the stream until it ends, and says why it did.
pub fn run(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> End {
    player::watch(connected, |c| view(c, smooth, windowed, stats).map_err(|e| e.to_string()))
}

fn view(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> Res<()> {
    let session = connected.session.clone();
    let x = X::open()?;
    let c = &x.c;
    // Without this, holding a key looks like pressing it over and over.
    if c.extension_information(xkb::X11_EXTENSION_NAME)?.is_some() {
        c.xkb_use_extension(1, 0)?.reply()?;
        let on = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let none = xkb::BoolCtrl::default();
        _ = c.xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), on, on, none, none, none)?.reply();
    }
    let db = x11rb::resource_manager::new_from_default(c)?;
    let dpi: f32 = db.get_value("Xft.dpi", "").ok().flatten().unwrap_or(96.0);
    let scale = (dpi / 96.0).clamp(1.0, 4.0);
    let m = super::viewer_screen(&x)?;
    let (at, size) = if windowed { ((m.x + 60, m.y + 60), (1280, 720)) } else { ((m.x, m.y), (m.width, m.height)) };
    let window = c.generate_id()?;
    let mask = EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::FOCUS_CHANGE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION;
    let aux = CreateWindowAux::new().background_pixel(0).event_mask(mask);
    c.create_window(0, window, x.root, at.0 as i16, at.1 as i16, size.0 as u16, size.1 as u16, 0, WindowClass::INPUT_OUTPUT, 0, &aux)?.check()?;
    let title = format!("{} - SwiftScreen", session.host_name);
    x.describe(window, &title, "swiftscreen-client", icon_png("SwiftScreen Client"))?;
    // Without this, a window manager puts it wherever there is room.
    let hints = WmSizeHints {
        position: Some((UserSpecified, at.0, at.1)),
        size: Some((UserSpecified, size.0 as i32, size.1 as i32)),
        ..WmSizeHints::new()
    };
    hints.set_normal_hints(c, window)?;
    c.change_property32(PropMode::REPLACE, window, x.atoms._NET_WM_BYPASS_COMPOSITOR, AtomEnum::CARDINAL, &[1])?;
    if !windowed {
        c.change_property32(PropMode::REPLACE, window, x.atoms._NET_WM_STATE, AtomEnum::ATOM, &[x.atoms._NET_WM_STATE_FULLSCREEN])?;
    }
    let (pixmap, hidden_cursor) = (c.generate_id()?, c.generate_id()?);
    c.create_pixmap(1, pixmap, window, 1, 1)?;
    let gc = c.generate_id()?;
    c.create_gc(gc, pixmap, &CreateGCAux::new().foreground(0))?;
    c.poly_fill_rectangle(pixmap, gc, &[Rectangle { x: 0, y: 0, width: 1, height: 1 }])?;
    c.create_cursor(hidden_cursor, pixmap, pixmap, 0, 0, 0, 0, 0, 0, 0, 0)?;
    c.map_window(window)?;
    c.sync()?;
    x.ask_wm(window, x.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0])?;

    log!("viewer: {}x{} at {},{} on {} at {} Hz, window manager {}", size.0, size.1, at.0, at.1, m.name, m.hz, x.window_manager());
    let shared = Shared::new(&session, size, scale, smooth, stats);
    let keyboard = Keyboard::load(&x)?;
    let _awake = KeepAwake::new();
    session.window.store(window as isize, Relaxed);
    let player = Player::start(connected, &shared, move || Surface::open(window));
    let input = Input::new(&shared);
    let check_full = (!windowed).then(|| Instant::now() + Duration::from_millis(900));
    let cursor_hidden = false;
    let mut view = View { x, window, shared, input, scale, keyboard, hidden_cursor, cursor_hidden, check_full, screen: m, was_window: windowed };
    let r = view.run();
    view.input.release_all();
    player.finish();
    r
}
