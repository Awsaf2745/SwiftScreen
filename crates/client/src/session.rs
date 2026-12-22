//! Network side of the viewer: connect, receive, request resends, decode.
use crate::os::{self, Decoder, Gpu, Picture};
use std::collections::VecDeque;
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use swiftscreen_core::config::{hex, unhex, Config};
use swiftscreen_core::crypto::{Opener, Sealer};
use swiftscreen_core::link::{self, LinkError, LinkReader, LinkWriter};
use swiftscreen_core::log;
use swiftscreen_core::util::{boost_thread, computer_name, log_all, now_us, Signal, Sleeper};
use swiftscreen_core::video::{Frame, Reassembler, Request};
use swiftscreen_core::wire::{Control, Datagram};

pub struct Shape {
    pub hot: (i32, i32),
    pub size: (u32, u32),
    /// Premultiplied BGRA.
    pub bgra: Vec<u8>,
}

#[derive(Default)]
pub struct Cursor {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    pub shape: Option<Arc<Shape>>,
    /// Set while this PC's own mouse is steering; it leads the network by a round trip.
    pub local_until: u64,
}

/// Why a session ended, which decides whether to reconnect by itself.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// Someone chose to disconnect, here or on the host.
    Here,
    Host,
    /// This app is closing altogether.
    Quit,
    /// This PC's screen went off, or it is going to sleep.
    ScreenOff,
    /// The network or the host went away.
    Lost(String),
    /// Trying again would fail the same way.
    Problem(String),
}

#[derive(Default)]
pub struct Counters {
    pub shown: AtomicU32,
    pub decoded: AtomicU32,
    pub bytes: AtomicU64,
    pub late: AtomicU32,
    pub latency_us: AtomicU64,
    pub latency_max_us: AtomicU64,
    pub latency_n: AtomicU32,
}

/// Averages over the last half second.
#[derive(Clone, Default)]
pub struct Report {
    pub fps: f32,
    pub decoded: f32,
    pub mbps: f32,
    pub delay_ms: f32,
    pub delay_max_ms: f32,
    pub rtt_ms: f32,
    pub loss: f32,
}

pub struct Session {
    pub writer: LinkWriter,
    sealer: Sealer,
    /// Not tied to the host's address: a PC with several networks may answer
    /// from another one than we called. The packets prove who they are from.
    udp: UdpSocket,
    addr: SocketAddr,
    id: u32,
    pub host_name: String,
    pub host_id: [u8; 16],
    pub hz: AtomicU32,
    pub alive: AtomicBool,
    pub ended: Mutex<Option<End>>,
    pub pictures: Mutex<VecDeque<Picture>>,
    pub cursor: Mutex<Cursor>,
    pub counters: Counters,
    pub report: Mutex<Report>,
    /// Signalled when there is something new to draw.
    pub signal: Signal,
    /// The viewer window, once there is one.
    pub window: AtomicIsize,
    frames: Mutex<Reassembler>,
    active: Condvar,
    last_packet: AtomicU64,
    last_pong: AtomicU64,
    rtt: AtomicU32,
    /// Host clock minus ours.
    pub clock: AtomicI64,
    backlog: AtomicU32,
    lost_sync: AtomicBool,
}

pub struct Connected {
    pub session: Arc<Session>,
    reader: LinkReader,
    opener: Opener,
}

