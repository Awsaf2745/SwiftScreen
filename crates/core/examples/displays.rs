//! Adds displays on a Mac, each right after the last one is gone, and checks
//! what becomes of them. `displays <program compiled from installer/mac/try.swift>`
//! also measures how many pictures a second can be had from each of them.
//! The exit code says how many checks failed.
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::time::Instant;
    use swiftscreen_core::os::native::{self, ExtraScreen, Screen};

    if native::helper() {
        return;
    }
    native::start("SwiftScreen Test");
    let motion = std::env::args().nth(1);
    let about = |s: &Screen| (s.id, s.pixels, s.at, s.hz as u32);
    let others = || native::screens().iter().filter(|s| !s.ours).map(about).collect::<Vec<_>>();
    let bad = std::cell::Cell::new(0);
    let check = |what: &str, ok: bool| {
        println!("{}  {what}", if ok { "ok  " } else { "FAIL" });
        bad.set(bad.get() + !ok as i32);
    };

    let before = others();
    let main = native::screens().into_iter().find(|s| s.primary).unwrap();
    println!("-- the display itself, {:?}", about(&main));
    if let Some(m) = &motion {
        measure(&main, m, 1);
    }
    // The last two are dense, like Apple's own.
    for (w, h, hz) in [(1920, 1080, 60), (1024, 768, 60), (1920, 1200, 120), (1366, 768, 60), (2560, 1440, 144), (3840, 2160, 60), (3024, 1890, 120)] {
        println!("-- {w}x{h} at {hz} Hz");
        let start = Instant::now();
        let extra = match ExtraScreen::new(w, h, hz) {
            Ok(e) => e,
            Err(e) => {
                check(&e, false);
                continue;
            }
        };
        let took = start.elapsed();
        let Some(s) = native::screens().into_iter().find(|s| s.id == extra.id) else {
            check("it is among the displays", false);
            continue;
        };
        println!("      {:?} after {took:.1?}", about(&s));
        let k = if w >= 2880 { 2.0 } else { 1.0 };
        check("it has the right size", s.pixels == (w, h) && (s.at.2 * k, s.at.3 * k) == (w as f64, h as f64));
        check("and rate", s.hz as u32 == hz);
        check("it is one of ours, and not the main one", s.ours && !s.primary);
        check("the others are as they were", others() == before);
        check("it can be recorded", first_picture(&s) == Ok((w, h)));
        if let Some(m) = &motion {
            measure(&s, m, 2);
        }
        let start = Instant::now();
        drop(extra);
        check("it goes away", !native::screens().iter().any(|s| s.ours));
        println!("      after {:.1?}", start.elapsed());
        check("the others are still as they were", others() == before);
    }
    std::process::exit(bad.get());
}

#[cfg(target_os = "macos")]
fn first_picture(s: &swiftscreen_core::os::native::Screen) -> Result<(u32, u32), String> {
    use swiftscreen_core::os::native::{Recorder, Taken};
    match Recorder::new(s.id, s.pixels, 60)?.next(4000)? {
        Taken::Picture(p, _) => Ok(p.size()),
        _ => Err("nothing came".into()),
    }
}

#[cfg(target_os = "macos")]
fn measure(s: &swiftscreen_core::os::native::Screen, motion: &str, number: u32) {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use swiftscreen_core::os::native::{Recorder, Taken};

    let moving = Command::new(motion).args(["motion", "4", &number.to_string()]).stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    let mut r = Recorder::new(s.id, s.pixels, (s.hz as u32).max(60)).unwrap();
    let (mut n, mut last, mut gaps) = (0, 0, vec![]);
    let mut start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if let Taken::Picture(_, at) = r.next(100).unwrap() {
            if n == 0 {
                start = Instant::now();
            } else {
                gaps.push((at - last) as f64 / 1000.0);
            }
            (n, last) = (n + 1, at);
        }
    }
    gaps.sort_by(f64::total_cmp);
    let part = |k: usize| gaps.get(gaps.len() * k / 100).copied().unwrap_or(0.0);
    println!("      {} pictures a second, {:.1} ms apart in the middle, {:.1} for the slowest tenth", n / 2, part(50), part(90));
    let o = moving.wait_with_output().unwrap();
    println!("      meanwhile {}", String::from_utf8_lossy(&o.stdout).trim().replace('\n', ", "));
}
