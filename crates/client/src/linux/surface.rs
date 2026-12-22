//! Drawing into the viewer's window with OpenGL, in step with the display.
use super::decoder::use_cpu;
use crate::player::Picture;
use std::time::{Duration, Instant};
use swiftscreen_core::geom::Rect;
use swiftscreen_core::log;
use swiftscreen_core::os::x::{Res, X};
use swiftscreen_native::Gl;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::present::{self, ConnectionExt as _};
use x11rb::protocol::xproto::Window;
use x11rb::protocol::Event;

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

/// Has Mesa do OpenGL on the CPU from now on. NVIDIA's own OpenGL can't do that,
/// and is passed over if nothing has been drawn yet.
pub fn draw_on_cpu() {
    std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
    let mesa = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";
    if std::path::Path::new(mesa).exists() {
        std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", mesa);
    }
}

/// OpenGL on the graphics card, or if its driver fails, on the CPU.
pub fn open_gl(window: Window) -> Result<Gl, String> {
    Gl::new(window).or_else(|e| {
        log!("OpenGL: {e}. Trying without the graphics card.");
        draw_on_cpu();
        Gl::new(window)
    })
}

/// Stays on the thread that opened it, as OpenGL belongs to that one.
pub struct Surface {
    gl: Gl,
    vblank: Vblank,
    path: String,
}

impl Surface {
    pub fn open(window: Window) -> Result<Self, String> {
        let gl = open_gl(window)?;
        log!("drawing with {}", gl.about());
        let vblank = Vblank::new(window).map_err(|e| e.to_string())?;
        Ok(Self { gl, vblank, path: String::new() })
    }
    pub fn wait(&mut self, hz: u32) -> Result<(), String> {
        self.vblank.wait(hz).map_err(|e| e.to_string())
    }
    pub fn rest(&mut self) {}
    pub fn begin(&mut self, size: (u32, u32), rgb: u32) -> bool {
        self.gl.begin(size, rgb);
        true
    }
    /// False if it couldn't be drawn, but something has been done about it.
    pub fn picture(&mut self, p: &Picture, r: Rect) -> Result<bool, String> {
        if !self.gl.picture(&p.frame, r.left, r.top, r.right - r.left, r.bottom - r.top) {
            if use_cpu() {
                log!("the graphics card's pictures can't be drawn, so the CPU takes over");
                return Ok(false);
            }
            return Err("the picture couldn't be drawn".into());
        }
        let path = self.gl.path();
        if path != self.path {
            log!("drawing pictures: {path}");
            self.path = path;
        }
        Ok(true)
    }
    pub fn image(&mut self, slot: usize, size: (u32, u32), bgra: &[u8]) {
        self.gl.image(slot, size, bgra);
    }
    pub fn draw(&mut self, slot: usize, x: f32, y: f32, w: f32, h: f32) {
        self.gl.draw(slot, x, y, w, h);
    }
    pub fn present(&mut self) -> Result<(), String> {
        if self.gl.present() { Ok(()) } else { Err("the window can't be drawn to any more".into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swiftscreen_native::Frame;
    use x11rb::protocol::xproto::*;
    use x11rb::wrapper::ConnectionExt as _;

    /// The left half in one colour and the right half in another, as (Y, Cb, Cr).
    fn halves(left: [u8; 3], right: [u8; 3]) -> Frame {
        Frame::from_nv12(&crate::sample::halves(left, right), (320, 180), 0).unwrap()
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
