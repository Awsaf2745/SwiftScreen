//! X11 helpers shared by the app window, the viewer and the host.
use super::{native, wake};
use std::error::Error;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::{dpms, screensaver, Event};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        WM_PROTOCOLS, WM_DELETE_WINDOW, WM_CHANGE_STATE, UTF8_STRING, CLIPBOARD, MANAGER,
        SWIFTSCREEN_PASTE,
        _NET_WM_NAME, _NET_WM_ICON, _NET_WM_PID, _NET_WM_STATE, _NET_WM_STATE_FULLSCREEN, _NET_ACTIVE_WINDOW,
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_POPUP_MENU, _NET_WM_BYPASS_COMPOSITOR, _NET_SUPPORTING_WM_CHECK,
        _NET_SYSTEM_TRAY_OPCODE, _NET_SYSTEM_TRAY_VISUAL, _XEMBED_INFO, _GTK_THEME_VARIANT,
    }
}

pub struct X {
    pub c: RustConnection,
    pub screen: usize,
    pub root: Window,
    pub atoms: Atoms,
}

/// A monitor as X11 describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub primary: bool,
}

impl Monitor {
    pub fn has(&self, (x, y): (i32, i32)) -> bool {
        x >= self.x && x < self.x + self.width as i32 && y >= self.y && y < self.y + self.height as i32
    }
}

pub fn refresh_rate(m: &randr::ModeInfo) -> f64 {
    let mut total = m.htotal as f64 * m.vtotal as f64;
    if m.mode_flags.contains(randr::ModeFlag::DOUBLE_SCAN) {
        total *= 2.0;
    }
    if m.mode_flags.contains(randr::ModeFlag::INTERLACE) {
        total /= 2.0;
    }
    if total > 0.0 { m.dot_clock as f64 / total } else { 0.0 }
}

impl X {
    pub fn open() -> Res<Self> {
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let (c, screen) = x11rb::connect(None)?;
        // A new connection gets the numbers of one that has closed. A window
        // manager still busy tidying up after the old window would do that to the
        // new one, and take away its full screen. So start at other numbers.
        for _ in 0..OPENED.fetch_add(1, Relaxed) % 1000 * 50 {
            c.generate_id()?;
        }
        let atoms = Atoms::new(&c)?.reply()?;
        let root = c.setup().roots[screen].root;
        Ok(Self { c, screen, root, atoms })
    }

    pub fn info(&self) -> &Screen {
        &self.c.setup().roots[self.screen]
    }

    /// The next event, waiting up to `ms`. None on timeout or when woken.
    pub fn next(&self, ms: i32) -> Res<Option<Event>> {
        self.c.flush()?;
        if let Some(e) = self.c.poll_for_event()? {
            return Ok(Some(e));
        }
        if ms != 0 {
            wake::wait(Some(self.c.stream().as_raw_fd()), ms);
            return Ok(self.c.poll_for_event()?);
        }
        Ok(None)
    }

