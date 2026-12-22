//! Safe wrappers around the Objective-C parts for the Mac. What belongs to the
//! main thread is marked by where it can be had from: only `run`-like loops there
//! open windows and wait for events.
use crate::ffi::{with_error, Opaque};
use crate::paint::{owned, Canvas};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[repr(C)]
struct RawEvent {
    kind: i32,
    code: i32,
    down: i32,
    flags: u32,
    x: f64,
    y: f64,
    text: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawScreen {
    id: u32,
    px: i32,
    py: i32,
    primary: i32,
    ours: i32,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    hz: f64,
}

type PacketCb = unsafe extern "C" fn(*mut c_void, *const u8, usize, c_int, u64);

extern "C" {
    fn sm_start(name: *const c_char, client: c_int);
    fn sm_next(out: *mut RawEvent, ms: c_int) -> c_int;
    fn sm_ring();
    fn sm_window_open(w: c_int, h: c_int);
    fn sm_window_show(on: c_int);
    fn sm_window_scale() -> f64;
    fn sm_window_paint(p: *mut Opaque);
    fn sm_window_hand(on: c_int);
    fn sm_window_close();
    fn sm_notice(text: *const c_char);

    fn sm_computer_name(out: *mut c_char, n: usize);
    fn sm_clipboard(out: *mut c_char, n: usize);
    fn sm_open(what: *const c_char);
    fn sm_alert(title: *const c_char, text: *const c_char);
    fn sm_awake() -> *mut c_void;
    fn sm_awake_end(a: *mut c_void);
    fn sm_allowed(what: c_int) -> c_int;
    fn sm_ask(what: c_int);

    fn sm_screen_mode(w: *mut c_int, h: *mut c_int, hz: *mut c_int);
    fn sm_display_on() -> c_int;
    fn sm_view_open(title: *const c_char, windowed: c_int) -> *mut c_void;
    fn sm_view_close();
    fn sm_view_size(w: *mut c_int, h: *mut c_int, scale: *mut f64);
    fn sm_view_front();
    fn sm_view_toggle();
    fn sm_view_hide_cursor(hide: c_int);

    fn sm_gpu_open(layer: *mut c_void, w: c_int, h: c_int, err: *mut c_char, n: usize) -> *mut Opaque;
    fn sm_gpu_about(g: *mut Opaque) -> *const c_char;
    fn sm_gpu_wait(g: *mut Opaque, hz: c_int);
    fn sm_gpu_rest(g: *mut Opaque);
    fn sm_gpu_begin(g: *mut Opaque, w: c_int, h: c_int, rgb: u32) -> c_int;
    fn sm_gpu_picture(g: *mut Opaque, f: *mut Opaque, x: c_int, y: c_int, w: c_int, h: c_int) -> c_int;
    fn sm_gpu_image(g: *mut Opaque, slot: c_int, w: c_int, h: c_int, bgra: *const u8);
    fn sm_gpu_draw(g: *mut Opaque, slot: c_int, x: f32, y: f32, w: f32, h: f32);
    fn sm_gpu_present(g: *mut Opaque) -> c_int;
    fn sm_gpu_read(g: *mut Opaque, x: c_int, y: c_int, rgba: *mut u8);
    fn sm_gpu_close(g: *mut Opaque);

    fn sm_frame_size(f: *mut Opaque, w: *mut c_int, h: *mut c_int);
    fn sm_frame_nv12(f: *mut Opaque, out: *mut u8, len: usize) -> c_int;
    fn sm_frame_make(nv12: *const u8, w: c_int, h: c_int) -> *mut Opaque;
    fn sm_frame_free(f: *mut Opaque);

    fn sm_dec_open(sets: *const *const u8, sizes: *const usize, count: usize, hardware: c_int, err: *mut c_char, n: usize) -> *mut Opaque;
    fn sm_dec_hardware(d: *mut Opaque) -> c_int;
    fn sm_dec_decode(d: *mut Opaque, data: *const u8, len: usize, out: *mut *mut Opaque) -> c_int;
    fn sm_dec_close(d: *mut Opaque);

    #[allow(clippy::too_many_arguments)]
    fn sm_enc_open(
        kind: c_int, w: c_int, h: c_int, hz: c_int, bitrate: c_int, cb: PacketCb, user: *mut c_void, err: *mut c_char, n: usize,
    ) -> *mut Opaque;
    fn sm_enc_encode(e: *mut Opaque, f: *mut Opaque, pts: u64, key: c_int) -> c_int;
    fn sm_enc_bitrate(e: *mut Opaque, bitrate: c_int) -> c_int;
    fn sm_enc_flush(e: *mut Opaque);
    fn sm_enc_close(e: *mut Opaque);

    fn sm_screens(out: *mut RawScreen, max: c_int) -> c_int;
    fn sm_add_screen(w: c_int, h: c_int, hz: c_int, err: *mut c_char, n: usize) -> u32;
    fn sm_cap_open(display: u32, w: c_int, h: c_int, hz: c_int, err: *mut c_char, n: usize) -> *mut Opaque;
    fn sm_cap_next(c: *mut Opaque, ms: c_int, out: *mut *mut Opaque, at_us: *mut u64, err: *mut c_char, n: usize) -> c_int;
    fn sm_cap_close(c: *mut Opaque);
    fn sm_pointer(x: *mut f64, y: *mut f64);
    fn sm_cursor(c: *mut Opaque, scale: f64, w: *mut c_int, h: *mut c_int, hot_x: *mut c_int, hot_y: *mut c_int, bgra: *mut *mut u8) -> c_int;

    #[allow(clippy::too_many_arguments)]
    fn sm_mouse(what: c_int, button: c_int, x: f64, y: f64, dx: f64, dy: f64, clicks: c_int, flags: u64);
    fn sm_wheel(up: c_int, right: c_int, flags: u64);
    fn sm_key(code: c_int, down: c_int, again: c_int, flags: u64);
    fn sm_media(key: c_int, down: c_int);
    fn sm_caps() -> c_int;
    fn sm_caps_set(on: c_int);
    fn sm_double_click() -> f64;

    fn alarm(seconds: u32) -> u32;
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

fn read(n: usize, f: impl FnOnce(*mut c_char, usize)) -> String {
    let mut b = vec![0u8; n];
    f(b.as_mut_ptr() as _, n);
    CStr::from_bytes_until_nul(&b).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What happened to the app or its windows.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The user, or the system before it shuts down, wants us to quit.
    Quit,
    /// The app was opened again.
    Show,
    Closed,
    /// The window has the keyboard now, or no longer has it.
    Front,
    Blur,
    /// Its size, resolution or visibility changed.
    Layout,
    /// In points for the app's window, in pixels for the viewer.
    Move { x: f64, y: f64 },
    Leave,
    Button { button: u8, down: bool, x: f64, y: f64 },
    /// 120 is one notch.
    Wheel { up: f64, right: f64 },
    Key { code: u16, down: bool, flags: u32, text: String },
    Paste,
}

/// Modifier keys, as in `Event::Key` and for playing input.
pub mod flags {
    pub const SHIFT: u32 = 1 << 17;
    pub const CONTROL: u32 = 1 << 18;
    pub const OPTION: u32 = 1 << 19;
    pub const COMMAND: u32 = 1 << 20;
}

/// Makes this process an app with an icon in the menu bar. Once is enough.
pub fn start(name: &str) {
    unsafe { sm_start(c(name).as_ptr(), name.ends_with("Client") as c_int) };
}

/// Waits up to `ms`, or forever if that is negative, for the next event. None
/// if the time is over or `ring` was called.
pub fn next(ms: i32) -> Option<Event> {
    let mut e = RawEvent { kind: 0, code: 0, down: 0, flags: 0, x: 0.0, y: 0.0, text: [0; 16] };
    if unsafe { sm_next(&mut e, ms) } == 0 {
        return None;
    }
    let RawEvent { x, y, .. } = e;
    let down = e.down != 0;
    // The order is that of the enum in mac.h.
    Some(match e.kind {
        1 => Event::Quit,
        2 => Event::Show,
        3 => Event::Closed,
        4 => Event::Front,
        5 => Event::Blur,
        6 => Event::Layout,
        7 => Event::Move { x, y },
        8 => Event::Leave,
        9 => Event::Button { button: e.code as u8, down, x, y },
        10 => Event::Wheel { up: y, right: x },
        11 => {
            let text = CStr::from_bytes_until_nul(&e.text).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            Event::Key { code: e.code as u16, down, flags: e.flags, text }
        }
        12 => Event::Paste,
        _ => return None,
    })
}

/// Ends the wait in `next`, from any thread.
pub fn ring() {
    unsafe { sm_ring() };
}

/// The app's own window. There is one at most.
pub struct Window(());

impl Window {
    pub fn open(width: i32, height: i32) -> Self {
        unsafe { sm_window_open(width, height) };
        Self(())
    }
    pub fn show(&self, on: bool) {
        unsafe { sm_window_show(on as _) };
    }
    /// Pixels to a point.
    pub fn scale(&self) -> f64 {
        unsafe { sm_window_scale() }
    }
    pub fn paint(&self, c: &Canvas) {
        unsafe { sm_window_paint(c.raw) };
    }
    pub fn hand(&self, on: bool) {
        unsafe { sm_window_hand(on as _) };
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { sm_window_close() };
    }
}

/// Shows a short text below the icon in the menu bar.
pub fn notice(text: &str) {
    unsafe { sm_notice(c(text).as_ptr()) };
}

pub fn computer_name() -> String {
    read(256, |p, n| unsafe { sm_computer_name(p, n) })
}

pub fn clipboard() -> String {
    read(4096, |p, n| unsafe { sm_clipboard(p, n) })
}

/// Opens a file or an address in whatever is meant for it.
pub fn open(what: &str) {
    unsafe { sm_open(c(what).as_ptr()) };
}

pub fn alert(title: &str, text: &str) {
    unsafe { sm_alert(c(title).as_ptr(), c(text).as_ptr()) };
}

/// Keeps the display on for as long as it exists.
pub struct Awake(*mut c_void);
unsafe impl Send for Awake {}

impl Awake {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(unsafe { sm_awake() })
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        unsafe { sm_awake_end(self.0) };
    }
}

/// What macOS leaves to the user to allow.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Permission {
    RecordScreen = 0,
    ControlMac = 1,
}

