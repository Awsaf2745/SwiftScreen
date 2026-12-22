//! One running copy per user, and starting when the user signs in.
use crate::config::Config;
use crate::os::{autostart, wake};
use crate::util::{arg, flag};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Test runs use their own settings folder and must not touch the real setup.
fn testing() -> bool {
    arg("--config-dir").is_some()
}

/// "SwiftScreen Host" to "swiftscreen-host", the name of everything installed.
pub fn id(app: &str) -> String {
    app.to_lowercase().replace(' ', "-")
}

/// Where running copies listen. Only this user may enter the folder.
fn socket(app: &str) -> Option<PathBuf> {
    let dir = autostart::private_dir()?;
    let m = std::fs::symlink_metadata(&dir).ok()?;
    if !m.is_dir() || m.uid() != unsafe { libc::getuid() } || m.mode() & 0o077 != 0 {
        return None;
    }
    Some(dir.join(format!("{}{}.sock", id(app), if testing() { "-test" } else { "" })))
}

/// Returns false if this process should exit: either another copy is running
/// (it is brought forward), or we were only asked to close it (`--quit`).
pub fn claim(app: &str) -> bool {
    wake::quit_on_signals();
    let Some(path) = socket(app) else { return !flag("--quit") };
    let running = UnixStream::connect(&path);
    if flag("--quit") {
        if let Ok(mut s) = running {
            _ = s.write_all(b"q");
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end && UnixStream::connect(&path).is_ok() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        return false;
    }
    if let Ok(mut s) = running {
        if !flag("--tray") {
            _ = s.write_all(b"s");
        }
        return false;
    }
    _ = std::fs::remove_file(&path); // left behind by a copy that was killed
    if let Ok(l) = UnixListener::bind(&path) {
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut b = [0];
                _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                match s.read(&mut b).map(|_| b[0]) {
                    Ok(b's') => wake::show(),
                    Ok(b'q') => wake::quit(),
                    _ => {}
                }
            }
        });
    }
    true
}

fn register(app: &str, on: bool) {
    let Some(path) = autostart::entry(app) else { return };
    if on {
        _ = std::fs::create_dir_all(path.parent().unwrap());
        _ = std::fs::write(path, autostart::text(app, &autostart::program(app)));
    } else {
        _ = std::fs::remove_file(path);
    }
}

/// On unless turned off in settings.
pub fn enabled(config: &Config) -> bool {
    config.number("autostart", 1) != 0
}

pub fn set(app: &str, config: &mut Config, on: bool) {
    config.set("autostart", on as u8);
    if !testing() {
        register(app, on);
        config.set("registered", on as u8);
    }
}

/// Call at launch. Registers this copy the first time, or if the registered one
/// has been deleted or moved. If the entry is gone, or was switched off in the
/// system's own startup settings, that choice is kept.
pub fn refresh(app: &str, config: &mut Config) {
    if testing() || !enabled(config) {
        return;
    }
    let old = autostart::entry(app).and_then(|p| std::fs::read_to_string(p).ok());
    match old {
        None if config.number("registered", 0) != 0 => config.set("autostart", 0),
        None => set(app, config, true),
        Some(t) if !Path::new(&autostart::target(&t)).exists() => set(app, config, true),
        Some(_) => {}
    }
}
