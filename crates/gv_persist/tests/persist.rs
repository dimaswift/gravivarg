//! gv_persist integration tests. Run natively (`cargo test -p gv_persist`) and under node
//! (`cargo wtest -p gv_persist`, NODERAWFS): the golden hash must match on both.
use gv_core::{App, Component, JsonSchema, Rng, Stage, Transform2D, codes, json};
use gv_persist::{DirStorage, MemoryStorage, Persist, PersistPlugin, Storage, StorageError, StoredFile, format};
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
    for reserved in ["autosave", "AutoSave-1"] {
        let e = app.call("save.write", json!({"name": reserved})).unwrap_err();
        assert!(e.message.contains("reserved"), "{e:?}");
    }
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

    // Rename: the save keeps its content under the new name; taken and reserved names refused.
    let h = app.call("save.info", json!({"name": "beta"})).unwrap()["header"]["state_hash"].clone();
    let r = app.call("save.rename", json!({"name": "beta", "to": "gamma"})).unwrap();
    assert_eq!(r["renamed"], true);
    assert_eq!(app.call("save.info", json!({"name": "gamma"})).unwrap()["header"]["state_hash"], h);
    assert_eq!(app.call("save.info", json!({"name": "beta"})).unwrap_err().code, codes::NOT_FOUND);
    let e = app.call("save.rename", json!({"name": "gamma", "to": "ALPHA"})).unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE, "{e:?}");
    assert_eq!(e.data["taken"], "alpha");
    let e = app.call("save.rename", json!({"name": "gamma", "to": "autosave-9"})).unwrap_err();
    assert!(e.message.contains("reserved"), "{e:?}");
    let e = app.call("save.rename", json!({"name": "gama", "to": "delta"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "gamma"), "{e:?}");
    assert_eq!(app.call("save.rename", json!({"name": "gamma", "to": "a b"})).unwrap_err().code, codes::INVALID_PARAMS);
    app.call("save.rename", json!({"name": "gamma", "to": "Gamma"})).unwrap();
    assert!(app.call("save.info", json!({"name": "Gamma"})).is_ok(), "a change of letter case alone is a rename");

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
    assert_eq!((r["persistent"].clone(), r["durable"].clone()), (json!(true), json!(true)), "{r:#}");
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
    assert_eq!(l["storage"], "dir", "native, and wasm under node (host disk)");
    assert_eq!(l["persistent"], true);
    assert_eq!(l["flushed"], true);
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
    frames(&mut app, 1); // tick 4 runs the system; the save is written right after that tick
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

/// A save requested inside a tick holds that tick's state even when many ticks run without a
/// Frame stage in between (`sim.step {ticks: N}`, headless batches).
#[test]
fn tick_saves_are_written_at_the_end_of_their_tick() {
    let (mut app, _) = mem_app();
    app.add_system(Stage::Tick, "test.saver", 200, |app| {
        if app.world.tick == 4 {
            app.call("save.write", json!({"name": "q", "label": "checkpoint"})).unwrap();
            app.call("save.autosave", json!({"now": true})).unwrap();
        }
    });
    app.step(5);
    let h5 = app.state_hash_hex();
    app.step(95); // no Frame stage at all
    let i = app.call("save.info", json!({"name": "q"})).unwrap();
    assert_eq!(i["header"]["tick"], 5, "the state right after the requesting tick, not tick 100");
    assert_eq!(i["header"]["state_hash"], h5);
    let a = app.call("save.info", json!({"name": "autosave"})).unwrap();
    assert_eq!(a["header"]["tick"], 5);
    assert_eq!(a["header"]["label"], "autosave at tick 5");
    assert_eq!(app.call("save.list", json!({})).unwrap()["queued"], json!([]));
    // Errors that can be known when asking are returned to the caller inside the tick too.
    let mut app2 = mem_app().0;
    let errs: Rc<RefCell<Vec<gv_core::ApiError>>> = Rc::default();
    let out = errs.clone();
    app2.add_system(Stage::Tick, "test.saver", 200, move |app| {
        if app.world.tick == 1 {
            out.borrow_mut().push(app.call("save.write", json!({"name": "q", "label": "x".repeat(2000)})).unwrap_err());
        }
    });
    app2.step(3);
    assert_eq!(errs.borrow()[0].code, codes::INVALID_PARAMS);
}

/// Labels and thumbnails the reader would refuse are refused by the writer, before the
/// previous save of that name is replaced.
#[test]
fn oversized_labels_and_thumbnails_are_refused() {
    let (mut app, _) = mem_app();
    app.step(3);
    app.call("save.write", json!({"name": "big", "label": "first"})).unwrap();
    let e = app.call("save.write", json!({"name": "big", "label": "x".repeat(format::MAX_LABEL_LEN + 1)})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e:?}");
    assert!(e.data["hint"].is_string());
    app.call("save.write", json!({"name": "ok", "label": "é".repeat(format::MAX_LABEL_LEN)})).unwrap();
    // A renderer-provided thumbnail over the limit is dropped (with a warning), not saved.
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(format::MAX_THUMBNAIL_LEN + 1, 7);
    gv_persist::set_thumbnail(&app, Some(png));
    app.call("save.write", json!({"name": "thumb"})).unwrap();
    assert_eq!(app.call("save.info", json!({"name": "thumb"})).unwrap()["thumbnail_bytes"], 0);
    // The Rust API checks the same limits.
    let mut req = gv_persist::SaveRequest::new("rust");
    req.thumbnail = Some(vec![0x89; 10]);
    assert_eq!(gv_persist::write_save(&mut app, req).unwrap_err().code, codes::INVALID_PARAMS, "not a PNG");
    let req = gv_persist::SaveRequest::new("rust").label(&"x".repeat(format::MAX_LABEL_LEN + 1));
    assert_eq!(gv_persist::write_save(&mut app, req).unwrap_err().code, codes::INVALID_PARAMS);
    // Every save that was written loads.
    for name in ["big", "ok", "thumb"] {
        app.call("save.load", json!({"name": name})).unwrap();
    }
    let r = app.call("save.load", json!({"name": "big"})).unwrap();
    assert_eq!(r["label"], "first", "the good save was not replaced");
}

/// Names that differ only in case are one file on macOS/Windows and two in memory/IndexedDB:
/// every backend refuses the case variant, and loads need the exact name.
#[test]
fn case_variant_save_names_are_refused_on_every_backend() {
    let dir = tmp_dir("case_names");
    let backends: Vec<Box<dyn Storage>> = vec![Box::new(MemoryStorage::new()), Box::new(DirStorage::new(&dir))];
    for storage in backends {
        let mut app = demo_app(storage, PersistPlugin::default());
        app.step(2);
        app.call("save.write", json!({"name": "slot", "label": "first"})).unwrap();
        let e = app.call("save.write", json!({"name": "Slot", "label": "second"})).unwrap_err();
        assert_eq!(e.code, codes::INVALID_PARAMS, "{e:?}");
        assert_eq!(e.data["existing"], "slot");
        assert!(e.data["hint"].as_str().unwrap().contains("\"slot\""), "{e:?}");
        let e = app.call("save.load", json!({"name": "SLOT"})).unwrap_err();
        assert_eq!(e.code, codes::NOT_FOUND, "{e:?}");
        assert_eq!(e.data["similar"], json!(["slot"]));
        let e = app.call("save.delete", json!({"name": "SLOT"})).unwrap_err();
        assert_eq!(e.code, codes::NOT_FOUND, "{e:?}");
        let l = app.call("save.list", json!({})).unwrap();
        assert_eq!(l["saves"].as_array().unwrap().len(), 1);
        assert_eq!(l["saves"][0]["header"]["label"], "first");
        app.call("save.write", json!({"name": "slot", "label": "again"})).unwrap();
    }
}

/// Memory storage whose writes can be made to fail (disk full, quota).
#[derive(Clone)]
struct Flaky {
    inner: MemoryStorage,
    fail: Rc<std::cell::Cell<bool>>,
}
impl Storage for Flaky {
    fn name(&self) -> &'static str {
        "flaky"
    }
    fn location(&self) -> String {
        "flaky".into()
    }
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.read(key)
    }
    fn write(&mut self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
        if self.fail.get() {
            return Err(StorageError::new("disk full", "free some space"));
        }
        self.inner.write(key, bytes)
    }
    fn delete(&mut self, key: &str) -> Result<bool, StorageError> {
        self.inner.delete(key)
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<bool, StorageError> {
        self.inner.rename(from, to)
    }
    fn list(&self, dir: &str) -> Result<Vec<StoredFile>, StorageError> {
        self.inner.list(dir)
    }
}

