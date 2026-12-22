//! The viewer's inner workings on Linux and macOS: chooses which picture each
//! refresh of the display gets, draws it with the cursor and the texts, and
//! sends mouse and keyboard to the host. The window itself is each system's own.
use crate::os::{Surface, HINT};
use crate::pacer::Pacer;
use crate::session::{Connected, End, Session, Shape};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use swiftscreen_core::geom::{letterbox, to_picture};
use swiftscreen_core::log;
use swiftscreen_core::util::{boost_thread, now_us};
use swiftscreen_core::wire::{Control, Datagram};
use swiftscreen_native::{text_image, Frame};

/// A decoded picture. Holding it keeps its slot in the decoder's pool busy.
pub struct Picture {
    pub frame: Frame,
    pub size: (u32, u32),
    pub captured_us: u64,
}

/// What the window and the thread that draws tell each other.
pub struct Shared {
    pub session: Arc<Session>,
    /// Client area in pixels, packed as width << 32 | height. 0 while nothing of
    /// it can be seen.
    size: AtomicU64,
    video: AtomicU64,
    /// Pixels to a unit of text size, as f32 bits.
    scale: AtomicU32,
    stats: AtomicBool,
    /// Keep a frame in hand to hide network jitter, rather than always showing the newest.
    smooth: bool,
    started: u64,
}

fn pack((w, h): (u32, u32)) -> u64 {
    (w as u64) << 32 | h as u64
}
fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Shared {
    pub fn new(session: &Arc<Session>, size: (u32, u32), scale: f32, smooth: bool, stats: bool) -> Arc<Self> {
        Arc::new(Self {
            session: session.clone(),
            size: pack(size).into(),
            video: 0.into(),
            scale: scale.to_bits().into(),
            stats: stats.into(),
            smooth,
            started: now_us(),
        })
    }
    pub fn resize(&self, size: (u32, u32), scale: f32) {
        self.size.store(pack(size), Relaxed);
        self.scale.store(scale.to_bits(), Relaxed);
        self.session.redraw();
    }
    pub fn toggle_stats(&self) {
        self.stats.fetch_xor(true, Relaxed);
        self.session.redraw();
    }
    /// Whether a picture has been shown, which has the host's cursor in it.
    pub fn has_picture(&self) -> bool {
        self.video.load(Relaxed) != 0
    }
    fn scale(&self) -> f32 {
        f32::from_bits(self.scale.load(Relaxed))
    }
}

/// How long the keys are explained, and how long a first picture may take
/// before we say that something seems wrong.
const HINT_US: u64 = 5_000_000;
const PATIENCE_US: u64 = 4_000_000;

/// A line of text, turned into an image only when it changes.
#[derive(Default)]
struct Label {
    text: String,
    size: (u32, u32),
}

const CURSOR: usize = 0;
const TOP: usize = 1;
const BOTTOM: usize = 2;

struct Renderer {
    surface: Surface,
    cursor: Option<Arc<Shape>>,
    labels: [Label; 2],
}

impl Renderer {
    fn label(&mut self, slot: usize, s: &str, sh: &Shared, size: (u32, u32), bottom: bool) {
        let (l, scale) = (&mut self.labels[slot - 1], sh.scale());
        if l.text != s {
            let Some((w, h, d)) = text_image(s, 14.0 * scale, size.0.saturating_sub(32)) else { return };
            self.surface.image(slot, (w, h), &d);
            *l = Label { text: s.into(), size: (w, h) };
        }
        let (w, h) = (l.size.0 as f32, l.size.1 as f32);
        let y = if bottom { size.1 as f32 - h - 24.0 * scale } else { 16.0 * scale };
        self.surface.draw(slot, 16.0 * scale, y.max(0.0), w, h);
    }

    /// `k` is how much larger than the original the picture is.
    fn cursor(&mut self, sh: &Shared, left: i32, top: i32, k: f32) {
        let shown = {
            let c = sh.session.cursor.lock().unwrap();
            c.shape.clone().filter(|_| c.visible).map(|s| (s, c.x as f32, c.y as f32))
        };
        let Some((shape, x, y)) = shown else { return };
        if self.cursor.as_ref().is_none_or(|s| !Arc::ptr_eq(s, &shape)) {
            self.surface.image(CURSOR, shape.size, &shape.bgra);
            self.cursor = Some(shape.clone());
        }
        self.surface.draw(CURSOR, left as f32 + x * k, top as f32 + y * k, shape.size.0 as f32 * k, shape.size.1 as f32 * k);
    }

