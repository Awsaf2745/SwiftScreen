//! Copies what changed on one monitor, told by the X server's damage reports.
//! The cursor comes separately so that moving it never costs an encoded frame.
use crate::stream::{Pointer, Update};
use std::time::{Duration, Instant};
use swiftscreen_core::geom::Rect;
use swiftscreen_core::log;
use swiftscreen_core::os::x::{Res, X};
use swiftscreen_core::util::now_us;
use swiftscreen_core::wire::Control;
use swiftscreen_native::bgrx_to_nv12;
use x11rb::connection::Connection;
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;

/// Memory shared with the X server, so pictures don't pass through a socket.
struct Shared {
    seg: shm::Seg,
    data: *mut u8,
    len: usize,
}

impl Shared {
    fn new(x: &X, len: usize) -> Res<Self> {
        unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
            if id < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let data = libc::shmat(id, std::ptr::null(), 0);
            let attach = || -> Res<shm::Seg> {
                let seg = x.c.generate_id()?;
                x.c.shm_attach(seg, id as u32, false)?.check()?;
                Ok(seg)
            };
            let seg = if data as isize == -1 { Err("shmat failed".into()) } else { attach() };
            // Marked for removal now, so it can't outlive both sides.
            libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut());
            match seg {
                Ok(seg) => Ok(Self { seg, data: data as *mut u8, len }),
                Err(e) => {
                    if data as isize != -1 {
                        libc::shmdt(data);
                    }
                    Err(e)
                }
            }
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.data, self.len) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { libc::shmdt(self.data as *const _) };
    }
}

pub struct Capture {
    x: X,
    device: String,
    /// The monitor's place on the desktop.
    pub rect: Rect,
    /// How often it may change at most.
    pub hz: u32,
    /// Even width and height of the picture.
    pub size: (u32, u32),
    /// The current picture.
    nv12: Vec<u8>,
    shared: Option<Shared>,
    damage: damage::Damage,
    region: xfixes::Region,
    dirty: bool,
    first: bool,
    moved: bool,
    reshaped: bool,
    hot: (i32, i32),
    pointer: (i32, i32, bool),
    /// Some drivers never report what full-screen 3D draws. A look now and
    /// then notices that, and from then on every refresh is compared instead.
    next_look: Instant,
    missed: u32,
    blind: bool,
}

const LOOK: Duration = Duration::from_millis(500);

impl Capture {
    /// The X server reports changes whenever they happen.
    pub const KEEPS_TIME: bool = false;

