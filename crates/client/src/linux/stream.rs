//! The full-screen viewer window: presents in step with the display and
//! forwards mouse and keyboard.
use super::decoder::{use_cpu, Picture};
use super::Gpu;
use crate::pacer::Pacer;
use crate::session::{Connected, End, Session, Shape};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use swiftscreen_core::geom::{letterbox, to_picture};
use swiftscreen_core::log;
use swiftscreen_core::os::keys::to_scan;
use swiftscreen_core::os::sys::asleep_us;
use swiftscreen_core::os::ui::icon_png;
use swiftscreen_core::os::wake;
use swiftscreen_core::os::x::{key, KeepAwake, Keyboard, Res, X};
use swiftscreen_core::util::{boost_thread, now_us};
use swiftscreen_core::wire::{Control, Datagram};
use swiftscreen_native::{text_image, Gl};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::present::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

struct Shared {
    session: Arc<Session>,
    /// Client area, packed as width << 32 | height.
    size: AtomicU64,
    video: AtomicU64,
    stats: AtomicBool,
    /// Keep a frame in hand to hide network jitter, rather than always showing the newest.
    smooth: bool,
    started: u64,
    scale: f32,
}

/// How long the keys are explained, and how long a first picture may take
/// before we say that something seems wrong.
const HINT_US: u64 = 5_000_000;
const PATIENCE_US: u64 = 4_000_000;

fn pack(w: u32, h: u32) -> u64 {
    (w as u64) << 32 | h as u64
}
fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// Tells when the display has moved on, so that each picture is chosen as late
/// as possible and no more than one ever waits in the driver's queue.
struct Vblank {
    x: X,
    window: Window,
    serial: u32,
    msc: u64,
    works: bool,
}

impl Vblank {
    fn new(window: Window) -> Res<Self> {
        let x = X::open()?;
        let works = x.c.extension_information(present::X11_EXTENSION_NAME)?.is_some();
        if works {
            x.c.present_query_version(1, 0)?.reply()?;
            let id = x.c.generate_id()?;
            x.c.present_select_input(id, window, present::EventMask::COMPLETE_NOTIFY)?.check()?;
        }
        Ok(Self { x, window, serial: 0, msc: 0, works })
    }

    /// Waits for the refresh after the one last seen.
    fn wait(&mut self, hz: u32) -> Res<()> {
        let limit = Duration::from_millis(2500 / hz.max(24) as u64 + 2);
        if !self.works {
            return Ok(()); // swapping still waits for the display
        }
        self.serial = self.serial.wrapping_add(1);
        self.x.c.present_notify_msc(self.window, self.serial, self.msc + 1, 0, 0)?;
        let end = Instant::now() + limit;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.x.next_quietly(left.as_millis() as i32)? {
                Some(Event::PresentCompleteNotify(e)) if e.kind == present::CompleteKind::NOTIFY_MSC => {
                    self.msc = e.msc;
                    if e.serial == self.serial {
                        return Ok(());
                    }
                }
                Some(_) => {}
                None if left.is_zero() => return Ok(()),
                None => {}
            }
        }
    }
}

/// A line of text, turned into an image only when it changes.
#[derive(Default)]
struct Label {
    text: String,
    size: (u32, u32),
}

const CURSOR: usize = 0;
const TOP: usize = 1;
const BOTTOM: usize = 2;

struct Renderer {
    gl: Gl,
    vblank: Vblank,
    cursor: Option<Arc<Shape>>,
    labels: [Label; 2],
    path: String,
}

impl Renderer {
    fn label(&mut self, slot: usize, s: &str, sh: &Shared, size: (u32, u32), bottom: bool) {
        let l = &mut self.labels[slot - 1];
        if l.text != s {
            let Some((w, h, d)) = text_image(s, 14.0 * sh.scale, size.0.saturating_sub(32)) else { return };
            self.gl.image(slot, (w, h), &d);
            *l = Label { text: s.into(), size: (w, h) };
        }
        let (w, h) = (l.size.0 as f32, l.size.1 as f32);
        let y = if bottom { size.1 as f32 - h - 24.0 * sh.scale } else { 16.0 * sh.scale };
        self.gl.draw(slot, 16.0 * sh.scale, y.max(0.0), w, h);
    }