    fn draw(&mut self, pic: Option<&Picture>, sh: &Shared, size: (u32, u32)) -> Result<(), String> {
        if let Some(p) = pic {
            let r = letterbox(p.size, size);
            if !self.surface.picture(p, r)? {
                return Ok(());
            }
            sh.video.store(pack(p.size), Relaxed);
            self.cursor(sh, r.left, r.top, (r.right - r.left) as f32 / p.size.0.max(1) as f32);
        }
        if sh.stats.load(Relaxed) {
            let r = sh.session.report.lock().unwrap().clone();
            let s = format!(
                "{:.0} fps shown of {:.0}   {:.1} Mbps   delay {:.1} ms (worst {:.1})   network {:.1} ms   loss {:.1}%",
                r.fps, r.decoded, r.mbps, r.delay_ms, r.delay_max_ms, r.rtt_ms, r.loss * 100.0
            );
            self.label(TOP, &s, sh, size, false);
        } else if pic.is_none() {
            let name = &sh.session.host_name;
            let s = match now_us() - sh.started > PATIENCE_US {
                true => format!("Connected to {name}, but it hasn't sent a picture yet. Is its screen on?"),
                false => format!("Waiting for {name}…"),
            };
            self.label(TOP, &s, sh, size, false);
        }
        if now_us() < sh.started + HINT_US {
            self.label(BOTTOM, HINT, sh, size, true);
        }
        Ok(())
    }

    fn run(&mut self, sh: &Shared) -> Result<(), String> {
        let s = &sh.session;
        let mut pacer = Pacer::default();
        let mut current: Option<Picture> = None;
        let mut hint = true;
        let mut drawn = false;
        while s.alive.load(Relaxed) {
            if s.pictures.lock().unwrap().is_empty() {
                let signalled = s.signal.wait(250);
                let hint_over = hint && now_us() >= sh.started + HINT_US;
                hint &= !hint_over;
                // Nothing new: leave the last image up and use no GPU at all.
                if !signalled && !hint_over && !sh.stats.load(Relaxed) && drawn && current.is_some() {
                    self.surface.rest();
                    continue;
                }
            }
            self.surface.wait(s.hz.load(Relaxed))?;
            let size = unpack(sh.size.load(Relaxed));
            if size.0 == 0 || size.1 == 0 {
                // Minimised: keep only the newest picture and idle.
                let mut q = s.pictures.lock().unwrap();
                while q.len() > 1 {
                    q.pop_front();
                }
                current = q.pop_front().or(current);
                drop(q);
                thread::sleep(Duration::from_millis(30));
                continue;
            }
            let fresh = {
                let mut q = s.pictures.lock().unwrap();
                let n = pacer.skip(q.len(), sh.smooth, now_us());
                q.drain(..n);
                s.counters.late.fetch_add(n as u32, Relaxed);
                q.pop_front()
            };
            let is_new = fresh.is_some();
            if is_new {
                current = fresh;
            }
            drawn = self.surface.begin(size, if current.is_some() { 0 } else { 0x15181d });
            if !drawn {
                thread::sleep(Duration::from_millis(5)); // nothing to draw on just now
                continue;
            }
            self.draw(current.as_ref(), sh, size)?;
            self.surface.present()?;
            if let (true, Some(p)) = (is_new, &current) {
                let c = &s.counters;
                let host_now = now_us() as i64 + s.clock.load(Relaxed);
                let age = (host_now - p.captured_us as i64).max(0) as u64;
                c.shown.fetch_add(1, Relaxed);
                c.latency_us.fetch_add(age, Relaxed);
                c.latency_max_us.fetch_max(age, Relaxed);
                c.latency_n.fetch_add(1, Relaxed);
            }
        }
        Ok(())
    }
}

