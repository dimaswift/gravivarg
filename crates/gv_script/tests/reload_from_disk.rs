//! `script.reload` re-reads script files edited on disk, also with file watching (hot reload)
//! off as in release native and every wasm/node engine (gap1-12). Native and `cargo wtest`.
mod common;
use common::*;
use gv_assets::{Assets, AssetsConfig, AssetsPlugin};
use gv_core::{App, json};
use gv_script::ScriptPlugin;

/// A fresh package folder `game` (per test and target) and an app mounting it, hot reload off.
fn disk_app(test: &str) -> (App, std::path::PathBuf) {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_script").join(target).join(test);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("game")).unwrap();
    std::fs::write(root.join("game/package.toml"), "[package]\nid = \"game\"\nversion = \"1.0.0\"\n").unwrap();
    let mut app = App::new();
    let cfg = AssetsConfig { hot_reload: false, ..AssetsConfig::default() };
    app.world.insert_runtime(Assets::with_backend(vec![root.clone()], gv_assets::io::default_backend(), cfg));
    app.add_plugin(AssetsPlugin { roots: vec![] });
    app.add_plugin(ScriptPlugin::default());
    (app, root)
}

#[test]
fn script_reload_reads_the_edited_file_with_hot_reload_off() {
    let (mut app, root) = disk_app("reload_from_disk");
    let file = root.join("game/fixme.lua");
    std::fs::write(&file, "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end end").unwrap();
    app.call("assets.request", json!({"path": "game:/fixme.lua", "wait": true})).unwrap();
    let e = spawn(&mut app, "game:/fixme.lua", json!({}));
    app.step(2);
    assert_eq!(errors(&mut app).last().unwrap()["kind"], json!("syntax"));
    assert!(vars(&app, e).get("n").is_none());

    // The agent fixes the file on disk (each edit has a different size: the stamp changes even
    // with coarse mtimes).
    std::fs::write(&file, "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end").unwrap();
    let r = app.call("script.reload", json!({"src": "game:/fixme.lua"})).unwrap();
    assert_eq!(r["reloaded"], json!(["game:/fixme.lua"]), "{r:#}");
    assert_eq!(r["files_reread"], json!(true), "{r}");
    app.step(3);
    assert_eq!(vars(&app, e)["n"], json!(3));

    // A working script edited again: the new code runs from the next tick.
    std::fs::write(&file, "function on_tick(self) self.vars.n = (self.vars.n or 0) + 10 end").unwrap();
    app.call("script.reload", json!({"src": "game:/fixme.lua"})).unwrap();
    app.step(1);
    assert_eq!(vars(&app, e)["n"], json!(13));

    // Broken again: the reply carries the syntax error, the entity is disabled with it right
    // away; the fix re-enables it.
    std::fs::write(&file, "function on_tick(self) self.vars.n = end").unwrap();
    let r = app.call("script.reload", json!({"src": "game:/fixme.lua"})).unwrap();
    assert_eq!(r["errors"][0]["kind"], json!("syntax"), "{r}");
    assert_eq!(r["errors"][0]["entities"], json!([e]), "{r}");
    let s = script(&app, e);
    assert!(!s.enabled && s.error.as_deref().is_some_and(|m| m.contains("fixme.lua")), "{s:?}");
    std::fs::write(&file, "function on_tick(self) self.vars.n = (self.vars.n or 0) + 100 end").unwrap();
    let r = app.call("script.reload", json!({"src": "game:/fixme.lua"})).unwrap();
    assert_eq!(r["errors"], json!([]), "{r}");
    assert_eq!(r["reloaded"], json!(["game:/fixme.lua"]));
    app.step(1);
    assert_eq!(vars(&app, e)["n"], json!(113));
}

#[test]
fn a_missing_script_names_its_entities_and_reload_picks_up_the_created_file() {
    let (mut app, root) = disk_app("created_later");
    let a = spawn(&mut app, "game:/later.lua", json!({}));
    let b = spawn(&mut app, "game:/later.lua", json!({}));
    app.step(2);

    // The load error is attributed to every entity running the source.
    for e in [a, b] {
        let s = script(&app, e);
        assert!(!s.enabled && s.error.as_deref().is_some_and(|m| m.contains("cannot load")), "{s:?}");
    }
    let errs = errors(&mut app);
    let err = errs.iter().find(|x| x["src"] == "game:/later.lua").expect("load error recorded").clone();
    assert_eq!(err["kind"], json!("load"), "{err}");
    assert_eq!(err["entities"], json!([a, b]), "{err}");
    let hint = err["hint"].as_str().unwrap();
    assert!(hint.contains("2 entities") && hint.contains(&a.to_string()), "{hint}");
    let only_b = app.call("script.errors", json!({"entity": b})).unwrap();
    assert!(only_b["errors"].as_array().unwrap().iter().any(|x| x["seq"] == err["seq"]), "{only_b}");
    let list = app.call("script.list", json!({})).unwrap();
    let info = list["scripts"].as_array().unwrap().iter().find(|s| s["src"] == "game:/later.lua").unwrap().clone();
    assert_eq!(info["status"], json!("error"), "{info}");
    assert_eq!(info["entities"], json!(2), "{info}");

    // The agent creates the file: script.reload loads it, compiles and re-enables both.
    std::fs::write(root.join("game/later.lua"), "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end").unwrap();
    let r = app.call("script.reload", json!({"src": "game:/later.lua"})).unwrap();
    assert_eq!(r["reloaded"], json!(["game:/later.lua"]), "{r:#}");
    app.step(2);
    for e in [a, b] {
        let s = script(&app, e);
        assert!(s.enabled && s.error.is_none(), "{s:?}");
        assert_eq!(vars(&app, e)["n"], json!(2));
    }
}