    fn draw(&mut self, pic: Option<&Picture>, sh: &Shared, size: (u32, u32)) -> Res<()> {
        self.gl.begin(size, if pic.is_some() { 0 } else { 0x15181d });
        if let Some(p) = pic {
            let r = letterbox(p.size, size);
            if !self.gl.picture(&p.frame, r.left, r.top, r.right - r.left, r.bottom - r.top) {
                if use_cpu() {
                    log!("the graphics card's pictures can't be drawn, so the CPU takes over");
                    return Ok(());
                }
                return Err("the picture couldn't be drawn".into());
            }
            sh.video.store(pack(p.size.0, p.size.1), Relaxed);
            let path = self.gl.path();
            if path != self.path {
                log!("drawing pictures: {path}");
                self.path = path;
            }
            let shown = {
                let c = sh.session.cursor.lock().unwrap();
                c.shape.clone().filter(|_| c.visible).map(|s| (s, c.x as f32, c.y as f32))
            };
            if let Some((shape, x, y)) = shown {
                if self.cursor.as_ref().is_none_or(|s| !Arc::ptr_eq(s, &shape)) {
                    self.gl.image(CURSOR, shape.size, &shape.bgra);
                    self.cursor = Some(shape.clone());
                }
                let k = (r.right - r.left) as f32 / p.size.0.max(1) as f32;
                let (w, h) = (shape.size.0 as f32 * k, shape.size.1 as f32 * k);
                self.gl.draw(CURSOR, r.left as f32 + x * k, r.top as f32 + y * k, w, h);
            }
        }
        if sh.stats.load(Relaxed) {
            let r = sh.session.report.lock().unwrap().clone();
            let s = format!(
                "{:.0} fps shown of {:.0}   {:.1} Mbps   delay {:.1} ms (worst {:.1})   network {:.1} ms   loss {:.1}%",
                r.fps, r.decoded, r.mbps, r.delay_ms, r.delay_max_ms, r.rtt_ms, r.loss * 100.0
            );
            self.label(TOP, &s, sh, size, false);
        } else if pic.is_none() {
            let name = &sh.session.host_name;
            let s = match now_us() - sh.started > PATIENCE_US {
                true => format!("Connected to {name}, but it hasn't sent a picture yet. Is its screen on?"),
                false => format!("Waiting for {name}…"),
            };
            self.label(TOP, &s, sh, size, false);
        }
        if now_us() < sh.started + HINT_US {
            self.label(BOTTOM, "F11: window or full screen     Ctrl+Alt+S: statistics     Ctrl+Alt+Q: disconnect", sh, size, true);
        }
        Ok(())
    }

    fn run(&mut self, sh: &Shared) -> Res<()> {
        let s = &sh.session;
        let mut pacer = Pacer::default();
        let mut current: Option<Picture> = None;
        let mut hint = true;
        let mut drawn = false;
        while s.alive.load(Relaxed) {
            if s.pictures.lock().unwrap().is_empty() {
                let signalled = s.signal.wait(250);
                let hint_over = hint && now_us() >= sh.started + HINT_US;
                hint &= !hint_over;
                // Nothing new: leave the last image up and use no GPU at all.
                if !signalled && !hint_over && !sh.stats.load(Relaxed) && drawn && current.is_some() {
                    continue;
                }
            }
            self.vblank.wait(s.hz.load(Relaxed))?;
            let size = unpack(sh.size.load(Relaxed));
            if size.0 == 0 || size.1 == 0 {
                // Minimised: keep only the newest picture and idle.
                let mut q = s.pictures.lock().unwrap();
                while q.len() > 1 {
                    q.pop_front();
                }
                current = q.pop_front().or(current);
                drop(q);
                std::thread::sleep(Duration::from_millis(30));
                continue;
            }
            let fresh = {
                let mut q = s.pictures.lock().unwrap();
                let n = pacer.skip(q.len(), sh.smooth, now_us());
                q.drain(..n);
                s.counters.late.fetch_add(n as u32, Relaxed);
                q.pop_front()
            };
            let is_new = fresh.is_some();
            if is_new {
                current = fresh;
            }
            self.draw(current.as_ref(), sh, size)?;
            if !self.gl.present() {
                return Err("the window can't be drawn to any more".into());
            }
            drawn = true;
            if let (true, Some(p)) = (is_new, &current) {
                let c = &s.counters;
                let host_now = now_us() as i64 + s.clock.load(Relaxed);
                let age = (host_now - p.captured_us as i64).max(0) as u64;
                c.shown.fetch_add(1, Relaxed);
                c.latency_us.fetch_add(age, Relaxed);
                c.latency_max_us.fetch_max(age, Relaxed);
                c.latency_n.fetch_add(1, Relaxed);
            }
        }
        Ok(())
    }
}

struct View {
    x: X,
    window: Window,
    shared: Arc<Shared>,
    keyboard: Keyboard,
    /// By key code, with what was sent for it.
    keys: HashSet<(u8, u16, bool)>,
    last_mouse: Option<(i32, i32)>,
    /// Movement not sent yet; many small steps go out as one.
    moved: Option<(u16, u16)>,
    hidden_cursor: Cursor,
    cursor_hidden: bool,
}

