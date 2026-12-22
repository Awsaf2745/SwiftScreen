//! Measures on a Mac how many pictures a second can be had from its display and
//! from ones that aren't there: `rate <helper, compiled from installer/mac/try.swift>`.
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use swiftscreen_core::os::native::{self, ExtraScreen, Recorder, Taken};

    native::start("SwiftScreen Test");
    let helper = std::env::args().nth(1).expect("the helper's path");
    for want in [None, Some((1024, 768, 60)), Some((1920, 1080, 60)), Some((1920, 1080, 120))] {
        let extra = want.map(|(w, h, hz)| ExtraScreen::new(w, h, hz).unwrap());
        let s = native::screens().into_iter().find(|s| extra.as_ref().map_or(s.primary, |e| e.id == s.id)).expect("the display is there");
        println!("-- {} {:?} at {} Hz", if extra.is_some() { "extra display" } else { "the display" }, s.pixels, s.hz);
        let number = if extra.is_some() { "2" } else { "1" };
        let motion = Command::new(&helper).args(["motion", "7", number]).stdout(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        for (what, hz) in [("as usual", (s.hz as u32).max(60)), ("without a limit", 1000)] {
            let mut r = Recorder::new(s.id, s.pixels, hz).unwrap();
            let (mut n, mut last, mut gaps) = (0, 0, vec![]);
            let mut start = Instant::now();
            while start.elapsed() < Duration::from_secs(2) {
                if let Taken::Picture(_, at) = r.next(100).unwrap() {
                    if n == 0 {
                        start = Instant::now();
                    }
                    if last != 0 {
                        gaps.push((at - last) as f64 / 1000.0);
                    }
                    (n, last) = (n + 1, at);
                }
            }
            gaps.sort_by(f64::total_cmp);
            let part = |k: usize| gaps.get(gaps.len() * k / 100).copied().unwrap_or(0.0);
            println!("{what}: {} pictures a second, {:.1} ms apart in the middle, {:.1} for the slowest tenth", n / 2, part(50), part(90));
        }
        let o = motion.wait_with_output().unwrap();
        println!("   meanwhile {}", String::from_utf8_lossy(&o.stdout).replace('\n', ", "));
    }
}
