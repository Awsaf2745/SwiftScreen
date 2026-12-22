//! Rectangles, and fitting a picture into a window.
#[cfg(windows)]
pub use windows::Win32::Foundation::RECT as Rect;

#[cfg(not(windows))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Largest centred rectangle with the source's shape.
pub fn letterbox(src: (u32, u32), dst: (u32, u32)) -> Rect {
    let (sw, sh, dw, dh) = (src.0.max(1) as u64, src.1.max(1) as u64, dst.0 as u64, dst.1 as u64);
    let (w, h) = if sw * dh > dw * sh { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
    let (x, y) = ((dw - w) / 2, (dh - h) / 2);
    Rect { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

/// A window position as 0..=65535 across the picture shown in it.
pub fn to_picture(video: (u32, u32), window: (u32, u32), x: i32, y: i32) -> Option<(u16, u16)> {
    if video.0 == 0 {
        return None;
    }
    let r = letterbox(video, window);
    let f = |v: i32, lo: i32, hi: i32| ((v.clamp(lo, (hi - 1).max(lo)) - lo) as i64 * 65535 / (hi - lo - 1).max(1) as i64) as u16;
    Some((f(x, r.left, r.right), f(y, r.top, r.bottom)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn letterbox_keeps_shape() {
        assert_eq!(letterbox((1920, 1080), (1920, 1080)), Rect { left: 0, top: 0, right: 1920, bottom: 1080 });
        assert_eq!(letterbox((1920, 1080), (1920, 1200)), Rect { left: 0, top: 60, right: 1920, bottom: 1140 });
        assert_eq!(letterbox((1080, 1920), (1920, 1080)).top, 0);
        assert_eq!(to_picture((1920, 1080), (1920, 1200), 1919, 1199), Some((65535, 65535)));
        assert_eq!(to_picture((1920, 1080), (1920, 1200), 0, 60), Some((0, 0)));
        assert_eq!(to_picture((0, 0), (10, 10), 1, 1), None);
    }
}
