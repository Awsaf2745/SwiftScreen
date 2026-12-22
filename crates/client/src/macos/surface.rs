//! Drawing into the viewer's window with Metal, in step with the display.
use crate::player::Picture;
use swiftscreen_core::geom::Rect;
use swiftscreen_core::log;
use swiftscreen_native::{Gpu, Layer};

/// Stays on the thread that opened it.
pub struct Surface(Gpu);

impl Surface {
    pub fn open(layer: Layer) -> Result<Self, String> {
        let g = Gpu::new(Some(layer), (0, 0))?;
        log!("drawing with {}", g.about());
        Ok(Self(g))
    }
    pub fn wait(&mut self, hz: u32) -> Result<(), String> {
        self.0.wait(hz);
        Ok(())
    }
    pub fn rest(&mut self) {
        self.0.rest();
    }
    pub fn begin(&mut self, size: (u32, u32), rgb: u32) -> bool {
        self.0.begin(size, rgb)
    }
    pub fn picture(&mut self, p: &Picture, r: Rect) -> Result<bool, String> {
        match self.0.picture(&p.frame, r.left, r.top, r.right - r.left, r.bottom - r.top) {
            true => Ok(true),
            false => Err("the picture couldn't be drawn".into()),
        }
    }
    pub fn image(&mut self, slot: usize, size: (u32, u32), bgra: &[u8]) {
        self.0.image(slot, size, bgra);
    }
    pub fn draw(&mut self, slot: usize, x: f32, y: f32, w: f32, h: f32) {
        self.0.draw(slot, x, y, w, h);
    }
    pub fn present(&mut self) -> Result<(), String> {
        if self.0.present() { Ok(()) } else { Err("the graphics card has stopped working".into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swiftscreen_native::{text_image, Frame};

    #[test]
    fn draws_the_right_colours() {
        let mut g = match Gpu::new(None, (320, 180)) {
            Ok(g) => g,
            Err(e) => return println!("not tested: {e}"),
        };
        println!("{}", g.about());
        let f = Frame::from_nv12(&crate::sample::halves([63, 102, 240], [32, 240, 118]), (320, 180)).unwrap();
        assert_eq!(f.size(), (320, 180));
        assert!(g.begin((320, 180), 0x15181d));
        assert!(g.picture(&f, 0, 20, 320, 140));
        // Half transparent white, and it has to be the right way up.
        g.image(0, (1, 2), &[128, 128, 128, 128, 0, 0, 0, 255]);
        g.draw(0, 60.0, 60.0, 40.0, 80.0);
        assert!(g.present());
        let near = |c: [u8; 4], want: [u8; 3]| c.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 4);
        for (x, y, want) in [
            (40, 90, [255, 0, 0]),
            (280, 90, [0, 0, 255]),
            (40, 10, [0x15, 0x18, 0x1d]),
            (40, 170, [0x15, 0x18, 0x1d]),
            (80, 65, [255, 128, 128]),
            (80, 135, [0, 0, 0]),
        ] {
            let c = g.read(x, y);
            assert!(near(c, want), "{x},{y}: {c:?}, wanted {want:?}");
        }
    }

    #[test]
    fn labels_have_text_on_a_plate() {
        let (w, h, d) = text_image("Waiting for the host…", 28.0, 4000).unwrap();
        assert!(w > 200 && w < 500 && h > 30 && h < 80, "{w}x{h}");
        assert_eq!(d.len(), (w * h * 4) as usize);
        let bright = d.chunks(4).filter(|p| p[0] > 200 && p[3] == 255).count();
        assert!(d[3].abs_diff(184) <= 2 && bright > 200, "{} {bright}", d[3]);
        let (narrow, tall, _) = text_image("Waiting for the host…", 28.0, 200).unwrap();
        assert!(narrow <= 200 && tall > h, "{narrow}x{tall}");
    }
}
