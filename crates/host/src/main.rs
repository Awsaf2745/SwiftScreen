#![windows_subsystem = "windows"]
mod capture;
mod encoder;
mod inject;
mod server;
mod vdd;

use server::Host;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};
use swiftscreen_core::config::Config;
use swiftscreen_core::ui::{self, App, Options, Ui, Waker, MUTED, WARN};
use swiftscreen_core::util::{arg, flag, init_log, wide};
use swiftscreen_core::{discovery, log, startup, PORT};
use windows::core::{w, PCWSTR};
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, SW_HIDE, SW_SHOWNORMAL};

const NAME: &str = "SwiftScreen Host";
const DRIVER_PAGE: &str = "https://support.parsec.app/hc/en-us/sections/32361161093780-Virtual-Display-Driver-VDD";

struct HostApp {
    host: Arc<Host>,
    address: String,
    monitors: Vec<capture::Monitor>,
    driver: bool,
    settings: bool,
    last: (Instant, u32, f64),
}

fn open(verb: &str, file: &str, args: &str) {
    let (v, f, a) = (wide(verb), wide(file), wide(args));
    let show = if verb == "runas" { SW_HIDE } else { SW_SHOWNORMAL };
    unsafe { ShellExecuteW(None, PCWSTR(v.as_ptr()), PCWSTR(f.as_ptr()), PCWSTR(a.as_ptr()), None, show) };
}

impl HostApp {
    fn refresh(&mut self) {
        self.address = discovery::local_addresses().first().map_or("not on a network yet".into(), |a| a.to_string());
        self.driver = vdd::installed();
        self.monitors = capture::monitors().into_iter().filter(|m| m.attached).collect();
    }

    fn waiting(&mut self, ui: &mut Ui) {
        ui.space(16.0);
        ui.note("On the other PC, open SwiftScreen Client and pick this one. Enter this PIN the first time:");
        ui.space(10.0);
        let pin = self.host.pin.lock().unwrap().clone();
        ui.code(&format!("{} {}", &pin[..3], &pin[3..]));
        ui.space(8.0);
        ui.note(&format!("Not listed there? Type this address instead: {}", self.address));

        ui.label("What to share");
        let mut names = vec!["New second screen".to_string()];
        names.extend(self.monitors.iter().take(3).enumerate().map(|(i, m)| {
            if m.primary { "Main monitor".into() } else { format!("Monitor {}", i + 1) }
        }));
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let source = self.host.source.lock().unwrap().clone();
        let mut pick = source.and_then(|d| self.monitors.iter().position(|m| m.device == d)).map_or(0, |i| i + 1);
        if ui.choice(&refs, &mut pick) {
            *self.host.source.lock().unwrap() = pick.checked_sub(1).map(|i| self.monitors[i].device.clone());
        }
        if pick == 0 && !self.driver {
            ui.space(10.0);
            ui.text(
                "A new second screen needs Parsec's free Virtual Display Driver, which isn't installed. \
                 Sharing an existing monitor works without it.",
                12.5,
                false,
                WARN,
            );
            ui.space(8.0);
            if ui.button("Open the driver's download page", false) {
                open("open", DRIVER_PAGE, "");
            }
            ui.space(6.0);
            if ui.button("I've installed it, check again", false) {
                self.refresh();
            }
        }
    }

    fn streaming(&mut self, ui: &mut Ui, client: &str, mode: (u32, u32, u32)) {
        ui.space(16.0);
        ui.text(&format!("Showing on {client}"), 15.0, true, ui::ACCENT);
        ui.space(4.0);
        ui.note(&if mode.0 == 0 { "Starting the display…".into() } else { format!("{} × {} at {} Hz", mode.0, mode.1, mode.2) });
        ui.space(12.0);
        let secs = self.last.0.elapsed().as_secs_f64();
        if secs >= 0.9 {
            let (f, b) = (self.host.sent.0.swap(0, Relaxed), self.host.sent.1.swap(0, Relaxed));
            self.last = (Instant::now(), (f as f64 / secs).round() as u32, b as f64 * 8e-6 / secs);
        }
        let ms = self.host.latency_us.load(Relaxed) as f32 / 1000.0;
        ui.figures(&[
            (self.last.1.to_string(), "frames sent / s"),
            (format!("{:.1}", self.last.2), "Mbps"),
            (format!("{ms:.0} ms"), "delay"),
        ]);
        ui.space(6.0);
        ui.note("Frames are only sent when something on the screen changes.");
        ui.space(12.0);
        if ui.button("Disconnect", true) {
            self.host.disconnect();
        }
    }
}