#[test]
fn failed_autosave_keeps_the_existing_slots() {
    let flaky = Flaky { inner: MemoryStorage::new(), fail: Rc::default() };
    let mut app = demo_app(Box::new(flaky.clone()), PersistPlugin { autosave_keep: 3, ..PersistPlugin::default() });
    for _ in 0..3 {
        app.step(10);
        app.call("save.autosave", json!({"now": true})).unwrap();
    }
    let ticks = |app: &mut App| -> Vec<(String, u64)> {
        let l = app.call("save.list", json!({})).unwrap();
        let mut v: Vec<(String, u64)> = l["saves"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["name"].as_str().unwrap().to_string(), s["header"]["tick"].as_u64().unwrap()))
            .collect();
        v.sort();
        v
    };
    let before = ticks(&mut app);
    assert_eq!(before, [("autosave".into(), 30), ("autosave-1".into(), 20), ("autosave-2".into(), 10)]);
    flaky.fail.set(true);
    app.step(10);
    let e = app.call("save.autosave", json!({"now": true})).unwrap_err();
    assert!(e.message.contains("disk full"), "{e:?}");
    assert_eq!(ticks(&mut app), before, "nothing rotated, nothing lost");
    assert!(flaky.inner.list("saves").unwrap().iter().all(|f| f.key.ends_with(".gvsave")), "no staging leftovers");
    flaky.fail.set(false);
    app.call("save.autosave", json!({"now": true})).unwrap();
    assert_eq!(ticks(&mut app), [("autosave".into(), 40), ("autosave-1".into(), 30), ("autosave-2".into(), 20)]);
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

    // The mod is not in any package root: enabling it cannot work; say how to add the folder.
    let root3 = tmp_dir("mods_core_only");
    packages(&root3, "1.0.0");
    std::fs::remove_dir_all(root3.join("modx")).unwrap();
    let mut e = modded_app(&root3, false, &storage);
    let r = e.call("save.load", json!({"name": "modded"})).unwrap();
    let w = r["warnings"][0].as_str().unwrap();
    assert!(w.contains("not in any package root") && w.contains("--packages") && !w.contains("enable_package"), "{w}");

    // The mod is there but broken: say so instead of suggesting to enable it.
    std::fs::create_dir_all(root3.join("modx")).unwrap();
    std::fs::write(root3.join("modx/package.toml"), "[package\nid = ").unwrap();
    let mut f = modded_app(&root3, true, &storage);
    let r = f.call("save.load", json!({"name": "modded"})).unwrap();
    let w = r["warnings"][0].as_str().unwrap();
    assert!(w.contains("failed to load") && w.contains("assets.packages"), "{w}");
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
const GOLDEN: &str = "49f3e9f348a1142f";