impl Permission {
    pub fn given(self) -> bool {
        unsafe { sm_allowed(self as _) != 0 }
    }
    /// Has the system ask, and opens the place in the settings.
    pub fn ask(self) {
        unsafe { sm_ask(self as _) };
    }
}

/// Size in pixels and refresh rate of the screen that the viewer would use.
pub fn screen_mode() -> Option<(u32, u32, u32)> {
    let (mut w, mut h, mut hz) = (0, 0, 0);
    unsafe { sm_screen_mode(&mut w, &mut h, &mut hz) };
    (w > 0 && h > 0).then_some((w as u32, h as u32, hz.max(0) as u32))
}

pub fn display_on() -> bool {
    unsafe { sm_display_on() != 0 }
}

/// The window for the other computer's screen. There is one at most.
pub struct Viewer(*mut c_void);

/// Where the viewer is drawn, for the thread that does it. Must not be used
/// once the viewer is gone.
#[derive(Clone, Copy)]
pub struct Layer(*mut c_void);
unsafe impl Send for Layer {}

impl Viewer {
    pub fn open(title: &str, windowed: bool) -> Option<Self> {
        let l = unsafe { sm_view_open(c(title).as_ptr(), windowed as _) };
        (!l.is_null()).then_some(Self(l))
    }
    pub fn layer(&self) -> Layer {
        Layer(self.0)
    }
    /// In pixels, 0 by 0 while nothing of it can be seen, and pixels to a point.
    pub fn size(&self) -> ((u32, u32), f64) {
        let (mut w, mut h, mut k) = (0, 0, 1.0);
        unsafe { sm_view_size(&mut w, &mut h, &mut k) };
        ((w.max(0) as u32, h.max(0) as u32), k)
    }
    pub fn front(&self) {
        unsafe { sm_view_front() };
    }
    /// Between the full screen and an ordinary window.
    pub fn toggle(&self) {
        unsafe { sm_view_toggle() };
    }
    pub fn hide_cursor(&self, hide: bool) {
        unsafe { sm_view_hide_cursor(hide as _) };
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe { sm_view_close() };
    }
}

