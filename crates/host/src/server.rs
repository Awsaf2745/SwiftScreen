//! Accepts a client, streams one display to it, and applies its input.
use crate::capture::{Capture, Pointer};
use crate::encoder::Encoder;
use crate::inject::Injector;
use crate::vdd::VirtualDisplay;
use std::collections::VecDeque;
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use swiftscreen_core::config::{hex, unhex, Config};
use swiftscreen_core::crypto::{Opener, Sealer};
use swiftscreen_core::gfx::Converter;
use swiftscreen_core::link::{self, Accept, Link, LinkError, LinkWriter};
use swiftscreen_core::ui::Waker;
use swiftscreen_core::util::{boost_thread, now_us, random, Sleeper};
use swiftscreen_core::video::Packetizer;
use swiftscreen_core::wire::{Control, Datagram};
use swiftscreen_core::{discovery, log};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};

/// What the host window shows.
#[derive(Clone, Default)]
pub struct Status {
    pub client: Option<String>,
    pub mode: (u32, u32, u32),
    /// What the client asked for, when the driver could not provide it.
    pub wanted: Option<(u32, u32, u32)>,
    pub problem: Option<String>,
}

pub struct Host {
    pub config: Mutex<Config>,
    pub pin: Mutex<String>,
    pub status: Mutex<Status>,
    pub waker: Mutex<Waker>,
    /// GDI name of an existing monitor to share, or `None` for a new virtual one.
    pub source: Mutex<Option<String>>,
    /// 0 saver, 1 balanced, 2 best.
    pub quality: AtomicUsize,
    pub allow_input: AtomicBool,
    /// Sent since the window last looked: frames, bytes.
    pub sent: (AtomicU32, AtomicU64),
    pub latency_us: AtomicU32,
    session: Mutex<Option<Arc<Session>>>,
    busy: AtomicBool,
    wrong_pins: AtomicU32,
    udp: UdpSocket,
    id: [u8; 16],
    name: String,
}

struct Session {
    id: u32,
    writer: LinkWriter,
    sealer: Sealer,
    opener: Mutex<Opener>,
    peer: Mutex<Option<SocketAddr>>,
    packets: Mutex<Packetizer>,
    cursor: Mutex<Option<(i32, i32, bool)>>,
    rect: Mutex<RECT>,
    alive: AtomicBool,
    need_key: AtomicBool,
    bitrate: AtomicU32,
    max_bitrate: AtomicU32,
    last_sent: AtomicU64,
    last_key: AtomicU64,
    ticker: OnceLock<thread::Thread>,
}

pub fn new_pin() -> String {
    // Rejection sampling keeps every PIN equally likely.
    loop {
        let n = u32::from_le_bytes(random()) >> 12;
        if n < 1_000_000 {
            return format!("{n:06}");
        }
    }
}

fn target_bitrate(w: u32, h: u32, hz: u32, quality: usize) -> u32 {
    let bits = [0.10, 0.20, 0.38][quality.min(2)];
    // Consecutive frames are more alike at higher rates, so cost grows slower than hz.
    let rate = 60.0 * (hz.max(1) as f64 / 60.0).powf(0.7);
    (w as f64 * h as f64 * rate * bits).clamp(4e6, 150e6) as u32
}

impl Session {
    fn send(&self, udp: &UdpSocket, d: &Datagram) {
        if let Some(to) = *self.peer.lock().unwrap() {
            _ = udp.send_to(&self.sealer.datagram(self.id, &d.encode()), to);
        }
    }

    fn stop(&self) {
        self.alive.store(false, Relaxed);
        self.writer.close();
        if let Some(t) = self.ticker.get() {
            t.unpark();
        }
    }
}

