//! H.264 decoding with VideoToolbox.
use super::Gpu;
use crate::player::Picture;
use swiftscreen_core::{annexb, log};
use swiftscreen_native::VideoDecoder;

/// Parts of a frame that matter here, by the type in their first byte.
const SPS: u8 = 7;
const PPS: u8 = 8;
/// Notes and separators, which only get in the way.
const EXTRAS: [u8; 2] = [6, 9];

pub struct Decoder {
    /// Made when the first keyframe tells what the stream is like, and again
    /// whenever that changes.
    inner: Option<VideoDecoder>,
    sets: Vec<Vec<u8>>,
    hardware: bool,
    made: u32,
    barren: u32,
    frame: Vec<u8>,
}

impl Decoder {
    pub fn new(_: &Gpu) -> Result<Self, String> {
        let hardware = !swiftscreen_core::util::flag("--cpu");
        Ok(Self { inner: None, sets: vec![], hardware, made: 0, barren: 0, frame: vec![] })
    }

    fn open(&mut self) -> Result<(), String> {
        let sets: Vec<&[u8]> = self.sets.iter().map(|s| &s[..]).collect();
        let d = VideoDecoder::new(&sets, self.hardware)?;
        log!("decoding {}", if d.hardware() { "in hardware" } else { "on the CPU" });
        self.inner = Some(d);
        Ok(())
    }

    /// Feeds one frame; `show` receives every picture that is ready.
    pub fn decode(&mut self, data: &[u8], captured_us: u64, mut show: impl FnMut(Picture)) -> Result<(), String> {
        let units = annexb::units(data);
        let kind = |u: &&[u8]| u[0] & 31;
        let sets = |k: u8| units.iter().filter(move |u| u[0] & 31 == k);
        let new: Vec<&[u8]> = sets(SPS).chain(sets(PPS)).copied().collect();
        if units.iter().any(|u| kind(u) == SPS) && self.sets != new {
            self.sets = new.iter().map(|s| s.to_vec()).collect();
            self.inner = None;
        }
        self.frame.clear();
        for u in units.iter().filter(|u| !matches!(kind(u), SPS | PPS) && !EXTRAS.contains(&kind(u))) {
            annexb::add(&mut self.frame, u);
        }
        if self.sets.is_empty() || self.frame.is_empty() {
            return Err("the stream starts in the middle".into());
        }
        loop {
            let r = match &self.inner {
                Some(_) => Ok(()),
                None => self.open(),
            };
            let r = r.and_then(|_| self.inner.as_mut().unwrap().decode(&self.frame));
            match r {
                Ok(Some(frame)) => {
                    self.made += 1;
                    let size = frame.size();
                    show(Picture { frame, size, captured_us });
                    return Ok(());
                }
                Ok(None) if self.barren < 3 => {
                    self.barren += 1;
                    return Ok(());
                }
                // A frame it can't take is one thing, never a picture another.
                r if self.made > 0 || !self.hardware => return Err(r.err().unwrap_or("no pictures come out".into())),
                r => {
                    log!("hardware decoding doesn't work ({}), trying the CPU", r.err().unwrap_or("no pictures".into()));
                    self.hardware = false;
                    self.inner = None;
                    self.barren = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(file: &[u8], hardware: bool) {
        crate::sample::check(file, |frames| {
            let mut d = Decoder::new(&Gpu).unwrap();
            d.hardware = hardware;
            let mut last = None;
            for (i, f) in frames.iter().enumerate() {
                let mut n = 0;
                d.decode(f, i as u64 + 7, |p| {
                    assert_eq!(p.captured_us, i as u64 + 7);
                    n += 1;
                    last = Some(p);
                })
                .unwrap();
                assert_eq!(n, 1, "every frame must come out at once");
            }
            let p = last.unwrap();
            (p.size.0, p.size.1, p.frame.nv12().unwrap())
        });
    }

    /// Streams that the hosts on Windows and Linux encoded.
    #[test]
    fn decodes_what_other_systems_encode() {
        for hardware in [true, false] {
            play(include_bytes!("../../../../tests/windows-nvenc.bin"), hardware);
            play(include_bytes!("../../../../tests/linux-cpu.bin"), hardware);
        }
    }

    #[test]
    fn starts_at_a_keyframe_only() {
        let mut d = Decoder::new(&Gpu).unwrap();
        assert!(d.decode(&[0, 0, 0, 1, 0x41, 1, 2, 3], 0, |_| panic!()).is_err());
    }
}
