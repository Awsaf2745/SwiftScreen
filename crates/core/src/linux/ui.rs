//! The X11 window, Cairo painter and notification area icon.
use super::native::{self, Canvas};
use super::wake;
use super::x::{key, sym_char, Keyboard, Res, X};
use crate::log;
use crate::ui::{frame, App, Exit, Focus, Input, Options, Outcome, Paint, Rect, BG, LINE, PANEL, TEXT};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::cursor::Handle;
use x11rb::properties::{WmHints, WmHintsState, WmSizeHints};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

pub type WindowId = Window;

/// As a number, which any thread may hold.
pub fn raw(w: WindowId) -> isize {
    w as isize
}

/// Lets any thread ask the window to repaint (or close).
#[derive(Clone, Copy, Default)]
pub struct Waker;
impl Waker {
    pub fn wake(&self) {
        wake::tick();
    }
}

/// The app's icon, by the name used for everything installed.
pub fn icon_png(app: &str) -> &'static [u8] {
    if app.ends_with("Client") {
        include_bytes!("../../../../assets/client.png")
    } else {
        include_bytes!("../../../../assets/host.png")
    }
}

/// Pasted text arrives as an event instead, so there is never any here.
pub(crate) fn clipboard(_: WindowId) -> String {
    String::new()
}

impl Paint for Canvas {
    fn fill(&mut self, r: Rect, radius: f32, c: u32) {
        Canvas::fill(self, r, radius, c);
    }
    fn stroke(&mut self, r: Rect, radius: f32, c: u32, w: f32) {
        Canvas::stroke(self, r, radius, c, w);
    }
    fn text(&mut self, s: &str, at: (f32, f32), w: f32, size: f32, bold: bool, c: u32) -> (f32, f32) {
        Canvas::text(self, s, Some(at), w, size, bold, c)
    }
    fn measure(&mut self, s: &str, size: f32, bold: bool) -> (f32, f32) {
        Canvas::text(self, s, None, 0.0, size, bold, 0)
    }
}

/// The icon in the panel, through the X11 system tray protocol.
struct Tray {
    window: Window,
    gc: Gcontext,
    selection: Atom,
    depth: u8,
    size: (u32, u32),
    docked: bool,
    icon: &'static [u8],
}

impl Tray {
    /// Asks the panel, if there is one yet, to take our icon.
    fn dock(x: &X, icon: &'static [u8], title: &str) -> Res<Option<Self>> {
        let c = &x.c;
        let selection = c.intern_atom(false, format!("_NET_SYSTEM_TRAY_S{}", x.screen).as_bytes())?.reply()?.atom;
        let owner = c.get_selection_owner(selection)?.reply()?.owner;
        if owner == 0 {
            return Ok(None);
        }
        // Panels that support transparency say which visual to use for it.
        let want = c.get_property(false, owner, x.atoms._NET_SYSTEM_TRAY_VISUAL, AtomEnum::VISUALID, 0, 1)?.reply()?;
        let want = want.value32().and_then(|mut v| v.next());
        let s = x.info();
        let find = |id: u32| s.allowed_depths.iter().find(|d| d.visuals.iter().any(|v| v.visual_id == id)).map(|d| (d.depth, id));
        let (depth, visual) = want.and_then(find).unwrap_or((s.root_depth, s.root_visual));
        let window = c.generate_id()?;
        let mask = EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::BUTTON_PRESS;
        let mut aux = CreateWindowAux::new().event_mask(mask);
        if depth == 32 {
            let map = c.generate_id()?;
            c.create_colormap(ColormapAlloc::NONE, map, x.root, visual)?;
            aux = aux.background_pixel(0).border_pixel(0).colormap(map);
        } else {
            aux = aux.background_pixmap(1u32); // ParentRelative: the panel shows through
        }
        c.create_window(depth, window, x.root, 0, 0, 24, 24, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?.check()?;
        c.change_property32(PropMode::REPLACE, window, x.atoms._XEMBED_INFO, x.atoms._XEMBED_INFO, &[0, 1])?;
        x.describe(window, title, &super::startup::id(title), icon)?;
        c.change_window_attributes(owner, &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY))?;
        let e = ClientMessageEvent::new(32, owner, x.atoms._NET_SYSTEM_TRAY_OPCODE, [0, 0, window, 0, 0]);
        c.send_event(false, owner, EventMask::NO_EVENT, e)?;
        let gc = c.generate_id()?;
        c.create_gc(gc, window, &CreateGCAux::new())?;
        c.flush()?;
        Ok(Some(Self { window, gc, selection, depth, size: (24, 24), docked: false, icon }))
    }

