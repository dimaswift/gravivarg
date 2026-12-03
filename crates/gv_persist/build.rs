//! Link flags for this crate's own wasm test binaries (`cargo wtest -p gv_persist`).
//!
//! `-sNODERAWFS=1`: std::fs inside the node test process sees the host file system, so the
//! directory/IDBFS backends are tested against real temp dirs. Applications are NOT affected
//! (cargo applies `rustc-link-arg-tests` only to this package's tests). The browser build links
//! `-lidbfs.js` itself so saves survive page reloads (docs/systems/persistence.md).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("emscripten") {
        println!("cargo:rustc-link-arg-tests=-sNODERAWFS=1");
    }
}
