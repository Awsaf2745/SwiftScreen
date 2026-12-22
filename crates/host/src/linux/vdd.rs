//! A second monitor that isn't really there.
//!
//! Desktops only use outputs that the kernel calls connected. So a small
//! helper, the one part that runs as root, tells the kernel that an unused
//! port has something plugged in, and takes that back when we go away. Where no
//! port is free, the desktop itself is made larger instead.
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use swiftscreen_core::log;
use swiftscreen_core::os::x::{unsupported_session, Res, X};
use swiftscreen_core::util::arg;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;

const AREA: &str = "SwiftScreen";

pub struct VirtualDisplay {
    /// Name of the monitor to capture.
    pub device: String,
    x: X,
    undo: Undo,
}

enum Undo {
    Output { output: randr::Output, mode: randr::Mode, _port: Option<Port> },
    Area { crtcs: Vec<randr::Crtc> },
}

/// A port being held "connected". Letting go of the helper's input undoes it,
/// even if this program is killed.
struct Port(Child);

impl Port {
    fn hold(connector: &str) -> Res<Self> {
        let helper = helper().ok_or("the helper isn't installed")?;
        let mut c = Command::new("pkexec")
            .arg(helper)
            .arg(connector)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("pkexec: {e}"))?;
        let mut line = String::new();
        BufReader::new(c.stdout.take().unwrap()).read_line(&mut line)?;
        if line.trim() != "held" {
            let mut why = String::new();
            _ = c.stderr.take().unwrap().take(300).read_to_string(&mut why);
            _ = c.wait();
            return Err(format!("the helper refused: {}", why.trim()).into());
        }
        Ok(Self(c))
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        _ = self.0.wait();
    }
}

fn helper() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name("swiftscreen-connector");
    p.exists().then_some(p)
}

/// The kernel's name for an X11 output, like card1-HDMI-A-1 for HDMI-1.
fn connector(output: &str, all: &[String]) -> Option<String> {
    let digits = output.len() - output.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (kind, n) = output.split_at(output.len() - digits);
    let mut n: u32 = n.parse().ok()?;
    let kind = kind.trim_end_matches('-');
    // AMD's own X11 driver counts from 0 and has names of its own.
    if matches!(kind, "DisplayPort" | "HDMI-A") {
        n += 1;
    }
    let kinds: &[&str] = match kind {
        "HDMI" | "HDMI-A" => &["HDMI-A", "HDMI-B"],
        "DP" | "DisplayPort" => &["DP"],
        "DVI" | "DVI-I" | "DVI-D" => &["DVI-D", "DVI-I"],
        "VGA" => &["VGA"],
        _ => return None,
    };
    kinds.iter().find_map(|k| all.iter().find(|c| c.split_once('-').is_some_and(|(_, r)| r == format!("{k}-{n}"))).cloned())
}

fn connectors() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("status").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// How well an unused output suits; None for ones to leave alone.
fn rank(name: &str) -> Option<u32> {
    let n = name.to_ascii_uppercase();
    [("VIRTUAL", 0), ("DUMMY", 0), ("HDMI", 1), ("DVI", 2), ("VGA", 3), ("DP", 4), ("DISPLAYPORT", 4)]
        .iter()
        .find(|k| n.starts_with(k.0))
        .map(|k| k.1)
}

/// A mode with VESA's reduced-blanking timing, which every driver can do.
fn timing(w: u32, h: u32, hz: u32) -> randr::ModeInfo {
    let (back, sync) = (6, 5);
    // At least 460 us of blanking for each picture.
    let line_us = (1e6 / hz as f64 - 460.0) / h as f64;
    let blank = ((460.0 / line_us) as u32 + 1).max(3 + sync + back);
    let (htotal, vtotal) = (w + 160, h + blank);
    let clock = (htotal as f64 * vtotal as f64 * hz as f64 / 250_000.0).floor() * 250_000.0;
    randr::ModeInfo {
        width: w as u16,
        height: h as u16,
        dot_clock: clock as u32,
        hsync_start: (w + 48) as u16,
        hsync_end: (w + 80) as u16,
        htotal: htotal as u16,
        vsync_start: (h + 3) as u16,
        vsync_end: (h + 3 + sync) as u16,
        vtotal: vtotal as u16,
        mode_flags: randr::ModeFlag::HSYNC_POSITIVE | randr::ModeFlag::VSYNC_NEGATIVE,
        ..Default::default()
    }
}

