//! H.264 through VideoToolbox, by the first of its encoders that works on this
//! Mac. It runs on threads of the system's; sending has its own.
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use swiftscreen_core::os::native::{EncoderKind, Frame, VideoEncoder};
use swiftscreen_core::util::{arg, boost_thread, now_us};
use swiftscreen_core::{annexb, log};

/// Called with (bitstream, is_keyframe, capture time).
pub type Sink = Box<dyn FnMut(Vec<u8>, bool, u64) + Send>;

/// What the encoder made of a frame, None if it left it out, and its time.
type Packet = (Option<(Vec<u8>, bool)>, u64);

const KINDS: [(&str, EncoderKind); 3] = [("steady", EncoderKind::Steady), ("usual", EncoderKind::Usual), ("cpu", EncoderKind::Cpu)];

/// How many frames may be on their way: one is encoded while another is sent.
const MOST: u32 = 2;

#[derive(Default)]
struct State {
    busy: u32,
    since: Option<Instant>,
    /// Frames in a row that were left out.
    barren: u32,
    last: u64,
    /// The time of the last frame that had to be a keyframe, and whether it
    /// never came and the next one must be instead.
    key_at: u64,
    owed: bool,
    dead: Option<String>,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

pub struct Encoder {
    inner: Option<VideoEncoder>,
    shared: Shared,
    /// It keeps frames to itself unless told to finish after each one.
    hesitant: bool,
    sender: Option<JoinHandle<()>>,
}

/// Opens an encoder and proves that it works with one black frame.
fn open(kind: EncoderKind, size: (u32, u32), hz: u32, bitrate: u32) -> Result<(VideoEncoder, Receiver<Packet>, bool), String> {
    let (to, from) = channel();
    let e = VideoEncoder::new(kind, size, hz, bitrate, Box::new(move |got, at| _ = to.send((got, at))))?;
    let n = size.0 as usize * size.1 as usize;
    let mut black = vec![16; n];
    black.resize(n * 3 / 2, 128);
    let black = Frame::from_nv12(&black, size).ok_or("there is no memory for pictures")?;
    e.encode(&black, now_us().saturating_sub(1_000_000), true)?;
    let patience = Duration::from_secs(1);
    let mut hesitant = false;
    let got = from.recv_timeout(patience).or_else(|_| {
        hesitant = true;
        e.flush();
        from.recv_timeout(patience)
    });
    match got {
        Ok((Some((_, true)), _)) => Ok((e, from, hesitant)),
        Ok(_) => Err("it doesn't make keyframes".into()),
        Err(_) => Err("nothing comes out of it".into()),
    }
}

impl Encoder {
    pub fn new(size: (u32, u32), hz: u32, bitrate: u32, sink: Sink) -> Result<Self, String> {
        // `--encoder steady|usual|cpu` picks one, for testing.
        let only = arg("--encoder");
        let mut last = "no such encoder".to_string();
        for (name, kind) in KINDS.into_iter().filter(|k| only.as_ref().is_none_or(|o| o == k.0)) {
            match open(kind, size, hz, bitrate) {
                Ok((inner, packets, hesitant)) => {
                    log!("encoding with {name}{}", if hesitant { ", one frame at a time" } else { "" });
                    return Ok(Self::start(inner, packets, hesitant, sink));
                }
                Err(e) => {
                    log!("{name} can't be used: {e}");
                    last = e;
                }
            }
        }
        Err(last)
    }

    fn start(inner: VideoEncoder, packets: Receiver<Packet>, hesitant: bool, mut sink: Sink) -> Self {
        let shared: Shared = Default::default();
        let s = shared.clone();
        let sender = std::thread::spawn(move || {
            boost_thread();
            // Ends when the encoder is gone.
            for (got, at) in packets {
                let mut came = false;
                if let Some((mut data, key)) = got {
                    came = annexb::start_codes(&mut data);
                    if came {
                        sink(data, key, at);
                    }
                }
                let mut st = s.0.lock().unwrap();
                st.busy = st.busy.saturating_sub(1);
                st.since = Some(Instant::now());
                st.barren = if came { 0 } else { st.barren + 1 };
                st.owed |= !came && st.key_at == at;
                if st.barren == 60 {
                    st.dead = Some("the encoder leaves everything out".into());
                }
                s.1.notify_all();
            }
        });
        Self { inner: Some(inner), shared, hesitant, sender: Some(sender) }
    }

