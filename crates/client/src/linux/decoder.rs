//! H.264 decoding, on the GPU where possible.
use super::Gpu;
use crate::player::Picture;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use swiftscreen_core::log;
use swiftscreen_core::util::flag;
use swiftscreen_native::{Frame, VideoDecoder};

/// The way of decoding to try next. Ways that turned out not to work on this PC
/// are not tried again until the app is restarted.
static WAY: AtomicUsize = AtomicUsize::new(0);

/// For when the GPU's pictures can't be drawn at all. False if they were the
/// CPU's already.
pub fn use_cpu() -> bool {
    WAY.swap(VideoDecoder::CPU, Relaxed) != VideoDecoder::CPU
}

/// Decodes in the first way that works, and moves on to the next when one
/// fails. Graphics drivers can also fail without saying so, therefore the GPU's
/// pictures are compared with the CPU's until there was one worth comparing.
pub struct Decoder {
    inner: VideoDecoder,
    way: usize,
    made: u32,
    barren: u32,
    proof: Option<VideoDecoder>,
}

impl Decoder {
    pub fn new(_: &Gpu) -> Result<Self, String> {
        // `--cpu` helps to tell a graphics driver's fault from ours.
        let first = if flag("--cpu") { VideoDecoder::CPU } else { WAY.load(Relaxed) };
        let mut last = String::from("no decoder");
        for way in first..=VideoDecoder::CPU {
            match VideoDecoder::new(way) {
                Ok(inner) => {
                    log!("decoding with {}", inner.name());
                    WAY.store(way, Relaxed);
                    let proof = if way < VideoDecoder::CPU { VideoDecoder::new(VideoDecoder::CPU).ok() } else { None };
                    return Ok(Self { inner, way, made: 0, barren: 0, proof });
                }
                Err(e) if e.is_empty() => {} // no such graphics card
                Err(e) => {
                    log!("can't decode with {e}");
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// Feeds one frame; `show` receives every picture that is ready.
    pub fn decode(&mut self, data: &[u8], captured_us: u64, mut show: impl FnMut(Picture)) -> Result<(), String> {
        if WAY.load(Relaxed) > self.way {
            return Err("another way was chosen".into());
        }
        loop {
            let first = self.made + self.barren == 0;
            let Err(e) = self.feed(data, captured_us, &mut show) else { return Ok(()) };
            log!("{} failed after {} pictures: {e}", self.inner.name(), self.made);
            // If it worked until now, starting afresh may be all it needs.
            if self.made < 100 && self.way < VideoDecoder::CPU {
                WAY.store(self.way + 1, Relaxed);
                if first {
                    // This was a keyframe, so the next way can go on with it.
                    *self = Self::new(&Gpu)?;
                    continue;
                }
            }
            return Err(e);
        }
    }

    fn feed(&mut self, data: &[u8], captured_us: u64, show: &mut impl FnMut(Picture)) -> Result<(), String> {
        let mut got = vec![];
        self.inner.decode(data, captured_us, |f| got.push(f))?;
        let mut right = None;
        if let Some(p) = &mut self.proof {
            let mut good = None;
            _ = p.decode(data, captured_us, |f| good = Some(f));
            if let (Some(a), Some(b)) = (got.last(), good) {
                right = compare(a, &b, self.made == 0);
            }
        }
        match right {
            Some(true) => self.proof = None,
            Some(false) => return Err("its pictures are wrong".into()),
            None => {}
        }
        if got.is_empty() {
            self.barren += 1;
            if self.barren > 3 {
                return Err("no pictures come out".into());
            }
        }
        for frame in got {
            let (w, h, captured_us) = frame.info();
            self.made += 1;
            show(Picture { frame, size: (w, h), captured_us });
        }
        Ok(())
    }
}

/// Whether a picture is what it should be. All decoders have to give exactly the
/// same result. None if an empty picture would pass as well.
fn compare(got: &Frame, good: &Frame, even_if_flat: bool) -> Option<bool> {
    let (w, h, _) = good.info();
    let good = good.nv12()?;
    let (lo, hi) = good[..w as usize * h as usize].iter().step_by(7).fold((255, 0), |(l, h), v| (v.min(&l).to_owned(), v.max(&h).to_owned()));
    let telling = hi - lo > 24;
    if !telling && !even_if_flat {
        return None;
    }
    let Some(got) = got.nv12().filter(|g| g.len() == good.len()) else { return Some(false) };
    let off = got.iter().zip(&good).step_by(7).filter(|(a, b)| a.abs_diff(**b) > 8).count();
    match off * 7 * 1000 > good.len() {
        true => Some(false),
        false => telling.then_some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays a stream made by another system's host and checks the colours. See
    /// `sample_for_other_systems` in the Windows host for the picture.
    fn play(file: &[u8]) {
        crate::sample::check(file, |frames| {
            let mut d = VideoDecoder::new(VideoDecoder::CPU).unwrap();
            let mut last = None;
            let mut shown = 0;
            for (i, f) in frames.iter().enumerate() {
                d.decode(f, i as u64 * 1000 + 5, |p| {
                    assert_eq!(p.info().2, shown * 1000 + 5, "pictures come out in order with their times");
                    shown += 1;
                    last = Some(p);
                })
                .unwrap();
                assert_eq!(shown, i as u64 + 1, "every frame must come out at once");
            }
            let p = last.unwrap();
            let (w, h, _) = p.info();
            (w, h, p.nv12().unwrap())
        });
    }

    #[test]
    fn decodes_what_windows_encodes() {
        play(include_bytes!("../../../../tests/windows-nvenc.bin"));
    }

    #[test]
    fn decodes_what_macs_encode() {
        play(include_bytes!("../../../../tests/mac-videotoolbox.bin"));
    }

    /// Plain grey, with a bright block if `block` is set.
    fn picture(grey: u8, block: bool) -> Frame {
        let (w, h) = (320usize, 180usize);
        let mut v = vec![128; w * h * 3 / 2];
        v[..w * h].fill(grey);
        if block {
            for y in 40..80 {
                v[y * w + 40..y * w + 120].fill(220);
            }
        }
        Frame::from_nv12(&v, (w as u32, h as u32), 0).unwrap()
    }

    #[test]
    fn wrong_pictures_are_noticed() {
        let good = picture(40, true);
        assert_eq!(compare(&picture(40, true), &good, false), Some(true));
        assert_eq!(compare(&picture(40, false), &good, false), Some(false));
        assert_eq!(compare(&picture(16, false), &good, false), Some(false));
        // An empty screen proves nothing, unless the result isn't even empty.
        let flat = picture(16, false);
        assert_eq!(compare(&picture(16, false), &flat, false), None);
        assert_eq!(compare(&picture(16, false), &flat, true), None);
        assert_eq!(compare(&picture(90, false), &flat, true), Some(false));
    }

    /// Whatever this PC has, the test stream must come out of one of the ways.
    #[test]
    fn finds_a_way_that_works() {
        let file = include_bytes!("../../../../tests/windows-nvenc.bin");
        crate::sample::check(file, |frames| {
            let mut d = Decoder::new(&Gpu).unwrap();
            let (mut last, mut n) = (None, 0);
            for (i, f) in frames.iter().enumerate() {
                d.decode(f, i as u64, |p| {
                    n += 1;
                    last = Some(p);
                })
                .unwrap();
            }
            assert_eq!(n, frames.len());
            assert!(d.proof.is_none(), "the sample has enough in it to be judged");
            let p = last.unwrap();
            (p.size.0, p.size.1, p.frame.nv12().unwrap())
        });
    }
}
