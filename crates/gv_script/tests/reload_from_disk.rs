//! `script.reload` re-reads script files edited on disk, also with file watching (hot reload)
//! off as in release native and every wasm/node engine (gap1-12). Native and `cargo wtest`.
mod common;
use common::*;
use gv_assets::{Assets, AssetsConfig, AssetsPlugin};
use gv_core::{App, json};
use gv_script::ScriptPlugin;

#[test]
fn script_reload_reads_the_edited_file_with_hot_reload_off() {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_script").join(target).join("reload_from_disk");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("game")).unwrap();
    std::fs::write(root.join("game/package.toml"), "[package]\nid = \"game\"\nversion = \"1.0.0\"\n").unwrap();
    std::fs::write(root.join("game/fixme.lua"), "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end end").unwrap();

    let mut app = App::new();
    let cfg = AssetsConfig { hot_reload: false, ..AssetsConfig::default() };
    app.world.insert_runtime(Assets::with_backend(vec![root.clone()], gv_assets::io::default_backend(), cfg));
    app.add_plugin(AssetsPlugin { roots: vec![] });
    app.add_plugin(ScriptPlugin::default());
    app.call("assets.request", json!({"path": "game:/fixme.lua", "wait": true})).unwrap();
    let e = spawn(&mut app, "game:/fixme.lua", json!({}));
    app.step(2);
    assert_eq!(errors(&mut app).last().unwrap()["kind"], json!("syntax"));
    assert!(vars(&app, e).get("n").is_none());

    // The agent fixes the file on disk (different size: the stamp changes even with coarse mtimes).
    std::fs::write(root.join("game/fixme.lua"), "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end").unwrap();
    let r = app.call("script.reload", json!({"src": "game:/fixme.lua"})).unwrap();
    assert_eq!(r["reloaded"], json!(["game:/fixme.lua"]), "{r:#}");
    app.step(3);
    assert_eq!(vars(&app, e)["n"], json!(3));
}
