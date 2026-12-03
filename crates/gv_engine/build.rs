// Link arguments for wasm test binaries of this crate (`cargo wtest -p gv_engine`): they link
// sokol + every crate's JS library, and `cargo:rustc-link-arg` from dependencies' build scripts
// does not propagate. Shared list: crates/gv_platform/web_link_args.rs.
include!("../gv_platform/web_link_args.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../gv_platform/web_link_args.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("emscripten") {
        let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
        for a in gv_web_link_args(&root, true) {
            println!("cargo:rustc-link-arg={a}");
        }
    }
}