impl App for HostApp {
    fn started(&mut self, w: Waker) {
        *self.host.waker.lock().unwrap() = w;
        let host = self.host.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if host.status.lock().unwrap().client.is_some() {
                w.wake();
            }
        });
    }

    fn visible(&mut self, on: bool) {
        if on {
            self.refresh(); // networks and monitors come and go while hidden
        }
    }

    fn first_hide(&mut self) -> Option<String> {
        let mut c = self.host.config.lock().unwrap();
        if c.number("told", 0) != 0 {
            return None;
        }
        c.set("told", 1);
        Some("Still running here, so your other PC can connect. Right-click the icon to quit.".into())
    }

    fn ui(&mut self, ui: &mut Ui) {
        let st = self.host.status.lock().unwrap().clone();
        ui.title("SwiftScreen Host");
        if self.settings {
            ui.label("Picture quality");
            let mut q = self.host.quality.load(Relaxed);
            if ui.choice(&["Save data", "Balanced", "Best"], &mut q) {
                self.host.quality.store(q, Relaxed);
                self.host.config.lock().unwrap().set("quality", q);
            }
            ui.space(6.0);
            ui.note("Higher quality uses more network bandwidth. It drops automatically if the network can't keep up.");
            ui.label("Input");
            let mut on = self.host.allow_input.load(Relaxed);
            if ui.toggle("Let the other PC use its mouse and keyboard here", &mut on) {
                self.host.allow_input.store(on, Relaxed);
                self.host.config.lock().unwrap().set("input", on as u8);
            }
            ui.label("Startup");
            let mut on = startup::enabled(&self.host.config.lock().unwrap());
            if ui.toggle("Start with Windows", &mut on) {
                startup::set(NAME, &mut self.host.config.lock().unwrap(), on);
            }
            ui.label("Paired devices");
            ui.note("Paired PCs reconnect by themselves, without a PIN.");
            ui.space(8.0);
            if ui.button("Forget all paired devices", false) {
                self.host.forget_clients();
            }
            ui.space(24.0);
            if ui.button("Done", true) {
                self.settings = false;
            }
            return;
        }
        match &st.client {
            Some(c) => self.streaming(ui, c, st.mode),
            None => self.waiting(ui),
        }
        if let Some(p) = &st.problem {
            ui.space(12.0);
            ui.text(p, 13.0, false, WARN);
        }
        if let Some((w, h, hz)) = st.wanted {
            ui.space(12.0);
            ui.text(&format!("The other PC's screen is {w} × {h} at {hz} Hz, which the driver doesn't offer yet."), 12.5, false, MUTED);
            ui.space(8.0);
            if ui.button(&format!("Add {w} × {h} at {hz} Hz (needs admin)"), false) {
                self.host.disconnect();
                self.host.status.lock().unwrap().wanted = None;
                let exe = std::env::current_exe().unwrap_or_default();
                open("runas", &exe.to_string_lossy(), &format!("--install-mode {w}x{h}x{hz}"));
            }
        }
        ui.space(12.0);
        if ui.button("Settings", false) {
            self.settings = true;
        }
    }
}

fn fail(s: &str) {
    log!("fatal: {s}");
    let s = wide(s);
    unsafe { MessageBoxW(None, PCWSTR(s.as_ptr()), w!("SwiftScreen Host"), MB_ICONERROR) };
}

fn main() {
    swiftscreen_core::util::system_dlls_only();
    if let Some(p) = arg("--log") {
        init_log(&p);
    }
    if let Some(m) = arg("--install-mode") {
        let v: Vec<u32> = m.split('x').filter_map(|n| n.parse().ok()).collect();
        if let [w @ 640..=7680, h @ 480..=4320, hz @ 24..=240] = v[..] {
            if let Err(e) = vdd::install_mode(w, h, hz) {
                fail(&format!("Couldn't add that display mode: {e}"));
            }
        }
        return;
    }
    if !flag("--headless") && !startup::claim(NAME) {
        return;
    }
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
            return fail("Windows' media components are missing. On Windows N editions, install the Media Feature Pack.");
        }
    }
    let port = arg("--port").and_then(|p| p.parse().ok()).unwrap_or(PORT);
    let ip = arg("--bind").and_then(|a| a.parse().ok()).unwrap_or(std::net::Ipv4Addr::UNSPECIFIED.into());
    let host = match Host::start(ip, port, Config::load("host")) {
        Ok(h) => h,
        Err(e) => return fail(&format!("Couldn't start sharing. Is SwiftScreen Host already running?\n\n{e}")),
    };
    if let Some(pin) = arg("--pin").filter(|p| p.len() == 6 && p.bytes().all(|b| b.is_ascii_digit())) {
        *host.pin.lock().unwrap() = pin;
    }
    if let Some(src) = arg("--source") {
        // "main", or a GDI name such as \\.\DISPLAY2
        *host.source.lock().unwrap() =
            capture::monitors().into_iter().find(|m| m.device == src || src == "main" && m.primary).map(|m| m.device);
    }
    unsafe { timeBeginPeriod(1) };
    if flag("--headless") {
        loop {
            std::thread::park();
        }
    }
    let mut app = HostApp { host: host.clone(), address: String::new(), monitors: vec![], driver: false, settings: false, last: (Instant::now(), 0, 0.0) };
    startup::refresh(NAME, &host.config.lock().unwrap());
    let o = Options { title: NAME, width: 420, height: 600, hidden: flag("--tray"), notice: None };
    if let Err(e) = ui::run(o, &mut app) {
        fail(&e.to_string());
    }
    host.disconnect();
    // Give the virtual display a moment to unplug cleanly.
    let end = Instant::now() + Duration::from_secs(2);
    while host.status.lock().unwrap().client.is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe { timeEndPeriod(1) };
}
