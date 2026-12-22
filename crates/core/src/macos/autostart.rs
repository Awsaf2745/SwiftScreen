//! The launch agent that starts the app when the user signs in.
use super::sys::home;
use crate::startup::id;
use std::path::{Path, PathBuf};

/// A folder that is this user's alone, for the socket of a running copy.
pub fn private_dir() -> Option<PathBuf> {
    let mut b = [0u8; 1024];
    let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, b.as_mut_ptr() as _, b.len()) };
    let s = b.get(..n.checked_sub(1)?)?;
    Some(PathBuf::from(std::str::from_utf8(s).ok()?))
}

/// "SwiftScreen Host" to "org.swiftscreen.host", which is what macOS knows it by.
pub fn bundle(app: &str) -> String {
    format!("org.{}", id(app).replace('-', "."))
}

pub fn entry(app: &str) -> Option<PathBuf> {
    home().map(|h| h.join(format!("Library/LaunchAgents/{}.plist", bundle(app))))
}

pub fn program(_: &str) -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

pub fn text(app: &str, program: &Path) -> String {
    let (id, p) = (bundle(app), program.display().to_string());
    let p = p.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // The bundle's name is what the settings show, and lets the permissions
    // given to the app count here too.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{id}</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{id}</string>
    </array>
    <key>ProgramArguments</key>
    <array>
        <string>{p}</string>
        <string>--tray</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// The program that an entry starts.
pub fn target(text: &str) -> String {
    let after = text.split_once("<key>ProgramArguments</key>").and_then(|t| t.1.split_once("<string>")).and_then(|t| t.1.split_once("</string>"));
    after.map_or("", |t| t.0).replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_agent() {
        let p = "/Applications/R&D <x>/SwiftScreen Host.app/Contents/MacOS/swiftscreen-host";
        let t = text("SwiftScreen Host", Path::new(p));
        assert!(t.contains("<string>org.swiftscreen.host</string>") && t.contains("R&amp;D &lt;x&gt;"));
        assert_eq!(target(&t), p);
        assert_eq!(target("nonsense"), "");
        assert!(private_dir().unwrap().is_dir());
    }
}
