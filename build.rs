//! Tells the code which FFmpeg it is built against. The bindings crate reports the versions.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for v in ["7_0", "7_1", "8_0", "8_1", "9_0", "9_1"] {
        println!("cargo:rustc-check-cfg=cfg(ffmpeg_{v})");
        if std::env::var(format!("DEP_FFMPEG_FFMPEG_{v}")).is_ok_and(|x| x == "true") {
            println!("cargo:rustc-cfg=ffmpeg_{v}");
        }
    }
}
