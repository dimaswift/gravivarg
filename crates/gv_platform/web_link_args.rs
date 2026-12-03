// Emscripten link flags for every wasm artifact that links gv_platform (sokol app/gfx/audio).
// Single source of truth, `include!`d by build scripts:
//   crates/gv_platform/build.rs (its own tests), crates/gv_engine/build.rs (tests),
//   apps/gravivarg/build.rs (the game binary).
// `cargo:rustc-link-arg` from a *dependency's* build script never reaches the final binary,
// so each of those packages must emit these itself.
//
// - WebGL2: sokol-rust's own `-sUSE_WEBGL2` does not propagate.
// - DEFAULT_LIBRARY_FUNCS_TO_INCLUDE: sokol_app's EM_JS_DEPS sit inside an rlib, emcc sees them
//   too late; pre-declare them.
// - Every `crates/*/js/*.js` is linked as a --js-library (sorted; unused functions cost nothing).
//   Convention: a crate that needs browser glue puts it in `crates/<crate>/js/<name>.js`.
// - `-lidbfs.js` (gv_persist saves) and `-lnodefs.js` (node runs mount the host working dir via
//   gv_platform::web::mount_host_cwd, so `node gravivarg.js --mode=nogpu` reads packages/ like
//   the native binary). `for_node_tests` is kept for test-only flags.
// ALLOW_MEMORY_GROWTH / STACK_SIZE come from .cargo/config.toml for every wasm artifact.
#[allow(dead_code)]
fn gv_web_link_args(workspace_root: &std::path::Path, for_node_tests: bool) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-sMIN_WEBGL_VERSION=2".into(),
        "-sMAX_WEBGL_VERSION=2".into(),
        "-sDEFAULT_LIBRARY_FUNCS_TO_INCLUDE=$withStackSave,$stringToUTF8OnStack,$findCanvasEventTarget".into(),
        "-lidbfs.js".into(),
        "-lnodefs.js".into(),
    ];
    let _ = for_node_tests;
    let mut libs = Vec::new();
    if let Ok(crates) = std::fs::read_dir(workspace_root.join("crates")) {
        for c in crates.flatten() {
            let js_dir = c.path().join("js");
            if let Ok(files) = std::fs::read_dir(&js_dir) {
                println!("cargo:rerun-if-changed={}", js_dir.display());
                for f in files.flatten() {
                    let p = f.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("js") {
                        libs.push(p);
                    }
                }
            }
        }
    }
    libs.sort();
    for p in libs {
        println!("cargo:rerun-if-changed={}", p.display());
        args.push(format!("--js-library={}", p.display()));
    }
    args
}
