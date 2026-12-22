#![windows_subsystem = "windows"]
mod decoder;
mod session;
mod stream;

use session::Connected;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swiftscreen_core::config::Config;
use swiftscreen_core::discovery::{self, Found};
use swiftscreen_core::link::LinkError;
use swiftscreen_core::ui::{self, App, Ui, Waker, MUTED, WARN};
use swiftscreen_core::util::{arg, flag, init_log};
use swiftscreen_core::{log, PORT};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Connecting,
    Failed(LinkError),
    Ready(Connected),
}

#[derive(Default)]
struct Shared {
    found: Mutex<Vec<Found>>,
    searched: std::sync::atomic::AtomicBool,
    state: Mutex<State>,
    waker: Mutex<Waker>,
    open: std::sync::atomic::AtomicBool,
}

struct Launcher {
    shared: Arc<Shared>,
    config: Arc<Mutex<Config>>,
    address: String,
    pin: String,
    /// The host we are talking to, once one is picked.
    target: Option<(String, SocketAddr)>,
    ask_pin: bool,
    message: Option<String>,
    limit: usize,
    smooth: usize,
    result: Option<Connected>,
}

/// Size and refresh rate of the screen the window is on.
fn screen_mode(hwnd: Option<HWND>) -> (u32, u32, u32) {
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let m = MonitorFromWindow(hwnd.unwrap_or_default(), MONITOR_DEFAULTTOPRIMARY);
        _ = GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO);
        let mut d = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut d).as_bool() {
            return (1920, 1080, 60);
        }
        // Windows truncates rates such as 119.88 Hz.
        let hz = match d.dmDisplayFrequency {
            h @ (59 | 74 | 89 | 119 | 143 | 164 | 239) => h + 1,
            h => h.max(30),
        };
        (d.dmPelsWidth, d.dmPelsHeight, hz)
    }
}

fn resolve(s: &str) -> Option<SocketAddr> {
    let s = s.trim();
    let all: Vec<SocketAddr> = match s.to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(_) => (s, PORT).to_socket_addrs().ok()?.collect(),
    };
    all.iter().find(|a| a.is_ipv4()).or(all.first()).copied()
}

impl Launcher {
    fn begin(&mut self, hwnd: HWND) {
        let Some((_, addr)) = self.target.clone() else { return };
        let mut want = screen_mode(Some(hwnd));
        if self.limit == 1 {
            want.2 = want.2.min(60);
        }
        self.message = None;
        *self.shared.state.lock().unwrap() = State::Connecting;
        let (sh, cfg) = (self.shared.clone(), self.config.clone());
        let pin = self.ask_pin.then(|| self.pin.clone());
        std::thread::spawn(move || {
            let r = session::connect(addr, pin.as_deref(), want, &cfg);
            *sh.state.lock().unwrap() = match r {
                Ok(c) => State::Ready(c),
                Err(e) => State::Failed(e),
            };
            sh.waker.lock().unwrap().wake();
        });
    }

    fn home(&mut self, ui: &mut Ui) {
        ui.label("PCs on your network");
        let found = self.shared.found.lock().unwrap().clone();
        for f in found.iter().take(4) {
            if ui.item(&f.name, &f.addr.ip().to_string(), false) {
                self.target = Some((f.name.clone(), f.addr));
                self.begin(ui.hwnd);
            }
        }
        if found.is_empty() {
            let done = self.shared.searched.load(std::sync::atomic::Ordering::Relaxed);
            ui.note(if done { "None found yet. Open SwiftScreen Host on the other PC, on the same network." } else { "Searching…" });
        }
        ui.label("Or enter the host's address");
        let enter = ui.field(&mut self.address, "192.168.1.20", 60, |c| c.is_ascii_graphic());
        ui.space(8.0);
        if (ui.button("Connect", true) || enter) && !self.address.trim().is_empty() {
            match resolve(&self.address) {
                Some(a) => {
                    self.config.lock().unwrap().set("address", self.address.trim());
                    self.target = Some((self.address.trim().into(), a));
                    self.begin(ui.hwnd);
                }
                None => self.message = Some("That address couldn't be found.".into()),
            }
        }
        let (w, h, hz) = screen_mode(Some(ui.hwnd));
        ui.label("Refresh rate");
        if ui.choice(&[&format!("Match this screen ({hz} Hz)"), "Limit to 60 Hz"], &mut self.limit) {
            self.config.lock().unwrap().set("limit", self.limit);
        }
        ui.label("Motion");
        if ui.choice(&["Smoothest", "Lowest delay"], &mut self.smooth) {
            self.config.lock().unwrap().set("motion", self.smooth);
        }
        ui.space(8.0);
        ui.text(&format!("This screen: {w} × {h}"), 12.0, false, MUTED);
    }
}

