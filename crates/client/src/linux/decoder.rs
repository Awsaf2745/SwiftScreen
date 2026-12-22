//! H.264 decoding, on the GPU where possible.
use super::Gpu;
use swiftscreen_core::log;
use swiftscreen_core::util::flag;
use swiftscreen_native::{Frame, VideoDecoder};

/// A decoded picture. Holding it keeps its slot in the decoder's pool busy.
pub struct Picture {
    pub frame: Frame,
    pub size: (u32, u32),
    pub captured_us: u64,
}

pub struct Decoder {
    inner: VideoDecoder,
    told: String,
}

impl Decoder {
    pub fn new(_: &Gpu) -> Result<Self, String> {
        // `--cpu` helps to tell a graphics driver's fault from ours.
        Ok(Self { inner: VideoDecoder::new(!flag("--cpu"))?, told: String::new() })
    }

    /// Feeds one frame; `show` receives every picture that is ready.
    pub fn decode(&mut self, data: &[u8], captured_us: u64, mut show: impl FnMut(Picture)) -> Result<(), String> {
        self.inner.decode(data, captured_us, |frame| {
            let (w, h, captured_us) = frame.info();
            show(Picture { frame, size: (w, h), captured_us });
        })?;
        let name = self.inner.name();
        if name != self.told {
            log!("decoding with {name}");
            self.told = name;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays a stream made by the Windows host's NVIDIA encoder and checks the
    /// colours. See `sample_for_other_systems` in the host for the picture.
    #[test]
    fn decodes_what_windows_encodes() {
        let file = include_bytes!("../../../../tests/windows-nvenc.bin");
        crate::sample::check(file, |frames| {
            let mut d = VideoDecoder::new(false).unwrap();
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
}