impl Host {
    pub fn start(ip: std::net::IpAddr, port: u16, mut config: Config) -> std::io::Result<Arc<Self>> {
        let tcp = TcpListener::bind((ip, port))?;
        let udp = UdpSocket::bind((ip, port))?;
        link::tune_udp(&udp);
        let id = config.identity();
        let host = Arc::new(Self {
            pin: Mutex::new(new_pin()),
            status: Default::default(),
            waker: Default::default(),
            source: Default::default(),
            quality: AtomicUsize::new(config.number("quality", 1)),
            allow_input: AtomicBool::new(config.number("input", 1) != 0),
            sent: Default::default(),
            latency_us: Default::default(),
            session: Default::default(),
            busy: Default::default(),
            wrong_pins: Default::default(),
            config: Mutex::new(config),
            udp,
            id,
            name: swiftscreen_core::util::computer_name(),
        });
        let h = host.clone();
        thread::spawn(move || h.datagrams());
        let h = host.clone();
        thread::spawn(move || {
            let pending = Arc::new(AtomicUsize::new(0));
            for s in tcp.incoming().flatten() {
                // A few slow or hostile connections must not pile up threads.
                if pending.fetch_add(1, Relaxed) >= 8 {
                    pending.fetch_sub(1, Relaxed);
                    continue;
                }
                let (h, p) = (h.clone(), pending.clone());
                thread::spawn(move || {
                    let accepted = h.handshake(s);
                    p.fetch_sub(1, Relaxed);
                    if let Some((link, first)) = accepted {
                        h.serve(link, first);
                    }
                });
            }
        });
        Ok(host)
    }

    pub fn wake(&self) {
        self.waker.lock().unwrap().wake();
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
        self.wake();
    }

    pub fn disconnect(&self) {
        let s = self.session.lock().unwrap().clone();
        if let Some(s) = s {
            _ = s.writer.send(&Control::Bye);
            s.stop();
        }
    }

    pub fn forget_clients(&self) {
        self.config.lock().unwrap().remove_prefix("client.");
        self.disconnect();
        *self.pin.lock().unwrap() = new_pin();
    }

    fn handshake(&self, s: TcpStream) -> Option<(Link, Control)> {
        let pin = self.pin.lock().unwrap().clone();
        let token = |c: &[u8; 16]| self.config.lock().unwrap().get(&format!("client.{}", hex(c))).and_then(unhex);
        let a = Accept { id: &self.id, name: &self.name, busy: self.busy.load(Relaxed), pin: &pin };
        match link::accept(s, a, token) {
            Ok(r) => {
                self.wrong_pins.store(0, Relaxed);
                Some(r)
            }
            Err(e) => {
                log!("handshake: {e}");
                if matches!(e, LinkError::WrongPin) && self.wrong_pins.fetch_add(1, Relaxed) >= 4 {
                    self.wrong_pins.store(0, Relaxed);
                    *self.pin.lock().unwrap() = new_pin();
                    self.update(|s| s.problem = Some("Too many wrong PINs, so a new one was made.".into()));
                }
                None
            }
        }
    }