pub fn connect(addr: SocketAddr, pin: Option<&str>, want: (u32, u32, u32), config: &Mutex<Config>) -> Result<Connected, LinkError> {
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(4))?;
    let id = config.lock().unwrap().identity();
    let token = |h: &[u8; 16]| config.lock().unwrap().get(&format!("host.{}", hex(h))).and_then(unhex);
    let mut link = link::connect(tcp, &id, &computer_name(), pin, token)?;
    link.writer.send(&Control::StreamRequest { width: want.0, height: want.1, hz: want.2 })?;
    let (token, session) = match link.reader.recv()? {
        Control::Welcome { token, session } => (token, session),
        Control::Error(_) => return Err(LinkError::Busy),
        _ => return Err(LinkError::Protocol("Unexpected data from the other PC.")),
    };
    {
        let mut c = config.lock().unwrap();
        c.set(&format!("host.{}", hex(&link.peer_id)), hex(&token));
        c.set(&format!("addr.{}", hex(&link.peer_id)), addr);
    }
    link.reader.set_timeout(None);
    log!("connected to {} at {addr}, asking for {}x{} at {} Hz", link.peer_name, want.0, want.1, want.2);
    let udp = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
    link::tune_udp(&udp);
    let signal = Signal::new().ok_or(LinkError::Protocol("This PC is out of resources."))?;
    let session = Arc::new(Session {
        writer: link.writer,
        sealer: Sealer::new(&link.keys.udp_to_host),
        udp,
        addr,
        id: session,
        host_name: link.peer_name,
        host_id: link.peer_id,
        hz: AtomicU32::new(want.2),
        alive: AtomicBool::new(true),
        ended: Default::default(),
        pictures: Default::default(),
        cursor: Default::default(),
        counters: Default::default(),
        report: Default::default(),
        signal,
        window: Default::default(),
        frames: Default::default(),
        active: Default::default(),
        last_packet: Default::default(),
        last_pong: AtomicU64::new(now_us()),
        rtt: AtomicU32::new(2_000),
        clock: Default::default(),
        backlog: Default::default(),
        lost_sync: Default::default(),
    });
    Ok(Connected { session, reader: link.reader, opener: Opener::new(&link.keys.udp_to_client) })
}

impl Session {
    pub fn redraw(&self) {
        self.signal.set();
    }

    /// Moves the drawn cursor at once when this PC's own mouse is steering.
    pub fn steer(&self, video: (u32, u32), x: u16, y: u16) {
        let mut c = self.cursor.lock().unwrap();
        let hot = c.shape.as_ref().map_or((0, 0), |s| s.hot);
        c.x = (x as u64 * (video.0 as u64).saturating_sub(1) / 65535) as i32 - hot.0;
        c.y = (y as u64 * (video.1 as u64).saturating_sub(1) / 65535) as i32 - hot.1;
        c.visible = true;
        c.local_until = now_us() + 200_000;
        drop(c);
        self.redraw();
    }

    pub fn send(&self, d: &Datagram) {
        _ = self.udp.send_to(&self.sealer.datagram(self.id, &d.encode()), self.addr);
    }

    /// Ends the session because the user wants to. The reason is settled before
    /// the host hears of it: it hangs up at once, which would otherwise count as
    /// a lost connection, and those are reconnected.
    pub fn leave(&self) {
        {
            let mut e = self.ended.lock().unwrap();
            if self.alive.swap(false, Relaxed) {
                *e = Some(End::Here);
            }
        }
        _ = self.writer.send(&Control::Bye);
        self.end(End::Here);
    }

    pub fn end(&self, why: End) {
        let mut e = self.ended.lock().unwrap();
        if self.alive.swap(false, Relaxed) {
            *e = Some(why);
        }
        drop(e);
        self.writer.close();
        self.active.notify_all();
        self.redraw();
        let w = self.window.load(Relaxed);
        if w != 0 {
            os::close_window(w);
        }
        _ = self.udp.set_nonblocking(true); // lets a blocked receiver notice
        self.send(&Datagram::Hello);
    }