impl App for Launcher {
    fn started(&mut self, w: Waker) {
        *self.shared.waker.lock().unwrap() = w;
        self.shared.open.store(true, std::sync::atomic::Ordering::Relaxed);
        let sh = self.shared.clone();
        std::thread::spawn(move || {
            use std::sync::atomic::Ordering::Relaxed;
            while sh.open.load(Relaxed) {
                let f = discovery::search(PORT, Duration::from_millis(700));
                let changed = *sh.found.lock().unwrap() != f || !sh.searched.swap(true, Relaxed);
                if changed {
                    *sh.found.lock().unwrap() = f;
                    sh.waker.lock().unwrap().wake();
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    fn ui(&mut self, ui: &mut Ui) -> bool {
        let state = std::mem::take(&mut *self.shared.state.lock().unwrap());
        let mut connecting = false;
        match state {
            State::Ready(c) => {
                self.result = Some(c);
                return false;
            }
            State::Failed(LinkError::NeedPin) => {
                self.ask_pin = true;
                self.pin.clear();
            }
            State::Failed(e) => {
                log!("connect failed: {e:?}");
                self.pin.clear();
                self.message = Some(match &e {
                    LinkError::Io(_) => "Couldn't reach that PC. Check that SwiftScreen Host is open there and allowed through its firewall.".into(),
                    e => e.to_string(),
                });
                // A wrong saved secret also lands here, so offer the PIN.
                if matches!(e, LinkError::WrongPin) {
                    self.ask_pin = true;
                } else if !self.ask_pin {
                    self.target = None;
                }
            }
            State::Connecting => {
                connecting = true;
                *self.shared.state.lock().unwrap() = State::Connecting;
            }
            State::Idle => {}
        }

        ui.title("SwiftScreen Client");
        let name = self.target.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        if connecting {
            ui.space(24.0);
            ui.text(&format!("Connecting to {name}…"), 15.0, false, ui::TEXT);
            return true;
        }
        if self.ask_pin && self.target.is_some() {
            ui.label(&format!("PIN shown on {name}"));
            let enter = ui.field(&mut self.pin, "6 digits", 6, |c| c.is_ascii_digit());
            ui.space(10.0);
            if (ui.button("Connect", true) || enter) && self.pin.len() == 6 {
                self.begin(ui.hwnd);
            }
            ui.space(8.0);
            if ui.button("Back", false) {
                self.ask_pin = false;
                self.target = None;
                self.message = None;
            }
        } else {
            self.home(ui);
        }
        if let Some(m) = &self.message {
            ui.space(12.0);
            ui.text(m, 13.0, false, WARN);
        }
        true
    }
}

fn main() {
    swiftscreen_core::util::system_dlls_only();
    if let Some(p) = arg("--log") {
        init_log(&p);
    }
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        timeBeginPeriod(1);
    }
    let config = Arc::new(Mutex::new(Config::load("client")));
    let mut message = None;

    // Direct connection for shortcuts: --connect <address> [--pin 123456] [--window] [--stats]
    if let Some(a) = arg("--connect") {
        let r = resolve(&a).ok_or(LinkError::Protocol("That address couldn't be found.")).and_then(|addr| {
            let mut want = screen_mode(None);
            if let Some(hz) = arg("--hz").and_then(|h| h.parse().ok()) {
                want.2 = hz;
            }
            session::connect(addr, arg("--pin").as_deref(), want, &config)
        });
        match r {
            Ok(c) => message = stream::run(c, !flag("--fast"), flag("--window"), flag("--stats")),
            Err(e) => message = Some(e.to_string()),
        }
        log!("finished: {message:?}");
        if flag("--once") {
            return;
        }
    }

    loop {
        let c = config.lock().unwrap();
        let mut app = Launcher {
            shared: Default::default(),
            address: c.get("address").unwrap_or_default().into(),
            limit: c.number("limit", 0).min(1),
            smooth: c.number("motion", 0).min(1),
            config: config.clone(),
            pin: String::new(),
            target: None,
            ask_pin: false,
            message: message.take(),
            result: None,
        };
        drop(c);
        let r = ui::run("SwiftScreen Client", 420, 640, &mut app);
        app.shared.open.store(false, std::sync::atomic::Ordering::Relaxed);
        match (r, app.result) {
            (Ok(()), Some(c)) => message = stream::run(c, app.smooth == 0, false, false),
            _ => break,
        }
    }
    unsafe { timeEndPeriod(1) };
}
