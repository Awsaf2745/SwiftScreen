//! Streams one display: Desktop Duplication, GPU conversion, hardware H.264.
use super::capture::{Capture, Pointer};
use super::encoder::Encoder;
use crate::server::{target_bitrate, Host, Session};
use std::collections::VecDeque;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Duration;
use swiftscreen_core::gfx::Converter;
use swiftscreen_core::log;
use swiftscreen_core::util::{now_us, Sleeper};
use swiftscreen_core::wire::{Control, Datagram};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

impl Host {
    /// Streams until the client leaves or the desktop changes shape.
    pub fn stream_until_change(
        self: &Arc<Self>,
        s: &Arc<Session>,
        device: &str,
        want: (u32, u32, u32),
        is_virtual: bool,
    ) -> windows::core::Result<()> {
        let mut cap = Capture::open(device)?;
        let hz = cap.hz.clamp(24, want.2.max(24));
        let upright = if cap.rotation % 2 == 1 { (cap.height, cap.width) } else { (cap.width, cap.height) };
        let size = (upright.0 & !1, upright.1 & !1);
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
            let exact = (mode.0, mode.1) == (want.0, want.1) && super::vdd::even(want.2, cap.hz);
            st.wanted = (is_virtual && !exact).then_some(want);
        });
        _ = s.writer.send(&Control::StreamInfo { width: size.0, height: size.1, hz });

        let gpu = cap.gpu.clone();
        let conv = Converter::new(&gpu, (cap.width, cap.height), size, hz, true, cap.rotation)?;
        // Enough that a texture is never rewritten while the encoder reads it.
        let mut pool = (0..6)
            .map(|_| {
                let t = gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?;
                let v = conv.output_view(&t)?;
                Ok((t, v))
            })
            .collect::<windows::core::Result<VecDeque<_>>>()?;
        let luid = unsafe { cap.adapter.GetDesc1()?.AdapterLuid };
        let (h, s2) = (self.clone(), s.clone());
        let pace = Sleeper::new();
        let sink = Box::new(move |data: Vec<u8>, key: bool, at: u64| h.send_frame(&s2, &pace, data, key, at));
        let enc = Encoder::new(&gpu, luid, size, hz, max, sink)?;

        let full = RECT { left: 0, top: 0, right: cap.width as i32, bottom: cap.height as i32 };
        let dest = RECT { left: 0, top: 0, right: size.0 as i32, bottom: size.1 as i32 };
        let limit = cap.hz > hz + 1;
        let interval = 1_000_000 / hz as u64;
        let sleeper = Sleeper::new();
        let mut bitrate = max;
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
            if limit {
                let due = last_submit + interval;
                sleeper.sleep_us(due.saturating_sub(now_us() + 500));
            }
            // Take the desktop image only once it can be encoded at once: a
            // frame that waits in a queue is a frame that arrives stale.
            if !enc.ready(Duration::from_millis(50))? {
                continue;
            }
            let connected = s.peer.lock().unwrap().is_some();
            let up = cap.next(if refine > 0 || !connected { 25 } else { 60 })?;
            if let Some(shape) = up.shape {
                _ = s.writer.send(&shape);
            }
            if let Some(Pointer { x, y, visible }) = up.pointer {
                *s.cursor.lock().unwrap() = Some((x, y, visible));
                s.send(&self.udp, &Datagram::Cursor { x, y, visible });
            }
            let at = match up.frame {
                Some((tex, at)) => {
                    conv.convert(&tex, 0, full, &pool[0].1, dest)?;
                    cap.release();
                    pool.rotate_left(1);
                    have_picture = true;
                    refine = 4;
                    at
                }
                None => {
                    cap.release();
                    let still = now_us().saturating_sub(last_submit) > 20_000;
                    let key = connected && s.need_key.load(Relaxed);
                    if !have_picture || !(key || refine > 0 && still) {
                        continue;
                    }
                    // The screen went still: a few repeats let the encoder
                    // spend spare bits sharpening it, then all work stops.
                    refine = refine.max(1) - 1;
                    now_us()
                }
            };
            if !connected {
                continue;
            }
            let key = s.need_key.swap(false, Relaxed);
            if key {
                s.last_key.store(now_us(), Relaxed);
            }
            last_submit = now_us();
            enc.encode(&pool[pool.len() - 1].0, at, key)?;
        }
        Ok(())
    }
}