    /// Like `next`, but leaves the process-wide wake signal alone.
    pub fn next_quietly(&self, ms: i32) -> Res<Option<Event>> {
        self.c.flush()?;
        if let Some(e) = self.c.poll_for_event()? {
            return Ok(Some(e));
        }
        if ms > 0 {
            let mut p = libc::pollfd { fd: self.c.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut p, 1, ms) };
        }
        Ok(self.c.poll_for_event()?)
    }

    /// Always at least one, and always one of them the main one.
    pub fn monitors(&self) -> Res<Vec<Monitor>> {
        let mut all = self.listed_monitors().unwrap_or_default();
        if all.is_empty() {
            // Some remote desktops don't list any. Theirs is all there is.
            let g = self.c.get_geometry(self.root)?.reply()?;
            all.push(Monitor { name: "screen".into(), width: g.width.into(), height: g.height.into(), ..Default::default() });
        }
        if !all.iter().any(|m| m.primary) {
            all[0].primary = true;
        }
        Ok(all)
    }

    fn listed_monitors(&self) -> Res<Vec<Monitor>> {
        let c = &self.c;
        let res = c.randr_get_screen_resources_current(self.root)?.reply()?;
        let mut out = vec![];
        for m in c.randr_get_monitors(self.root, true)?.reply()?.monitors {
            let name = String::from_utf8_lossy(&c.get_atom_name(m.name)?.reply()?.name).into_owned();
            let mut hz = 0.0;
            for o in &m.outputs {
                let Ok(o) = c.randr_get_output_info(*o, res.config_timestamp)?.reply() else { continue };
                if o.crtc == 0 {
                    continue;
                }
                let Ok(k) = c.randr_get_crtc_info(o.crtc, res.config_timestamp)?.reply() else { continue };
                hz = res.modes.iter().find(|r| r.id == k.mode).map_or(0.0, refresh_rate).max(hz);
            }
            out.push(Monitor {
                name,
                x: m.x as i32,
                y: m.y as i32,
                width: m.width as u32,
                height: m.height as u32,
                hz: hz.round() as u32,
                primary: m.primary,
            });
        }
        Ok(out)
    }

    /// The monitor a visible window is on, or else the one with the mouse.
    pub fn monitor_of(&self, window: Option<Window>) -> Res<Monitor> {
        let all = self.monitors()?;
        let mut at = None;
        if let Some(w) = window.filter(|w| *w != 0) {
            let shown = self.c.get_window_attributes(w)?.reply().is_ok_and(|a| a.map_state == MapState::VIEWABLE);
            if let (true, Ok(g)) = (shown, self.c.get_geometry(w)?.reply()) {
                let p = self.c.translate_coordinates(w, self.root, g.width as i16 / 2, g.height as i16 / 2)?.reply()?;
                at = Some((p.dst_x as i32, p.dst_y as i32));
            }
        }
        let at = match at {
            Some(p) => p,
            None => {
                let p = self.c.query_pointer(self.root)?.reply()?;
                (p.root_x as i32, p.root_y as i32)
            }
        };
        all.iter().find(|m| m.has(at)).or(all.iter().find(|m| m.primary)).cloned().ok_or_else(|| "no monitor".into())
    }

    /// Whether the screen is on. PCs that can't say count as on.
    pub fn display_on(&self) -> bool {
        let state = || -> Res<bool> {
            if self.c.extension_information(dpms::X11_EXTENSION_NAME)?.is_none() {
                return Ok(true);
            }
            let i = dpms::info(&self.c)?.reply()?;
            Ok(!i.state || i.power_level == dpms::DPMSMode::ON)
        };
        state().unwrap_or(true)
    }

    /// Title, icon, class and the close button's protocol.
    pub fn describe(&self, w: Window, title: &str, app: &str, icon: &[u8]) -> Res<()> {
        let (c, a) = (&self.c, &self.atoms);
        c.change_property8(PropMode::REPLACE, w, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes())?;
        c.change_property8(PropMode::REPLACE, w, a._NET_WM_NAME, a.UTF8_STRING, title.as_bytes())?;
        c.change_property8(PropMode::REPLACE, w, a._GTK_THEME_VARIANT, a.UTF8_STRING, b"dark")?;
        c.change_property32(PropMode::REPLACE, w, a.WM_PROTOCOLS, AtomEnum::ATOM, &[a.WM_DELETE_WINDOW])?;
        c.change_property32(PropMode::REPLACE, w, a._NET_WM_PID, AtomEnum::CARDINAL, &[std::process::id()])?;
        let class = [app.as_bytes(), b"\0", app.as_bytes(), b"\0"].concat();
        c.change_property8(PropMode::REPLACE, w, AtomEnum::WM_CLASS, AtomEnum::STRING, &class)?;
        let mut data = vec![];
        for s in [16u32, 32, 48, 128] {
            if let Some(p) = native::icon(icon, s) {
                data.extend([s, s]);
                data.extend(p.as_chunks::<4>().0.iter().map(|p| straight(*p)));
            }
        }
        c.change_property32(PropMode::REPLACE, w, a._NET_WM_ICON, AtomEnum::CARDINAL, &data)?;
        Ok(())
    }

    /// Asks the window manager for something about one of our windows.
    pub fn ask_wm(&self, w: Window, kind: Atom, data: [u32; 5]) -> Res<()> {
        let e = ClientMessageEvent::new(32, w, kind, data);
        self.c.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, e)?;
        Ok(())
    }

    /// Copies BGRX or BGRA rows to a window, in pieces the server accepts.
    #[allow(clippy::too_many_arguments)]
    pub fn put(&self, to: Drawable, gc: Gcontext, w: u32, h: u32, depth: u8, data: &[u8], stride: usize) -> Res<()> {
        let row = w as usize * 4;
        if row == 0 {
            return Ok(());
        }
        let rows = ((self.c.maximum_request_bytes().min(4 << 20) - 64) / row).max(1);
        let mut piece = Vec::with_capacity(rows * row);
        for y in (0..h as usize).step_by(rows) {
            let n = rows.min(h as usize - y);
            piece.clear();
            for r in y..y + n {
                piece.extend_from_slice(&data[r * stride..r * stride + row]);
            }
            self.c.put_image(ImageFormat::Z_PIXMAP, to, gc, w as u16, n as u16, 0, y as i16, 0, depth, &piece)?;
        }
        Ok(())
    }

    /// The window manager's name, such as "Xfwm4" or "Mutter (Muffin)".
    pub fn window_manager(&self) -> String {
        let read = || -> Res<String> {
            let p = self.c.get_property(false, self.root, self.atoms._NET_SUPPORTING_WM_CHECK, AtomEnum::WINDOW, 0, 1)?.reply()?;
            let w = p.value32().and_then(|mut v| v.next()).ok_or("no window manager")?;
            let n = self.c.get_property(false, w, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING, 0, 64)?.reply()?;
            Ok(String::from_utf8_lossy(&n.value).into_owned())
        };
        read().unwrap_or_default()
    }
}

