#![windows_subsystem = "windows"]
mod decoder;
mod session;
mod stream;

use session::{Connected, End};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swiftscreen_core::config::{hex, Config};
use swiftscreen_core::discovery::{self, Found};
use swiftscreen_core::link::LinkError;
use swiftscreen_core::ui::{self, App, Exit, Options, Ui, Waker, MUTED, WARN};
use swiftscreen_core::util::{arg, flag, init_log, system_dlls_only};
use swiftscreen_core::{log, startup, PORT};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

const NAME: &str = "SwiftScreen Client";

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
    searched: AtomicBool,
    state: Mutex<State>,
    waker: Mutex<Waker>,
    open: AtomicBool,
    visible: AtomicBool,
    display_on: AtomicBool,
}

struct Launcher {
    shared: Arc<Shared>,
    config: Arc<Mutex<Config>>,
    address: String,
    pin: String,
    /// The host we are talking to, once one is picked.
    target: Option<(String, SocketAddr)>,
    ask_pin: bool,
    settings: bool,
    message: Option<String>,
    limit: usize,
    smooth: usize,
    auto: bool,
    /// The current attempt was our own idea, so it must not nag if it fails.
    by_itself: bool,
    next_auto: Instant,
    /// Not reconnected to by itself until it has been away: the user
    /// disconnected on purpose, or it needs attention first.
    paused: Option<[u8; 16]>,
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

/// Adds a round of answers to the list. A host is dropped only after three
/// silent rounds, since a single lost packet doesn't mean it left.
fn merge(known: &mut Vec<(Found, u32)>, round: Vec<Found>) {
    for k in known.iter_mut() {
        k.1 += 1;
    }
    for f in round {
        match known.iter_mut().find(|k| k.0.id == f.id) {
            Some(k) => *k = (f, 0),
            None => known.push((f, 0)),
        }
    }
    known.retain(|k| k.1 < 3);
    known.sort_by(|a, b| a.0.name.cmp(&b.0.name));
}

impl Launcher {
    fn new(config: Arc<Mutex<Config>>) -> Self {
        let c = config.lock().unwrap();
        let me = Self {
            shared: Default::default(),
            address: c.get("address").unwrap_or_default().into(),
            limit: c.number("limit", 0).min(1),
            smooth: c.number("motion", 0).min(1),
            auto: c.number("auto", 1) != 0,
            config: config.clone(),
            pin: String::new(),
            target: None,
            ask_pin: false,
            settings: false,
            message: None,
            by_itself: false,
            next_auto: Instant::now(),
            paused: None,
            result: None,
        };
        drop(c);
        me
    }

