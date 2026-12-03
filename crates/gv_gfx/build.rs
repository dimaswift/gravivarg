//! Compiles `shaders/*.glsl` with the pinned sokol-shdc into `$OUT_DIR/<stem>.rs`
//! (Metal macOS + GLSL 300 es + WGSL), stripping the inner `#![...]` attributes so the files
//! can be `include!`d.
//!
//! Tool lookup: `$SOKOL_SHDC`, else `<workspace>/tools/bin/sokol-shdc` (installed by
//! `cargo xtask bootstrap`).
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let workspace = manifest.join("../..");
    println!("cargo:rerun-if-env-changed=SOKOL_SHDC");

    // sokol's own `-sUSE_WEBGL2` link arg does not reach binaries of this crate (tests,
    // examples), so repeat it here for emscripten.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("emscripten") {
        for a in ["-sUSE_WEBGL2=1", "-sMIN_WEBGL_VERSION=2", "-sMAX_WEBGL_VERSION=2"] {
            println!("cargo:rustc-link-arg={a}");
        }
    }

    let shdc = match env::var_os("SOKOL_SHDC") {
        Some(p) => PathBuf::from(p),
        None => workspace.join("tools/bin/sokol-shdc"),
    };
    println!("cargo:rerun-if-changed={}", shdc.display());
    if !shdc.is_file() {
        panic!(
            "\n\ngv_gfx: sokol-shdc not found at {}.\nRun `cargo xtask bootstrap` (installs the pinned shader compiler into tools/bin), \
             or set SOKOL_SHDC=/path/to/sokol-shdc.\n\n",
            shdc.display()
        );
    }

    let shader_dir = manifest.join("shaders");
    println!("cargo:rerun-if-changed={}", shader_dir.display());
    let mut entries: Vec<PathBuf> = fs::read_dir(&shader_dir)
        .unwrap_or_else(|e| panic!("gv_gfx: cannot read {}: {e}", shader_dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.extension().and_then(|e| e.to_str()) != Some("glsl") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let raw = out_dir.join(format!("{stem}.raw.rs"));
        let output = Command::new(&shdc)
            .arg("-i")
            .arg(&path)
            .arg("-o")
            .arg(&raw)
            .arg("-l")
            .arg("metal_macos:glsl300es:wgsl")
            .arg("-f")
            .arg("sokol_rust")
            .arg("--no-log-cmdline")
            .output()
            .unwrap_or_else(|e| panic!("gv_gfx: failed to run sokol-shdc at {}: {e}", shdc.display()));
        if !output.status.success() {
            panic!(
                "gv_gfx: sokol-shdc failed for {}:\n{}{}",
                path.display(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let src = fs::read_to_string(&raw).unwrap();
        let cleaned: String = src.lines().filter(|l| !l.trim_start().starts_with("#![")).collect::<Vec<_>>().join("\n");
        fs::write(out_dir.join(format!("{stem}.rs")), cleaned).unwrap();
    }
}