/// The browser backend's code path under node: IDBFS is skipped (NODERAWFS host dir), the
/// readiness protocol, write bookkeeping and flushes still run.
#[cfg(target_os = "emscripten")]
#[test]
fn idbfs_storage_under_node() {
    let dir = tmp_dir("idbfs");
    let mut s = gv_persist::storage::IdbfsStorage::new(&dir);
    assert_eq!(s.name(), "idbfs");
    assert!(s.ready());
    s.write("saves/a.gvsave", b"x").unwrap();
    s.flush().unwrap();
    assert!(s.take_warnings().is_empty());
    assert!(s.flushed());
    assert!(!s.persistent(), "no IndexedDB under node");
    assert_eq!(s.list("saves").unwrap().len(), 1);
    assert_eq!(std::fs::read(dir.join("saves/a.gvsave")).unwrap(), b"x", "host file via NODERAWFS");
}

/// Under node the default storage is the host disk (like the native binary), not an in-memory
/// "/gravivarg" that vanishes at exit.
#[cfg(target_os = "emscripten")]
#[test]
fn default_storage_under_node_is_the_host_disk() {
    let dir = tmp_dir("node_default");
    let mut s = gv_persist::default_storage(Some(dir.clone()));
    assert_eq!(s.name(), "dir");
    assert!(s.persistent() && s.flushed());
    assert!(s.take_warnings().is_empty());
    s.write("saves/a.gvsave", b"y").unwrap();
    assert_eq!(std::fs::read(dir.join("saves/a.gvsave")).unwrap(), b"y");
    assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| e.file_name() != ".gv_host_probe"), "probe removed");
}

