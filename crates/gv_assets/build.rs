//! Link flags for this crate's own wasm test binaries (`cargo wtest -p gv_assets`).
//!
//! - `-sNODERAWFS=1`: std::fs inside the node test process sees the host file system, so tests
//!   can load the real `packages/` folder and temp dirs (the sync IO fallback).
//! - `--js-library=js/gv_io.js`: lets one test drive the web fetch backend; under node the JS
//!   library reads through emscripten's FS instead of `fetch()`.
//! - `--js-library=js/gv_bundle.js`: bundle downloads (`fetch`, also node's).
//!
//! Applications are NOT affected (cargo only applies `rustc-link-arg-tests` to this package's
//! tests). An app that wants async browser fetches calls `gv_assets::io::web_fetch_backend()` and
//! links `--js-library=<repo>/crates/gv_assets/js/gv_io.js` itself (docs/systems/assets.md).
fn main() {
    println!("cargo:rerun-if-changed=js/gv_io.js");
    println!("cargo:rerun-if-changed=js/gv_bundle.js");
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("emscripten") {
        return;
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    println!("cargo:rustc-link-arg-tests=-sNODERAWFS=1");
    println!("cargo:rustc-link-arg-tests=--js-library={dir}/js/gv_io.js");
    println!("cargo:rustc-link-arg-tests=--js-library={dir}/js/gv_bundle.js");
}
