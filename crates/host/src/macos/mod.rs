//! The host's Mac half: ScreenCaptureKit, VideoToolbox, and playing input.
mod capture;
mod encoder;
mod inject;

use crate::Advice;
pub use capture::Capture;
pub use encoder::Encoder;
pub use inject::Injector;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use swiftscreen_core::log;
use swiftscreen_core::os::native::{self, Awake, ExtraScreen, Permission};
use swiftscreen_core::os::wake;

pub const AUTOSTART: &str = "Start when I log in";
/// Added to the message when nothing can be sent.
pub const NETWORK_HINT: &str = " Allow SwiftScreen Host in System Settings, Privacy & Security, Local Network.";

pub struct Monitor {
    pub device: String,
    pub primary: bool,
    pub attached: bool,
}

pub fn monitors() -> Vec<Monitor> {
    let real = native::screens().into_iter().filter(|s| !s.ours);
    real.map(|s| Monitor { device: s.id.to_string(), primary: s.primary, attached: true }).collect()
}

/// Nothing extra has to be installed for a second screen here.
pub fn installed() -> bool {
    true
}
pub fn install_driver(_: isize) -> Result<(), String> {
    Ok(())
}
pub fn open_driver_page() {}
pub fn add_mode(_: (u32, u32, u32)) {}

/// Whether recording the screen and playing input are allowed.
fn allowed() -> [bool; 2] {
    static KNOWN: Mutex<Option<(Instant, [bool; 2])>> = Mutex::new(None);
    let mut k = KNOWN.lock().unwrap();
    match *k {
        // The window asks whenever it is drawn.
        Some((at, a)) if at.elapsed() < Duration::from_secs(1) => a,
        _ => k.insert((Instant::now(), [Permission::RecordScreen, Permission::ControlMac].map(Permission::given))).1,
    }
}

/// What the user still has to allow, one thing at a time.
pub fn advice(input: bool) -> Option<Advice> {
    match allowed() {
        [false, _] => Some(Advice {
            text: "macOS shows its screen to other apps only if you allow it. Turn on SwiftScreen Host in the list that opens, then let macOS quit and reopen it.",
            button: "Allow recording the screen",
            act: || Permission::RecordScreen.ask(),
        }),
        [_, false] if input => Some(Advice {
            text: "To use the other PC's mouse and keyboard here, turn on SwiftScreen Host in the list that opens.",
            button: "Allow controlling this Mac",
            act: || Permission::ControlMac.ask(),
        }),
        _ => None,
    }
}

pub fn ready() -> Result<(), String> {
    match Permission::RecordScreen.given() {
        true => Ok(()),
        false => Err("The Mac isn't allowed to record its screen yet. The window of SwiftScreen Host there shows how to change that.".into()),
    }
}

pub fn start() -> Result<(), String> {
    wake::quit_on_signals();
    native::start(crate::NAME);
    // Sending anything makes macOS ask about the local network. Better now than
    // when someone connects and no picture gets out.
    std::thread::spawn(|| {
        let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        s.set_broadcast(true)?;
        s.send_to(&[0], (Ipv4Addr::BROADCAST, 9))
    });
    let a = allowed();
    log!("allowed to record the screen: {}, to play input: {}", a[0], a[1]);
    Ok(())
}

pub fn stop() {}

pub fn wait_for_quit() {
    while !wake::quitting() {
        wake::next(-1);
    }
}

pub fn keep_awake() -> Awake {
    Awake::new()
}

pub fn show_error(s: &str) {
    native::alert(crate::NAME, s);
}

pub fn run_as_helper() -> Option<Result<(), String>> {
    None
}

/// The most that Apple's H.264 encoders take.
const LARGEST: (u32, u32) = (4096, 2304);

/// The size as it is, or shrunk to fit. Always even.
fn fit(size: (u32, u32), most: (u32, u32)) -> (u32, u32) {
    let most = (most.0.min(LARGEST.0), most.1.min(LARGEST.1));
    let k = (most.0 as f64 / size.0.max(1) as f64).min(most.1 as f64 / size.1.max(1) as f64).min(1.0);
    // The small extra keeps 1079.9999 from becoming 1078.
    let even = |v: u32| ((v as f64 * k / 2.0 + 1e-6) as u32).max(1) * 2;
    (even(size.0), even(size.1))
}

/// A display that isn't there. macOS takes it away should this process die.
pub struct VirtualDisplay {
    _screen: ExtraScreen,
    pub device: String,
}

impl VirtualDisplay {
    pub fn create(width: u32, height: u32, hz: u32) -> Result<Self, String> {
        let (w, h) = fit((width, height), LARGEST);
        let screen = ExtraScreen::new(w, h, hz)?;
        let got = native::screens().into_iter().find(|s| s.id == screen.id).map(|s| (s.pixels, s.at, s.hz));
        log!("virtual display {} asked {width}x{height}@{hz}, got {got:?}", screen.id);
        Ok(Self { device: screen.id.to_string(), _screen: screen })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_that_can_be_encoded() {
        assert_eq!(fit((1920, 1080), LARGEST), (1920, 1080));
        assert_eq!(fit((3024, 1890), (5120, 2880)), (3024, 1890));
        assert_eq!(fit((5120, 2880), LARGEST), (4096, 2304));
        assert_eq!(fit((5120, 1440), LARGEST), (4096, 1152));
        assert_eq!(fit((3024, 1964), (1920, 1080)), (1662, 1080));
        assert_eq!(fit((1367, 769), LARGEST), (1366, 768));
    }

    /// Adds a few displays, each right after the last one is gone.
    #[test]
    #[ignore]
    fn adds_screens() {
        let all = || native::screens().iter().map(|s| (s.id, s.pixels, s.hz as u32, s.ours)).collect::<Vec<_>>();
        let before = all();
        for (w, h, hz) in [(1920, 1080, 60), (1280, 800, 60), (3840, 2160, 60), (1920, 1080, 120), (1366, 768, 144)] {
            let start = Instant::now();
            let v = VirtualDisplay::create(w, h, hz).unwrap();
            let there = start.elapsed();
            let now = all();
            println!("{w}x{h}@{hz}: {now:?} after {there:?}");
            let (ours, others): (Vec<_>, Vec<_>) = now.into_iter().partition(|s| s.3);
            assert_eq!(others, before);
            let got = ours[0].2; // some rates may be refused
            assert!(got == hz || got == 60);
            assert_eq!(ours, [(v.device.parse().unwrap(), (w, h), got, true)]);
            let s = native::screens().into_iter().find(|s| s.ours).unwrap();
            assert_eq!((s.at.2, s.at.3), if w > 2880 { (w as f64 / 2.0, h as f64 / 2.0) } else { (w as f64, h as f64) });
            let start = Instant::now();
            drop(v);
            println!("gone after {:?}", start.elapsed());
            assert_eq!(all(), before);
        }
    }
}
