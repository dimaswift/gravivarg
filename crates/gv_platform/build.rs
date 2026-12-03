// wasm: this crate's own test binaries link sokol + js/gv_platform.js, so they need the web
// link flags too (see web_link_args.rs).
include!("web_link_args.rs");

fn main() {
    println!("cargo:rerun-if-changed=web_link_args.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("emscripten") {
        return;
    }
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let root = manifest.join("../..");
    for a in gv_web_link_args(&root, true) {
        println!("cargo:rustc-link-arg={a}");
    }
}