    fn receive(&self, mut opener: Opener, out: mpsc::Sender<Frame>) {
        boost_thread();
        _ = self.udp.set_read_timeout(Some(Duration::from_millis(150))); // how long closing may take
        let mut buf = [0; 2048];
        // `--drop <percent>` simulates a bad network when testing.
        let drop_percent: u64 = swiftscreen_core::util::arg("--drop").and_then(|d| d.parse().ok()).unwrap_or(0);
        let mut dice = 0x9E3779B97F4A7C15u64;
        let mut from = self.addr;
        while self.alive.load(Relaxed) {
            let Ok((n, source)) = self.udp.recv_from(&mut buf) else { continue };
            if drop_percent > 0 {
                dice ^= dice << 13;
                dice ^= dice >> 7;
                dice ^= dice << 17;
                if dice % 100 < drop_percent {
                    continue;
                }
            }
            let Some(plain) = opener.datagram(self.id, &mut buf[..n]) else { continue };
            let now = now_us();
            if source != from {
                log!("video comes from {source}, not {from}");
                from = source;
            }
            match Datagram::decode(plain) {
                Some(Datagram::Fragment(f)) => {
                    self.counters.bytes.fetch_add(n as u64, Relaxed);
                    let mut r = self.frames.lock().unwrap();
                    r.push(f, now);
                    while let Some(f) = r.pop(now) {
                        self.backlog.fetch_add(1, Relaxed);
                        _ = out.send(f);
                    }
                    drop(r);
                    if now.saturating_sub(self.last_packet.swap(now, Relaxed)) > 50_000 {
                        self.active.notify_all();
                    }
                }
                Some(Datagram::Latest { frame }) => {
                    self.frames.lock().unwrap().saw(frame);
                    if now.saturating_sub(self.last_packet.swap(now, Relaxed)) > 50_000 {
                        self.active.notify_all();
                    }
                }
                Some(Datagram::Pong { sent_us, host_us }) => {
                    self.last_pong.store(now, Relaxed);
                    let rtt = now.saturating_sub(sent_us) as u32;
                    let old = self.rtt.load(Relaxed);
                    // The fastest round trips give the truest clock offset.
                    if rtt <= old + old / 4 || self.clock.load(Relaxed) == 0 {
                        self.clock.store(host_us as i64 - (sent_us + rtt as u64 / 2) as i64, Relaxed);
                    }
                    self.rtt.store((old * 7 + rtt) / 8, Relaxed);
                }
                Some(Datagram::Cursor { x, y, visible }) => {
                    let mut c = self.cursor.lock().unwrap();
                    let moved = (c.x, c.y, c.visible) != (x, y, visible);
                    if moved && now > c.local_until {
                        (c.x, c.y, c.visible) = (x, y, visible);
                        drop(c);
                        self.redraw();
                    }
                }
                _ => {}
            }
        }
    }

    /// Resend requests, keepalives and statistics. Ticks fast only while video flows.
    fn housekeeping(&self) {
        let sleeper = Sleeper::new();
        let (mut next_ping, mut next_report) = (0, now_us() + 500_000);
        let (mut received, mut lost, mut reports) = (0, 0, 0u32);
        let mut last_report = now_us();
        while self.alive.load(Relaxed) {
            let now = now_us();
            let starting = self.last_packet.load(Relaxed) == 0;
            if now >= next_ping {
                next_ping = now + if starting { 100_000 } else { 500_000 };
                if starting {
                    self.send(&Datagram::Hello);
                }
                self.send(&Datagram::Ping { sent_us: now });
                if now.saturating_sub(self.last_pong.load(Relaxed)) > 6_000_000 {
                    self.end(if self.clock.load(Relaxed) == 0 {
                        // Not one answer since the start, so it's blocked rather than lost.
                        End::Problem(format!(
                            "{} accepted the connection, but no video gets through. A firewall is probably blocking it: allow SwiftScreen Host there, for UDP too.",
                            self.host_name
                        ))
                    } else {
                        End::Lost("The connection to the host was lost.".into())
                    });
                    return;
                }
            }
            let requests = self.frames.lock().unwrap().poll(now, self.rtt.load(Relaxed) as u64);
            for r in requests {
                match r {
                    Request::Nack { frame, missing } => self.send(&Datagram::Nack { frame, missing }),
                    Request::Keyframe => self.send(&Datagram::NeedKeyframe),
                }
            }
            if self.lost_sync.swap(false, Relaxed) {
                self.send(&Datagram::NeedKeyframe);
            }
            if now >= next_report {
                next_report = now + 500_000;
                let secs = (now - last_report) as f32 / 1e6;
                last_report = now;
                let (r, l) = {
                    let f = self.frames.lock().unwrap();
                    (f.received, f.lost)
                };
                let (dr, dl) = (r - received, l - lost);
                (received, lost) = (r, l);
                let c = &self.counters;
                let n = c.latency_n.swap(0, Relaxed).max(1);
                let rep = Report {
                    fps: c.shown.swap(0, Relaxed) as f32 / secs,
                    decoded: c.decoded.swap(0, Relaxed) as f32 / secs,
                    mbps: c.bytes.swap(0, Relaxed) as f32 * 8e-6 / secs,
                    delay_ms: c.latency_us.swap(0, Relaxed) as f32 / n as f32 / 1000.0,
                    delay_max_ms: c.latency_max_us.swap(0, Relaxed) as f32 / 1000.0,
                    rtt_ms: self.rtt.load(Relaxed) as f32 / 1000.0,
                    loss: dl as f32 / (dr + dl).max(1) as f32,
                };
                let late = c.late.swap(0, Relaxed);
                reports += 1;
                if log_all() || reports <= 6 || reports % 60 == 0 {
                    log!(
                        "shown {:.0} decoded {:.0} fps, {:.1} Mbps, delay {:.1} (max {:.1}) ms, rtt {:.2} ms, loss {:.2}%, skipped {late}",
                        rep.fps, rep.decoded, rep.mbps, rep.delay_ms, rep.delay_max_ms, rep.rtt_ms, rep.loss * 100.0
                    );
                }
                _ = self.writer.send(&Control::Stats {
                    loss: (rep.loss * 1000.0) as u16,
                    fps: rep.fps.round() as u16,
                    latency_us: (rep.delay_ms * 1000.0) as u32,
                });
                *self.report.lock().unwrap() = rep;
            }
            if now.saturating_sub(self.last_packet.load(Relaxed)) < 100_000 {
                sleeper.sleep_us(2_000);
            } else {
                let g = self.frames.lock().unwrap();
                _ = self.active.wait_timeout(g, Duration::from_millis(if starting { 50 } else { 150 }));
            }
        }
    }