impl View {
    fn map(&self, x: i16, y: i16) -> Option<(u16, u16)> {
        to_picture(unpack(self.shared.video.load(Relaxed)), unpack(self.shared.size.load(Relaxed)), x as i32, y as i32)
    }

    fn send_move(&mut self) {
        if let Some((x, y)) = self.moved.take() {
            self.shared.session.steer(unpack(self.shared.video.load(Relaxed)), x, y);
            self.shared.session.send(&Datagram::MouseMove { x, y });
        }
    }

    fn release_all(&mut self) {
        for (_, scan, extended) in self.keys.drain() {
            _ = self.shared.session.writer.send(&Control::Key { scan, extended, down: false });
        }
    }

    fn fullscreen(&self, how: u32) -> Res<()> {
        let a = &self.x.atoms;
        self.x.ask_wm(self.window, a._NET_WM_STATE, [how, a._NET_WM_STATE_FULLSCREEN, 0, 1, 0])
    }

    /// Returns false once the user wants to leave.
    fn key(&mut self, e: &KeyPressEvent, down: bool) -> Res<bool> {
        let session = self.shared.session.clone();
        let state = u16::from(e.state);
        let sym = self.keyboard.sym(e.detail, state & 0x6000); // the group, but no modifiers
        let held = self.keys.iter().any(|k| k.0 == e.detail);
        if sym == key::F11 {
            if down {
                self.fullscreen(2)?;
            }
            return Ok(true);
        }
        let (ctrl, alt) = (state & 4 != 0, state & 8 != 0);
        if down && ctrl && alt && (sym == 'q' as u32 || sym == 's' as u32) {
            if sym == 'q' as u32 {
                return Ok(false);
            }
            self.shared.stats.fetch_xor(true, Relaxed);
            session.redraw();
            return Ok(true);
        }
        if let Some((scan, extended)) = to_scan(e.detail) {
            if down {
                self.keys.insert((e.detail, scan, extended));
            } else {
                self.keys.retain(|k| k.0 != e.detail);
            }
            if down || held {
                _ = session.writer.send(&Control::Key { scan, extended, down });
            }
        }
        Ok(true)
    }