/// Premultiplied BGRA bytes to a straight-alpha 0xAARRGGBB number.
fn straight([b, g, r, a]: [u8; 4]) -> u32 {
    let f = |v: u8| if a == 0 { 0 } else { (v as u32 * 255 / a as u32).min(255) };
    (a as u32) << 24 | f(r) << 16 | f(g) << 8 | f(b)
}

/// What the keys on this keyboard mean.
pub struct Keyboard {
    first: u8,
    per: usize,
    syms: Vec<Keysym>,
}

pub mod key {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const F11: u32 = 0xffc8;
    pub const LEFT_TAB: u32 = 0xfe20;
    pub const KP_ENTER: u32 = 0xff8d;
}

impl Keyboard {
    pub fn load(x: &X) -> Res<Self> {
        let s = x.c.setup();
        let r = x.c.get_keyboard_mapping(s.min_keycode, s.max_keycode - s.min_keycode + 1)?.reply()?;
        Ok(Self { first: s.min_keycode, per: r.keysyms_per_keycode as usize, syms: r.keysyms })
    }

    fn at(&self, code: u8, column: usize) -> u32 {
        let i = (code.saturating_sub(self.first)) as usize * self.per + column;
        if column < self.per { self.syms.get(i).copied().unwrap_or(0) } else { 0 }
    }

    /// The key's meaning, given the modifiers held.
    pub fn sym(&self, code: u8, state: u16) -> u32 {
        let group = if state >> 13 & 3 == 1 && self.at(code, 2) != 0 { 2 } else { 0 };
        let shift = state & 1 != 0;
        let upper = self.at(code, group + 1);
        let keypad = (0xff80..=0xffbd).contains(&upper) || upper == 0xffae;
        let second = if keypad { shift != (state & 0x10 != 0) } else { shift };
        let s = if second && upper != 0 { upper } else { self.at(code, group) };
        // Caps Lock affects letters only.
        match char::from_u32(s) {
            Some(c) if c.is_ascii_lowercase() && state & 2 != 0 => c.to_ascii_uppercase() as u32,
            _ => s,
        }
    }
}

/// The character a key symbol types, if it does.
pub fn sym_char(s: u32) -> Option<char> {
    match s {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(s),
        0xffaa..=0xffb9 => char::from_u32(s - 0xff80), // keypad digits and signs
        0x0100_0100..=0x0110_ffff => char::from_u32(s - 0x0100_0000),
        _ => None,
    }
}

/// Keeps the screen on and the PC awake for as long as it exists.
pub struct KeepAwake(Arc<AtomicBool>, std::thread::Thread);

impl KeepAwake {
    pub fn new() -> Self {
        let on = Arc::new(AtomicBool::new(true));
        let still = on.clone();
        let t = std::thread::spawn(move || {
            let Ok(x) = X::open() else { return };
            // Lasts until the connection closes.
            if x.c.extension_information(screensaver::X11_EXTENSION_NAME).ok().flatten().is_some() {
                _ = screensaver::query_version(&x.c, 1, 1).map(|c| c.reply());
                _ = screensaver::suspend(&x.c, 1);
            }
            while still.load(Relaxed) {
                // Desktops run their own idle timers; this restarts those too.
                if x.c.force_screen_saver(ScreenSaver::RESET).is_err() || x.c.flush().is_err() {
                    return;
                }
                std::thread::park_timeout(Duration::from_secs(20));
            }
        });
        Self(on, t.thread().clone())
    }
}

impl Default for KeepAwake {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.0.store(false, Relaxed);
        self.1.unpark();
    }
}

/// Why this session can't be captured, if it can't.
pub fn unsupported_session() -> Option<&'static str> {
    let wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"));
    wayland.then_some(
        "This desktop is running on Wayland, which SwiftScreen Host can't share yet. Sign out, choose an X11 or Xorg session on the sign-in screen, and try again.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_mean_what_they_type() {
        // One key: a A; one keypad key: Home 7.
        let k = Keyboard { first: 8, per: 2, syms: vec![0x61, 0x41, 0xff95, 0xffb7] };
        assert_eq!((k.sym(8, 0), k.sym(8, 1), k.sym(8, 2)), (0x61, 0x41, 0x41));
        assert_eq!((k.sym(9, 0), k.sym(9, 0x10), k.sym(9, 0x11)), (0xff95, 0xffb7, 0xff95));
        assert_eq!(k.sym(200, 0), 0);
        assert_eq!((sym_char(0xffb7), sym_char(0xffae), sym_char(0x61), sym_char(key::TAB)), (Some('7'), Some('.'), Some('a'), None));
        assert_eq!(straight([64, 0, 0, 128]), 0x8000007f);
    }
}