    fn paint(&self, x: &X) -> Res<()> {
        let (w, h) = self.size;
        let s = w.min(h).clamp(8, 128);
        let Some(img) = native::icon(self.icon, s) else { return Ok(()) };
        let mut out = vec![0u8; (w * h * 4) as usize];
        if self.depth != 32 {
            // Blend over whatever the panel looks like behind us.
            x.c.clear_area(false, self.window, 0, 0, 0, 0)?;
            if let Ok(b) = x.c.get_image(ImageFormat::Z_PIXMAP, self.window, 0, 0, w as u16, h as u16, !0)?.reply() {
                if b.data.len() == out.len() {
                    out = b.data;
                }
            }
        }
        let (ox, oy) = ((w - s) / 2, (h - s) / 2);
        for y in 0..s {
            for px in 0..s {
                let p = &img[((y * s + px) * 4) as usize..][..4];
                let o = &mut out[(((y + oy) * w + px + ox) * 4) as usize..][..4];
                for i in 0..4 {
                    o[i] = (p[i] as u32 + o[i] as u32 * (255 - p[3] as u32) / 255).min(255) as u8;
                }
            }
        }
        x.put(self.window, self.gc, w, h, self.depth, &out, w as usize * 4)
    }
}

/// The tray icon's two-entry menu.
struct Menu {
    window: Window,
    gc: Gcontext,
    size: (u32, u32),
    scale: f32,
    hot: Option<usize>,
}

const ENTRIES: [&str; 2] = ["Open", "Quit"];
const ENTRY: (f32, f32) = (150.0, 34.0);

impl Menu {
    fn open(x: &X, at: (i16, i16), scale: f32) -> Res<Self> {
        let c = &x.c;
        let size = ((ENTRY.0 * scale) as u32, ((ENTRY.1 * 2.0 + 8.0) * scale) as u32);
        let on = |m: &super::x::Monitor| {
            let (px, py) = (at.0 as i32, at.1 as i32);
            px >= m.x && px < m.x + m.width as i32 && py >= m.y && py < m.y + m.height as i32
        };
        let m = x.monitors()?.into_iter().find(on).unwrap_or_default();
        let (w, h) = (size.0 as i32, size.1 as i32);
        let left = (at.0 as i32).min(m.x + m.width as i32 - w).max(m.x);
        // Opens upwards from a panel at the bottom.
        let top = if at.1 as i32 + h > m.y + m.height as i32 { at.1 as i32 - h } else { at.1 as i32 };
        let window = c.generate_id()?;
        let mask = EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::KEY_PRESS;
        let aux = CreateWindowAux::new().override_redirect(1).background_pixel(PANEL).event_mask(mask);
        c.create_window(0, window, x.root, left as i16, top as i16, w as u16, h as u16, 0, WindowClass::INPUT_OUTPUT, 0, &aux)?;
        c.change_property32(PropMode::REPLACE, window, x.atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[x.atoms._NET_WM_WINDOW_TYPE_POPUP_MENU])?;
        c.map_window(window)?;
        c.flush()?;
        // With both grabbed, a click anywhere else reaches us and closes the menu.
        let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        c.grab_pointer(true, window, mask, GrabMode::ASYNC, GrabMode::ASYNC, 0u32, 0u32, 0u32)?.reply()?;
        c.grab_keyboard(true, window, 0u32, GrabMode::ASYNC, GrabMode::ASYNC)?.reply()?;
        let gc = c.generate_id()?;
        c.create_gc(gc, window, &CreateGCAux::new())?;
        Ok(Self { window, gc, size, scale, hot: None })
    }

    fn entry(&self, x: i16, y: i16) -> Option<usize> {
        let inside = x >= 0 && (x as u32) < self.size.0;
        let i = ((y as f32 / self.scale - 4.0) / ENTRY.1).floor();
        (inside && (0.0..2.0).contains(&i)).then_some(i as usize)
    }

    fn paint(&self, x: &X) -> Res<()> {
        let mut c = Canvas::new(self.size.0, self.size.1, self.scale as f64).ok_or("no memory")?;
        c.clear(PANEL);
        for (i, s) in ENTRIES.iter().enumerate() {
            let y = 4.0 + ENTRY.1 * i as f32;
            if self.hot == Some(i) {
                Canvas::fill(&mut c, (4.0, y, ENTRY.0 - 8.0, ENTRY.1), 5.0, LINE);
            }
            Canvas::text(&mut c, s, Some((16.0, y + 8.0)), 0.0, 13.5, i == 0, TEXT);
        }
        let (d, stride) = c.data();
        x.put(self.window, self.gc, self.size.0, self.size.1, x.info().root_depth, d, stride)
    }

