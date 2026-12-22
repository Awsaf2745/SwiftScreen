#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod os;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod os;
#[cfg(test)]
mod sample;
mod server;
#[cfg(unix)]
mod stream;

use server::Host;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swiftscreen_core::config::Config;
use swiftscreen_core::ui::{self, App, Options, Ui, Waker, MUTED, WARN};
use swiftscreen_core::util::{arg, flag, log_path, show_file, start_log};
use swiftscreen_core::{discovery, log, startup, PORT};

const NAME: &str = "SwiftScreen Host";

/// Something the user has to do once, before everything works.
pub struct Advice {
    pub text: &'static str,
    pub button: &'static str,
    pub act: fn(),
}

/// The virtual display driver.
#[derive(Clone, PartialEq)]
enum Driver {
    Missing,
    Installing,
    Failed(String),
    Ready,
}

struct HostApp {
    host: Arc<Host>,
    address: String,
    monitors: Vec<os::Monitor>,
    driver: Arc<Mutex<Driver>>,
    settings: bool,
    last: (Instant, u32, f64),
}

impl HostApp {
    fn refresh(&mut self) {
        self.address = discovery::local_addresses().first().map_or("not on a network yet".into(), |a| a.to_string());
        let mut d = self.driver.lock().unwrap();
        match *d {
            Driver::Installing => {}
            _ if os::installed() => *d = Driver::Ready,
            Driver::Failed(_) => {}
            _ => *d = Driver::Missing,
        }
        self.monitors = os::monitors().into_iter().filter(|m| m.attached).collect();
    }

    fn install_driver(&self, window: ui::WindowId) {
        *self.driver.lock().unwrap() = Driver::Installing;
        let (driver, host) = (self.driver.clone(), self.host.clone());
        let window = ui::raw(window);
        std::thread::spawn(move || {
            let r = os::install_driver(window);
            *driver.lock().unwrap() = r.map_or_else(Driver::Failed, |_| Driver::Ready);
            host.wake();
        });
    }

    fn ask_for_driver(&mut self, ui: &mut Ui, driver: Driver) {
        ui.space(10.0);
        if driver == Driver::Installing {
            return ui.note("Installing the driver. Windows may ask for your permission…");
        }
        ui.text(
            &match &driver {
                Driver::Failed(e) => e.clone(),
                _ => "A new second screen needs the free Virtual Display Driver from Parsec, which isn't installed yet. \
                      Sharing an existing monitor works without it."
                    .into(),
            },
            12.5,
            false,
            WARN,
        );
        ui.space(8.0);
        if ui.button(if driver == Driver::Missing { "Install the driver" } else { "Try again" }, false) {
            self.install_driver(ui.window);
        }
        if driver != Driver::Missing {
            ui.space(8.0);
            if ui.link("Or get it from Parsec's website") {
                os::open_driver_page();
            }
        }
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
        let driver = self.driver.lock().unwrap().clone();
        if let Some(a) = os::advice(self.host.allow_input.load(Relaxed)) {
            ui.space(12.0);
            ui.text(a.text, 12.5, false, WARN);
            ui.space(8.0);
            if ui.button(a.button, false) {
                (a.act)();
            }
        } else if pick == 0 && driver != Driver::Ready {
            self.ask_for_driver(ui, driver);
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
        Some(format!("Still running here, so your other PC can connect. {}", ui::TRAY_HINT))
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
            if ui.toggle(os::AUTOSTART, &mut on) {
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
            ui.space(16.0);
            if ui.link("Open the log, if something isn't working") {
                log_path().iter().for_each(|p| show_file(p));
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
                os::add_mode((w, h, hz));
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
    if !flag("--quiet") {
        os::show_error(s);
    }
}

fn main() {
    #[cfg(windows)]
    swiftscreen_core::util::system_dlls_only();
    let log_first = arg("--log").is_some();
    if log_first {
        start_log("host");
    }
    if let Some(r) = os::run_as_helper() {
        if let Err(e) = r {
            fail(&e);
            std::process::exit(1);
        }
        return;
    }
    if !flag("--headless") && !startup::claim(NAME) {
        return;
    }
    if !log_first {
        start_log("host"); // only now, as another running copy would be writing to it
    }
    if let Err(e) = os::start() {
        return fail(&e);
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
        match os::monitors().into_iter().find(|m| m.device == src || src == "main" && m.primary) {
            Some(m) => *host.source.lock().unwrap() = Some(m.device),
            None => return fail(&format!("There is no display called {src}.")),
        }
    }
    if flag("--headless") {
        os::wait_for_quit();
        host.finish();
        return;
    }
    let mut app = HostApp {
        host: host.clone(),
        address: String::new(),
        monitors: vec![],
        driver: Arc::new(Mutex::new(Driver::Missing)),
        settings: false,
        last: (Instant::now(), 0, 0.0),
    };
    startup::refresh(NAME, &mut host.config.lock().unwrap());
    let o = Options { title: NAME, width: 420, height: 600, hidden: flag("--tray"), notice: None };
    if let Err(e) = ui::run(o, &mut app) {
        fail(&e.to_string());
    }
    host.finish();
    os::stop();
}
