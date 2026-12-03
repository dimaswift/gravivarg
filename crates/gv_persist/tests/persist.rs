//! gv_persist integration tests. Run natively (`cargo test -p gv_persist`) and under node
//! (`cargo wtest -p gv_persist`, NODERAWFS): the golden hash must match on both.
use gv_core::{App, Component, JsonSchema, Rng, Stage, Transform2D, codes, json};
use gv_persist::{DirStorage, MemoryStorage, Persist, PersistPlugin, Storage, format};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Spin {
    /// rad/s
    rate: f32,
}
impl Component for Spin {
    const NAME: &'static str = "test.Spin";
}

/// Entities that move and spin with a bit of deterministic noise; despawns/respawns exercise the
/// allocator so restore must bring back free lists too.
fn demo_app(storage: Box<dyn Storage>, plugin: PersistPlugin) -> App {
    let mut app = App::new();
    app.world.register::<Spin>("test spin");
    app.world.insert_runtime(Persist::new(storage));
    app.add_plugin(plugin);
    app.add_system(Stage::Tick, "test.spin", 100, |app| {
        let dt = app.world.resource::<gv_core::Time>().dt;
        let mut rng = app.world.resource_mut::<Rng>();
        let spin = app.world.store::<Spin>();
        let mut tr = app.world.store_mut::<Transform2D>();
        for (e, s) in spin.iter() {
            if let Some(t) = tr.get_mut(e) {
                t.rot += s.rate * dt;
                t.pos[0] += rng.range_f32(-1e-3, 1e-3);
            }
        }
        drop((spin, tr, rng));
        let tick = app.world.tick;
        if tick % 7 == 3 {
            let victims: Vec<_> = app.world.entities().filter(|e| e.index % 5 == (tick % 5) as u32).take(1).collect();
            for v in victims {
                app.world.despawn(v);
            }
            let e = app.world.spawn_named(&format!("spawned{tick}"));
            app.world.insert(e, Transform2D { pos: [tick as f32 * 0.1, 0.0], rot: 0.0 });
            app.world.insert(e, Spin { rate: 0.5 });
        }
    });
    app.seed(7);
    for i in 0..20 {
        let e = app.world.spawn_named(&format!("e{i}"));
        app.world.insert(e, Transform2D { pos: [i as f32, 0.5 * i as f32], rot: 0.0 });
        if i % 2 == 0 {
            app.world.insert(e, Spin { rate: 0.1 * i as f32 });
        }
    }
    app
}

fn mem_app() -> (App, MemoryStorage) {
    let m = MemoryStorage::new();
    (demo_app(Box::new(m.clone()), PersistPlugin::default()), m)
}

