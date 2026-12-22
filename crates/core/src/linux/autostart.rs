//! The entry that starts the app when the user signs in.
use super::sys::autostart_dir;
use crate::startup::id;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// A folder that should be this user's alone, for the socket of a running copy.
pub fn private_dir() -> Option<PathBuf> {
    let set = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_dir());
    set.or_else(|| {
        let d = std::env::temp_dir().join(format!("swiftscreen-{}", unsafe { libc::getuid() }));
        _ = std::fs::DirBuilder::new().mode(0o700).create(&d);
        Some(d)
    })
}

pub fn entry(app: &str) -> Option<PathBuf> {
    autostart_dir().map(|d| d.join(format!("{}.desktop", id(app))))
}

/// The command to start this app, preferring the installed one.
pub fn program(app: &str) -> PathBuf {
    let installed = Path::new("/usr/bin").join(id(app));
    let me = std::env::current_exe().unwrap_or_default();
    if installed.canonicalize().is_ok_and(|p| p == me) { installed } else { me }
}

pub fn text(app: &str, program: &Path) -> String {
    let p = program.display().to_string();
    // The Exec key has its own quoting rules on top of the file's.
    let quoted: String = p.chars().flat_map(|c| if "\"`$\\".contains(c) { vec!['\\', '\\', c] } else { vec![c] }).collect();
    format!(
        "[Desktop Entry]\nType=Application\nName={app}\nExec=\"{}\" --tray\nTryExec={p}\nIcon={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        quoted.replace('%', "%%"),
        id(app)
    )
}

/// The program that an entry starts.
pub fn target(text: &str) -> String {
    text.lines().find_map(|l| l.strip_prefix("TryExec=")).unwrap_or_default().into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn autostart_entry() {
        let t = super::text("SwiftScreen Host", std::path::Path::new("/opt/a b/$x"));
        assert!(t.contains("Exec=\"/opt/a b/\\\\$x\" --tray\n"), "{t}");
        assert!(t.contains("Icon=swiftscreen-host\n"));
        assert_eq!(super::target(&t), "/opt/a b/$x");
    }
}