    fn serve(self: Arc<Self>, link: Link, first: Control) {
        let Control::StreamRequest { width, height, hz } = first else { return };
        if self.busy.swap(true, Relaxed) {
            _ = link.writer.send(&Control::Error(LinkError::Busy.to_string()));
            return;
        }
        let want = (width.clamp(640, 7680) & !1, height.clamp(480, 4320) & !1, hz.clamp(24, 240));
        let key = format!("client.{}", hex(&link.peer_id));
        let token = {
            let mut c = self.config.lock().unwrap();
            let t = c.get(&key).and_then(unhex).unwrap_or_else(random::<32>);
            c.set(&key, hex(&t));
            t
        };
        let session = Arc::new(Session {
            id: u32::from_le_bytes(random()),
            writer: link.writer,
            sealer: Sealer::new(&link.keys.udp_to_client),
            opener: Mutex::new(Opener::new(&link.keys.udp_to_host)),
            peer: Default::default(),
            packets: Default::default(),
            cursor: Default::default(),
            rect: Default::default(),
            alive: AtomicBool::new(true),
            need_key: AtomicBool::new(true),
            bitrate: AtomicU32::new(0),
            max_bitrate: AtomicU32::new(0),
            last_sent: Default::default(),
            last_key: Default::default(),
            ticker: OnceLock::new(),
        });
        log!("client {} connected, wants {want:?}", link.peer_name);
        *self.session.lock().unwrap() = Some(session.clone());
        self.update(|s| *s = Status { client: Some(link.peer_name.clone()), ..Default::default() });
        _ = session.writer.send(&Control::Welcome { token, session: session.id });

        let mut workers = vec![];
        let (h, s) = (self.clone(), session.clone());
        workers.push(thread::spawn(move || h.ticker(&s)));
        let (h, s) = (self.clone(), session.clone());
        workers.push(thread::spawn(move || {
            if let Err(e) = h.stream(&s, want) {
                log!("stream failed: {e}");
                _ = s.writer.send(&Control::Error(e.clone()));
                h.update(|s| s.problem = Some(e));
            }
            s.stop();
        }));

        let mut reader = link.reader;
        reader.set_timeout(Some(Duration::from_secs(6))); // clients report twice a second
        let mut injector = Injector::default();
        let mut clean_since = now_us();
        while session.alive.load(Relaxed) {
            match reader.recv() {
                Ok(Control::Stats { loss, fps, latency_us }) => {
                    self.latency_us.store(latency_us, Relaxed);
                    adapt(&session, loss, &mut clean_since);
                    log!("client: {fps} fps, {latency_us} us, loss {loss}/1000");
                }
                Ok(Control::Bye) => break,
                Ok(m) => {
                    if self.allow_input.load(Relaxed) {
                        injector.apply(*session.rect.lock().unwrap(), &m);
                    }
                }
                Err(e) => {
                    log!("control channel closed: {e}");
                    break;
                }
            }
        }
        session.stop();
        for w in workers {
            _ = w.join();
        }
        *self.session.lock().unwrap() = None;
        self.busy.store(false, Relaxed);
        log!("client gone");
        self.update(|s| *s = Status { problem: s.problem.take(), wanted: s.wanted, ..Default::default() });
    }

    /// The single UDP receive loop: discovery plus the active session.
    fn datagrams(&self) {
        boost_thread();
        let mut buf = [0; 2048];
        loop {
            // Windows reports a peer's closed port as an error here; carry on.
            let Ok((n, from)) = self.udp.recv_from(&mut buf) else { continue };
            if let Some(a) = discovery::answer(&buf[..n], &self.id, &self.name) {
                _ = self.udp.send_to(&a, from);
                continue;
            }
            let Some(s) = self.session.lock().unwrap().clone() else { continue };
            let mut opener = s.opener.lock().unwrap();
            let Some(plain) = opener.datagram(s.id, &mut buf[..n]) else { continue };
            // Only authenticated packets may move the stream to a new address.
            *s.peer.lock().unwrap() = Some(from);
            match Datagram::decode(plain) {
                Some(Datagram::Ping { sent_us }) => s.send(&self.udp, &Datagram::Pong { sent_us, host_us: now_us() }),
                Some(Datagram::NeedKeyframe) if now_us().saturating_sub(s.last_key.load(Relaxed)) > 80_000 => {
                    s.need_key.store(true, Relaxed)
                }
                Some(Datagram::Nack { frame, missing }) => {
                    let again: Vec<Vec<u8>> = {
                        let p = s.packets.lock().unwrap();
                        p.resend(frame, &missing).into_iter().map(|f| Datagram::Fragment(f).encode()).collect()
                    };
                    for d in again {
                        _ = self.udp.send_to(&s.sealer.datagram(s.id, &d), from);
                    }
                }
                Some(Datagram::MouseMove { x, y }) if self.allow_input.load(Relaxed) => {
                    let r = *s.rect.lock().unwrap();
                    if r.right > r.left {
                        Injector::move_to(r, x, y);
                    }
                }
                _ => {}
            }
        }
    }