/// Everything that runs behind the viewer's window.
pub struct Player {
    session: Arc<Session>,
    threads: Vec<JoinHandle<()>>,
}

impl Player {
    /// Starts receiving, decoding and drawing. `open` is called on the thread
    /// that draws, as that is where a `Surface` has to stay.
    pub fn start(connected: Connected, shared: &Arc<Shared>, open: impl FnOnce() -> Result<Surface, String> + Send + 'static) -> Self {
        let (session, mut threads) = connected.run(crate::os::Gpu);
        let sh = shared.clone();
        threads.push(thread::spawn(move || {
            boost_thread();
            let r = open().and_then(|surface| Renderer { surface, cursor: None, labels: Default::default() }.run(&sh));
            if let Err(e) = r {
                log!("render: {e}");
                sh.session.end(End::Problem(format!("Couldn't show the video ({e}).")));
            }
        }));
        Self { session, threads }
    }

    /// Call before the window goes away.
    pub fn finish(self) {
        self.session.leave();
        for t in self.threads {
            _ = t.join();
        }
        self.session.pictures.lock().unwrap().clear();
    }
}

/// Runs a viewer until it is over, and says why it ended.
pub fn watch(connected: Connected, view: impl FnOnce(Connected) -> Result<(), String>) -> End {
    let session = connected.session.clone();
    if let Err(e) = view(connected) {
        log!("viewer failed: {e}");
        session.end(End::Problem(format!("Couldn't show the video ({e}).")));
    }
    let why = session.ended.lock().unwrap().take();
    why.unwrap_or(End::Here)
}

/// Sends this PC's mouse and keyboard to the host. Positions are in pixels from
/// the window's top left corner.
pub struct Input {
    shared: Arc<Shared>,
    /// By this system's key code, with what was sent for it.
    keys: HashSet<(u16, u16, bool)>,
    last_mouse: Option<(i32, i32)>,
    /// Movement not sent yet; many small steps go out as one.
    moved: Option<(u16, u16)>,
}

impl Input {
    pub fn new(shared: &Arc<Shared>) -> Self {
        Self { shared: shared.clone(), keys: HashSet::new(), last_mouse: None, moved: None }
    }

    fn map(&self, x: i32, y: i32) -> Option<(u16, u16)> {
        to_picture(unpack(self.shared.video.load(Relaxed)), unpack(self.shared.size.load(Relaxed)), x, y)
    }

    fn send(&mut self, c: Control) {
        self.send_move(); // clicks and keys must land after the movement before them
        _ = self.shared.session.writer.send(&c);
    }

    pub fn moved(&mut self, x: i32, y: i32) {
        // Only real movement may drag the host's cursor here.
        if self.last_mouse.replace((x, y)).is_some_and(|l| l != (x, y)) {
            self.moved = self.map(x, y).or(self.moved);
        }
    }

    /// Call once there is nothing more to handle.
    pub fn send_move(&mut self) {
        if let Some((x, y)) = self.moved.take() {
            self.shared.session.steer(unpack(self.shared.video.load(Relaxed)), x, y);
            self.shared.session.send(&Datagram::MouseMove { x, y });
        }
    }

    pub fn button(&mut self, button: u8, down: bool, x: i32, y: i32) {
        if let Some((x, y)) = self.map(x, y) {
            self.send(Control::Button { button, down, x, y });
        }
    }

    pub fn wheel(&mut self, delta: i16, horizontal: bool) {
        self.send(Control::Wheel { delta, horizontal });
    }

    /// `to` is the key's scan code and whether it is an extended one.
    pub fn key(&mut self, code: u16, to: Option<(u16, bool)>, down: bool) {
        let held = self.keys.iter().any(|k| k.0 == code);
        let Some((scan, extended)) = to else { return };
        if down {
            self.keys.insert((code, scan, extended));
        } else {
            self.keys.retain(|k| k.0 != code);
        }
        if down || held {
            self.send(Control::Key { scan, extended, down });
        }
    }

    pub fn release_all(&mut self) {
        for (_, scan, extended) in std::mem::take(&mut self.keys) {
            self.send(Control::Key { scan, extended, down: false });
        }
    }
}