    fn close(self, x: &X) -> Res<()> {
        x.c.ungrab_pointer(0u32)?;
        x.c.ungrab_keyboard(0u32)?;
        x.c.free_gc(self.gc)?;
        x.c.destroy_window(self.window)?;
        Ok(())
    }
}

/// Shows a desktop notification where the usual tool for it is installed.
fn notify(title: &str, text: &str) {
    let r = Command::new("notify-send")
        .args(["-a", title, "-i", &super::startup::id(title), title, text])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut c) = r {
        std::thread::spawn(move || c.wait());
    }
}

struct Win<'a> {
    x: X,
    app: &'a mut dyn App,
    window: Window,
    gc: Gcontext,
    keyboard: Keyboard,
    cursors: [Cursor; 2],
    hand: bool,
    scale: f32,
    pixels: (u32, u32),
    width: f32,
    title: String,
    icon: &'static [u8],
    input: Input,
    focus: Focus,
    visible: bool,
    dirty: bool,
    tray: Option<Tray>,
    menu: Option<Menu>,
    display_on: bool,
}

impl Win<'_> {
    fn paint(&mut self) -> Res<()> {
        self.dirty = false;
        let mut c = Canvas::new(self.pixels.0, self.pixels.1, self.scale as f64).ok_or("no memory")?;
        c.clear(BG);
        let (again, hand) = frame(self.app, &mut c, &mut self.input, &mut self.focus, self.width, self.window);
        let (d, stride) = c.data();
        self.x.put(self.window, self.gc, self.pixels.0, self.pixels.1, self.x.info().root_depth, d, stride)?;
        if hand != self.hand {
            self.hand = hand;
            let aux = ChangeWindowAttributesAux::new().cursor(self.cursors[hand as usize]);
            self.x.c.change_window_attributes(self.window, &aux)?;
        }
        self.dirty |= again;
        Ok(())
    }

    fn show(&mut self) -> Res<()> {
        self.x.c.map_window(self.window)?;
        self.x.ask_wm(self.window, self.x.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0])?;
        self.appeared();
        Ok(())
    }

    fn appeared(&mut self) {
        self.dirty = true;
        if !std::mem::replace(&mut self.visible, true) {
            self.app.visible(true);
        }
    }

    /// Into the tray, or down to the taskbar where the panel has no tray.
    fn hide(&mut self, tell: bool) -> Res<()> {
        let (c, a) = (&self.x.c, &self.x.atoms);
        if self.tray.as_ref().is_some_and(|t| t.docked) {
            c.unmap_window(self.window)?;
            let e = UnmapNotifyEvent { response_type: UNMAP_NOTIFY_EVENT, sequence: 0, event: self.x.root, window: self.window, from_configure: false };
            c.send_event(false, self.x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, e)?;
        } else {
            self.x.ask_wm(self.window, a.WM_CHANGE_STATE, [3, 0, 0, 0, 0])?;
        }
        self.visible = false;
        self.app.visible(false);
        if tell {
            if let Some(n) = self.app.first_hide() {
                notify(&self.title, &n);
            }
        }
        Ok(())
    }

    fn mouse(&mut self, x: i16, y: i16) {
        self.input.mouse = (x as f32 / self.scale, y as f32 / self.scale);
        self.dirty = true;
    }

    fn key(&mut self, e: &KeyPressEvent) -> Res<()> {
        let (code, state) = (e.detail, u16::from(e.state));
        let sym = self.keyboard.sym(code, state);
        self.dirty = true;
        match sym {
            key::TAB => self.input.tab = if state & 1 != 0 { -1 } else { 1 },
            key::LEFT_TAB => self.input.tab = -1,
            key::RETURN | key::KP_ENTER => self.input.activate = true,
            key::BACKSPACE => self.input.backspace = true,
            0x56 | 0x76 if state & 4 != 0 => {
                let a = &self.x.atoms;
                self.x.c.convert_selection(self.window, a.CLIPBOARD, a.UTF8_STRING, a.SWIFTSCREEN_PASTE, e.time)?;
            }
            s if state & 12 == 0 => self.input.typed.extend(sym_char(s)),
            _ => {}
        }
        // Several keys in one go must not collapse into a single repaint.
        if self.visible {
            self.paint()?;
        }
        Ok(())
    }

    fn menu_event(&mut self, e: &Event) -> Res<bool> {
        let Some(m) = &mut self.menu else { return Ok(false) };
        let pick = match e {
            Event::Expose(e) if e.window == m.window => {
                m.paint(&self.x)?;
                return Ok(true);
            }
            Event::MotionNotify(e) => {
                let hot = m.entry(e.event_x, e.event_y);
                if hot != m.hot {
                    m.hot = hot;
                    m.paint(&self.x)?;
                }
                return Ok(true);
            }
            Event::ButtonPress(e) => {
                let i = m.entry(e.event_x, e.event_y);
                if i.is_some() {
                    return Ok(true); // acts on release
                }
                None
            }
            Event::ButtonRelease(e) => match m.entry(e.event_x, e.event_y) {
                None => return Ok(true), // the release of the click that opened it
                i => i,
            },
            Event::KeyPress(e) => {
                if self.keyboard.sym(e.detail, 0) != key::ESCAPE {
                    return Ok(true);
                }
                None
            }
            _ => return Ok(false),
        };
        self.menu.take().unwrap().close(&self.x)?;
        match pick {
            Some(0) => self.show()?,
            Some(_) => wake::quit(),
            None => {}
        }
        Ok(true)
    }

    fn tray_event(&mut self, e: &Event) -> Res<bool> {
        if let Event::ClientMessage(e) = e {
            // A panel has started, perhaps after us at sign-in.
            if e.type_ == self.x.atoms.MANAGER && !self.tray.as_ref().is_some_and(|t| t.docked) {
                let ours = self.tray.as_ref().is_none_or(|t| t.selection == e.data.as_data32()[1]);
                if ours {
                    self.tray = Tray::dock(&self.x, self.icon, &self.title)?;
                }
                return Ok(true);
            }
        }
        let Some(t) = &mut self.tray else { return Ok(false) };
        match e {
            Event::ReparentNotify(e) if e.window == t.window => {
                t.docked = e.parent != self.x.root;
                self.x.c.map_window(t.window)?;
            }
            Event::ConfigureNotify(e) if e.window == t.window => {
                t.size = (e.width.max(1) as u32, e.height.max(1) as u32);
                t.paint(&self.x)?;
            }
            Event::Expose(e) if e.window == t.window => t.paint(&self.x)?,
            Event::DestroyNotify(e) if e.window == t.window => self.tray = None,
            Event::ButtonPress(e) if e.event == t.window => match e.detail {
                1 => self.show()?,
                3 => {
                    self.menu = Menu::open(&self.x, (e.root_x, e.root_y), self.scale).map_err(|e| log!("menu: {e}")).ok();
                }
                _ => {}
            },
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn event(&mut self, e: Event) -> Res<()> {
        if self.menu_event(&e)? || self.tray_event(&e)? {
            return Ok(());
        }
        match e {
            Event::Expose(e) if e.window == self.window => self.dirty = true,
            Event::MapNotify(e) if e.window == self.window => self.appeared(),
            Event::MotionNotify(e) => self.mouse(e.event_x, e.event_y),
            Event::ButtonPress(e) if e.detail == 1 => {
                self.mouse(e.event_x, e.event_y);
                self.input.down = true;
            }
            Event::ButtonRelease(e) if e.detail == 1 => {
                self.mouse(e.event_x, e.event_y);
                self.input.clicked = self.input.down;
                self.input.down = false;
                if self.visible {
                    self.paint()?;
                }
            }
            Event::LeaveNotify(_) => {
                self.input.mouse = (-1.0, -1.0);
                self.dirty = true;
            }
            Event::KeyPress(e) => self.key(&e)?,
            Event::MappingNotify(_) => self.keyboard = Keyboard::load(&self.x)?,
            Event::SelectionNotify(e) if e.property != 0 => {
                let p = self.x.c.get_property(true, self.window, e.property, AtomEnum::ANY, 0, 1024)?.reply()?;
                self.input.typed.push_str(String::from_utf8_lossy(&p.value).trim());
                self.dirty = true;
            }
            Event::ClientMessage(e) if e.window == self.window && e.format == 32 && e.data.as_data32()[0] == self.x.atoms.WM_DELETE_WINDOW => self.hide(true)?,
            _ => {}
        }
        Ok(())
    }

    fn run(&mut self, started_hidden: bool) -> Res<Exit> {
        let start = Instant::now();
        let mut next_check = Instant::now();
        let mut looked_for_tray = false;
        loop {
            if wake::quitting() {
                return Ok(Exit::Quit);
            }
            if wake::take_show() {
                self.show()?;
            }
            if wake::take_tick() {
                if !self.app.tick(self.window) {
                    return Ok(Exit::App);
                }
                self.dirty = true;
            }
            if Instant::now() >= next_check {
                next_check = Instant::now() + Duration::from_secs(2);
                let on = self.x.display_on();
                if on != std::mem::replace(&mut self.display_on, on) {
                    self.app.display(on);
                }
                if started_hidden && !looked_for_tray && start.elapsed() > Duration::from_secs(20) {
                    looked_for_tray = true;
                    // No tray turned up, so be reachable from the taskbar instead.
                    if !self.visible && !self.tray.as_ref().is_some_and(|t| t.docked) {
                        let mut h = WmHints::new();
                        h.initial_state = Some(WmHintsState::Iconic);
                        h.set(&self.x.c, self.window)?;
                        self.x.c.map_window(self.window)?;
                    }
                }
            }
            // Handle everything that has arrived before painting once.
            let mut any = false;
            while let Some(e) = self.x.next(0)? {
                self.event(e)?;
                any = true;
            }
            if self.dirty && self.visible {
                self.paint()?;
                continue;
            }
            if !any {
                let ms = next_check.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
                if let Some(e) = self.x.next(ms)? {
                    self.event(e)?;
                }
            }
        }
    }
}

/// Opens a fixed-size window that lives in the notification area when closed.
pub fn run(o: Options, app: &mut dyn App) -> Res<Outcome> {
    let x = X::open()?;
    let c = &x.c;
    let db = x11rb::resource_manager::new_from_default(c)?;
    let dpi: f32 = db.get_value("Xft.dpi", "").ok().flatten().unwrap_or(96.0);
    let scale = (dpi / 96.0).clamp(1.0, 4.0);
    let pixels = ((o.width as f32 * scale) as u32, (o.height as f32 * scale) as u32);
    let handle = Handle::new(c, x.screen, &db)?.reply()?;
    let cursors = [handle.load_cursor(c, "left_ptr")?, handle.load_cursor(c, "hand2")?];
    let m = x.monitor_of(None).unwrap_or_default();
    let at = (m.x + (m.width as i32 - pixels.0 as i32).max(0) / 2, m.y + (m.height as i32 - pixels.1 as i32).max(0) / 2);
    let window = c.generate_id()?;
    let mask = EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::KEY_PRESS
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::LEAVE_WINDOW;
    let aux = CreateWindowAux::new().background_pixel(BG).event_mask(mask).cursor(cursors[0]);
    c.create_window(0, window, x.root, at.0 as i16, at.1 as i16, pixels.0 as u16, pixels.1 as u16, 0, WindowClass::INPUT_OUTPUT, 0, &aux)?;
    let icon = icon_png(o.title);
    x.describe(window, o.title, &super::startup::id(o.title), icon)?;
    let mut hints = WmSizeHints::new();
    hints.min_size = Some((pixels.0 as i32, pixels.1 as i32));
    hints.max_size = hints.min_size;
    hints.set_normal_hints(c, window)?;
    let gc = c.generate_id()?;
    c.create_gc(gc, window, &CreateGCAux::new())?;
    // Hear about a panel that starts later.
    c.change_window_attributes(x.root, &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY))?;
    let keyboard = Keyboard::load(&x)?;
    let tray = Tray::dock(&x, icon, o.title).unwrap_or_else(|e| {
        log!("tray: {e}");
        None
    });
    let mut win = Win {
        x,
        app,
        window,
        gc,
        keyboard,
        cursors,
        hand: false,
        scale,
        pixels,
        width: o.width as f32,
        title: o.title.into(),
        icon,
        input: Input { mouse: (-1.0, -1.0), ..Default::default() },
        focus: Focus::default(),
        visible: false,
        dirty: true,
        tray,
        menu: None,
        display_on: true,
    };
    win.app.started(Waker);
    if o.hidden {
        win.app.visible(false);
        if let Some(n) = &o.notice {
            notify(o.title, n);
        }
    } else {
        win.show()?;
    }
    let exit = win.run(o.hidden).unwrap_or_else(|e| {
        // The X server goes away when the user signs out.
        log!("window closed: {e}");
        Exit::Quit
    });
    Ok(Outcome { exit, hidden: !win.visible })
}
