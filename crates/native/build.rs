//! Compiles the C parts. FFmpeg is found through PKG_CONFIG_PATH; see
//! installer/linux/build-ffmpeg.sh for the small build that gets shipped.
fn main() {
    println!("cargo:rerun-if-changed=src");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let mut build = cc::Build::new();
    build.files(["src/media.c", "src/render.c", "src/paint.c"]).warnings(true).flag("-Wno-unused-parameter");
    // The pixel conversion relies on the compiler vectorizing it.
    build.opt_level(3);
    let mut found = vec![];
    for lib in ["libavcodec", "libavutil", "libva", "egl", "glesv2", "x11", "pangocairo", "cairo"] {
        // Link lines come out after our own object files, which is the order the linker needs.
        found.push(pkg_config::Config::new().cargo_metadata(false).probe(lib).unwrap_or_else(|e| panic!("{e}")));
    }
    for p in found.iter().flat_map(|l| &l.include_paths) {
        build.include(p);
    }
    build.compile("swiftscreen_native");
    for l in &found {
        for p in &l.link_paths {
            println!("cargo:rustc-link-search=native={}", p.display());
        }
        for n in &l.libs {
            println!("cargo:rustc-link-lib={n}");
        }
    }
    println!("cargo:rustc-link-lib=m");
}