    fn event(&mut self, e: Event) -> Res<bool> {
        let session = self.shared.session.clone();
        if !matches!(e, Event::MotionNotify(_)) {
            self.send_move(); // clicks and keys must land after the movement before them
        }
        match e {
            Event::ConfigureNotify(e) if e.window == self.window => {
                self.shared.size.store(pack(e.width as u32, e.height as u32), Relaxed);
                session.redraw();
            }
            Event::Expose(_) => session.redraw(),
            Event::UnmapNotify(e) if e.window == self.window => self.shared.size.store(0, Relaxed),
            Event::MapNotify(e) if e.window == self.window => {
                let g = self.x.c.get_geometry(self.window)?.reply()?;
                self.shared.size.store(pack(g.width as u32, g.height as u32), Relaxed);
                session.redraw();
            }
            Event::MotionNotify(e) => {
                let at = (e.event_x as i32, e.event_y as i32);
                // Only real movement may drag the host's cursor here.
                let last = self.last_mouse.replace(at);
                if last.is_some_and(|l| l != at) {
                    self.moved = self.map(e.event_x, e.event_y).or(self.moved);
                }
            }
            Event::ButtonPress(ButtonPressEvent { detail, event_x, event_y, .. })
            | Event::ButtonRelease(ButtonReleaseEvent { detail, event_x, event_y, .. }) => {
                let down = matches!(e, Event::ButtonPress(_));
                match detail {
                    4..=7 if down => {
                        let delta = if matches!(detail, 4 | 7) { 120 } else { -120 };
                        _ = session.writer.send(&Control::Wheel { delta, horizontal: detail > 5 });
                    }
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
                        if let Some((x, y)) = self.map(event_x, event_y) {
                            _ = session.writer.send(&Control::Button { button, down, x, y });
                        }
                    }
                }
            }
            Event::KeyPress(e) => return self.key(&e, true),
            Event::KeyRelease(e) => return self.key(&e, false),
            Event::MappingNotify(_) => self.keyboard = Keyboard::load(&self.x)?,
            Event::FocusOut(_) => self.release_all(),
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
                // The host's cursor is drawn in the picture instead of ours.
                let hide = self.shared.video.load(Relaxed) != 0;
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
            self.send_move();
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

/// OpenGL on the graphics card, or if its driver fails, on the CPU.
fn open_gl(window: Window) -> Result<Gl, String> {
    Gl::new(window).or_else(|e| {
        log!("OpenGL: {e}. Trying without the graphics card.");
        std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
        Gl::new(window)
    })
}

/// Shows the stream until it ends, and says why it did.
pub fn run(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> End {
    let session = connected.session.clone();
    if let Err(e) = run_inner(connected, smooth, windowed, stats) {
        log!("viewer failed: {e}");
        session.end(End::Problem(format!("Couldn't show the video ({e}).")));
    }
    let why = session.ended.lock().unwrap().take();
    why.unwrap_or(End::Here)
}

fn run_inner(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> Res<()> {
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
    let m = x.monitor_of(None)?;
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

    let shared = Arc::new(Shared {
        session: session.clone(),
        size: AtomicU64::new(pack(size.0, size.1)),
        video: AtomicU64::new(0),
        stats: AtomicBool::new(stats),
        smooth,
        started: now_us(),
        scale: (dpi / 96.0).clamp(1.0, 4.0),
    });
    log!("viewer: {}x{} at {},{} on {} at {} Hz, window manager {}", size.0, size.1, at.0, at.1, m.name, m.hz, x.window_manager());
    let keyboard = Keyboard::load(&x)?;
    let _awake = KeepAwake::new();
    session.window.store(window as isize, Relaxed);
    let (session, mut threads) = connected.run(Gpu);
    let sh = shared.clone();
    threads.push(std::thread::spawn(move || {
        boost_thread();
        // OpenGL belongs to the thread that sets it up.
        let r = open_gl(window).map_err(Into::into).and_then(|gl| {
            log!("drawing with {}", gl.about());
            let vblank = Vblank::new(window)?;
            Renderer { gl, vblank, cursor: None, labels: Default::default(), path: String::new() }.run(&sh)
        });
        if let Err(e) = r {
            log!("render: {e}");
            sh.session.end(End::Problem(format!("Couldn't show the video ({e}).")));
        }
    }));

    let mut view = View {
        x,
        window,
        shared,
        keyboard,
        keys: HashSet::new(),
        last_mouse: None,
        moved: None,
        hidden_cursor,
        cursor_hidden: false,
    };
    let r = view.run();
    view.release_all();
    session.leave();
    for t in threads {
        _ = t.join();
    }
    session.pictures.lock().unwrap().clear();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use swiftscreen_native::Frame;

    /// The left half in one colour and the right half in another, as (Y, Cb, Cr).
    fn halves(left: [u8; 3], right: [u8; 3]) -> Frame {
        let (w, h) = (320usize, 180usize);
        let mut v = vec![0; w * h * 3 / 2];
        for y in 0..h {
            v[y * w..][..w / 2].fill(left[0]);
            v[y * w + w / 2..][..w / 2].fill(right[0]);
        }
        for (i, c) in v[w * h..].iter_mut().enumerate() {
            let side = if i % w < w / 2 { left } else { right };
            *c = side[1 + i % 2];
        }
        Frame::from_nv12(&v, (w as u32, h as u32), 0).unwrap()
    }

    /// Draws into a real window, so it needs an X server and does nothing without one.
    #[test]
    fn draws_the_right_colours() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let x = X::open().unwrap();
        let w = x.c.generate_id().unwrap();
        let aux = CreateWindowAux::new().override_redirect(1);
        x.c.create_window(0, w, x.root, 0, 0, 320, 180, 0, WindowClass::INPUT_OUTPUT, 0, &aux).unwrap();
        x.c.map_window(w).unwrap();
        x.c.sync().unwrap();
        let mut gl = open_gl(w).unwrap();
        println!("{}", gl.about());
        let (red, blue) = ([63, 102, 240], [32, 240, 118]);
        gl.begin((320, 180), 0);
        assert!(gl.picture(&halves(red, blue), 0, 0, 320, 180));
        let near = |c: [u8; 4], want: [u8; 3]| c.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 4);
        let (a, b) = (gl.read(40, 90), gl.read(280, 90));
        assert!(near(a, [255, 0, 0]) && near(b, [0, 0, 255]), "{a:?} {b:?}");
        assert_eq!(gl.path(), "CPU");
        assert!(gl.present());
        // What the check on pictures from the GPU would say.
        let (white, black) = ([235, 128, 128], [16, 128, 128]);
        assert!(!gl.mistrusts(&halves(white, black), &halves(white, black)));
        assert!(gl.mistrusts(&halves(white, black), &halves(black, black)));
        assert!(gl.mistrusts(&halves(white, black), &halves(black, white)));
        assert!(gl.mistrusts(&halves(black, black), &halves([80, 90, 60], [80, 90, 60])));
    }
}
