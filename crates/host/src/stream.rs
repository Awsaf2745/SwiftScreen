//! Streams one display on Linux and macOS: copies what changed and encodes it.
//! How that is done is up to each system's `Capture` and `Encoder`.
use crate::os::{Capture, Encoder};
use crate::server::{target_bitrate, Host, Session};
use std::error::Error;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Duration;
use swiftscreen_core::log;
use swiftscreen_core::util::{now_us, Sleeper};
use swiftscreen_core::wire::{Control, Datagram};

/// Where the cursor's image goes in the picture.
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

/// What has happened on the display.
#[derive(Default)]
pub struct Update {
    /// The picture changed; when it was taken.
    pub frame: Option<u64>,
    pub pointer: Option<Pointer>,
    pub shape: Option<Control>,
    /// The user has told the system that nothing should be shared any more.
    pub stopped: bool,
}

impl Host {
    /// Streams until the client leaves or the desktop changes shape.
    pub fn stream_until_change(
        self: &Arc<Self>,
        s: &Arc<Session>,
        device: &str,
        want: (u32, u32, u32),
        is_virtual: bool,
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        let mut cap = Capture::open(device, want, is_virtual)?;
        let (size, hz) = (cap.size, cap.hz.max(24));
        *s.rect.lock().unwrap() = cap.rect;
        let quality = self.quality.load(Relaxed);
        let max = target_bitrate(size.0, size.1, hz, quality);
        s.max_bitrate.store(max, Relaxed);
        s.bitrate.store(max, Relaxed);
        s.need_key.store(true, Relaxed);
        let mode = (size.0, size.1, hz);
        log!("streaming {device} {mode:?} at {} Mbps", max / 1_000_000);
        self.update(|st| {
            st.mode = mode;
            st.problem = None;
        });
        _ = s.writer.send(&Control::StreamInfo { width: size.0, height: size.1, hz });

        let (h, s2) = (self.clone(), s.clone());
        let pace = Sleeper::new();
        let sink = Box::new(move |data: Vec<u8>, key: bool, at: u64| h.send_frame(&s2, &pace, data, key, at));
        let enc = Encoder::new(size, hz, max, sink)?;
        let interval = 1_000_000 / hz as u64;
        let sleeper = Sleeper::new();
        let mut bitrate = max;
        let mut next = 0;
        let mut last_submit = 0;
        let mut have_picture = false;
        let mut refine = 0;
        while s.alive.load(Relaxed) {
            if self.quality.load(Relaxed) != quality {
                return Ok(()); // reopen with the new setting
            }
            let b = s.bitrate.load(Relaxed);
            if b != bitrate {
                bitrate = b;
                enc.set_bitrate(b);
            }
            if !Capture::KEEPS_TIME {
                sleeper.sleep_us(u64::saturating_sub(next, now_us()));
            }
            // Copy the desktop only once it can be encoded at once: a frame
            // that waits in a queue is a frame that arrives stale.
            if !enc.ready(Duration::from_millis(50))? {
                continue;
            }
            let connected = s.peer.lock().unwrap().is_some();
            let up = cap.next(Duration::from_millis(if refine > 0 || !connected { 25 } else { 60 }))?;
            if up.stopped {
                log!("the user stopped sharing");
                self.disconnect();
                return Ok(());
            }
            if let Some(shape) = up.shape {
                _ = s.writer.send(&shape);
            }
            if let Some(Pointer { x, y, visible }) = up.pointer {
                *s.cursor.lock().unwrap() = Some((x, y, visible));
                s.send(&self.udp, &Datagram::Cursor { x, y, visible });
            }
            let now = now_us();
            let at = match up.frame {
                Some(at) => {
                    have_picture = true;
                    refine = 4;
                    at
                }
                None => {
                    let still = now.saturating_sub(last_submit) > 20_000;
                    let key = connected && s.need_key.load(Relaxed);
                    if !have_picture || !(key || refine > 0 && still) {
                        continue;
                    }
                    // The screen went still: a few repeats let the encoder
                    // spend spare bits sharpening it, then all work stops.
                    refine = refine.max(1) - 1;
                    now
                }
            };
            if !connected {
                continue;
            }
            let key = s.need_key.swap(false, Relaxed);
            if key {
                s.last_key.store(now, Relaxed);
            }
            last_submit = now;
            // Keeps an even beat, unless there was a pause.
            next = if now.saturating_sub(next) < interval { next + interval } else { now + interval };
            enc.encode(cap.picture(), at, key);
        }
        Ok(())
    }
}