fn tmp_dir(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_persist").join(target).join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run `n` ticks, each followed by the Frame stage (where queued saves and autosaves run).
fn frames(app: &mut App, n: u32) {
    for _ in 0..n {
        app.tick();
        app.run_stage(Stage::Frame);
    }
}

#[test]
fn save_load_roundtrip_is_exact() {
    let (mut app, storage) = mem_app();
    app.step(30);
    let h30 = app.state_hash_hex();
    let r = app.call("save.write", json!({"name": "slot1", "label": "tick thirty"})).unwrap();
    assert_eq!(r["tick"], 30);
    assert_eq!(r["state_hash"], h30);
    assert_eq!(r["kind"], "manual");
    app.step(40);
    let h70 = app.state_hash_hex();

    let r = app.call("save.load", json!({"name": "slot1"})).unwrap();
    assert_eq!(r["tick"], 30);
    assert_eq!(r["label"], "tick thirty");
    assert_eq!(r["warnings"], json!([]), "{r:#}");
    assert_eq!(app.state_hash_hex(), h30);
    assert_eq!(app.world.tick, 30);
    app.step(40);
    assert_eq!(app.state_hash_hex(), h70, "restore + same inputs = identical continuation");

    // Another app sharing the storage (a new session) loads the same state.
    let mut other = demo_app(Box::new(storage.clone()), PersistPlugin::default());
    other.call("save.load", json!({"name": "slot1"})).unwrap();
    assert_eq!(other.state_hash_hex(), h30);
}

#[test]
fn list_info_delete_and_errors() {
    let (mut app, mut storage) = mem_app();
    app.step(5);
    app.call("save.write", json!({"name": "alpha"})).unwrap();
    app.step(5);
    let png = b"\x89PNG\r\n\x1a\n-not-really-an-image-".to_vec();
    app.call("save.write", json!({"name": "beta", "label": "with thumb", "thumbnail": format::base64_encode(&png)})).unwrap();
    let l = app.call("save.list", json!({})).unwrap();
    assert_eq!(l["storage"], "memory");
    let saves = l["saves"].as_array().unwrap();
    let names: Vec<&str> = saves.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"alpha") && names.contains(&"beta"));
    let beta = saves.iter().find(|s| s["name"] == "beta").unwrap();
    assert_eq!(beta["header"]["tick"], 10);
    assert_eq!(beta["header"]["label"], "with thumb");
    assert_eq!(beta["header"]["engine_version"], gv_core::ENGINE_VERSION);
    assert_eq!(beta["thumbnail_bytes"], png.len());
    assert_eq!(beta["header"]["entities"], app.world.entity_count());

    let i = app.call("save.info", json!({"name": "beta", "thumbnail": true})).unwrap();
    assert_eq!(format::base64_decode(i["thumbnail_png_base64"].as_str().unwrap()).unwrap(), png);
    let i = app.call("save.info", json!({"name": "alpha"})).unwrap();
    assert!(i.get("thumbnail_png_base64").is_none());

    // Errors are structured and actionable.
    let e = app.call("save.load", json!({"name": "alpah"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "alpha"), "{e:?}");
    assert!(e.data["hint"].is_string());
    for bad in ["", "../x", "a b", &"x".repeat(65)] {
        let e = app.call("save.write", json!({"name": bad})).unwrap_err();
        assert_eq!(e.code, codes::INVALID_PARAMS, "{bad:?}");
        assert!(e.data["hint"].is_string());
    }
    let e = app.call("save.write", json!({"name": "autosave"})).unwrap_err();
    assert!(e.message.contains("reserved"), "{e:?}");
    let e = app.call("save.write", json!({"name": "x", "thumbnail": "aGVsbG8="})).unwrap_err();
    assert!(e.message.contains("PNG"), "{e:?}");
    let e = app.call("save.write", json!({"name": "x", "lable": "typo"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "deny_unknown_fields");

    // A corrupt file is listed with an error and refuses to load; the world is untouched.
    storage.write("saves/broken.gvsave", b"GVSAVE\x01\x00garbage").unwrap();
    let mut good = storage.read("saves/alpha.gvsave").unwrap().unwrap();
    let n = good.len();
    good[n - 1] ^= 0xff;
    storage.write("saves/flipped.gvsave", &good).unwrap();
    let l = app.call("save.list", json!({})).unwrap();
    let broken = l["saves"].as_array().unwrap().iter().find(|s| s["name"] == "broken").unwrap();
    assert!(broken["error"].is_string(), "{broken:#}");
    let before = app.state_hash_hex();
    for name in ["broken", "flipped"] {
        let e = app.call("save.load", json!({"name": name})).unwrap_err();
        assert_eq!(e.code, codes::INVALID_PARAMS, "{e:?}");
        assert!(e.data["hint"].is_string());
        assert_eq!(app.state_hash_hex(), before);
    }

    let r = app.call("save.delete", json!({"name": "alpha"})).unwrap();
    assert_eq!(r["deleted"], true);
    let e = app.call("save.delete", json!({"name": "alpha"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    let e = app.call("save.info", json!({"name": "alpha"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
}

#[test]
fn dir_backend_persists_across_sessions() {
    let dir = tmp_dir("dir_backend");
    let plugin = || PersistPlugin { data_dir: Some(dir.clone()), ..PersistPlugin::default() };
    let mut app = App::new();
    app.world.register::<Spin>("test spin");
    app.add_plugin(plugin());
    let e = app.world.spawn_named("hero");
    app.world.insert(e, Transform2D { pos: [1.0, 2.0], rot: 0.3 });
    app.step(3);
    let h = app.state_hash_hex();
    let r = app.call("save.write", json!({"name": "slot1"})).unwrap();
    assert!(r["location"].as_str().unwrap().ends_with("saves/slot1.gvsave"), "{r:#}");
    app.call("settings.set", json!({"key": "audio.master_volume", "value": 0.25})).unwrap();

    let file = dir.join("saves/slot1.gvsave");
    let bytes = std::fs::read(&file).unwrap();
    assert!(bytes.starts_with(b"GVSAVE"));
    let leftovers: Vec<_> =
        std::fs::read_dir(dir.join("saves")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(leftovers, ["slot1.gvsave"], "atomic write leaves no temp files");
    assert!(std::fs::read_to_string(dir.join("settings.json")).unwrap().contains("master_volume"));

    // New session, same directory.
    let mut app2 = App::new();
    app2.world.register::<Spin>("test spin");
    app2.add_plugin(plugin());
    let l = app2.call("save.list", json!({})).unwrap();
    assert_eq!(l["storage"], if cfg!(target_os = "emscripten") { "idbfs" } else { "dir" });
    assert_eq!(l["saves"][0]["name"], "slot1");
    app2.call("save.load", json!({"name": "slot1"})).unwrap();
    assert_eq!(app2.state_hash_hex(), h);
    assert_eq!(app2.call("settings.get", json!({"key": "audio.master_volume"})).unwrap()["value"], 0.25);
    assert_eq!(DirStorage::new(&dir).list("saves").unwrap().len(), 1);
}

#[test]
fn saves_inside_ticks_are_queued_and_loads_refused() {
    let (mut app, _) = mem_app();
    let results: Rc<RefCell<Vec<Result<Value, gv_core::ApiError>>>> = Rc::default();
    let out = results.clone();
    app.add_system(Stage::Tick, "test.saver", 200, move |app| {
        if app.world.tick == 4 {
            out.borrow_mut().push(app.call("save.write", json!({"name": "from_tick", "label": "scripted"})));
            out.borrow_mut().push(app.call("save.load", json!({"name": "from_tick"})));
            out.borrow_mut().push(app.call("save.list", json!({})));
        }
    });
    frames(&mut app, 4);
    assert!(app.call("save.info", json!({"name": "from_tick"})).is_err(), "not written yet");
    frames(&mut app, 1); // tick 4 runs the system, then the Frame stage writes the save
    let r = results.borrow();
    assert_eq!(r[0].as_ref().unwrap()["queued"], true);
    let e = r[1].as_ref().unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE);
    assert!(e.data["hint"].is_string());
    assert_eq!(r[2].as_ref().unwrap()["queued"], json!(["from_tick"]));
    drop(r);
    let h = app.state_hash_hex();
    let i = app.call("save.info", json!({"name": "from_tick"})).unwrap();
    assert_eq!(i["header"]["tick"], 5, "snapshot taken after the tick completed");
    assert_eq!(i["header"]["state_hash"], h);
    assert_eq!(i["header"]["label"], "scripted");
}

#[test]
fn autosave_rotation() {
    let m = MemoryStorage::new();
    let mut app = demo_app(Box::new(m.clone()), PersistPlugin { autosave_every_ticks: 10, autosave_keep: 3, ..PersistPlugin::default() });
    frames(&mut app, 45);
    let tick_of =
        |app: &mut App, name: &str| app.call("save.info", json!({"name": name})).map(|i| i["header"]["tick"].as_u64().unwrap()).ok();
    assert_eq!(tick_of(&mut app, "autosave"), Some(40));
    assert_eq!(tick_of(&mut app, "autosave-1"), Some(30));
    assert_eq!(tick_of(&mut app, "autosave-2"), Some(20));
    assert_eq!(tick_of(&mut app, "autosave-3"), None, "keep = 3");
    let i = app.call("save.info", json!({"name": "autosave"})).unwrap();
    assert_eq!(i["header"]["kind"], "autosave");

    let r = app.call("save.autosave", json!({"now": true})).unwrap();
    assert_eq!(r["written"]["tick"], 45);
    assert_eq!(tick_of(&mut app, "autosave-1"), Some(40));
    assert_eq!(tick_of(&mut app, "autosave-2"), Some(30));

    let r = app.call("save.autosave", json!({"every_ticks": 0, "keep": 2})).unwrap();
    assert_eq!(r["autosave"]["every_ticks"], 0);
    frames(&mut app, 30);
    assert_eq!(tick_of(&mut app, "autosave"), Some(45), "autosave off");
    let e = app.call("save.autosave", json!({"keep": 0})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert_eq!(app.call("save.list", json!({})).unwrap()["stats"]["autosaves"], 5);
}

/// A package root with `core` and an optional mod `modx`.
fn packages(root: &Path, core_version: &str) {
    for (id, v, extra) in [("core", core_version, ""), ("modx", "1.0.0", "[dependencies]\ncore = \"*\"\n")] {
        let d = root.join(id);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("package.toml"), format!("[package]\nid = \"{id}\"\nversion = \"{v}\"\n{extra}")).unwrap();
    }
}

fn modded_app(root: &Path, modx: bool, storage: &MemoryStorage) -> App {
    let mut app = App::new();
    let cfg = gv_assets::AssetsConfig { hot_reload: false, packages: [("modx".to_string(), modx)].into(), ..Default::default() };
    app.world.insert_runtime(gv_assets::Assets::with_backend(vec![root.to_path_buf()], gv_assets::io::default_backend(), cfg));
    app.add_plugin(gv_assets::AssetsPlugin { roots: vec![] });
    app.world.insert_runtime(Persist::new(Box::new(storage.clone())));
    app.add_plugin(PersistPlugin::default());
    if modx {
        // what the mod's script would do: declare its component
        app.world.register_dynamic("modx.Fuel", "litres of fuel", json!({"type": "object"})).unwrap();
    }
    app
}

#[test]
fn missing_and_mismatched_packages_warn_and_keep_orphans() {
    let root = tmp_dir("mods");
    packages(&root, "1.0.0");
    let storage = MemoryStorage::new();
    let mut a = modded_app(&root, true, &storage);
    let car = a.world.spawn_named("car");
    a.world.insert(car, Transform2D { pos: [3.0, 0.0], rot: 0.0 });
    a.world.set_json(car, "modx.Fuel", json!({"litres": 42.5})).unwrap();
    let r = a.call("save.write", json!({"name": "modded"})).unwrap();
    assert_eq!(r["packages"], json!([{"id": "core", "version": "1.0.0"}, {"id": "modx", "version": "1.0.0"}]));

    // Without the mod: loads, warns, keeps the mod's column as an orphan.
    let mut b = modded_app(&root, false, &storage);
    let r = b.call("save.load", json!({"name": "modded"})).unwrap();
    assert_eq!(r["missing_packages"], json!([{"id": "modx", "version": "1.0.0"}]), "{r:#}");
    assert_eq!(r["orphans"], json!(["modx.Fuel"]));
    let w = r["warnings"][0].as_str().unwrap();
    assert!(w.contains("modx") && w.contains("orphan") && w.contains("assets.enable_package"), "{w}");
    let car_b = b.world.find_by_name("car")[0];
    assert!(b.world.get::<Transform2D>(car_b).is_some());
    b.step(3);
    b.call("save.write", json!({"name": "modded2"})).unwrap();

    // Mod back: the orphaned data survived a load/save cycle without the mod.
    let mut c = modded_app(&root, true, &storage);
    let r = c.call("save.load", json!({"name": "modded2"})).unwrap();
    assert_eq!(r["added_packages"], json!([{"id": "modx", "version": "1.0.0"}]), "{r:#}");
    assert_eq!(r["orphans"], json!([]));
    let car_c = c.world.find_by_name("car")[0];
    assert_eq!(c.world.get_json(car_c, "modx.Fuel").unwrap(), json!({"litres": 42.5}));

    // Version mismatch.
    let root2 = tmp_dir("mods_v2");
    packages(&root2, "2.0.0");
    let mut d = modded_app(&root2, true, &storage);
    let r = d.call("save.load", json!({"name": "modded"})).unwrap();
    assert_eq!(r["version_mismatches"], json!([["core", "1.0.0", "2.0.0"]]), "{r:#}");
    assert!(r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("v1.0.0 when saved")));
}

#[test]
fn settings_get_set() {
    let (mut app, mut storage) = mem_app();
    let r = app.call("settings.get", json!({})).unwrap();
    assert_eq!(r["value"], json!({}));
    app.call("settings.set", json!({"key": "audio.master_volume", "value": 0.8})).unwrap();
    app.call("settings.set", json!({"key": "graphics.vsync", "value": true})).unwrap();
    let r = app.call("settings.set", json!({"key": "audio.master_volume", "value": 0.5})).unwrap();
    assert_eq!(r["previous"], 0.8);
    assert_eq!(app.call("settings.get", json!({"key": "audio.master_volume"})).unwrap()["value"], 0.5);
    let r = app.call("settings.get", json!({"key": "audio.nope"})).unwrap();
    assert_eq!(r["exists"], false);
    app.call("settings.set", json!({"key": "graphics.vsync", "value": null})).unwrap();
    let all = app.call("settings.get", json!({})).unwrap()["value"].clone();
    assert_eq!(all, json!({"audio": {"master_volume": 0.5}, "graphics": {}}));
    let stored: Value = serde_json::from_slice(&storage.read("settings.json").unwrap().unwrap()).unwrap();
    assert_eq!(stored, all, "persisted");
    let e = app.call("settings.set", json!({"key": "audio..x", "value": 1})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["hint"].is_string());
    let e = app.call("settings.set", json!({"key": "a"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "value is required");
    // settings are not simulation state
    let h = app.state_hash_hex();
    app.call("settings.set", json!({"key": "x", "value": 1})).unwrap();
    assert_eq!(app.state_hash_hex(), h);

    // A corrupt settings file is set aside, not fatal.
    storage.write("settings.json", b"{not json").unwrap();
    let mut app2 = demo_app(Box::new(storage.clone()), PersistPlugin::default());
    assert_eq!(app2.call("settings.get", json!({})).unwrap()["value"], json!({}));
    assert_eq!(storage.read("settings.json.bad").unwrap().unwrap(), b"{not json");
}

/// Golden: save at tick 60, run on, load, run 30 more. Same value natively and in wasm.
#[test]
fn golden_save_restore_hash_matches_across_platforms() {
    let run = || {
        let (mut app, _) = mem_app();
        app.step(60);
        app.call("save.write", json!({"name": "g"})).unwrap();
        app.step(25);
        app.call("save.load", json!({"name": "g"})).unwrap();
        app.step(30);
        app.state_hash_hex()
    };
    let h = run();
    eprintln!("golden persist hash = {h}");
    assert_eq!(h, GOLDEN, "state hash changed: determinism broken or the demo changed");
    assert_eq!(run(), h);
}
const GOLDEN: &str = "f39d211660c0acfe";

/// The browser backend's code path under node: IDBFS is skipped (NODERAWFS host dir), the
/// readiness protocol and flushes still run.
#[cfg(target_os = "emscripten")]
#[test]
fn idbfs_storage_under_node() {
    let dir = tmp_dir("idbfs");
    let mut s = gv_persist::default_storage(Some(dir.clone()));
    assert_eq!(s.name(), "idbfs");
    assert!(s.ready());
    s.write("saves/a.gvsave", b"x").unwrap();
    s.flush().unwrap();
    assert!(s.take_warnings().is_empty());
    assert_eq!(s.list("saves").unwrap().len(), 1);
    assert_eq!(std::fs::read(dir.join("saves/a.gvsave")).unwrap(), b"x", "host file via NODERAWFS");
}
