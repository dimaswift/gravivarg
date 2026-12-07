//! Compiles the vendored Dear ImGui (`third_party/imgui`, unmodified) and this crate's shim
//! (`cpp/gv_imgui.cpp`, a flat C API) into one static library, natively and for
//! `wasm32-unknown-emscripten` (the `cc` crate picks `em++` there; `.cargo/config.toml` adds
//! `-fwasm-exceptions` to match Rust's emscripten target).
use std::{env, path::PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let imgui = manifest.join("../../third_party/imgui");
    let cpp = manifest.join("cpp");
    let sources = [
        imgui.join("imgui.cpp"),
        imgui.join("imgui_draw.cpp"),
        imgui.join("imgui_tables.cpp"),
        imgui.join("imgui_widgets.cpp"),
        cpp.join("gv_imgui.cpp"),
    ];
    for f in &sources {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    for h in ["imgui.h", "imgui_internal.h", "imconfig.h", "imstb_rectpack.h", "imstb_textedit.h", "imstb_truetype.h"] {
        println!("cargo:rerun-if-changed={}", imgui.join(h).display());
    }
    println!("cargo:rerun-if-changed={}", cpp.join("gv_imconfig.h").display());

    let mut b = cc::Build::new();
    b.cpp(true)
        .std("c++17")
        .include(&imgui)
        .include(&cpp)
        .define("IMGUI_USER_CONFIG", "\"gv_imconfig.h\"")
        .flag_if_supported("-fno-exceptions")
        .flag_if_supported("-fno-rtti")
        .flag_if_supported("-fno-threadsafe-statics")
        .warnings(false)
        .files(&sources);
    // Vendored code nobody steps through: at -O0 a frame of UI costs several times more.
    if env::var("OPT_LEVEL").as_deref() == Ok("0") {
        b.opt_level(2);
    }
    b.compile("gv_imgui");
}