    /// Waits until a frame can be taken without queueing. Err: encoder died.
    pub fn ready(&self, timeout: Duration) -> Result<bool, String> {
        let (m, c) = &*self.shared;
        let (s, _) = c.wait_timeout_while(m.lock().unwrap(), timeout, |s| s.dead.is_none() && s.busy >= MOST).unwrap();
        match &s.dead {
            Some(e) => Err(e.clone()),
            None if s.busy >= MOST && s.since.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) => Err("the encoder hangs".into()),
            None => Ok(s.busy < MOST),
        }
    }

    /// Call only after `ready` returned true.
    pub fn encode(&self, picture: &Frame, at: u64, key: bool) {
        let Some(e) = &self.inner else { return };
        let (at, key) = {
            let mut s = self.shared.0.lock().unwrap();
            s.last = at.max(s.last + 1); // times must increase
            if s.busy == 0 {
                s.since = Some(Instant::now());
            }
            s.busy += 1;
            let key = std::mem::take(&mut s.owed) || key;
            if key {
                s.key_at = s.last;
            }
            (s.last, key)
        };
        if let Err(e) = e.encode(picture, at, key) {
            self.shared.0.lock().unwrap().dead = Some(e);
        } else if self.hesitant {
            e.flush();
        }
    }

    pub fn set_bitrate(&self, bps: u32) {
        if let Some(e) = &self.inner {
            e.set_bitrate(bps);
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.inner = None; // what was still on its way comes out now
        if let Some(t) = self.sender.take() {
            _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    /// Encodes the shared test picture with everything this Mac has. With
    /// SWIFTSCREEN_SAMPLE set, also writes the best result there, for the tests
    /// of the clients on other systems.
    #[test]
    fn every_frame_comes_out_at_once() {
        let mut files = vec![];
        for (name, kind) in KINDS {
            let (inner, packets, hesitant) = match open(kind, sample::SIZE, 60, 6_000_000) {
                Ok(e) => e,
                Err(e) => {
                    println!("{name}: {e}");
                    continue;
                }
            };
            println!("{name}: works{}", if hesitant { ", one frame at a time" } else { "" });
            let got = Arc::new(Mutex::new(vec![]));
            let g = got.clone();
            let e = Encoder::start(inner, packets, hesitant, Box::new(move |d, key, at| g.lock().unwrap().push((d, key, at))));
            let start = now_us();
            for i in 0..sample::FRAMES {
                assert!(e.ready(Duration::from_secs(2)).unwrap(), "{name}, frame {i}");
                let f = Frame::from_nv12(&sample::picture(i), sample::SIZE).unwrap();
                e.encode(&f, start + i as u64 * 16_667, i == 0);
                std::thread::sleep(Duration::from_millis(4));
            }
            // Without closing it: nothing may wait for a frame after it.
            let end = Instant::now() + Duration::from_secs(2);
            while got.lock().unwrap().len() < sample::FRAMES && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut file = vec![];
            let got = got.lock().unwrap();
            assert_eq!(got.len(), sample::FRAMES, "{name}");
            for (i, (d, key, at)) in got.iter().enumerate() {
                assert_eq!((*key, *at), (i == 0, start + i as u64 * 16_667), "{name}, frame {i}");
                let kinds: Vec<u8> = annexb::units(d).iter().map(|u| u[0] & 31).filter(|k| !matches!(k, 6 | 9)).collect();
                assert!(if i == 0 { kinds.starts_with(&[7, 8, 5]) } else { kinds.iter().all(|k| *k == 1) }, "{name}, frame {i}: {kinds:?}");
                sample::add(&mut file, d);
            }
            println!("{name}: {} bytes", file.len());
            e.set_bitrate(1_000_000);
            files.push(file);
        }
        assert!(!files.is_empty());
        if let Some(p) = std::env::var_os("SWIFTSCREEN_SAMPLE") {
            std::fs::write(p, &files[0]).unwrap();
        }
    }
}
