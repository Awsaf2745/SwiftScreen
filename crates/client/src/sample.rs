//! Checks the test stream that each system's host encodes for the other's client.

/// Colour bars as (Y, Cb, Cr): white, yellow, cyan, green, magenta, red, blue, black.
pub const BARS: [[u8; 3]; 8] = [
    [235, 128, 128],
    [219, 16, 138],
    [188, 154, 16],
    [173, 42, 26],
    [78, 214, 230],
    [63, 102, 240],
    [32, 240, 118],
    [16, 128, 128],
];

/// The file is a list of frames, each after its length. `decode` returns the
/// last picture as (width, height, NV12).
pub fn check(file: &[u8], decode: impl FnOnce(&[Vec<u8>]) -> (u32, u32, Vec<u8>)) {
    let (mut frames, mut rest) = (vec![], file);
    while let Some((n, r)) = rest.split_first_chunk::<4>() {
        let (f, r) = r.split_at(u32::from_le_bytes(*n) as usize);
        frames.push(f.to_vec());
        rest = r;
    }
    assert!(frames.len() >= 10, "only {} frames", frames.len());
    let (w, h, p) = decode(&frames);
    assert_eq!((w, h), (640, 360));
    let (w, h) = (w as usize, h as usize);
    for (i, want) in BARS.iter().enumerate() {
        let (x, y) = ((w * (2 * i + 1) / 16) & !1, (h / 4) & !1);
        let c = w * h + y / 2 * w + x;
        let got = [p[y * w + x], p[c], p[c + 1]];
        assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= 6), "bar {i}: {got:?}, wanted {want:?}");
    }
    // The white square has reached the place it should be in the last frame.
    let x = (frames.len() - 1) * 8 % (w - 32) + 16;
    assert!(p[h * 3 / 4 * w + x] > 200, "the moving square isn't where the last frame put it");
}

/// 320 by 180, the left half in one colour and the right half in another.
#[cfg(unix)]
pub fn halves(left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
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
    v
}
