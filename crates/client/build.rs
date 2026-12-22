//! Embeds the icon, version details and manifest into the Windows exe.
use std::path::PathBuf;

fn main() {
    let system = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if system == "linux" {
        // The package brings its own FFmpeg, next to the program. The old tag
        // also covers the libraries that FFmpeg itself needs from there.
        println!("cargo:rustc-link-arg-bins=-Wl,--disable-new-dtags,-rpath,$ORIGIN");
    }
    if system != "windows" {
        return;
    }
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let path = |p: &str| root.join(p).display().to_string().replace('\\', "/");
    let (template, icon, manifest) = (path("../core/app.rc.in"), path("../../assets/client.ico"), path("../core/app.manifest"));
    for f in [&template, &icon, &manifest] {
        println!("cargo:rerun-if-changed={f}");
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let rc = std::fs::read_to_string(&template)
        .unwrap()
        .replace("@ICON@", &icon)
        .replace("@MANIFEST@", &manifest)
        .replace("@NAME@", "SwiftScreen Client")
        .replace("@EXE@", "swiftscreen-client.exe")
        .replace("@COMMAS@", &format!("{},0", version.replace('.', ",")))
        .replace("@VERSION@", &version);
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE).manifest_required().unwrap();
}