    fn decode(&self, gpu: &Gpu, frames: mpsc::Receiver<Frame>) {
        boost_thread();
        os::decode_thread();
        let mut decoder: Option<Decoder> = None;
        let mut need_key = true;
        while let Ok(f) = frames.recv() {
            let backlog = self.backlog.fetch_sub(1, Relaxed);
            if backlog > 40 && !need_key {
                // This PC stalled. Jump to a fresh picture instead of replaying the past.
                need_key = true;
                self.lost_sync.store(true, Relaxed);
            }
            if need_key && !f.key {
                continue;
            }
            if decoder.is_none() {
                match Decoder::new(gpu) {
                    Ok(d) => decoder = Some(d),
                    Err(e) => {
                        log!("decoder: {e}");
                        self.end(End::Problem("This PC's graphics can't decode the video. Try updating its graphics driver.".into()));
                        return;
                    }
                }
            }
            need_key = false;
            let r = decoder.as_mut().unwrap().decode(&f.data, f.captured_us, |p| {
                self.counters.decoded.fetch_add(1, Relaxed);
                let mut q = self.pictures.lock().unwrap();
                // Decoders have only so many pictures to lend.
                while q.len() >= 6 {
                    q.pop_front();
                    self.counters.late.fetch_add(1, Relaxed);
                }
                q.push_back(p);
                drop(q);
                self.redraw();
            });
            if let Err(e) = r {
                log!("decode error, restarting: {e}");
                decoder = None;
                need_key = true;
                self.lost_sync.store(true, Relaxed);
            }
        }
    }

    fn control(&self, mut reader: LinkReader) {
        loop {
            match reader.recv() {
                Ok(Control::StreamInfo { width, height, hz }) => {
                    log!("host streams {width}x{height}@{hz}");
                    self.hz.store(hz, Relaxed);
                }
                Ok(Control::CursorShape { hot_x, hot_y, width, height, mut bgra }) => {
                    for p in bgra.as_chunks_mut::<4>().0 {
                        let a = p[3] as u16;
                        for c in &mut p[..3] {
                            *c = (*c as u16 * a / 255) as u8;
                        }
                    }
                    let s = Shape { hot: (hot_x as i32, hot_y as i32), size: (width as u32, height as u32), bgra };
                    self.cursor.lock().unwrap().shape = Some(Arc::new(s));
                    self.redraw();
                }
                Ok(Control::Error(e)) => return self.end(End::Problem(e)),
                Ok(Control::Bye) => return self.end(End::Host),
                Ok(_) => {}
                Err(e) => {
                    log!("control channel closed: {e}");
                    return self.end(End::Lost("The connection to the host was closed.".into()));
                }
            }
        }
    }
}

impl Connected {
    pub fn run(self, gpu: Gpu) -> (Arc<Session>, Vec<thread::JoinHandle<()>>) {
        let Connected { session: s, reader, opener } = self;
        let (tx, rx) = mpsc::channel();
        let (a, b, c, d) = (s.clone(), s.clone(), s.clone(), s.clone());
        let threads = vec![
            thread::spawn(move || a.receive(opener, tx)),
            thread::spawn(move || b.housekeeping()),
            thread::spawn(move || c.decode(&gpu, rx)),
            thread::spawn(move || d.control(reader)),
        ];
        (s, threads)
    }
}