    fn begin(&mut self, hwnd: HWND, by_itself: bool) {
        let Some((_, addr)) = self.target.clone() else { return };
        let mut want = screen_mode(Some(hwnd));
        if self.limit == 1 {
            want.2 = want.2.min(60);
        }
        self.message = None;
        self.by_itself = by_itself;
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

    /// Connects to a paired host that has turned up, if nothing else is going on.
    fn auto_connect(&mut self, hwnd: HWND) {
        let found = self.shared.found.lock().unwrap().clone();
        if self.paused.is_some_and(|p| !found.iter().any(|f| f.id == p)) {
            self.paused = None; // it left, so its return is a fresh start
        }
        if !self.auto || self.ask_pin || !self.shared.display_on.load(Relaxed) || Instant::now() < self.next_auto {
            return;
        }
        let paired = |f: &&Found| self.config.lock().unwrap().get(&format!("host.{}", hex(&f.id))).is_some();
        let pick = found.iter().filter(|f| Some(f.id) != self.paused).find(paired).cloned();
        if let Some(f) = pick {
            log!("found paired host {}, connecting", f.name);
            self.target = Some((f.name, f.addr));
            self.begin(hwnd, true);
        }
    }

    fn failed(&mut self, e: LinkError) {
        log!("connect failed: {e:?}");
        self.pin.clear();
        if std::mem::take(&mut self.by_itself) {
            let host = self.shared.found.lock().unwrap().iter().find(|f| self.target.as_ref().is_some_and(|t| t.1 == f.addr)).cloned();
            self.target = None;
            self.next_auto = Instant::now() + Duration::from_secs(5);
            if let (LinkError::NeedPin | LinkError::WrongPin, Some(h)) = (e, host) {
                // The host forgot us. Pairing again takes a person.
                self.paused = Some(h.id);
                self.message = Some(format!("{} needs its PIN again. Select it to connect.", h.name));
            }
            return;
        }
        match e {
            LinkError::NeedPin => self.ask_pin = true,
            // A wrong saved secret also lands here, so offer the PIN.
            LinkError::WrongPin => {
                self.message = Some(e.to_string());
                self.ask_pin = true;
            }
            LinkError::Io(_) => {
                self.message = Some("Couldn't reach that PC. Check that SwiftScreen Host is open there and allowed through its firewall.".into());
                if !self.ask_pin {
                    self.target = None;
                }
            }
            e => {
                self.message = Some(e.to_string());
                if !self.ask_pin {
                    self.target = None;
                }
            }
        }
    }

    /// Decides what follows a finished session. Returns a notification, if one is due.
    fn finished(&mut self, end: End, host: [u8; 16], name: &str) -> Option<String> {
        self.target = None;
        self.ask_pin = false;
        self.message = None;
        self.next_auto = Instant::now() + Duration::from_secs(2);
        match end {
            End::Here => self.paused = Some(host),
            End::Host => {
                self.paused = Some(host);
                self.message = Some(format!("{name} ended the session."));
            }
            End::ScreenOff | End::Quit => {}
            End::Lost(m) => self.message = Some(m),
            End::Problem(m) => {
                self.paused = Some(host);
                self.message = Some(m.clone());
                return Some(m);
            }
        }
        None
    }

    fn home(&mut self, ui: &mut Ui) {
        ui.label("PCs on your network");
        let found = self.shared.found.lock().unwrap().clone();
        for f in found.iter().take(4) {
            let paired = self.config.lock().unwrap().get(&format!("host.{}", hex(&f.id))).is_some();
            let detail = format!("{}{}", f.addr.ip(), if paired { "  ·  Paired" } else { "" });
            if ui.item(&f.name, &detail, false) {
                self.target = Some((f.name.clone(), f.addr));
                self.begin(ui.hwnd, false);
            }
        }
        if found.is_empty() {
            let done = self.shared.searched.load(Relaxed);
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
                    self.begin(ui.hwnd, false);
                }
                None => self.message = Some("That address couldn't be found.".into()),
            }
        }
        ui.space(8.0);
        if ui.button("Settings", false) {
            self.settings = true;
        }
        if self.auto {
            ui.space(14.0);
            ui.note("Paired PCs connect by themselves when they appear.");
        }
    }

    fn options(&mut self, ui: &mut Ui) {
        let (w, h, hz) = screen_mode(Some(ui.hwnd));
        ui.label("Refresh rate");
        if ui.choice(&[&format!("Match this screen ({hz} Hz)"), "Limit to 60 Hz"], &mut self.limit) {
            self.config.lock().unwrap().set("limit", self.limit);
        }
        ui.space(6.0);
        ui.text(&format!("This screen: {w} × {h}"), 12.0, false, MUTED);
        ui.label("Motion");
        if ui.choice(&["Smoothest", "Lowest delay"], &mut self.smooth) {
            self.config.lock().unwrap().set("motion", self.smooth);
        }
        ui.label("Connecting");
        if ui.toggle("Connect to paired PCs automatically", &mut self.auto) {
            self.config.lock().unwrap().set("auto", self.auto as u8);
        }
        let mut on = startup::enabled(&self.config.lock().unwrap());
        if ui.toggle("Start with Windows", &mut on) {
            startup::set(NAME, &mut self.config.lock().unwrap(), on);
        }
        ui.space(24.0);
        if ui.button("Done", true) {
            self.settings = false;
        }
    }
}