    /// Repeats "newest frame" and the cursor position briefly after activity,
    /// so losing the last packet of a burst is noticed right away.
    fn ticker(&self, s: &Session) {
        _ = s.ticker.set(thread::current());
        while s.alive.load(Relaxed) {
            let idle = now_us().saturating_sub(s.last_sent.load(Relaxed));
            if idle < 6_000 {
                thread::sleep(Duration::from_micros(6_500 - idle));
                continue;
            }
            let latest = s.packets.lock().unwrap().latest();
            if let Some(frame) = latest {
                s.send(&self.udp, &Datagram::Latest { frame });
            }
            let c = *s.cursor.lock().unwrap();
            if let Some((x, y, visible)) = c {
                s.send(&self.udp, &Datagram::Cursor { x, y, visible });
            }
            thread::park_timeout(Duration::from_millis(if idle < 60_000 { 10 } else { 500 }));
        }
    }

    fn stream(self: &Arc<Self>, s: &Arc<Session>, want: (u32, u32, u32)) -> Result<(), String> {
        boost_thread();
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
        let source = self.source.lock().unwrap().clone();
        let display = match &source {
            Some(_) => None,
            None => Some(VirtualDisplay::create(want.0, want.1, want.2)?),
        };
        let device = source.unwrap_or_else(|| display.as_ref().unwrap().device.clone());
        let mut failures = 0;
        while s.alive.load(Relaxed) {
            // Errors here are normal while the mode changes or a UAC prompt is up.
            match self.stream_until_change(s, &device, want, display.is_some()) {
                Ok(()) => failures = 0,
                Err(e) => {
                    log!("capture interrupted: {e}");
                    failures += 1;
                    if failures == 100 {
                        return Err(format!("Couldn't capture and encode that display ({e})."));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
        Ok(())
    }

    /// Streams until the client leaves or the desktop changes shape.
    fn stream_until_change(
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
            let exact = (mode.0, mode.1) == (want.0, want.1) && crate::vdd::even(want.2, cap.hz);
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

    fn send_frame(&self, s: &Session, pace: &Sleeper, data: Vec<u8>, key: bool, at: u64) {
        let Some(to) = *s.peer.lock().unwrap() else { return };
        self.sent.0.fetch_add(1, Relaxed);
        self.sent.1.fetch_add(data.len() as u64, Relaxed);
        let plain: Vec<Vec<u8>> = {
            let mut p = s.packets.lock().unwrap();
            let Some(id) = p.push(data, key, at) else {
                s.need_key.store(true, Relaxed);
                return;
            };
            p.fragments(id).map(|f| Datagram::Fragment(f).encode()).collect()
        };
        for (i, d) in plain.iter().enumerate() {
            // Spread big frames out so they don't overflow a Wi-Fi router's queue.
            if i >= 64 && i % 32 == 0 {
                pace.sleep_us(400);
            }
            _ = self.udp.send_to(&s.sealer.datagram(s.id, d), to);
        }
        s.last_sent.store(now_us(), Relaxed);
        if let Some(t) = s.ticker.get() {
            t.unpark();
        }
    }
}

/// Backs off quickly when the network drops packets, recovers gently.
fn adapt(s: &Session, loss: u16, clean_since: &mut u64) {
    let (now, max) = (now_us(), s.max_bitrate.load(Relaxed));
    let cur = s.bitrate.load(Relaxed);
    if cur == 0 {
        return;
    }
    if loss > 20 {
        *clean_since = now;
        s.bitrate.store((cur as f64 * 0.8).max(max as f64 * 0.15) as u32, Relaxed);
    } else if loss > 5 {
        *clean_since = now;
    } else if cur < max && now - *clean_since > 3_000_000 {
        *clean_since = now - 2_000_000;
        s.bitrate.store(((cur as f64 * 1.1) as u32).min(max), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pins_and_bitrates() {
        assert!((0..100).all(|_| new_pin().len() == 6));
        let b = |hz| target_bitrate(1920, 1080, hz, 1) / 1_000_000;
        assert_eq!((b(60), b(120)), (24, 40));
        assert_eq!(target_bitrate(7680, 4320, 240, 2), 150_000_000);
    }
}