/// Asking for the default storage under node creates nothing until something is written: an
/// engine that never saves (every test's) left an empty `.gravivarg/` in the crate it ran in
/// (apps/gravivarg, crates/gv_engine: the probe made the folder to look at it). The folder
/// comes when the first file is written.
#[cfg(target_os = "emscripten")]
#[test]
fn default_storage_under_node_makes_no_folder_until_it_writes() {
    let base = tmp_dir("node_lazy");
    let dir = base.join("data").join("deeper");
    let mut s = gv_persist::default_storage(Some(dir.clone()));
    assert_eq!(s.name(), "dir");
    assert!(s.take_warnings().is_empty(), "the host disk: nothing to warn of");
    assert!(!base.join("data").exists(), "asked for, not written: no folder left behind");
    assert!(std::fs::read_dir(&base).unwrap().next().is_none(), "nothing else either");
    s.write("saves/a.gvsave", b"z").unwrap();
    assert_eq!(std::fs::read(dir.join("saves/a.gvsave")).unwrap(), b"z", "made when it writes");
}

/// gap2-12, gap2-15: a save whose component layout changed is refused naming the column (not a
/// rapier guess) and keeps the current state; unknown resources are kept and reported.
#[test]
fn layout_mismatch_and_orphan_resources_are_reported() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct Extra {
        n: u32,
    }
    impl gv_core::Resource for Extra {
        const NAME: &'static str = "modx.Extra";
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct Heat {
        a: f32,
        b: f32,
    }
    impl Component for Heat {
        const NAME: &'static str = "modx.Heat";
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct HeatV2 {
        b: f32,
        a: f32,
    }
    impl Component for HeatV2 {
        const NAME: &'static str = "modx.Heat";
    }
    let m = MemoryStorage::new();
    let mut a = demo_app(Box::new(m.clone()), PersistPlugin::default());
    a.world.register_resource::<Extra>("extra");
    a.world.resource_mut::<Extra>().n = 3;
    a.world.register::<Heat>("heat");
    let e = a.world.find_by_name("e1")[0];
    a.world.insert(e, Heat { a: 1.0, b: 2.0 });
    a.call("save.write", json!({"name": "modded"})).unwrap();

    // Another layout of modx.Heat: refused by name, previous state kept.
    let mut b = demo_app(Box::new(m.clone()), PersistPlugin::default());
    b.world.register::<HeatV2>("heat v2");
    let h = b.state_hash_hex();
    let err = b.call("save.load", json!({"name": "modded"})).unwrap_err();
    assert_eq!(err.data["name"], "modx.Heat", "{err} {}", err.data);
    assert_eq!(err.data["world_restored"], true);
    assert!(!err.hint_text().unwrap().contains("rapier"), "{err}");
    assert_eq!(b.state_hash_hex(), h);

    // Without the mod: both its column and its resource are kept and reported.
    let mut c = demo_app(Box::new(m), PersistPlugin::default());
    let r = c.call("save.load", json!({"name": "modded"})).unwrap();
    assert_eq!(r["orphans"], json!(["modx.Heat"]));
    assert_eq!(r["orphan_resources"], json!(["modx.Extra"]));
    assert!(r["notes"].is_array());
    c.world.register_resource::<Extra>("extra");
    assert_eq!(c.world.resource::<Extra>().n, 3);
}