impl App for Launcher {
    fn started(&mut self, w: Waker) {
        self.shared = Default::default();
        *self.shared.waker.lock().unwrap() = w;
        self.shared.open.store(true, Relaxed);
        self.shared.display_on.store(true, Relaxed);
        let (sh, config) = (self.shared.clone(), self.config.clone());
        std::thread::spawn(move || {
            let mut known = vec![];
            while sh.open.load(Relaxed) {
                let (paired, addresses) = {
                    let c = config.lock().unwrap();
                    let a: Vec<SocketAddr> = c.values("addr.").filter_map(|a| a.parse().ok()).collect();
                    (c.values("host.").next().is_some() && c.number("auto", 1) != 0, a)
                };
                // Stay off the network when nobody would use the answer.
                if sh.visible.load(Relaxed) || paired && sh.display_on.load(Relaxed) {
                    merge(&mut known, discovery::search(PORT, &addresses, Duration::from_millis(700)));
                    *sh.found.lock().unwrap() = known.iter().map(|k| k.0.clone()).collect();
                    sh.searched.store(true, Relaxed);
                    if sh.open.load(Relaxed) {
                        sh.waker.lock().unwrap().wake();
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    fn visible(&mut self, on: bool) {
        self.shared.visible.store(on, Relaxed);
    }

    fn display(&mut self, on: bool) {
        self.shared.display_on.store(on, Relaxed);
    }

    fn first_hide(&mut self) -> Option<String> {
        let mut c = self.config.lock().unwrap();
        if c.number("told", 0) != 0 {
            return None;
        }
        c.set("told", 1);
        Some("Still running here, ready to connect. Right-click the icon to quit.".into())
    }

    fn tick(&mut self, hwnd: HWND) -> bool {
        let state = std::mem::take(&mut *self.shared.state.lock().unwrap());
        match state {
            State::Ready(c) => {
                self.result = Some(c);
                return false;
            }
            State::Failed(e) => self.failed(e),
            State::Connecting => *self.shared.state.lock().unwrap() = State::Connecting,
            State::Idle => self.auto_connect(hwnd),
        }
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        ui.title(NAME);
        let name = self.target.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        if matches!(*self.shared.state.lock().unwrap(), State::Connecting) {
            ui.space(24.0);
            ui.text(&format!("Connecting to {name}…"), 15.0, false, ui::TEXT);
            return;
        }
        if self.settings {
            return self.options(ui);
        }
        if self.ask_pin && self.target.is_some() {
            ui.label(&format!("PIN shown on {name}"));
            let enter = ui.field(&mut self.pin, "6 digits", 6, |c| c.is_ascii_digit());
            ui.space(10.0);
            if (ui.button("Connect", true) || enter) && self.pin.len() == 6 {
                self.begin(ui.hwnd, false);
            }
            ui.space(8.0);
            if ui.button("Back", false) {
                self.ask_pin = false;
                self.target = None;
                self.message = None;
            }
            ui.space(12.0);
            ui.note("You only need to do this once.");
        } else {
            self.home(ui);
        }
        if let Some(m) = &self.message {
            ui.space(12.0);
            ui.text(m, 13.0, false, WARN);
        }
    }
}

fn main() {
    system_dlls_only();
    if let Some(p) = arg("--log") {
        init_log(&p);
    }
    let direct = arg("--connect");
    if direct.is_none() && !startup::claim(NAME) {
        return;
    }
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        timeBeginPeriod(1);
    }
    let config = Arc::new(Mutex::new(Config::load("client")));
    let (windowed, stats) = (flag("--window"), flag("--stats"));

    // Direct connection for shortcuts and tests: --connect <address> [--pin 123456]
    if let Some(a) = direct {
        let r = resolve(&a).ok_or(LinkError::Protocol("That address couldn't be found.")).and_then(|addr| {
            let mut want = screen_mode(None);
            if let Some(hz) = arg("--hz").and_then(|h| h.parse().ok()) {
                want.2 = hz;
            }
            session::connect(addr, arg("--pin").as_deref(), want, &config)
        });
        match r {
            Ok(c) => log!("finished: {:?}", stream::run(c, !flag("--fast"), windowed, stats)),
            Err(e) => log!("finished: {e}"),
        }
        return;
    }

    startup::refresh(NAME, &config.lock().unwrap());
    let mut app = Launcher::new(config);
    let (mut hidden, mut notice) = (flag("--tray"), None);
    loop {
        let o = Options { title: NAME, width: 420, height: 600, hidden, notice: notice.take() };
        let out = ui::run(o, &mut app);
        app.shared.open.store(false, Relaxed);
        let (Ok(out), Some(c)) = (out, app.result.take()) else { break };
        if out.exit == Exit::Quit {
            break;
        }
        hidden = out.hidden;
        let (host, name) = (c.session.host_id, c.session.host_name.clone());
        let end = stream::run(c, app.smooth == 0, windowed, stats);
        log!("session ended: {end:?}");
        if end == End::Quit {
            break;
        }
        notice = app.finished(end, host, &name);
    }
    unsafe { timeEndPeriod(1) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_survive_two_lost_replies_but_not_three() {
        let f = Found { id: [1; 16], name: "a".into(), addr: "10.0.0.1:1".parse().unwrap() };
        let mut k = vec![];
        merge(&mut k, vec![f.clone()]);
        merge(&mut k, vec![]);
        merge(&mut k, vec![]);
        assert_eq!(k.len(), 1);
        merge(&mut k, vec![f]);
        assert_eq!(k[0].1, 0);
        for _ in 0..3 {
            merge(&mut k, vec![]);
        }
        assert!(k.is_empty());
    }
}
