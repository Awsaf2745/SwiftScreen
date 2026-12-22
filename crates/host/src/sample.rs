//! The test picture both systems' encoders are fed, so that each side's client
//! can check what it makes of the other's stream (`sample.rs` there).

pub const SIZE: (u32, u32) = (640, 360);
pub const FRAMES: usize = 30;

const BARS: [[u8; 3]; 8] =
    [[235, 128, 128], [219, 16, 138], [188, 154, 16], [173, 42, 26], [78, 214, 230], [63, 102, 240], [32, 240, 118], [16, 128, 128]];

/// Colour bars above a grey area with a white square moving 8 pixels a frame.
pub fn picture(i: usize) -> Vec<u8> {
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
    let mut p = vec![0; w * h * 3 / 2];
    let square = i * 8 % (w - 32);
    for y in 0..h {
        for x in 0..w {
            let [l, u, v] = if y < h / 2 {
                BARS[x * 8 / w]
            } else if (square..square + 32).contains(&x) && y.abs_diff(h * 3 / 4) < 16 {
                [235, 128, 128]
            } else {
                [90, 128, 128]
            };
            p[y * w + x] = l;
            let c = w * h + y / 2 * w + (x & !1);
            (p[c], p[c + 1]) = (u, v);
        }
    }
    p
}

/// Appends a frame to a sample file.
pub fn add(file: &mut Vec<u8>, frame: &[u8]) {
    file.extend((frame.len() as u32).to_le_bytes());
    file.extend(frame);
}
