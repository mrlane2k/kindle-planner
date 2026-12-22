// Builds FBInk (the e-ink screen library) for the Kindle build only. The host build is pure Rust.
//
// FBInk's sources are in third_party/FBInk (override with FBINK_DIR): the parts this build
// uses, without its bundled fonts and tools. FBINK_WITH_IMAGE gives us fbink_print_raw_data, which copies an RGB
// buffer to the framebuffer whatever its pixel format and rotation are.
use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=FBINK_DIR");
    if env::var_os("CARGO_FEATURE_KINDLE").is_none() {
        return;
    }
    // PLANNER_SKIP_FBINK=1 leaves FBInk out, for `cargo check` of the Kindle code on a machine
    // with no ARM C compiler. The result does not link.
    println!("cargo:rerun-if-env-changed=PLANNER_SKIP_FBINK");
    if env::var_os("PLANNER_SKIP_FBINK").is_some() {
        return;
    }
    let target = env::var("TARGET").unwrap();
    if !(target.contains("linux") && target.starts_with("arm")) {
        panic!("the kindle feature builds for the Kindle: --target armv7-unknown-linux-musleabihf (got {target})");
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let fbink = env::var_os("FBINK_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("third_party/FBInk"));
    if !fbink.join("fbink.c").exists() {
        panic!("FBInk not found at {} (set FBINK_DIR)", fbink.display());
    }
    let shim = manifest.join("csrc/fbshim.c");
    println!("cargo:rerun-if-changed={}", shim.display());
    println!("cargo:rerun-if-changed={}", fbink.join("fbink.c").display());

    let mut b = cc::Build::new();
    b.include(&fbink)
        // FBInk includes "stb/stb_image.h": third_party/stb holds it.
        .include(manifest.join("third_party"))
        .define("FBINK_FOR_KINDLE", None)
        .define("FBINK_MINIMAL", None)
        // DRAW holds the pixel helpers that IMAGE's blitter calls.
        .define("FBINK_WITH_DRAW", None)
        .define("FBINK_WITH_IMAGE", None)
        .define("FBINK_VERSION", Some("\"planner\""))
        .opt_level(2)
        .warnings(false)
        .flag_if_supported("-w");
    // qimagescale: the image code's scaler, which FBInk links even though we never scale.
    for s in ["fbink.c", "cutef8/utf8.c", "cutef8/dfa.c", "qimagescale/qimagescale.c"] {
        b.file(fbink.join(s));
    }
    b.file(&shim);
    b.compile("planner_fbink");
}
