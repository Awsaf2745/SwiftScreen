//! H.264 on its own thread, through the first encoder that works on this PC:
//! NVIDIA's, then VA-API for Intel and AMD, then the CPU.
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use swiftscreen_core::log;
use swiftscreen_core::util::{arg, boost_thread, now_us};
use swiftscreen_native::{EncoderKind, VideoEncoder};

/// Called on the encoder's thread with (bitstream, is_keyframe, capture time).
pub type Sink = Box<dyn FnMut(Vec<u8>, bool, u64) + Send>;

struct Job {
    nv12: Vec<u8>,
    at: u64,
    key: bool,
}

#[derive(Default)]
struct State {
    job: Option<Job>,
    spare: Vec<Vec<u8>>,
    bitrate: Option<u32>,
    stop: bool,
    dead: Option<String>,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

pub struct Encoder {
    shared: Shared,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Setup {
    kind: EncoderKind,
    size: (u32, u32),
    hz: u32,
    bitrate: u32,
}

impl Setup {
    /// Opens the encoder and proves that it works with one black frame.
    fn open(&self) -> Result<VideoEncoder, String> {
        let mut e = VideoEncoder::new(self.kind, self.size, self.hz, self.bitrate)?;
        let n = self.size.0 as usize * self.size.1 as usize;
        let mut black = vec![16; n];
        black.resize(n * 3 / 2, 128);
        let mut got = false;
        e.encode(&black, now_us().saturating_sub(1_000_000), true, |_, key, _| got |= key)?;
        if got { Ok(e) } else { Err("it holds frames back".into()) }
    }
}

impl Encoder {
    pub fn new(size: (u32, u32), hz: u32, bitrate: u32, sink: Sink) -> Result<Self, String> {
        // `--encoder nvenc|vaapi|cpu` picks one, for testing.
        let all = [("nvenc", EncoderKind::Nvenc), ("vaapi", EncoderKind::Vaapi), ("cpu", EncoderKind::Cpu)];
        let only = arg("--encoder");
        let mut last = "no such encoder".to_string();
        for (name, kind) in all.into_iter().filter(|k| only.as_ref().is_none_or(|o| o == k.0)) {
            let setup = Setup { kind, size, hz, bitrate };
            match setup.open() {
                Ok(e) => {
                    log!("encoding with {name}");
                    let shared: Shared = Default::default();
                    let s = shared.clone();
                    let thread = std::thread::spawn(move || {
                        boost_thread();
                        if let Err(e) = work(setup, e, &s, sink) {
                            log!("encoder stopped: {e}");
                            s.0.lock().unwrap().dead = Some(e);
                            s.1.notify_all();
                        }
                    });
                    return Ok(Self { shared, thread: Some(thread) });
                }
                Err(e) => {
                    log!("{name} can't be used: {e}");
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// Waits until a frame can be taken without queueing. Err: encoder died.
    pub fn ready(&self, timeout: Duration) -> Result<bool, String> {
        let (m, c) = &*self.shared;
        let (s, _) = c.wait_timeout_while(m.lock().unwrap(), timeout, |s| s.dead.is_none() && s.job.is_some()).unwrap();
        match &s.dead {
            Some(e) => Err(e.clone()),
            None => Ok(s.job.is_none()),
        }
    }

    /// Call only after `ready` returned true.
    pub fn encode(&self, nv12: &[u8], at: u64, key: bool) {
        let mut buf = self.shared.0.lock().unwrap().spare.pop().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(nv12);
        let mut s = self.shared.0.lock().unwrap();
        s.job = Some(Job { nv12: buf, at, key });
        self.shared.1.notify_all();
    }

    pub fn set_bitrate(&self, bps: u32) {
        self.shared.0.lock().unwrap().bitrate = Some(bps);
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().stop = true;
        self.shared.1.notify_all();
        if let Some(t) = self.thread.take() {
            _ = t.join();
        }
    }
}

fn work(mut setup: Setup, mut enc: VideoEncoder, shared: &Shared, mut sink: Sink) -> Result<(), String> {
    let (m, c) = &**shared;
    let (mut fresh, mut last) = (true, 0);
    loop {
        let (job, bitrate) = {
            let mut s = c.wait_while(m.lock().unwrap(), |s| s.job.is_none() && !s.stop).unwrap();
            if s.stop {
                return Ok(());
            }
            (s.job.take().unwrap(), s.bitrate.take())
        };
        c.notify_all();
        if let Some(b) = bitrate {
            if enc.set_bitrate(b) {
                setup.bitrate = b;
            } else if b < setup.bitrate / 100 * 88 || b > setup.bitrate / 100 * 140 {
                // This kind must be reopened, which costs a keyframe, so small
                // steps are left out.
                setup.bitrate = b;
                enc = setup.open()?;
                fresh = true;
            }
        }
        last = job.at.max(last + 1); // times must increase
        enc.encode(&job.nv12, last, job.key || fresh, &mut sink)?;
        fresh = false;
        m.lock().unwrap().spare.push(job.nv12);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    /// Encodes the shared test picture. With SWIFTSCREEN_SAMPLE set, also
    /// writes it there, for the Windows client's test.
    #[test]
    fn cpu_encoder_returns_every_frame_at_once() {
        let setup = Setup { kind: EncoderKind::Cpu, size: sample::SIZE, hz: 60, bitrate: 6_000_000 };
        let mut e = setup.open().unwrap();
        let mut file = vec![];
        for i in 0..sample::FRAMES {
            let mut n = 0;
            let at = now_us() + i as u64 * 1000;
            e.encode(&sample::picture(i), at, i == 0, |d, key, t| {
                n += 1;
                assert_eq!((key, t), (i == 0, at));
                sample::add(&mut file, &d);
            })
            .unwrap();
            assert_eq!(n, 1, "frame {i}");
        }
        assert!(!e.set_bitrate(1_000_000));
        if let Some(p) = std::env::var_os("SWIFTSCREEN_SAMPLE") {
            std::fs::write(p, file).unwrap();
        }
    }
}
