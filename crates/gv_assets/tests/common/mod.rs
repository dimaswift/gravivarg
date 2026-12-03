//! Shared helpers for gv_assets integration tests (native and `cargo wtest`, where NODERAWFS
//! makes std::fs see the host file system).
#![allow(dead_code)]
use gv_assets::{Assets, AssetsConfig, AssetsPlugin, io::IoBackend};
use gv_core::App;
use std::path::{Path, PathBuf};

/// Fresh, empty directory under the cargo target tmp dir (unique per test name).
pub fn tmp_dir(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_assets").join(target).join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn write(dir: &Path, rel: &str, bytes: impl AsRef<[u8]>) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// `<root>/<id>/package.toml` with `[package]` id/version plus `extra` TOML appended.
pub fn package(root: &Path, id: &str, version: &str, extra: &str) -> PathBuf {
    let dir = root.join(id);
    write(&dir, "package.toml", format!("[package]\nid = \"{id}\"\nversion = \"{version}\"\n{extra}"));
    dir
}

/// The repository's `packages/` folder (core + test_mod).
pub fn repo_packages() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages"))
}

/// Recursively copy a directory (to get a writable copy of the repo packages).
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

pub fn config() -> AssetsConfig {
    AssetsConfig { hot_reload: false, ..AssetsConfig::default() }
}

/// App with the assets plugin over `roots` (default backend; hot reload off: tests drive it).
pub fn app_with(roots: Vec<PathBuf>) -> App {
    app_with_assets(Assets::with_backend(roots, gv_assets::io::default_backend(), config()))
}

pub fn app_with_backend(roots: Vec<PathBuf>, io: Box<dyn IoBackend>) -> App {
    app_with_assets(Assets::with_backend(roots, io, config()))
}

pub fn app_with_assets(a: Assets) -> App {
    let mut app = App::new();
    app.world.insert_runtime(a);
    app.add_plugin(AssetsPlugin { roots: vec![] });
    app
}

/// Pump the assets plugin until the loading gate opens (bounded).
pub fn settle(app: &mut App) {
    for _ in 0..10_000 {
        gv_assets::pump(app);
        if gv_assets::sim_pending(app) == 0 && app.world.runtime::<Assets>().unwrap().is_idle() {
            return;
        }
        #[cfg(not(target_os = "emscripten"))]
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    panic!("assets did not settle");
}

pub fn read_str(app: &App, path: &str) -> String {
    let mut a = app.world.runtime_mut::<Assets>().unwrap();
    let id = a.load_now(path).unwrap_or_else(|e| panic!("load {path}: {e}"));
    String::from_utf8(a.bytes(id).unwrap().to_vec()).unwrap()
}
