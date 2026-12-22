//! Shapes and text, drawn into a picture in memory.
use crate::ffi::Opaque;
use std::ffi::{c_char, c_int};

extern "C" {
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
    fn ss_image_free(p: *mut u8);
}

/// An off-screen picture to draw a window's contents into.
pub struct Canvas {
    pub(crate) raw: *mut Opaque,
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
pub(crate) unsafe fn owned(p: *mut u8, w: i32, h: i32) -> Option<Vec<u8>> {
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
