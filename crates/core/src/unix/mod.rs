//! What Linux and macOS have in common.
pub mod startup;
pub mod sys;
pub mod wake;

use crate::os::native::Canvas;
use crate::ui::{Paint, Rect};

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