/// Drawing with Metal. Stays on the thread that made it.
pub struct Gpu(*mut Opaque);

impl Gpu {
    /// Without a layer it draws into a picture of that size, for tests.
    pub fn new(layer: Option<Layer>, (w, h): (u32, u32)) -> Result<Self, String> {
        let l = layer.map_or(std::ptr::null_mut(), |l| l.0);
        with_error(|e, n| unsafe { sm_gpu_open(l, w as _, h as _, e, n) }).map(Self)
    }
    pub fn about(&self) -> String {
        unsafe { CStr::from_ptr(sm_gpu_about(self.0)) }.to_string_lossy().into_owned()
    }
    /// Until the display has moved on since the last call.
    pub fn wait(&mut self, hz: u32) {
        unsafe { sm_gpu_wait(self.0, hz as _) };
    }
    /// Nothing will be drawn for a while.
    pub fn rest(&mut self) {
        unsafe { sm_gpu_rest(self.0) };
    }
    /// False if there is nowhere to draw at the moment. Must be followed by
    /// `present` otherwise.
    pub fn begin(&mut self, (w, h): (u32, u32), rgb: u32) -> bool {
        unsafe { sm_gpu_begin(self.0, w as _, h as _, rgb) != 0 }
    }
    pub fn picture(&mut self, f: &Frame, x: i32, y: i32, w: i32, h: i32) -> bool {
        unsafe { sm_gpu_picture(self.0, f.0, x, y, w, h) != 0 }
    }
    pub fn image(&mut self, slot: usize, (w, h): (u32, u32), bgra: &[u8]) {
        assert!(slot < 4 && bgra.len() >= w as usize * h as usize * 4);
        if w > 0 && h > 0 {
            unsafe { sm_gpu_image(self.0, slot as _, w as _, h as _, bgra.as_ptr()) };
        }
    }
    pub fn draw(&mut self, slot: usize, x: f32, y: f32, w: f32, h: f32) {
        assert!(slot < 4);
        unsafe { sm_gpu_draw(self.0, slot as _, x, y, w, h) };
    }
    pub fn present(&mut self) -> bool {
        unsafe { sm_gpu_present(self.0) != 0 }
    }
    /// The colour at a pixel of the last picture, as RGBA. Only without a layer.
    pub fn read(&mut self, x: i32, y: i32) -> [u8; 4] {
        let mut c = [0; 4];
        unsafe { sm_gpu_read(self.0, x, y, c.as_mut_ptr()) };
        c
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe { sm_gpu_close(self.0) };
    }
}

