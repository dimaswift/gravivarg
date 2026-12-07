// Emscripten link arguments for the game binary (browser + node) and for the game's tests
// (`cargo wtest -p gravivarg`: the whole engine under node, reading the repo's packages/ from
// the host file system through NODERAWFS). The shared list lives in
// crates/gv_platform/web_link_args.rs: WebGL2, sokol's JS deps, every crates/*/js/*.js glue
// library (gv_platform.js now; gv_control / gv_persist / gv_assets add theirs there), and
// -lidbfs.js. -lnodefs.js is not linked: the browser build does not need it.
//
// Not set on purpose: -sENVIRONMENT (the same .js runs in browsers and in node for nogpu
// hash checks), -sEXIT_RUNTIME (the browser loop outlives main), -sMODULARIZE (web/index.html
// configures the global `Module`).
include!("../../crates/gv_platform/web_link_args.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../crates/gv_platform/web_link_args.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("emscripten") {
        let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
        for a in gv_web_link_args(&root, false) {
            println!("cargo:rustc-link-arg-bins={a}");
            // `cargo wtest -p gravivarg`: the game's tests run the whole engine under node
            println!("cargo:rustc-link-arg-tests={a}");
        }
        // ... and read the repo's packages/ from the host file system (tests only)
        println!("cargo:rustc-link-arg-tests=-sNODERAWFS=1");
    }
}
