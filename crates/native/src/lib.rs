//! Safe wrappers around the C parts. Empty anywhere but on Linux.
#![cfg(target_os = "linux")]
use std::ffi::{c_char, c_int, c_void, CStr};

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

type PacketCb = unsafe extern "C" fn(*mut c_void, *const u8, usize, c_int, i64);
type FrameCb = unsafe extern "C" fn(*mut c_void, *mut Opaque);

extern "C" {
    fn ss_enc_open(kind: c_int, w: c_int, h: c_int, hz: c_int, bitrate: c_int, err: *mut c_char, n: usize) -> *mut Opaque;
    fn ss_enc_encode(e: *mut Opaque, nv12: *const u8, pts: i64, key: c_int, cb: PacketCb, user: *mut c_void) -> c_int;
    fn ss_enc_bitrate(e: *mut Opaque, bitrate: c_int) -> c_int;
    fn ss_enc_close(e: *mut Opaque);
    fn ss_dec_open(way: c_int, err: *mut c_char, n: usize) -> *mut Opaque;
    fn ss_dec_name(d: *const Opaque) -> *const c_char;
    fn ss_dec_decode(d: *mut Opaque, data: *const u8, len: usize, pts: i64, cb: FrameCb, user: *mut c_void) -> c_int;
    fn ss_dec_close(d: *mut Opaque);
    fn ss_frame_info(f: *const Opaque, w: *mut c_int, h: *mut c_int, pts: *mut i64);
    fn ss_frame_nv12(f: *const Opaque, out: *mut u8, len: usize) -> c_int;
    fn ss_frame_make(nv12: *const u8, w: c_int, h: c_int, pts: i64) -> *mut Opaque;
    fn ss_frame_free(f: *mut Opaque);
    fn ss_bgrx_to_nv12(src: *const u8, stride: c_int, y: *mut u8, uv: *mut u8, pitch: c_int, w: c_int, h: c_int);
    fn ss_gl_open(window: u32, err: *mut c_char, n: usize) -> *mut Opaque;
    fn ss_gl_begin(g: *mut Opaque, w: c_int, h: c_int, rgb: u32);
    fn ss_gl_picture(g: *mut Opaque, f: *const Opaque, x: c_int, y: c_int, w: c_int, h: c_int) -> c_int;
    fn ss_gl_image(g: *mut Opaque, slot: c_int, w: c_int, h: c_int, bgra: *const u8);
    fn ss_gl_draw(g: *mut Opaque, slot: c_int, x: f32, y: f32, w: f32, h: f32);
    fn ss_gl_present(g: *mut Opaque) -> c_int;
    fn ss_gl_read(g: *mut Opaque, x: c_int, y: c_int, rgba: *mut u8) -> c_int;
    fn ss_gl_path(g: *const Opaque) -> *const c_char;
    fn ss_gl_about(g: *const Opaque) -> *const c_char;
    fn ss_gl_mistrust(g: *mut Opaque, f: *const Opaque, wrong: *const Opaque) -> c_int;
    fn ss_gl_close(g: *mut Opaque);
    fn ss_paint_new(w: c_int, h: c_int, scale: f64) -> *mut Opaque;
    fn ss_paint_clear(p: *mut Opaque, rgb: u32);
    fn ss_paint_fill(p: *mut Opaque, x: f64, y: f64, w: f64, h: f64, radius: f64, rgb: u32);
    fn ss_paint_stroke(p: *mut Opaque, x: f64, y: f64, w: f64, h: f64, radius: f64, rgb: u32, line: f64);
    #[allow(clippy::too_many_arguments)]
    fn ss_paint_text(
        p: *mut Opaque, s: *const c_char, len: c_int, x: f64, y: f64, wrap: f64, size: f64, bold: c_int, rgb: u32, draw: c_int,
        w: *mut f64, h: *mut f64,
    );
    fn ss_paint_data(p: *mut Opaque, stride: *mut c_int) -> *const u8;
    fn ss_paint_free(p: *mut Opaque);
    fn ss_text_image(s: *const c_char, len: c_int, px: f64, max_w: c_int, w: *mut c_int, h: *mut c_int) -> *mut u8;
    fn ss_icon(png: *const u8, len: usize, size: c_int) -> *mut u8;
    fn ss_image_free(p: *mut u8);
}

