//! An X11 window that changes about 60 or, with a third argument, `n` times a second.
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

pub fn main() {
    let a: Vec<i64> = std::env::args().skip(1).filter_map(|v| v.parse().ok()).collect();
    let (secs, left, rate) = (*a.first().unwrap_or(&10), *a.get(1).unwrap_or(&0), *a.get(2).unwrap_or(&60));
    let (c, s) = x11rb::connect(None).unwrap();
    let root = c.setup().roots[s].root;
    let (w, gc) = (c.generate_id().unwrap(), c.generate_id().unwrap());
    let aux = CreateWindowAux::new().background_pixel(0x203040).override_redirect(1);
    c.create_window(0, w, root, left as i16, 0, 640, 360, 0, WindowClass::INPUT_OUTPUT, 0, &aux).unwrap();
    c.create_gc(gc, w, &CreateGCAux::new()).unwrap();
    c.map_window(w).unwrap();
    let (start, mut n, mut old) = (Instant::now(), 0i64, 0);
    while start.elapsed() < Duration::from_secs(secs as u64) {
        let x = (n * 8 % 560) as i16;
        c.clear_area(false, w, old, 140, 80, 80).unwrap();
        c.change_gc(gc, &ChangeGCAux::new().foreground(0xffffff)).unwrap();
        c.poly_fill_rectangle(w, gc, &[Rectangle { x, y: 140, width: 80, height: 80 }]).unwrap();
        c.sync().unwrap();
        (old, n) = (x, n + 1);
        std::thread::sleep((start + Duration::from_micros((n * 1_000_000 / rate) as u64)).saturating_duration_since(Instant::now()));
    }
    println!("{n} changes in {:.2} s", start.elapsed().as_secs_f64());
}
