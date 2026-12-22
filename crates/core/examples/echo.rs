//! Plays keys and the mouse into a window of its own, and checks what arrives.
//! For a Mac, where it needs the permission to control it.
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::time::{Duration, Instant};
    use swiftscreen_core::os::native::input::{self, Mouse};
    use swiftscreen_core::os::native::{self, Event, Window};
    use swiftscreen_core::os::wake;

    let collect = |ms| {
        let (end, mut got) = (Instant::now() + Duration::from_millis(ms), vec![]);
        while Instant::now() < end {
            got.extend(wake::next(10));
        }
        got
    };
    let mut bad = 0;
    let mut check = |what: String, ok: bool, got: &[Event]| {
        println!("{} {what}{}", if ok { "ok   " } else { "FAIL " }, if ok { String::new() } else { format!(": {got:?}") });
        bad += !ok as i32;
    };
    native::start("SwiftScreen Test");
    let w = Window::open(500, 400);
    w.show(true);
    let got = collect(2000);
    check("the window has the keyboard".into(), got.contains(&Event::Front), &got);

    let shift = 0x02_0002;
    for (code, flags, text) in [
        (0x00, 0, "a"), (0x00, shift, "A"), (0x13, shift, "@"), (0x32, 0, "`"), (0x2c, 0, "/"), (0x31, 0, " "), (0x24, 0, "\r"),
        (0x52, 0, "0"), (0x7b, 0, "\u{f702}"), (0x0c, 0x0c_0021, "q"),
    ] {
        input::key(code, true, false, flags);
        input::key(code, false, false, flags);
        let got = collect(150);
        let ok = got.iter().any(|e| matches!(e, Event::Key { code: c, down: true, text: t, .. } if *c == code && t == text));
        check(format!("key {code:#x} with {flags:#x} is {text:?}"), ok, &got);
    }

    let s = native::screens().into_iter().find(|s| s.primary).unwrap();
    let middle = (s.at.0 + s.at.2 / 2.0, s.at.1 + s.at.3 / 2.0);
    for d in [20.0, 0.0] {
        input::mouse(Mouse::Moved, 0, (middle.0 - d, middle.1), (10.0, 0.0), 0, 0);
        std::thread::sleep(Duration::from_millis(50));
    }
    let got = collect(400);
    check("the mouse moves over it".into(), got.iter().any(|e| matches!(e, Event::Move { .. })), &got);
    println!("      {got:?}");
    let p = native::pointer();
    check(format!("the pointer is at {p:?}"), (p.0 - middle.0).abs() + (p.1 - middle.1).abs() < 2.0, &[]);
    input::mouse(Mouse::Pressed, 0, middle, (0.0, 0.0), 1, 0);
    input::mouse(Mouse::Released, 0, middle, (0.0, 0.0), 1, 0);
    let got = collect(200);
    let downs: Vec<bool> = got.iter().filter_map(|e| if let Event::Button { button: 0, down, .. } = e { Some(*down) } else { None }).collect();
    check("it clicks".into(), downs == [true, false], &got);

    let before = input::caps_lock();
    input::set_caps_lock(!before);
    std::thread::sleep(Duration::from_millis(100));
    check("Caps Lock switches".into(), input::caps_lock() != before, &[]);
    input::set_caps_lock(before);
    println!("a double click takes up to {} s", input::double_click());
    std::process::exit(bad);
}