/// A picture, usually in the GPU's reach.
pub struct Frame(*mut Opaque);
unsafe impl Send for Frame {}

impl Frame {
    pub fn size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0, 0);
        unsafe { sm_frame_size(self.0, &mut w, &mut h) };
        (w as u32, h as u32)
    }

    pub fn nv12(&self) -> Option<Vec<u8>> {
        let (w, h) = self.size();
        let mut v = vec![0; w as usize * h as usize * 3 / 2];
        (unsafe { sm_frame_nv12(self.0, v.as_mut_ptr(), v.len()) } != 0).then_some(v)
    }

    pub fn from_nv12(nv12: &[u8], (w, h): (u32, u32)) -> Option<Self> {
        assert!(w & 1 == 0 && h & 1 == 0 && nv12.len() >= w as usize * h as usize * 3 / 2);
        let f = unsafe { sm_frame_make(nv12.as_ptr(), w as _, h as _) };
        (!f.is_null()).then_some(Self(f))
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { sm_frame_free(self.0) };
    }
}

pub struct VideoDecoder(*mut Opaque);
unsafe impl Send for VideoDecoder {}

impl VideoDecoder {
    /// `sets` are the parameter sets of the stream, without start codes.
    pub fn new(sets: &[&[u8]], hardware: bool) -> Result<Self, String> {
        let (at, sizes): (Vec<_>, Vec<_>) = sets.iter().map(|s| (s.as_ptr(), s.len())).unzip();
        with_error(|e, n| unsafe { sm_dec_open(at.as_ptr(), sizes.as_ptr(), sets.len(), hardware as _, e, n) }).map(Self)
    }
    pub fn hardware(&self) -> bool {
        unsafe { sm_dec_hardware(self.0) != 0 }
    }
    /// Takes a frame whose parts come after their length, as four bytes.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Frame>, String> {
        let mut f = std::ptr::null_mut();
        let e = unsafe { sm_dec_decode(self.0, data.as_ptr(), data.len(), &mut f) };
        let f = (!f.is_null()).then(|| Frame(f));
        if e == 0 { Ok(f) } else { Err(format!("decoder error {e}")) }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe { sm_dec_close(self.0) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EncoderKind {
    /// Made for video calls: one frame in, one frame out.
    Steady = 0,
    Usual = 1,
    Cpu = 2,
}

/// Gets each frame's data and whether it is a keyframe, None if the encoder left
/// it out, and the time it was given.
pub type Packets = Box<dyn FnMut(Option<(Vec<u8>, bool)>, u64) + Send>;

/// An H.264 encoder. The data has each part's length in front of it.
pub struct VideoEncoder {
    raw: *mut Opaque,
    _out: Box<Mutex<Packets>>,
}
unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    /// `out` is called on one of the system's threads.
    pub fn new(kind: EncoderKind, (w, h): (u32, u32), hz: u32, bitrate: u32, out: Packets) -> Result<Self, String> {
        unsafe extern "C" fn cb(user: *mut c_void, data: *const u8, len: usize, key: c_int, pts: u64) {
            let got = (!data.is_null()).then(|| (std::slice::from_raw_parts(data, len).to_vec(), key != 0));
            if let Ok(mut out) = (*(user as *const Mutex<Packets>)).lock() {
                out(got, pts);
            }
        }
        let out = Box::new(Mutex::new(out));
        let (user, bitrate) = (&raw const *out as *mut c_void, bitrate.min(i32::MAX as u32) as c_int);
        let raw = with_error(|e, n| unsafe { sm_enc_open(kind as _, w as _, h as _, hz as _, bitrate, cb, user, e, n) })?;
        Ok(Self { raw, _out: out })
    }
    /// `pts` in microseconds; it must increase.
    pub fn encode(&self, f: &Frame, pts: u64, key: bool) -> Result<(), String> {
        match unsafe { sm_enc_encode(self.raw, f.0, pts, key as _) } {
            0 => Ok(()),
            e => Err(format!("encoder error {e}")),
        }
    }
    pub fn set_bitrate(&self, bitrate: u32) -> bool {
        unsafe { sm_enc_bitrate(self.raw, bitrate.min(i32::MAX as u32) as c_int) != 0 }
    }
    /// Until every frame put in has come out.
    pub fn flush(&self) {
        unsafe { sm_enc_flush(self.raw) };
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe { sm_enc_close(self.raw) }; // no more calls after this
    }
}

pub struct Screen {
    pub id: u32,
    pub pixels: (u32, u32),
    pub primary: bool,
    /// Made by an `ExtraScreen`.
    pub ours: bool,
    /// Its place on the desktop, in points: left, top, width, height.
    pub at: (f64, f64, f64, f64),
    /// 0 if it doesn't say.
    pub hz: f64,
}

/// The displays, as far as this process can tell.
fn raw_screens() -> Vec<RawScreen> {
    let mut all = vec![RawScreen::default(); 32];
    let n = unsafe { sm_screens(all.as_mut_ptr(), all.len() as _) };
    all.truncate(n as usize);
    all
}

/// Gets the size in pixels of the displays that were added after this process
/// had first looked at them: from another process, as macOS doesn't tell us.
fn look_up(all: &mut [RawScreen]) {
    static KNOWN: Mutex<(Vec<RawScreen>, Option<Instant>)> = Mutex::new((vec![], None));
    let mut k = KNOWN.lock().unwrap();
    let find = |known: &[RawScreen], s: &RawScreen| {
        let same = |n: &&RawScreen| n.px > 0 && (n.id, n.w, n.h) == (s.id, s.w, s.h);
        known.iter().find(same).map(|n| (n.px, n.py, n.hz))
    };
    let news = all.iter().any(|s| s.px == 0 && find(&k.0, s).is_none());
    if news && k.1.is_none_or(|t| t.elapsed() > Duration::from_millis(300)) {
        let of = |line: &str| {
            let v: Vec<f64> = line.split(' ').filter_map(|v| v.parse().ok()).collect();
            let [id, px, py, w, h, hz] = v[..] else { return None };
            Some(RawScreen { id: id as u32, px: px as i32, py: py as i32, w, h, hz, ..Default::default() })
        };
        let said = again(&[LIST]).stdin(Stdio::null()).output().map(|o| o.stdout).unwrap_or_default();
        *k = (String::from_utf8_lossy(&said).lines().filter_map(of).collect(), Some(Instant::now()));
    }
    for s in all.iter_mut().filter(|s| s.px == 0) {
        // Points are better than nothing.
        (s.px, s.py, s.hz) = find(&k.0, s).unwrap_or((s.w as i32, s.h as i32, 0.0));
    }
}

pub fn screens() -> Vec<Screen> {
    let mut all = raw_screens();
    if all.iter().any(|s| s.px == 0) {
        look_up(&mut all);
    }
    let of = |s: &RawScreen| Screen {
        id: s.id,
        pixels: (s.px as u32, s.py as u32),
        primary: s.primary != 0,
        ours: s.ours != 0,
        at: (s.x, s.y, s.w, s.h),
        hz: s.hz,
    };
    all.iter().map(of).collect()
}

const LIST: &str = "--list-displays";
const HOLD: &str = "--hold-display";

/// This program once more, for `helper` to do something.
fn again(args: &[&str]) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap_or_default());
    c.args(args);
    c
}