fn with_error<T>(f: impl FnOnce(*mut c_char, usize) -> *mut T) -> Result<*mut T, String> {
    let mut e = [0u8; 256];
    let p = f(e.as_mut_ptr() as _, e.len());
    if p.is_null() {
        return Err(CStr::from_bytes_until_nul(&e).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    }
    Ok(p)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EncoderKind {
    Nvenc = 0,
    Vaapi = 1,
    Cpu = 2,
}

/// An H.264 encoder that takes NV12 and returns each frame at once.
pub struct VideoEncoder {
    raw: *mut Opaque,
    need: usize,
}
unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    pub fn new(kind: EncoderKind, (w, h): (u32, u32), hz: u32, bitrate: u32) -> Result<Self, String> {
        let bitrate = bitrate.min(i32::MAX as u32) as c_int;
        let raw = with_error(|e, n| unsafe { ss_enc_open(kind as c_int, w as _, h as _, hz as _, bitrate, e, n) })?;
        Ok(Self { raw, need: w as usize * h as usize * 3 / 2 })
    }

    /// `out` gets (bitstream, is a keyframe, `pts`).
    pub fn encode(&mut self, nv12: &[u8], pts: u64, key: bool, mut out: impl FnMut(Vec<u8>, bool, u64)) -> Result<(), String> {
        unsafe extern "C" fn cb<F: FnMut(Vec<u8>, bool, u64)>(user: *mut c_void, data: *const u8, len: usize, key: c_int, pts: i64) {
            (*(user as *mut F))(std::slice::from_raw_parts(data, len).to_vec(), key != 0, pts as u64);
        }
        fn pick<F: FnMut(Vec<u8>, bool, u64)>(_: &F) -> PacketCb {
            cb::<F>
        }
        assert!(nv12.len() >= self.need);
        let f = pick(&out);
        match unsafe { ss_enc_encode(self.raw, nv12.as_ptr(), pts as i64, key as c_int, f, &mut out as *mut _ as *mut c_void) } {
            0 => Ok(()),
            e => Err(format!("encoder error {e}")),
        }
    }

    /// False if the encoder has to be opened again to change it.
    pub fn set_bitrate(&mut self, bitrate: u32) -> bool {
        unsafe { ss_enc_bitrate(self.raw, bitrate.min(i32::MAX as u32) as c_int) == 1 }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe { ss_enc_close(self.raw) };
    }
}

/// A decoded picture, possibly still on the GPU.
pub struct Frame(*mut Opaque);
unsafe impl Send for Frame {}

impl Frame {
    /// (width, height, pts)
    pub fn info(&self) -> (u32, u32, u64) {
        let (mut w, mut h, mut t) = (0, 0, 0);
        unsafe { ss_frame_info(self.0, &mut w, &mut h, &mut t) };
        (w as u32, h as u32, t as u64)
    }

    /// Copies the picture out of the GPU if it is there.
    pub fn nv12(&self) -> Option<Vec<u8>> {
        let (w, h, _) = self.info();
        let mut v = vec![0; w as usize * h as usize * 3 / 2];
        (unsafe { ss_frame_nv12(self.0, v.as_mut_ptr(), v.len()) } == 0).then_some(v)
    }
}

impl Frame {
    /// A picture that no decoder made, for tests.
    pub fn from_nv12(nv12: &[u8], (w, h): (u32, u32), pts: u64) -> Option<Self> {
        assert!(w & 1 == 0 && h & 1 == 0 && nv12.len() >= w as usize * h as usize * 3 / 2);
        let f = unsafe { ss_frame_make(nv12.as_ptr(), w as _, h as _, pts as i64) };
        (!f.is_null()).then_some(Self(f))
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { ss_frame_free(self.0) };
    }
}

pub struct VideoDecoder(*mut Opaque);
unsafe impl Send for VideoDecoder {}

impl VideoDecoder {
    /// The last way to decode, which always works. Lower ones use a GPU.
    pub const CPU: usize = 9;

    /// Fails with an empty message if there is no such graphics card.
    pub fn new(way: usize) -> Result<Self, String> {
        with_error(|e, n| unsafe { ss_dec_open(way as c_int, e, n) }).map(Self)
    }

    pub fn name(&self) -> String {
        unsafe { CStr::from_ptr(ss_dec_name(self.0)) }.to_string_lossy().into_owned()
    }

    pub fn decode(&mut self, data: &[u8], pts: u64, mut out: impl FnMut(Frame)) -> Result<(), String> {
        unsafe extern "C" fn cb<F: FnMut(Frame)>(user: *mut c_void, f: *mut Opaque) {
            (*(user as *mut F))(Frame(f));
        }
        fn pick<F: FnMut(Frame)>(_: &F) -> FrameCb {
            cb::<F>
        }
        let f = pick(&out);
        match unsafe { ss_dec_decode(self.0, data.as_ptr(), data.len(), pts as i64, f, &mut out as *mut _ as *mut c_void) } {
            0 => Ok(()),
            e => Err(format!("decoder error {e}")),
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe { ss_dec_close(self.0) };
    }
}

/// Converts the `w` x `h` block at (`x`, `y`), all even, of an NV12 picture that
/// is `size` big. `src` is that block alone, as BGRX rows of `stride` bytes.
#[allow(clippy::too_many_arguments)]
pub fn bgrx_to_nv12(src: &[u8], stride: usize, nv12: &mut [u8], size: (usize, usize), x: usize, y: usize, w: usize, h: usize) {
    let (pw, ph) = size;
    assert!((x | y | w | h) & 1 == 0 && x + w <= pw && y + h <= ph);
    if w == 0 || h == 0 {
        return;
    }
    assert!(stride >= w * 4 && src.len() >= stride * (h - 1) + w * 4 && nv12.len() >= pw * ph * 3 / 2);
    let (luma, chroma) = nv12.split_at_mut(pw * ph);
    let (l, c) = (&mut luma[y * pw + x..], &mut chroma[y / 2 * pw + x..]);
    unsafe { ss_bgrx_to_nv12(src.as_ptr(), stride as _, l.as_mut_ptr(), c.as_mut_ptr(), pw as _, w as _, h as _) };
}

/// OpenGL ES drawing into an X window. Stays on the thread that made it.
pub struct Gl(*mut Opaque);

impl Gl {
    pub fn new(window: u32) -> Result<Self, String> {
        with_error(|e, n| unsafe { ss_gl_open(window, e, n) }).map(Self)
    }
    pub fn begin(&mut self, (w, h): (u32, u32), rgb: u32) {
        unsafe { ss_gl_begin(self.0, w as _, h as _, rgb) };
    }
    pub fn picture(&mut self, f: &Frame, x: i32, y: i32, w: i32, h: i32) -> bool {
        unsafe { ss_gl_picture(self.0, f.0, x, y, w, h) == 0 }
    }
    pub fn image(&mut self, slot: usize, (w, h): (u32, u32), bgra: &[u8]) {
        assert!(bgra.len() >= w as usize * h as usize * 4);
        unsafe { ss_gl_image(self.0, slot as _, w as _, h as _, bgra.as_ptr()) };
    }
    pub fn draw(&mut self, slot: usize, x: f32, y: f32, w: f32, h: f32) {
        unsafe { ss_gl_draw(self.0, slot as _, x, y, w, h) };
    }
    pub fn present(&mut self) -> bool {
        unsafe { ss_gl_present(self.0) == 0 }
    }
    /// The colour just drawn at a pixel, as RGBA.
    pub fn read(&mut self, x: i32, y: i32) -> [u8; 4] {
        let mut c = [0; 4];
        unsafe { ss_gl_read(self.0, x, y, c.as_mut_ptr()) };
        c
    }
    /// The graphics card and driver that draw.
    pub fn about(&self) -> String {
        unsafe { CStr::from_ptr(ss_gl_about(self.0)) }.to_string_lossy().into_owned()
    }
    /// For tests: whether `shown` in place of `right` would be noticed.
    pub fn mistrusts(&mut self, right: &Frame, shown: &Frame) -> bool {
        unsafe { ss_gl_mistrust(self.0, right.0, shown.0) == 1 }
    }
    /// How pictures reach the screen: "GPU", "copied from GPU" or "CPU".
    pub fn path(&self) -> String {
        unsafe { CStr::from_ptr(ss_gl_path(self.0)) }.to_string_lossy().into_owned()
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        unsafe { ss_gl_close(self.0) };
    }
}

/// An off-screen picture to draw a window's contents into.
pub struct Canvas {
    raw: *mut Opaque,
    pub width: u32,
    pub height: u32,
}

impl Canvas {
    pub fn new(width: u32, height: u32, scale: f64) -> Option<Self> {
        let raw = unsafe { ss_paint_new(width as _, height as _, scale) };
        (!raw.is_null()).then_some(Self { raw, width, height })
    }
    pub fn clear(&mut self, rgb: u32) {
        unsafe { ss_paint_clear(self.raw, rgb) };
    }
    pub fn fill(&mut self, r: (f32, f32, f32, f32), radius: f32, rgb: u32) {
        unsafe { ss_paint_fill(self.raw, r.0 as _, r.1 as _, r.2 as _, r.3 as _, radius as _, rgb) };
    }
    pub fn stroke(&mut self, r: (f32, f32, f32, f32), radius: f32, rgb: u32, line: f32) {
        unsafe { ss_paint_stroke(self.raw, r.0 as _, r.1 as _, r.2 as _, r.3 as _, radius as _, rgb, line as _) };
    }
    /// Returns the text's (width, height). Draws it only if `at` is given.
    pub fn text(&mut self, s: &str, at: Option<(f32, f32)>, wrap: f32, size: f32, bold: bool, rgb: u32) -> (f32, f32) {
        let (mut w, mut h) = (0.0, 0.0);
        let (x, y) = at.unwrap_or_default();
        unsafe {
            ss_paint_text(
                self.raw, s.as_ptr() as _, s.len() as _, x as _, y as _, wrap as _, size as _, bold as _, rgb,
                at.is_some() as _, &mut w, &mut h,
            )
        };
        (w as f32, h as f32)
    }
    /// BGRX rows and their length in bytes.
    pub fn data(&mut self) -> (&[u8], usize) {
        let mut stride = 0;
        unsafe {
            let p = ss_paint_data(self.raw, &mut stride);
            (std::slice::from_raw_parts(p, stride as usize * self.height as usize), stride as usize)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe { ss_paint_free(self.raw) };
    }
}

/// Takes over a malloc'd BGRA image.
unsafe fn owned(p: *mut u8, w: i32, h: i32) -> Option<Vec<u8>> {
    if p.is_null() {
        return None;
    }
    let v = std::slice::from_raw_parts(p, w as usize * h as usize * 4).to_vec();
    ss_image_free(p);
    Some(v)
}

/// White text on a dark plate, premultiplied BGRA: (width, height, pixels).
pub fn text_image(s: &str, px: f32, max_width: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (mut w, mut h) = (0, 0);
    let p = unsafe { ss_text_image(s.as_ptr() as _, s.len() as _, px as _, max_width as _, &mut w, &mut h) };
    unsafe { owned(p, w, h) }.map(|v| (w as u32, h as u32, v))
}

/// A square PNG scaled to `size`, premultiplied BGRA.
pub fn icon(png: &[u8], size: u32) -> Option<Vec<u8>> {
    let p = unsafe { ss_icon(png.as_ptr(), png.len(), size as _) };
    unsafe { owned(p, size as i32, size as i32) }
}