    pub fn open(device: &str, want: (u32, u32, u32), is_virtual: bool) -> Res<Self> {
        let x = X::open()?;
        let m = x.monitors()?.into_iter().find(|m| m.name == device).ok_or_else(|| format!("{device} isn't there"))?;
        let s = x.info();
        let bits = x.c.setup().pixmap_formats.iter().find(|f| f.depth == s.root_depth).map(|f| f.bits_per_pixel);
        if s.root_depth != 24 || bits != Some(32) {
            return Err(format!("this desktop uses {}-bit colour, and only the usual 24-bit is supported", s.root_depth).into());
        }
        let size = (m.width & !1, m.height & !1);
        let c = &x.c;
        c.damage_query_version(1, 1)?.reply()?;
        c.xfixes_query_version(5, 0)?.reply()?;
        c.randr_query_version(1, 5)?.reply()?;
        c.xinput_xi_query_version(2, 2)?.reply()?;
        let shared = Shared::new(&x, size.0 as usize * size.1 as usize * 4).map_err(|e| log!("no shared memory: {e}")).ok();
        let (damage, region) = (c.generate_id()?, c.generate_id()?);
        c.damage_create(damage, x.root, damage::ReportLevel::NON_EMPTY)?.check()?;
        c.xfixes_create_region(region, &[])?;
        c.xfixes_select_cursor_input(x.root, xfixes::CursorNotifyMask::DISPLAY_CURSOR)?;
        c.randr_select_input(x.root, randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE)?;
        let motion = xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![xinput::XIEventMask::RAW_MOTION] };
        c.xinput_xi_select_events(x.root, &[motion])?;
        Ok(Self {
            device: device.into(),
            rect: Rect { left: m.x, top: m.y, right: m.x + m.width as i32, bottom: m.y + m.height as i32 },
            // Programs may draw a virtual screen faster than its nominal rate,
            // because nothing real is waiting for a refresh.
            hz: if is_virtual || m.hz == 0 { want.2 } else { m.hz.min(want.2) },
            size,
            nv12: vec![0; size.0 as usize * size.1 as usize * 3 / 2],
            shared,
            damage,
            region,
            dirty: true,
            first: true,
            moved: true,
            reshaped: true,
            hot: (0, 0),
            pointer: (i32::MIN, 0, false),
            next_look: Instant::now() + LOOK,
            missed: 0,
            blind: false,
            x,
        })
    }

    pub fn picture(&self) -> &[u8] {
        &self.nv12
    }

    /// Copies part of the monitor into the picture. Positions are even.
    fn copy(&mut self, x: usize, y: usize, w: usize, h: usize) -> Res<()> {
        let (gx, gy) = ((self.rect.left + x as i32) as i16, (self.rect.top + y as i32) as i16);
        let size = (self.size.0 as usize, self.size.1 as usize);
        let (gw, gh, zpixmap) = (w as u16, h as u16, u8::from(ImageFormat::Z_PIXMAP));
        match &self.shared {
            Some(s) => {
                self.x.c.shm_get_image(self.x.root, gx, gy, gw, gh, !0, zpixmap, s.seg, 0)?.reply()?;
                bgrx_to_nv12(s.bytes(), w * 4, &mut self.nv12, size, x, y, w, h);
            }
            None => {
                let i = self.x.c.get_image(ImageFormat::Z_PIXMAP, self.x.root, gx, gy, gw, gh, !0)?.reply()?;
                bgrx_to_nv12(&i.data, w * 4, &mut self.nv12, size, x, y, w, h);
            }
        }
        Ok(())
    }

    fn take(&mut self, e: Event) -> Res<()> {
        match e {
            Event::DamageNotify(_) => self.dirty = true,
            Event::XfixesCursorNotify(_) => self.reshaped = true,
            Event::XinputRawMotion(_) => self.moved = true,
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                let now = self.x.monitors()?.into_iter().find(|m| m.name == self.device);
                let same = |m: &swiftscreen_core::os::x::Monitor| {
                    (m.x, m.y, m.width, m.height) == (self.rect.left, self.rect.top, (self.rect.right - self.rect.left) as u32, (self.rect.bottom - self.rect.top) as u32)
                };
                if !now.is_some_and(|m| same(&m)) {
                    return Err("the display changed".into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The changed part of this monitor, as an even-aligned (x, y, w, h).
    fn changed(&mut self) -> Res<Option<(usize, usize, usize, usize)>> {
        let c = &self.x.c;
        // Emptied before copying: anything drawn from here on is reported anew.
        c.damage_subtract(self.damage, x11rb::NONE, self.region)?;
        let r = c.xfixes_fetch_region(self.region)?.reply()?;
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        if std::mem::take(&mut self.first) {
            return Ok(Some((0, 0, w as usize, h as usize)));
        }
        let mut b: Option<(i32, i32, i32, i32)> = None;
        for r in &r.rectangles {
            let (x, y) = (r.x as i32 - self.rect.left, r.y as i32 - self.rect.top);
            let (l, t, r, d) = (x.max(0), y.max(0), (x + r.width as i32).min(w), (y + r.height as i32).min(h));
            if l < r && t < d {
                b = Some(b.map_or((l, t, r, d), |b| (b.0.min(l), b.1.min(t), b.2.max(r), b.3.max(d))));
            }
        }
        Ok(b.map(|(l, t, r, d)| {
            let (l, t, r, d) = (l & !1, t & !1, ((r + 1) & !1).min(w), ((d + 1) & !1).min(h));
            (l as usize, t as usize, (r - l) as usize, (d - t) as usize)
        }))
    }

    /// Copies everything and compares. True if anything is different.
    fn look(&mut self) -> Res<bool> {
        self.next_look = Instant::now() + LOOK;
        let old = self.nv12.clone();
        self.copy(0, 0, self.size.0 as usize, self.size.1 as usize)?;
        Ok(old != self.nv12)
    }

    /// Waits for the next change. An error means the display changed and must
    /// be opened again.
    pub fn next(&mut self, timeout: Duration) -> Res<Update> {
        let end = Instant::now() + timeout;
        let mut up = Update::default();
        loop {
            while let Some(e) = self.x.next_quietly(0)? {
                self.take(e)?;
            }
            if std::mem::take(&mut self.dirty) {
                let at = now_us();
                if let Some((x, y, w, h)) = self.changed()? {
                    self.copy(x, y, w, h)?;
                    up.frame = Some(at);
                }
            } else if self.blind || Instant::now() >= self.next_look {
                let at = now_us();
                if self.look()? {
                    up.frame = Some(at);
                    // A report that was merely on its way doesn't count.
                    std::thread::sleep(Duration::from_millis(2));
                    while let Some(e) = self.x.next_quietly(0)? {
                        self.take(e)?;
                    }
                    if !self.dirty && !self.blind {
                        self.missed += 1;
                        if self.missed == 3 {
                            log!("the X server doesn't report all changes, so comparing pictures instead");
                            self.blind = true;
                        }
                    }
                }
            }
            if std::mem::take(&mut self.reshaped) {
                up.shape = self.read_shape()?;
                self.moved = true;
            }
            if std::mem::take(&mut self.moved) || up.frame.is_some() {
                up.pointer = self.read_pointer()?;
            }
            let left = end.saturating_duration_since(Instant::now());
            if up.frame.is_some() || up.pointer.is_some() || up.shape.is_some() || left.is_zero() || self.blind {
                return Ok(up);
            }
            if let Some(e) = self.x.next_quietly(left.as_millis() as i32 + 1)? {
                self.take(e)?;
            }
        }
    }

    fn read_pointer(&mut self) -> Res<Option<Pointer>> {
        let p = self.x.c.query_pointer(self.x.root)?.reply()?;
        let (x, y) = (p.root_x as i32, p.root_y as i32);
        let r = self.rect;
        let visible = x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let now = (x - r.left - self.hot.0, y - r.top - self.hot.1, visible);
        // Movement on other monitors is of no interest.
        if now == self.pointer || !visible && !self.pointer.2 && self.pointer.0 != i32::MIN {
            return Ok(None);
        }
        self.pointer = now;
        Ok(Some(Pointer { x: now.0, y: now.1, visible }))
    }

    fn read_shape(&mut self) -> Res<Option<Control>> {
        let i = self.x.c.xfixes_get_cursor_image()?.reply()?;
        if i.width == 0 || i.height == 0 || i.width > 512 || i.height > 512 || i.cursor_image.len() != i.width as usize * i.height as usize {
            return Ok(None);
        }
        self.hot = (i.xhot as i32, i.yhot as i32);
        Ok(Some(Control::CursorShape {
            hot_x: i.xhot,
            hot_y: i.yhot,
            width: i.width,
            height: i.height,
            bgra: i.cursor_image.iter().flat_map(|p| straight(*p)).collect(),
        }))
    }
}

/// Premultiplied 0xAARRGGBB to straight-alpha BGRA bytes.
fn straight(p: u32) -> [u8; 4] {
    let a = p >> 24;
    let f = |v: u32| ((v & 255) * 255).checked_div(a).unwrap_or(0).min(255) as u8;
    [f(p), f(p >> 8), f(p >> 16), a as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_and_colour_conversion() {
        assert_eq!(straight(0x80400000), [0, 0, 127, 128]);
        assert_eq!(straight(0x00ffffff), [0; 4]);
        // 4x2: two red pixels, then two white ones, inside a larger black picture.
        let row = [0, 0, 255, 0, 0, 0, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0u8];
        let mut p = vec![16u8; 8 * 4];
        p.extend([128; 8 * 2]);
        bgrx_to_nv12(&[row, row].concat(), 16, &mut p, (8, 4), 2, 2, 4, 2);
        assert_eq!(p[2 * 8..3 * 8], [16, 16, 63, 63, 235, 235, 16, 16]);
        assert_eq!(p[32 + 8..], [128, 128, 102, 240, 128, 128, 128, 128]);
        assert!(p[..16].iter().all(|v| *v == 16));
    }
}