/// Does what another copy of this program has started this one for. False if
/// none has. Must come before anything else that has to do with displays.
pub fn helper() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // Should macOS never answer, this process ends by itself.
    let within = |seconds| unsafe { alarm(seconds) };
    match args[..] {
        [LIST] => {
            within(5);
            for s in raw_screens() {
                println!("{} {} {} {} {} {}", s.id, s.px, s.py, s.w, s.h, s.hz);
            }
        }
        [HOLD, w, h, hz] => {
            let n = |s: &str| s.parse().unwrap_or(0);
            let mut id = 0;
            within(20);
            let why = read(256, |e, len| id = unsafe { sm_add_screen(n(w), n(h), n(hz), e, len) });
            within(0);
            println!("{id} {why}");
            if id != 0 {
                // The other one has the end of this. Whatever becomes of it, we
                // end after it, and the display with us.
                _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            }
        }
        _ => return false,
    }
    true
}

/// For up to three seconds.
fn wait_until(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..60 {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// A display that isn't there. Goes away again when dropped.
pub struct ExtraScreen {
    /// It lives in a process of its own; `sm_add_screen` knows why.
    holder: Child,
    pub id: u32,
}

impl ExtraScreen {
    pub fn new(w: u32, h: u32, hz: u32) -> Result<Self, String> {
        let size = [w, h, hz].map(|v| v.to_string());
        let mut c = again(&[HOLD, &size[0], &size[1], &size[2]]);
        let mut holder = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start what adds a display ({e})."))?;
        let mut said = String::new();
        _ = BufReader::new(holder.stdout.take().unwrap()).read_line(&mut said);
        let (id, why) = said.trim().split_once(' ').unwrap_or((said.trim(), ""));
        let me = Self { holder, id: id.parse().unwrap_or(0) };
        if me.id == 0 {
            return Err(if why.is_empty() { "macOS didn't answer when asked for a display." } else { why }.into());
        }
        match wait_until(|| me.is_there()) {
            true => Ok(me),
            false => Err("macOS didn't bring up the new display.".into()),
        }
    }

    fn is_there(&self) -> bool {
        raw_screens().iter().any(|s| s.id == self.id)
    }
}

impl Drop for ExtraScreen {
    fn drop(&mut self) {
        drop(self.holder.stdin.take());
        if !wait_until(|| !matches!(self.holder.try_wait(), Ok(None))) {
            _ = self.holder.kill();
            _ = self.holder.wait();
        }
        // The next one may follow at once, and the two shouldn't meet.
        wait_until(|| !self.is_there());
    }
}

pub struct CursorImage {
    pub size: (u32, u32),
    pub hot: (i32, i32),
    /// Straight alpha.
    pub bgra: Vec<u8>,
}

/// What a `Recorder` has.
pub enum Taken {
    /// The newest picture, and when it was taken.
    Picture(Frame, u64),
    Nothing,
    /// The user has ended it, in the menu bar.
    Stopped,
}

/// Copies one display, without the cursor.
pub struct Recorder(*mut Opaque);
unsafe impl Send for Recorder {}

impl Recorder {
    pub fn new(display: u32, (w, h): (u32, u32), hz: u32) -> Result<Self, String> {
        with_error(|e, n| unsafe { sm_cap_open(display, w as _, h as _, hz as _, e, n) }).map(Self)
    }
    /// Waits up to `ms` for something new.
    pub fn next(&mut self, ms: u32) -> Result<Taken, String> {
        let (mut f, mut at) = (std::ptr::null_mut(), 0);
        let mut r = 0;
        let why = read(256, |p, n| r = unsafe { sm_cap_next(self.0, ms as _, &mut f, &mut at, p, n) });
        match r {
            1 => Ok(Taken::Picture(Frame(f), at)),
            0 => Ok(Taken::Nothing),
            2 => Ok(Taken::Stopped),
            _ => Err(why),
        }
    }
    /// How the cursor looks, if that has changed, with `scale` pixels to a point.
    pub fn cursor(&mut self, scale: f64) -> Option<CursorImage> {
        let (mut w, mut h, mut x, mut y, mut p) = (0, 0, 0, 0, std::ptr::null_mut());
        if unsafe { sm_cursor(self.0, scale, &mut w, &mut h, &mut x, &mut y, &mut p) } == 0 {
            return None;
        }
        unsafe { owned(p, w, h) }.map(|bgra| CursorImage { size: (w as u32, h as u32), hot: (x, y), bgra })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        unsafe { sm_cap_close(self.0) };
    }
}

/// Where the mouse is on the desktop, in points.
pub fn pointer() -> (f64, f64) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { sm_pointer(&mut x, &mut y) };
    (x, y)
}

/// Playing input on this Mac.
pub mod input {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Mouse {
        Moved = 0,
        Pressed = 1,
        Released = 2,
        Dragged = 3,
    }

    /// `at` in points on the desktop; `by` is how far it moved.
    pub fn mouse(what: Mouse, button: u8, at: (f64, f64), by: (f64, f64), clicks: i32, flags: u64) {
        unsafe { sm_mouse(what as _, button as _, at.0, at.1, by.0, by.1, clicks, flags) };
    }
    /// In points of scrolled content.
    pub fn wheel(up: i32, right: i32, flags: u64) {
        unsafe { sm_wheel(up, right, flags) };
    }
    pub fn key(code: u16, down: bool, again: bool, flags: u64) {
        unsafe { sm_key(code as _, down as _, again as _, flags) };
    }
    /// One of the keys for sound and playback.
    pub fn media(key: u8, down: bool) {
        unsafe { sm_media(key as _, down as _) };
    }
    pub fn caps_lock() -> bool {
        unsafe { sm_caps() != 0 }
    }
    pub fn set_caps_lock(on: bool) {
        unsafe { sm_caps_set(on as _) };
    }
    /// How soon a second click makes it a double one, in seconds.
    pub fn double_click() -> f64 {
        unsafe { sm_double_click() }
    }
}