struct Active {
    crtc: randr::Crtc,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn active(x: &X, config: u32, crtcs: &[randr::Crtc], except: randr::Crtc) -> Res<Vec<Active>> {
    let mut v = vec![];
    for &crtc in crtcs.iter().filter(|c| **c != except) {
        let i = x.c.randr_get_crtc_info(crtc, config)?.reply()?;
        if i.mode != 0 {
            v.push(Active { crtc, x: i.x as i32, y: i.y as i32, w: i.width as i32, h: i.height as i32 });
        }
    }
    Ok(v)
}

fn set_size(x: &X, w: i32, h: i32) -> Res<()> {
    let r = x.c.randr_get_screen_size_range(x.root)?.reply()?;
    if w > r.max_width as i32 || h > r.max_height as i32 {
        return Err(format!("the desktop can be at most {} × {}", r.max_width, r.max_height).into());
    }
    let mm = |v: i32| (v as f64 * 25.4 / 96.0) as u32;
    x.c.randr_set_screen_size(x.root, w as u16, h as u16, mm(w), mm(h))?.check()?;
    Ok(())
}

/// Shrinks the desktop to the monitors that are left.
fn fit(x: &X) -> Res<()> {
    let r = x.c.randr_get_screen_resources_current(x.root)?.reply()?;
    let v = active(x, r.config_timestamp, &r.crtcs, 0)?;
    let (w, h) = v.iter().fold((0, 0), |m, a| (m.0.max(a.x + a.w), m.1.max(a.y + a.h)));
    if w > 0 && h > 0 {
        set_size(x, w, h)?;
    }
    Ok(())
}

/// Turns an output on to the right of everything else.
fn light(x: &X, output: randr::Output, mode: randr::Mode, (w, h): (i32, i32)) -> Res<()> {
    let c = &x.c;
    c.grab_server()?;
    let go = || -> Res<()> {
        let r = c.randr_get_screen_resources_current(x.root)?.reply()?;
        let info = c.randr_get_output_info(output, r.config_timestamp)?.reply()?;
        let mut crtc = info.crtc;
        for &k in &info.crtcs {
            if crtc != 0 {
                break;
            }
            if c.randr_get_crtc_info(k, r.config_timestamp)?.reply()?.outputs.is_empty() {
                crtc = k;
            }
        }
        if crtc == 0 {
            return Err("this graphics card can't drive another monitor".into());
        }
        let others = active(x, r.config_timestamp, &r.crtcs, crtc)?;
        let left = others.iter().map(|a| a.x + a.w).max().unwrap_or(0);
        let top = others.iter().filter(|a| a.x + a.w == left).map(|a| a.y).min().unwrap_or(0);
        let bottom = others.iter().map(|a| a.y + a.h).max().unwrap_or(0).max(top + h);
        let set = |x: i32, y: i32, mode, outputs: &[randr::Output]| -> Res<()> {
            let s = c.randr_set_crtc_config(crtc, 0, r.config_timestamp, x as i16, y as i16, mode, randr::Rotation::ROTATE0, outputs)?;
            match s.reply()?.status {
                randr::SetConfig::SUCCESS => Ok(()),
                e => Err(format!("the graphics driver refused the mode ({e:?})").into()),
            }
        };
        set(0, 0, 0, &[])?; // the desktop can't be resized under an active output
        set_size(x, left + w, bottom)?;
        set(left, top, mode, &[output])
    };
    let r = go();
    c.ungrab_server()?;
    c.sync()?;
    r
}

fn is_lit(x: &X, output: randr::Output, mode: randr::Mode) -> Res<bool> {
    let r = x.c.randr_get_screen_resources_current(x.root)?.reply()?;
    let o = x.c.randr_get_output_info(output, r.config_timestamp)?.reply()?;
    Ok(o.crtc != 0 && x.c.randr_get_crtc_info(o.crtc, r.config_timestamp)?.reply()?.mode == mode)
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Gives an output the wanted mode and makes sure it stays that way.
fn use_output(x: &X, output: randr::Output, w: u32, h: u32, hz: u32) -> Res<randr::Mode> {
    let c = &x.c;
    let name = format!("SwiftScreen-{w}x{h}-{hz}-{}", std::process::id());
    let mut info = timing(w, h, hz);
    info.name_len = name.len() as u16;
    let mode = c.randr_create_mode(x.root, info, name.as_bytes())?.reply()?.mode;
    let go = || -> Res<()> {
        c.randr_add_output_mode(output, mode)?.check()?;
        // The desktop reacts to the new monitor with a layout of its own.
        // Ours has to come after that, or it gets replaced.
        pause(900);
        light(x, output, mode, (w as i32, h as i32))?;
        for _ in 0..3 {
            pause(500);
            if is_lit(x, output, mode)? {
                return Ok(());
            }
            log!("the desktop changed the new screen, setting it again");
            light(x, output, mode, (w as i32, h as i32))?;
        }
        if is_lit(x, output, mode)? { Ok(()) } else { Err("the desktop keeps changing the new screen".into()) }
    };
    go().inspect_err(|_| forget(x, output, mode))?;
    Ok(mode)
}

/// Turns an output off and removes the mode made for it.
fn forget(x: &X, output: randr::Output, mode: randr::Mode) {
    let c = &x.c;
    let go = || -> Res<()> {
        let r = c.randr_get_screen_resources_current(x.root)?.reply()?;
        let o = c.randr_get_output_info(output, r.config_timestamp)?.reply()?;
        if o.crtc != 0 {
            c.randr_set_crtc_config(o.crtc, 0, r.config_timestamp, 0, 0, 0, randr::Rotation::ROTATE0, &[])?.reply()?;
        }
        Ok(())
    };
    if let Err(e) = go() {
        log!("turning the screen off: {e}");
    }
    _ = c.randr_delete_output_mode(output, mode).map(|k| k.check());
    _ = c.randr_destroy_mode(mode).map(|k| k.check());
    _ = c.sync();
}

impl VirtualDisplay {
    pub fn create(w: u32, h: u32, hz: u32) -> Result<Self, String> {
        if let Some(e) = unsupported_session() {
            return Err(e.into());
        }
        let x = X::open().map_err(|e| e.to_string())?;
        _ = x.c.randr_query_version(1, 5).map(|c| c.reply());
        // `--second-screen port|area` allows only one of the two ways.
        let only = arg("--second-screen");
        let allowed = |way: &str| only.as_deref().is_none_or(|o| o == way);
        if allowed("port") {
            match Self::on_output(&x, w, h, hz) {
                Ok((device, undo)) => return Ok(Self { device, x, undo }),
                Err(e) => log!("no usable output: {e}"),
            }
        }
        // These lay out windows by outputs alone and would undo a larger desktop.
        let wm = x.window_manager();
        if allowed("area") && ["mutter", "muffin", "gnome"].iter().all(|n| !wm.to_ascii_lowercase().contains(n)) {
            match Self::larger_desktop(&x, w, h) {
                Ok(undo) => return Ok(Self { device: AREA.into(), x, undo }),
                Err(e) => log!("the desktop can't be extended: {e}"),
            }
        }
        Err("Couldn't add a second screen on this PC. It needs a free HDMI, DisplayPort or VGA port that its graphics driver lets \
             SwiftScreen use. You can still share an existing monitor, or plug in an HDMI dummy plug and share that."
            .into())
    }

    fn on_output(x: &X, w: u32, h: u32, hz: u32) -> Res<(String, Undo)> {
        let c = &x.c;
        let r = c.randr_get_screen_resources(x.root)?.reply()?;
        let mut free = vec![];
        for &o in &r.outputs {
            let i = c.randr_get_output_info(o, r.config_timestamp)?.reply()?;
            let name = String::from_utf8_lossy(&i.name).into_owned();
            let Some(k) = rank(&name).filter(|_| i.crtc == 0) else { continue };
            // A real monitor that is switched off stays that way.
            if i.connection == randr::Connection::CONNECTED && k != 0 {
                continue;
            }
            free.push((k, name, o, i.connection));
        }
        free.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        log!("free outputs: {:?}", free.iter().map(|f| &f.1).collect::<Vec<_>>());
        let known = connectors();
        let mut last: Box<dyn std::error::Error + Send + Sync> = "none is free".into();
        for (k, name, output, state) in free {
            let mut go = || -> Res<(randr::Mode, Option<Port>)> {
                let mut port = None;
                if state != randr::Connection::CONNECTED && k != 0 {
                    port = Some(Port::hold(&connector(&name, &known).ok_or("unknown to the kernel")?)?);
                    let end = Instant::now() + Duration::from_secs(3);
                    loop {
                        // Asking for the resources makes the X server look again.
                        let r = c.randr_get_screen_resources(x.root)?.reply()?;
                        if c.randr_get_output_info(output, r.config_timestamp)?.reply()?.connection == randr::Connection::CONNECTED {
                            break;
                        }
                        if Instant::now() > end {
                            return Err("the X server doesn't notice it".into());
                        }
                        pause(150);
                    }
                }
                // Old HDMI ports can't carry high rates. That limits the
                // port only: what is drawn can still be sent more often.
                let mut e = None;
                for hz in [hz, 60].into_iter().take(if hz > 60 { 2 } else { 1 }) {
                    match use_output(x, output, w, h, hz) {
                        Ok(m) => return Ok((m, port)),
                        Err(k) => {
                            log!("{name} at {hz} Hz: {k}");
                            e = Some(k);
                        }
                    }
                }
                Err(e.unwrap())
            };
            match go() {
                Ok((mode, port)) => {
                    log!("second screen on {name}");
                    return Ok((name, Undo::Output { output, mode, _port: port }));
                }
                Err(e) => {
                    log!("{name}: {e}");
                    last = e;
                }
            }
        }
        _ = fit(x);
        Err(last)
    }

    fn larger_desktop(x: &X, w: u32, h: u32) -> Res<Undo> {
        let c = &x.c;
        let r = c.randr_get_screen_resources_current(x.root)?.reply()?;
        let name = c.intern_atom(false, AREA.as_bytes())?.reply()?.atom;
        _ = c.randr_delete_monitor(x.root, name)?.check(); // from a run that was killed
        let v = active(x, r.config_timestamp, &r.crtcs, 0)?;
        let left = v.iter().map(|a| a.x + a.w).max().ok_or("no monitor is on")?;
        let bottom = v.iter().map(|a| a.y + a.h).max().unwrap_or(0).max(h as i32);
        set_size(x, left + w as i32, bottom)?;
        let undo = Undo::Area { crtcs: v.iter().map(|a| a.crtc).collect() };
        // X keeps the mouse on real monitors unless one of them pans. Panning
        // over exactly what it shows moves nothing, but lets the mouse out.
        for a in &v {
            let (px, py, pw, ph) = (a.x as u16, a.y as u16, a.w as u16, a.h as u16);
            let p = c.randr_set_panning(a.crtc, 0, px, py, pw, ph, 0, 0, (left + w as i32) as u16, bottom as u16, 0, 0, 0, 0)?;
            if let Err(e) = p.reply() {
                log!("the mouse may not reach the new screen: {e}");
            }
        }
        let mm = |v: u32| (v as f64 * 25.4 / 96.0) as u32;
        let m = randr::MonitorInfo {
            name,
            x: left as i16,
            width: w as u16,
            height: h as u16,
            width_in_millimeters: mm(w),
            height_in_millimeters: mm(h),
            ..Default::default()
        };
        if let Err(e) = c.randr_set_monitor(x.root, m)?.check() {
            release_area(x, &undo);
            return Err(e.into());
        }
        c.sync()?;
        Ok(undo)
    }
}

fn release_area(x: &X, undo: &Undo) {
    let Undo::Area { crtcs } = undo else { return };
    let go = || -> Res<()> {
        let c = &x.c;
        let name = c.intern_atom(false, AREA.as_bytes())?.reply()?.atom;
        _ = c.randr_delete_monitor(x.root, name)?.check();
        for &k in crtcs {
            _ = c.randr_set_panning(k, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)?.reply();
        }
        fit(x)
    };
    if let Err(e) = go() {
        log!("removing the second screen: {e}");
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        match &self.undo {
            Undo::Output { output, mode, .. } => {
                forget(&self.x, *output, *mode);
                if let Err(e) = fit(&self.x) {
                    log!("shrinking the desktop: {e}");
                }
            }
            u => release_area(&self.x, u),
        }
        log!("second screen removed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swiftscreen_core::os::x::refresh_rate;

    #[test]
    fn reduced_blanking_matches_the_standard() {
        // From `cvt -r 1920 1080 60`: 138.50 MHz, 1920 1968 2000 2080, 1080 1083 1088 1111.
        let m = timing(1920, 1080, 60);
        assert_eq!((m.htotal, m.vtotal, m.dot_clock), (2080, 1111, 138_500_000));
        for (w, h, hz) in [(1920, 1080, 120), (2560, 1440, 60), (1366, 768, 60), (3840, 2160, 60)] {
            assert!((refresh_rate(&timing(w, h, hz)) - hz as f64).abs() < 0.5, "{w}x{h}@{hz}");
        }
    }

    #[test]
    fn finds_the_kernels_name() {
        let all: Vec<String> = ["card1-DP-1", "card1-HDMI-A-1", "card1-HDMI-A-2", "card1-eDP-1", "card0-VGA-1"].map(String::from).into();
        let f = |o| connector(o, &all);
        assert_eq!(f("HDMI-1").as_deref(), Some("card1-HDMI-A-1"));
        assert_eq!(f("HDMI-A-1").as_deref(), Some("card1-HDMI-A-2")); // AMD's driver counts from 0
        assert_eq!(f("HDMI2").as_deref(), Some("card1-HDMI-A-2"));
        assert_eq!(f("DisplayPort-0").as_deref(), Some("card1-DP-1"));
        assert_eq!(f("VGA-1").as_deref(), Some("card0-VGA-1"));
        assert_eq!((f("eDP-1"), f("DP-7"), f("DVI-I-1-1")), (None, None, None));
        assert!(rank("eDP-1").is_none() && rank("LVDS-1").is_none() && rank("HDMI-1") < rank("DP-1"));
    }
}
