//! The only part of SwiftScreen that runs as root, so it does one small thing.
//!
//! `swiftscreen-connector card1-HDMI-A-1` marks that unused port as connected,
//! prints "held", and undoes it when its input closes. That happens even if the
//! host is killed, because the system closes the pipe then.
#[cfg(target_os = "linux")]
fn main() {
    if let Err(e) = linux::run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}

/// Accepts names like card1-HDMI-A-1, and nothing that could leave the folder.
#[cfg(any(target_os = "linux", test))]
fn acceptable(name: &str) -> bool {
    let Some((card, port)) = name.split_once('-') else { return false };
    let number = |s: &str| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let Some((kind, n)) = port.rsplit_once('-') else { return false };
    // Built-in panels are left out on purpose.
    card.strip_prefix("card").is_some_and(number)
        && number(n)
        && matches!(kind, "HDMI-A" | "HDMI-B" | "DP" | "DVI-D" | "DVI-I" | "VGA")
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::io::{Read, Write};
    use std::path::Path;

    pub fn run() -> Result<(), String> {
        let mut args = std::env::args().skip(1);
        let (Some(name), None) = (args.next(), args.next()) else { return Err("usage: swiftscreen-connector <connector>".into()) };
        if !super::acceptable(&name) {
            return Err("not a display port".into());
        }
        let file = Path::new("/sys/class/drm").join(&name).join("status");
        let now = fs::read_to_string(&file).map_err(|e| format!("{name}: {e}"))?;
        if now.trim() != "disconnected" {
            return Err(format!("{name} is in use"));
        }
        // Only the input closing may end this, or the port would stay marked.
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGPIPE] {
            unsafe { libc::signal(s, libc::SIG_IGN) };
        }
        fs::write(&file, "on").map_err(|e| format!("{name}: {e}"))?;
        println!("held");
        _ = std::io::stdout().flush();
        let mut b = [0; 64];
        while std::io::stdin().read(&mut b).is_ok_and(|n| n > 0) {}
        fs::write(&file, "detect").map_err(|e| format!("{name}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::acceptable;

    #[test]
    fn names() {
        for ok in ["card0-HDMI-A-1", "card12-DP-3", "card1-VGA-1", "card0-DVI-I-1"] {
            assert!(acceptable(ok), "{ok}");
        }
        for bad in ["", "card0", "card0-eDP-1", "card0-LVDS-1", "../card0-DP-1", "card0-DP-1/../x", "card-DP-1", "card0-DP-", "card0-DP-1 ", "card0-/-1"] {
            assert!(!acceptable(bad), "{bad}");
        }
    }
}
