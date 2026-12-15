//! Bodies and materials (docs/systems/body.md): what a part is made of gives it its mass, its
//! friction and its look; the materials table is state; `body::apply` is the one writer and
//! writes only what differs; nothing that comes in (components, the table, scene files, API
//! params) is trusted; a destroyed body is announced by a tick, once, and then removed; and
//! every method that changes something only writes state between ticks (ADR 0009, principle 5:
//! "call, snapshot, step" ends where "restore, step" ends), also when a script calls it inside
//! a tick. What the kinds of the core package are made of is pinned in tests/kinds.rs. Runs
//! natively and as wasm under node (`cargo wtest -p gravivarg`).
use gravivarg::body::{Body, Materials};
use gv_assets::io::{IoBackend, IoCompletion, IoId, IoRequest, SyncBackend};
use gv_core::{ApiError, App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{Collider, MassProps};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const DT: f64 = 1.0 / 60.0;

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target: tests run side by
/// side, and natively and under node at once).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_body").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// `<root>/<id>/`: a package that depends on core, with `files` (paths relative to it).
fn package(root: &Path, id: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

fn config(roots: &[&Path], scene: Option<&str>, extra: &[&str]) -> EngineConfig {
    let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let mut args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--log=off", &format!("--packages={}", roots.join(","))].iter().map(|s| s.to_string()).collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    cfg
}

fn nap() {
    #[cfg(not(target_os = "emscripten"))]
    std::thread::sleep(std::time::Duration::from_micros(100));
}

/// Frames without time passing until content is booted and every loading gate is open.
fn ready(e: &mut Engine) {
    for _ in 0..20_000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            // One more: the editor makes a scene's kit into parts in the frame after the gates open.
            assert_eq!(e.frame(0.0), Step::Continue);
            return;
        }
        nap();
    }
    panic!("never ready: {:?}", e.app.loading());
}

/// Paused nogpu engine set up like the game executable over the repo's packages and the ones
/// under `roots`, loaded, saves in memory. `scene`: None = the workshop, "none" = an empty world.
fn engine_over(roots: &[&Path], scene: Option<&str>) -> Engine {
    let repo = packages();
    let mut all: Vec<&Path> = vec![&repo];
    all.extend(roots);
    let cfg = config(&all, scene, &["--paused"]);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    ready(&mut e);
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

fn shop_physics() -> Value {
    let path = packages().join("core/scenes/workshop.scene.json");
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    scene["resources"]["physics.Settings"].clone()
}

/// Empty world without gravity: parts stay where they are put.
fn space_over(roots: &[&Path]) -> Engine {
    let mut e = engine_over(roots, Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn space() -> Engine {
    space_over(&[])
}

/// Empty world with gravity and a floor on every layer (top at y = 0).
fn floor_over(roots: &[&Path]) -> Engine {
    let mut e = engine_over(roots, Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(&mut e.app, "entity.spawn", json!({"name": "floor", "components": c}));
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {}: {e}", brief(&p)))
}

/// Params for a message: hostile ones are long.
fn brief(p: &Value) -> String {
    let s = p.to_string();
    if s.len() <= 200 { s } else { format!("{}… ({} bytes)", s.chars().take(160).collect::<String>(), s.len()) }
}

/// The call is refused the way input is: a structured error (never a panic, never an internal
/// error) that says something, and the state is what it was.
fn refused(app: &mut App, m: &str, p: Value) -> ApiError {
    let before = app.state_hash_hex();
    let e = match app.call(m, p.clone()) {
        Err(e) => e,
        Ok(r) => panic!("{m} {} should be refused, it answered {}", brief(&p), brief(&r)),
    };
    assert!(
        [codes::INVALID_PARAMS, codes::BAD_STATE, codes::NOT_FOUND].contains(&e.code),
        "{m} {}: not an input error: [{}] {}",
        brief(&p),
        e.code,
        e.message
    );
    assert!(!e.message.is_empty() && e.message.len() < 4000, "{m} {}: the message is {} bytes", brief(&p), e.message.len());
    assert_eq!(app.state_hash_hex(), before, "{m} {}: refused, but the state changed", brief(&p));
    e
}

/// Refused with `code` and a hint that says what to do.
fn fails(app: &mut App, m: &str, p: Value, code: i32) -> ApiError {
    let e = refused(app, m, p.clone());
    assert_eq!(e.code, code, "{m} {}: {e}", brief(&p));
    assert!(e.hint_text().is_some_and(|h| !h.is_empty()), "{m} {}: no hint: {e}", brief(&p));
    e
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).pos
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn info(app: &mut App, e: Entity) -> Value {
    call(app, "body.info", json!({"entity": e}))
}

fn mass_props(app: &App, e: Entity) -> MassProps {
    app.world.get_cloned::<MassProps>(e).unwrap_or_else(|| panic!("{e} has no physics.MassProps"))
}

fn friction(app: &App, e: Entity) -> f32 {
    app.world.get::<Collider>(e).unwrap_or_else(|| panic!("{e} has no collider")).friction
}

fn restitution(app: &App, e: Entity) -> f32 {
    app.world.get::<Collider>(e).unwrap_or_else(|| panic!("{e} has no collider")).restitution
}

/// `render.Visual.material` of an entity.
fn look(app: &mut App, e: Entity) -> String {
    component(app, e, "render.Visual")["material"].as_str().unwrap().to_string()
}

/// A component as JSON (null when the entity has none).
fn component(app: &mut App, e: Entity, name: &str) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"].get(name).cloned().unwrap_or(Value::Null)
}

fn set_component(app: &mut App, e: Entity, name: &str, value: Value) {
    call(app, "entity.set", json!({"entity": e, "components": {name: value}}));
}

/// `a` is `b` within `rel` of it.
fn close(a: f32, b: f32, rel: f64) -> bool {
    (f64::from(a) - f64::from(b)).abs() <= rel * f64::from(b).abs()
}

fn materials(app: &mut App) -> Value {
    call(app, "body.materials", json!({}))
}

fn density(app: &mut App, name: &str) -> f32 {
    f(&materials(app)["materials"][name]["density"])
}

/// No number that a body or a material gives is anything but a finite one, anywhere.
fn all_finite(app: &App) {
    let w = &app.world;
    for (e, c) in w.store::<Collider>().iter() {
        assert!(
            c.friction.is_finite() && c.friction >= 0.0 && c.restitution.is_finite(),
            "{e}: collider {} / {}",
            c.friction,
            c.restitution
        );
    }
    for (e, m) in w.store::<MassProps>().iter() {
        assert!(m.mass.is_finite() && m.mass > 0.0, "{e}: mass {}", m.mass);
        assert!(m.inertia.is_none_or(f32::is_finite), "{e}: inertia {:?}", m.inertia);
        assert!(m.center.is_none_or(|c| c[0].is_finite() && c[1].is_finite()), "{e}: centre {:?}", m.center);
    }
    for (e, b) in w.store::<Body>().iter() {
        for v in [b.volume, b.friction, b.restitution].into_iter().flatten() {
            assert!(v.is_finite(), "{e}: body {b:?}");
        }
    }
    let table = w.resource::<Materials>();
    assert!(table.materials.len() <= gravivarg::body::MAX_MATERIALS);
    for (name, m) in &table.materials {
        assert!(m.density.is_finite() && m.density > 0.0 && m.friction.is_finite() && m.restitution.is_finite(), "{name}: {m:?}");
        assert!(m.props.values().all(|v| v.is_finite()), "{name}: {m:?}");
    }
}

// ------------------------------------------------------------------------------------ materials

/// The built-in table is the one of packages/core/tables/materials.json: nine materials, steel
/// the default, nothing bounces. Without bodies of its own a collider counts as the default.
#[test]
fn the_world_has_the_table_of_the_packages() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    let t = materials(app);
    let names: Vec<&str> = t["materials"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(names, ["aluminium", "brass", "copper", "glass", "iron", "pom", "rubber", "steel", "wood"]);
    assert_eq!((t["default"].clone(), t["max_materials"].clone(), t.get("skipped")), (json!("steel"), json!(256), None));
    let file: Value = serde_json::from_str(&std::fs::read_to_string(packages().join("core/tables/materials.json")).unwrap()).unwrap();
    for (name, m) in t["materials"].as_object().unwrap() {
        assert_eq!(m["restitution"], 0.0, "{name} does not bounce (stage 1 changes no behaviour)");
        for k in ["look", "tags"] {
            assert_eq!(m[k], file["materials"][name][k], "{name}.{k}");
        }
        for k in ["density", "friction"] {
            assert_eq!(f(&m[k]), f(&file["materials"][name][k]), "{name}.{k}");
        }
    }
    assert_eq!((density(app, "steel"), density(app, "pom"), density(app, "copper")), (7850.0, 1410.0, 8960.0));
    // It is state: the resource is the table, and it is in the snapshot.
    let r = call(app, "world.resource", json!({"name": "body.Materials"}));
    assert_eq!((r["default"].clone(), r["materials"].clone()), (t["default"].clone(), t["materials"].clone()));
    // The fixed bodies of the workshop say what they are made of; their friction is what it was.
    let bench = app.world.find_by_name("bench")[0];
    let i = info(app, bench);
    assert_eq!(
        (i["material"].clone(), i["known"].clone(), f(&i["friction"]), i["overrides"].clone()),
        (json!("wood"), json!(true), 0.8, json!(["friction"]))
    );
    // A part: made of its kind's material, with the mass that gives.
    step(app, 1);
    let gear =
        ent(&call(app, "build.state", json!({}))["parts"].as_array().unwrap().iter().find(|p| p["kind"] == "gear_20").unwrap()["entity"]);
    let i = info(app, gear);
    assert_eq!((i["material"].clone(), i["resolved"].clone(), i["density"].clone()), (json!("pom"), json!("pom"), json!(1410.0)));
    assert!(close(f(&i["mass"]), 1410.0 * f(&i["volume"]), 1e-6), "{i}");
    assert_eq!(i["tags"], t["materials"]["pom"]["tags"]);
    assert_eq!((i["look"].clone(), i["destroying"].clone(), i.get("problem")), (json!(""), json!(false), None), "{i}");
    all_finite(app);
}

/// A collider without a `body.Body` counts as the default material and nothing of it is
/// written; a body that states a material the table lacks is made of the default one, and
/// `body.info` says so.
#[test]
fn an_unknown_material_is_the_default_one() {
    let mut e = space();
    let app = &mut e.app;
    let c = json!({
        "core.Transform2D": {"pos": [0.0, 0.1]},
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.01}}, "friction": 0.33, "restitution": 0.2},
        "physics.MassProps": {"mass": 0.5},
    });
    let bare = ent(&call(app, "entity.spawn", json!({"components": c}))["entity"]);
    step(app, 2);
    let i = info(app, bare);
    assert_eq!(
        (i["body"].clone(), i["material"].clone(), i["resolved"].clone(), i["known"].clone()),
        (json!(false), json!(null), json!("steel"), json!(false))
    );
    assert_eq!((f(&i["friction"]), f(&i["restitution"]), f(&i["mass"])), (0.33, 0.2, 0.5), "nothing of it is written: {i}");
    // A material nobody defined: an ordinary thing to say.
    set_component(app, bare, "body.Body", json!({"material": "unobtainium", "volume": 1.0e-4}));
    step(app, 1);
    let i = info(app, bare);
    assert_eq!(
        (i["body"].clone(), i["material"].clone(), i["resolved"].clone(), i["known"].clone()),
        (json!(true), json!("unobtainium"), json!("steel"), json!(false))
    );
    assert_eq!((f(&i["friction"]), f(&i["restitution"])), (0.5, 0.0), "steel's: {i}");
    assert!(close(f(&i["mass"]), 0.785, 1e-6), "7850 kg/m³ x 1e-4 m³: {i}");
    // Once somebody defines it, the body is made of it.
    let r = call(app, "body.define_material", json!({"name": "unobtainium", "density": 20000.0, "friction": 0.1}));
    assert_eq!(r, json!({"name": "unobtainium", "replaced": false, "bodies": 1, "changed": 1, "refused": []}));
    let i = info(app, bare);
    assert_eq!((i["resolved"].clone(), i["known"].clone(), f(&i["friction"])), (json!("unobtainium"), json!(true), 0.1));
    assert!(close(f(&i["mass"]), 2.0, 1e-6), "{i}");
    // No material stated at all is the default too.
    set_component(app, bare, "body.Body", json!({}));
    step(app, 1);
    let i = info(app, bare);
    assert_eq!(
        (i["material"].clone(), i["resolved"].clone(), i["known"].clone(), f(&i["friction"])),
        (json!(""), json!("steel"), json!(false), 0.5)
    );
    assert!(close(f(&i["mass"]), 2.0, 1e-6), "without a volume its mass stands as written: {i}");
    all_finite(app);
}

/// A rod made of copper weighs what copper weighs: its mass and its inertia grow by the ratio
/// of the densities, its centre of mass stays where it is, it has copper's friction and look,
/// and the physics world has that mass after a step. Steel again gives it its old mass.
#[test]
fn a_copper_rod_weighs_what_copper_weighs() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 1);
    let was = info(app, rod);
    assert_eq!(
        (was["material"].clone(), was["known"].clone(), f(&was["friction"]), was["look"].clone()),
        (json!("steel"), json!(true), 0.5, json!(""))
    );
    assert_eq!(was["overrides"], json!(["volume"]));
    let (m0, i0) = (f(&was["mass"]), f(&was["inertia"]));
    let stored = mass_props(app, rod);
    assert!(close(m0, stored.mass, 1e-6) && close(i0, stored.inertia.unwrap(), 1e-6), "{was} / {stored:?}");
    let ratio = f64::from(density(app, "copper")) / f64::from(density(app, "steel"));
    assert_eq!(ratio, 8960.0 / 7850.0);

    let now = call(app, "body.set", json!({"entity": rod, "material": "copper"}));
    assert_eq!(
        (now["material"].clone(), now["resolved"].clone(), now["known"].clone(), now["density"].clone()),
        (json!("copper"), json!("copper"), json!(true), json!(8960.0))
    );
    assert!(close(f(&now["mass"]), (f64::from(m0) * ratio) as f32, 1e-6), "mass {} was {m0}", now["mass"]);
    assert!(close(f(&now["inertia"]), (f64::from(i0) * ratio) as f32, 1e-6), "inertia {} was {i0}", now["inertia"]);
    assert_eq!((f(&now["friction"]), f(&now["restitution"]), now["look"].clone()), (0.55, 0.0, json!("pm/copper")));
    assert_eq!(now["center"], was["center"], "the centre of mass is not touched");
    assert_eq!(now["overrides"], json!(["volume", "look"]));
    assert_eq!(now["volume"], was["volume"]);
    let copper = mass_props(app, rod);
    assert_eq!((copper.center.map(|c| c.map(f32::to_bits)), copper.mode), (stored.center.map(|c| c.map(f32::to_bits)), stored.mode));
    assert!(close(copper.mass, (f64::from(stored.mass) * ratio) as f32, 1e-6));
    assert!(close(copper.inertia.unwrap(), (f64::from(stored.inertia.unwrap()) * ratio) as f32, 1e-6));
    assert_eq!((friction(app, rod), look(app, rod)), (0.55, "pm/copper".to_string()));
    // The physics world has it, before and after a step.
    for ticks in [0, 1, 5] {
        step(app, ticks);
        let live = call(app, "physics.body", json!({"entity": rod}));
        assert!(close(f(&live["mass"]), copper.mass, 1e-6), "after {ticks}: {live}");
        assert!(close(f(&live["inertia"]), copper.inertia.unwrap(), 1e-6), "after {ticks}: {live}");
        assert_eq!(live["local_center_of_mass"], was["center"], "after {ticks}");
    }
    // Steel again: the mass it had (within 1e-6), and steel's look.
    let back = call(app, "body.set", json!({"entity": rod, "material": "steel"}));
    assert!(close(f(&back["mass"]), m0, 1e-6) && close(f(&back["inertia"]), i0, 1e-6), "{back}");
    assert_eq!(
        (f(&back["friction"]), back["look"].clone(), back["center"].clone()),
        (0.5, json!("pm/steel_brushed"), was["center"].clone())
    );
    let steel = mass_props(app, rod);
    assert!(
        close(steel.mass, stored.mass, 1e-6) && close(steel.inertia.unwrap(), stored.inertia.unwrap(), 1e-6),
        "{steel:?} was {stored:?}"
    );
    step(app, 1);
    assert!(close(f(&call(app, "physics.body", json!({"entity": rod}))["mass"]), m0, 1e-6));
    all_finite(app);
}

/// What a body states itself stands instead of its material's, and `clear` takes it back.
#[test]
fn a_body_overrides_its_material() {
    let mut e = space();
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.1], 0);
    let was = info(app, gear);
    // The kind states its own friction (POM's is 0.3; the gear's was 0.5 before parts had bodies).
    assert_eq!(
        (was["material"].clone(), f(&was["friction"]), was["overrides"].clone()),
        (json!("pom"), 0.5, json!(["volume", "friction"]))
    );
    let r = call(app, "body.set", json!({"entity": gear, "friction": 0.9, "restitution": 0.4, "look": "pm/brass"}));
    assert_eq!((f(&r["friction"]), f(&r["restitution"]), r["look"].clone()), (0.9, 0.4, json!("pm/brass")));
    assert_eq!(r["overrides"], json!(["volume", "friction", "restitution", "look"]));
    assert_eq!((friction(app, gear), restitution(app, gear), look(app, gear)), (0.9, 0.4, "pm/brass".to_string()));
    // Another material: what the body states itself stays, the mass follows the density.
    let r = call(app, "body.set", json!({"entity": gear, "material": "brass"}));
    assert_eq!((f(&r["friction"]), f(&r["restitution"]), r["look"].clone()), (0.9, 0.4, json!("pm/brass")));
    assert!(close(f(&r["mass"]), (f64::from(f(&was["mass"])) * 8500.0 / 1410.0) as f32, 1e-6), "{r}");
    // Cleared: the material's again.
    let r = call(app, "body.set", json!({"entity": gear, "clear": ["friction", "restitution"]}));
    assert_eq!((f(&r["friction"]), f(&r["restitution"]), r["overrides"].clone()), (0.5, 0.0, json!(["volume", "look"])));
    // A volume: the mass is density x volume, the inertia keeps its ratio to the mass.
    let before = mass_props(app, gear);
    let r = call(app, "body.set", json!({"entity": gear, "volume": 2.0e-5}));
    assert!(close(f(&r["mass"]), 0.17, 1e-6), "8500 x 2e-5: {r}");
    let after = mass_props(app, gear);
    let (ratio_before, ratio_after) =
        (f64::from(before.inertia.unwrap()) / f64::from(before.mass), f64::from(after.inertia.unwrap()) / f64::from(after.mass));
    assert!((ratio_before - ratio_after).abs() <= 1e-6 * ratio_before, "{ratio_before} / {ratio_after}");
    // Without a volume the mass stays as it is, whatever the material.
    let r = call(app, "body.set", json!({"entity": gear, "clear": ["volume"]}));
    assert!(close(f(&r["mass"]), 0.17, 1e-6) && r["volume"].is_null(), "{r}");
    let r = call(app, "body.set", json!({"entity": gear, "material": "wood"}));
    assert!(close(f(&r["mass"]), 0.17, 1e-6), "{r}");
    assert_eq!((f(&r["friction"]), r["look"].clone()), (0.6, json!("pm/wood")));
    // A body without a body.Body gets one, of the default material.
    let c = json!({"core.Transform2D": {"pos": [0.2, 0.1]}, "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}, "render.Visual": {"mesh": "builtin:/prim/sphere?r=0.01", "material": "pm/glass"}});
    let ball = ent(&call(app, "entity.spawn", json!({"components": c}))["entity"]);
    let r = call(app, "body.set", json!({"entity": ball, "volume": 4.0e-6}));
    assert_eq!(
        (r["body"].clone(), r["material"].clone(), r["look"].clone()),
        (json!(true), json!("steel"), json!("pm/glass")),
        "its look is not touched: {r}"
    );
    assert!(close(f(&r["mass"]), 0.0314, 1e-6), "7850 x 4e-6, on a body that stated no mass: {r}");
    assert_eq!(mass_props(app, ball).mass, 7850.0 * 4.0e-6);
    step(app, 3);
    assert!(close(f(&call(app, "physics.body", json!({"entity": ball}))["mass"]), 0.0314, 1e-6));
    all_finite(app);
}

/// `body::apply` writes only what differs: applied again it writes nothing, and the state hash
/// stays what it was, in the workshop as it starts and after a body changed.
#[test]
fn applying_again_changes_nothing() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    step(app, 30);
    let h = app.state_hash_hex();
    let bodies: Vec<Entity> = app.world.store::<Body>().entities().to_vec();
    assert!(bodies.len() > 25, "the parts, the bench, the boards: {}", bodies.len());
    assert_eq!(gravivarg::body::apply_all(app), 0, "every body is what its kind file says already");
    for b in &bodies {
        assert!(!gravivarg::body::apply(app, *b), "{b} was written");
    }
    assert_eq!(app.state_hash_hex(), h);

    let rod =
        ent(&call(app, "build.state", json!({}))["parts"].as_array().unwrap().iter().find(|p| p["kind"] == "rod_7").unwrap()["entity"]);
    call(app, "body.set", json!({"entity": rod, "material": "copper", "friction": 0.9}));
    let (h, image) = (app.state_hash_hex(), app.snapshot().unwrap());
    assert!(!gravivarg::body::apply(app, rod), "body.set applied it");
    assert_eq!(gravivarg::body::apply_all(app), 0);
    assert_eq!(app.state_hash_hex(), h);
    step(app, 20);
    let end = app.state_hash_hex();
    // The same run with every body applied again before every tick: the same state.
    app.restore(&image).unwrap();
    for _ in 0..20 {
        assert_eq!(gravivarg::body::apply_all(app), 0);
        step(app, 1);
    }
    assert_eq!(app.state_hash_hex(), end);
    all_finite(app);
}

/// `body.define_material` changes the material and every body made of it follows, at once:
/// the ones that state it, and for the default material the ones that state none the table
/// has. A body keeps what it states itself; one whose mass cannot follow is reported.
#[test]
fn defining_a_material_again_changes_the_bodies_made_of_it() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [-0.1, 0.1], 0);
    let gear = spawn(app, "gear_20", [0.0, 0.1], 0);
    let other = spawn(app, "rod_5", [0.1, 0.1], 0);
    call(app, "body.set", json!({"entity": rod, "material": "copper"}));
    call(app, "body.set", json!({"entity": gear, "material": "copper"}));
    step(app, 1);
    let (m_rod, m_gear, steel) = (mass_props(app, rod), mass_props(app, gear), mass_props(app, other));
    assert_eq!((friction(app, rod), friction(app, gear)), (0.55, 0.5), "the gear states its own friction");

    let r = call(
        app,
        "body.define_material",
        json!({"name": "copper", "density": 4480.0, "friction": 0.2, "restitution": 0.25, "look": "pm/copper"}),
    );
    assert_eq!(r, json!({"name": "copper", "replaced": true, "bodies": 2, "changed": 2, "refused": []}));
    for (e, was) in [(rod, &m_rod), (gear, &m_gear)] {
        let now = mass_props(app, e);
        assert!(
            close(now.mass, was.mass / 2.0, 1e-6) && close(now.inertia.unwrap(), was.inertia.unwrap() / 2.0, 1e-6),
            "{e}: {now:?} was {was:?}"
        );
        assert_eq!(now.center, was.center);
        assert_eq!(restitution(app, e), 0.25);
        assert!(
            close(f(&call(app, "physics.body", json!({"entity": e}))["mass"]), now.mass, 1e-6),
            "the physics world has it without a tick"
        );
    }
    assert_eq!((friction(app, rod), friction(app, gear)), (0.2, 0.5), "the gear keeps the friction it states");
    assert_eq!(mass_props(app, other), steel, "steel is not copper");
    // The same again: nothing changes.
    let h = app.state_hash_hex();
    let r = call(
        app,
        "body.define_material",
        json!({"name": "copper", "density": 4480.0, "friction": 0.2, "restitution": 0.25, "look": "pm/copper"}),
    );
    assert_eq!((r["bodies"].clone(), r["changed"].clone()), (json!(2), json!(0)));
    assert_eq!(app.state_hash_hex(), h);
    // A new one: nothing is made of it yet. Everything it may say is kept.
    let ice = json!({"name": "ice", "density": 917.0, "friction": 0.05, "restitution": 0.1, "look": "pm/glass",
        "effects": {"destroy": "shatter", "impact": "clink"}, "tags": ["brittle", "cold"], "props": {"melting_point": 273.15}});
    let r = call(app, "body.define_material", ice.clone());
    assert_eq!(r, json!({"name": "ice", "replaced": false, "bodies": 0, "changed": 0, "refused": []}));
    let t = materials(app);
    assert_eq!(t["materials"].as_object().unwrap().len(), 10);
    for k in ["look", "effects", "tags"] {
        assert_eq!(t["materials"]["ice"][k], ice[k], "ice.{k}");
    }
    for k in ["density", "friction", "restitution"] {
        assert_eq!(f(&t["materials"]["ice"][k]), f(&ice[k]), "ice.{k}");
    }
    assert_eq!(f(&t["materials"]["ice"]["props"]["melting_point"]), 273.15);
    // The default material: a body that states a name the table lacks follows it too.
    let volume = component(app, other, "body.Body")["volume"].clone();
    set_component(app, other, "body.Body", json!({"material": "mithril", "volume": volume}));
    step(app, 1);
    assert_eq!(mass_props(app, other), steel, "mithril is steel here");
    let r = call(app, "body.define_material", json!({"name": "steel", "density": 15700.0, "friction": 0.5}));
    assert_eq!(r, json!({"name": "steel", "replaced": true, "bodies": 1, "changed": 1, "refused": []}));
    assert!(close(mass_props(app, other).mass, steel.mass * 2.0, 1e-6));
    // A mass physics would refuse (1e9 kg at most) is not written; the reply names the body.
    let big = json!({"core.Transform2D": {"pos": [0.0, 0.3]}, "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.01}}, "friction": 0.05}, "physics.MassProps": {"mass": 1.0, "inertia": 1.0e-4},
        "body.Body": {"material": "ice", "volume": 1.0e6}});
    let big = ent(&call(app, "entity.spawn", json!({"components": big}))["entity"]);
    step(app, 1);
    assert!(close(mass_props(app, big).mass, 9.17e8, 1e-6), "917 kg/m³ x 1e6 m³ is a mass");
    let r = call(app, "body.define_material", json!({"name": "ice", "density": 1100.0, "friction": 0.05, "restitution": 0.1}));
    assert_eq!(r, json!({"name": "ice", "replaced": true, "bodies": 1, "changed": 0, "refused": [big]}));
    assert!(close(mass_props(app, big).mass, 9.17e8, 1e-6), "it keeps the mass it had");
    let i = info(app, big);
    assert!(i["problem"].as_str().is_some_and(|p| p.contains("is not a mass a body can have")), "{i}");
    step(app, 3);
    assert!(close(mass_props(app, big).mass, 9.17e8, 1e-6), "and no tick writes it either");
    all_finite(app);
}

/// A `body.Body` written raw (entity.set, entity.patch: no method of the body plugin) changes
/// nothing else at once; the next tick applies it before anything of that tick looks.
#[test]
fn a_body_written_raw_is_applied_by_the_next_tick() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 1);
    let (was, volume) = (mass_props(app, rod), component(app, rod, "body.Body")["volume"].clone());
    let tick = app.world.tick;
    set_component(app, rod, "body.Body", json!({"material": "copper", "volume": volume, "friction": 0.9, "look": "pm/copper"}));
    assert_eq!(
        (mass_props(app, rod), friction(app, rod), look(app, rod), app.world.tick),
        (was.clone(), 0.5, String::new(), tick),
        "a raw write is only that"
    );
    step(app, 1);
    let now = mass_props(app, rod);
    let ratio = 8960.0 / 7850.0;
    assert!(
        close(now.mass, (f64::from(was.mass) * ratio) as f32, 1e-6)
            && close(now.inertia.unwrap(), (f64::from(was.inertia.unwrap()) * ratio) as f32, 1e-6)
    );
    assert_eq!((now.center, friction(app, rod), look(app, rod)), (was.center, 0.9, "pm/copper".to_string()));
    // That tick's physics step had the new mass already.
    assert!(close(f(&call(app, "physics.body", json!({"entity": rod}))["mass"]), now.mass, 1e-6));
    // One field patched: the same way.
    call(app, "entity.patch", json!({"entity": rod, "component": "body.Body", "pointer": "/friction", "value": 0.1}));
    call(app, "entity.patch", json!({"entity": rod, "component": "body.Body", "pointer": "/material", "value": "steel"}));
    assert_eq!((friction(app, rod), mass_props(app, rod)), (0.9, now));
    step(app, 1);
    assert_eq!(friction(app, rod), 0.1);
    assert!(close(mass_props(app, rod).mass, was.mass, 1e-6));
    // The table written raw (world.set_resource): the bodies follow at the next tick.
    call(app, "world.set_resource", json!({"name": "body.Materials", "pointer": "/materials/steel/density", "value": 3925.0}));
    assert!(close(mass_props(app, rod).mass, was.mass, 1e-6));
    step(app, 1);
    assert!(close(mass_props(app, rod).mass, was.mass / 2.0, 1e-6));
    // The collider written raw: the body says what its friction is, so the tick puts it back.
    call(app, "entity.patch", json!({"entity": rod, "component": "physics.Collider", "pointer": "/friction", "value": 0.77}));
    step(app, 1);
    assert_eq!(friction(app, rod), 0.1);
    all_finite(app);
}

/// In stasis no tick runs: there the editor's settle applies what was written raw.
#[test]
fn in_stasis_the_editor_applies_a_body_written_raw() {
    let mut e = space();
    let app = &mut e.app;
    assert_eq!(call(app, "editor.state", json!({}))["mode"], "stasis");
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    let (was, volume, tick) = (mass_props(app, rod), component(app, rod, "body.Body")["volume"].clone(), app.world.tick);
    set_component(app, rod, "body.Body", json!({"material": "copper", "volume": volume, "look": "pm/copper"}));
    assert_eq!((mass_props(app, rod), friction(app, rod)), (was.clone(), 0.5));
    call(app, "editor.move", json!({"entity": rod, "by": [0.01, 0.0]}));
    assert_eq!(app.world.tick, tick, "no tick ran");
    let now = mass_props(app, rod);
    assert!(close(now.mass, (f64::from(was.mass) * 8960.0 / 7850.0) as f32, 1e-6), "{now:?} was {was:?}");
    assert_eq!((friction(app, rod), look(app, rod)), (0.55, "pm/copper".to_string()));
    assert!(close(f(&call(app, "physics.body", json!({"entity": rod}))["mass"]), now.mass, 1e-6), "and the physics world has it");
    all_finite(app);
}

// ------------------------------------------------------------------------------------ packages

fn material(density: f32, friction: f32) -> Value {
    json!({"density": density, "friction": friction})
}

/// A kind file: one dynamic box with `more` components.
fn kind_file(more: Value) -> String {
    let mut c = json!({
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.004]}}},
        "render.Visual": {"mesh": "builtin:/prim/box?w=0.02&h=0.008&d=0.006", "material": "pm/wood"},
    });
    for (k, x) in more.as_object().unwrap() {
        c[k] = x.clone();
    }
    serde_json::to_string_pretty(&json!({"components": c})).unwrap()
}

/// A package's `tables/materials.json` adds materials and replaces the ones below it; a file
/// that is no table is left out with why. Kinds of packages are made of them.
#[test]
fn a_package_adds_and_replaces_materials() {
    let root = tmp("alloys");
    let table = json!({"doc": "Bell metals", "materials": {
        "bronze": {"density": 8800.0, "friction": 0.4, "look": "pm/brass", "tags": ["metal"], "effects": {"destroy": "clang"}},
        "copper": material(9000.0, 0.6),
    }});
    package(
        &root,
        "alloys",
        &[
            ("tables/materials.json", table.to_string()),
            (
                "prefabs/kinds/bell.prefab.json",
                kind_file(json!({"physics.MassProps": {"mass": 0.004}, "body.Body": {"material": "bronze", "volume": 1.0e-6}})),
            ),
            (
                "prefabs/kinds/chime.prefab.json",
                kind_file(json!({"body.Body": {"material": "copper", "volume": 2.0e-6, "restitution": 0.5}})),
            ),
        ],
    );
    package(&root, "broken", &[("tables/materials.json", "{".into())]);
    package(&root, "shouting", &[("tables/materials.json", json!({"materials": {"LEAD": material(11340.0, 0.5)}}).to_string())]);
    package(&root, "weightless", &[("tables/materials.json", json!({"materials": {"aether": material(0.0, 0.5)}}).to_string())]);
    package(&root, "wishful", &[("tables/materials.json", json!({"default": "mithril"}).to_string())]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let t = materials(app);
    let names: Vec<&str> = t["materials"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(names, ["aluminium", "brass", "bronze", "copper", "glass", "iron", "pom", "rubber", "steel", "wood"]);
    assert_eq!(t["default"], "steel");
    assert_eq!(
        (f(&t["materials"]["copper"]["density"]), f(&t["materials"]["copper"]["friction"]), t["materials"]["copper"]["look"].clone()),
        (9000.0, 0.6, json!("")),
        "replaced whole"
    );
    assert_eq!(t["materials"]["bronze"]["effects"], json!({"destroy": "clang"}));
    let skipped: Vec<(&str, &str)> =
        t["skipped"].as_array().unwrap().iter().map(|s| (s["file"].as_str().unwrap(), s["reason"].as_str().unwrap())).collect();
    assert_eq!(
        skipped.iter().map(|s| s.0).collect::<Vec<_>>(),
        [
            "broken:/tables/materials.json",
            "shouting:/tables/materials.json",
            "weightless:/tables/materials.json",
            "wishful:/tables/materials.json"
        ]
    );
    assert!(skipped[1].1.contains("is not a material name"), "{skipped:?}");
    assert!(skipped[2].1.contains("density must be"), "{skipped:?}");
    assert!(skipped[3].1.contains("'mithril', which is not a material"), "{skipped:?}");
    // A kind is made of what its file says: its mass is its material's, from the spawn on.
    let bell = spawn(app, "bell", [0.0, 0.1], 0);
    assert_eq!(mass_props(app, bell).mass, 8800.0 * 1.0e-6, "not the 4 g its file states");
    assert_eq!((friction(app, bell), look(app, bell)), (0.4, "pm/wood".to_string()));
    // One that states no mass gets the one its volume gives.
    let chime = spawn(app, "chime", [0.1, 0.1], 0);
    assert_eq!((mass_props(app, chime).mass, friction(app, chime), restitution(app, chime)), (9000.0 * 2.0e-6, 0.6, 0.5));
    step(app, 2);
    assert!(close(f(&call(app, "physics.body", json!({"entity": chime}))["mass"]), 0.018, 1e-6));
    assert_eq!(call(app, "body.destroy", json!({"entity": bell}))["effect"], "clang", "its material's destroy effect");
    all_finite(app);
}

/// The table is state: a snapshot and a saved project carry theirs, a new project starts with
/// the packages' one again, and a world that lost its table gets the packages' one back before
/// anything asks.
#[test]
fn the_table_goes_with_the_world() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    step(app, 1);
    let image = app.snapshot().unwrap();
    call(app, "body.define_material", json!({"name": "ice", "density": 917.0, "friction": 0.05}));
    call(app, "body.define_material", json!({"name": "steel", "density": 8000.0, "friction": 0.5}));
    let mine = materials(app);
    assert_eq!((mine["materials"].as_object().unwrap().len(), f(&mine["materials"]["steel"]["density"])), (10, 8000.0));
    let with_ice = app.snapshot().unwrap();
    // A snapshot from before: its table.
    app.restore(&image).unwrap();
    let t = materials(app);
    assert_eq!((t["materials"].as_object().unwrap().len(), f(&t["materials"]["steel"]["density"])), (9, 7850.0));
    app.restore(&with_ice).unwrap();
    assert_eq!(materials(app), mine);
    // A saved project carries its table; a new one has the packages'.
    call(app, "project.save", json!({"name": "icy"}));
    call(app, "project.new", json!({}));
    let t = materials(app);
    assert_eq!(
        (t["materials"].as_object().unwrap().len(), f(&t["materials"]["steel"]["density"])),
        (9, 7850.0),
        "a new project does not inherit materials"
    );
    call(app, "project.open", json!({"name": "icy"}));
    assert_eq!(materials(app), mine);
    // An emptied table (a world without one) is filled again: never an empty table in a tick.
    call(app, "world.set_resource", json!({"name": "body.Materials", "value": {"default": "", "materials": {}}}));
    step(app, 1);
    let t = call(app, "world.resource", json!({"name": "body.Materials"}));
    assert_eq!((t["default"].clone(), t["materials"].as_object().unwrap().len()), (json!("steel"), 9));
    // One with materials but no default keeps them and gets the packages' under them.
    let jade = json!({"default": "", "materials": {"jade": material(3300.0, 0.4), "steel": material(1.0, 0.5)}});
    call(app, "world.set_resource", json!({"name": "body.Materials", "value": jade}));
    let t = materials(app);
    assert_eq!((t["default"].clone(), t["materials"].as_object().unwrap().len()), (json!("steel"), 10));
    assert_eq!((f(&t["materials"]["jade"]["density"]), f(&t["materials"]["steel"]["density"])), (3300.0, 1.0), "what the world says stays");
    all_finite(app);
}

/// The browser's IO on any platform: completions only in poll, no synchronous reads. The reads
/// of the table files (materials, effects) are kept back until `release` is set.
struct SlowTables {
    inner: SyncBackend,
    held: Vec<(IoId, IoRequest)>,
    release: Rc<Cell<bool>>,
}
impl IoBackend for SlowTables {
    fn name(&self) -> &'static str {
        "slow_tables"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        if !self.release.get() && req.location.contains("/tables/") {
            self.held.push((id, req));
        } else {
            self.inner.submit(id, req)
        }
    }
    fn cancel(&mut self, id: IoId) {
        self.held.retain(|(held, _)| *held != id);
        self.inner.cancel(id)
    }
    fn poll(&mut self, out: &mut Vec<IoCompletion>) {
        if self.release.get() {
            for (id, req) in self.held.drain(..) {
                self.inner.submit(id, req);
            }
        }
        self.inner.poll(out)
    }
    fn is_sync(&self) -> bool {
        false
    }
    fn default_max_in_flight(&self) -> usize {
        4096
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// With asynchronous IO (the browser) the materials table arrives over frames, here long after
/// everything else. Until the world has it no tick runs, every `body.*` method and everything
/// that makes parts says that it is still loading, and the scene's placeholders stay
/// placeholders; then the world is the one synchronous IO gives.
#[test]
fn with_async_io_no_tick_runs_before_the_world_has_its_table() {
    let root = tmp("async");
    copy_dir(&packages().join("core"), &root.join("core"));
    package(&root, "alloys", &[("tables/materials.json", json!({"materials": {"bronze": material(8800.0, 0.4)}}).to_string())]);
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(&root).unwrap()).unwrap();
    let cfg = config(&[&root], None, &["--paused"]);
    let boots = cfg.scene.clone();
    let release = Rc::new(Cell::new(false));
    let flag = release.clone();
    let mut e = Engine::new(cfg, move |app| {
        let (roots, assets_config) = {
            let a = app.world.runtime::<gv_assets::Assets>().unwrap();
            (a.roots().iter().map(PathBuf::from).collect::<Vec<_>>(), a.config().clone())
        };
        let io = SlowTables { inner: SyncBackend::new(), held: Vec::new(), release: flag };
        app.world.insert_runtime(gv_assets::Assets::with_backend(roots, Box::new(io), assets_config));
        gravivarg::add_plugins_for(app, "test", boots.as_deref());
    });
    // Everything but the tables arrives: the scene with its placeholders, the kinds. What is
    // waited for is three files (core's materials, effects and tools tables: the next one of
    // each is asked for when it is in), the world's table, the effects table and the kit.
    let waiting = vec![("assets", 3), ("body", 1), ("effect", 1), ("tool", 1)];
    let mut kits = 0;
    for _ in 0..20_000 {
        assert_eq!(e.frame(DT), Step::Continue);
        kits = e.app.world.store::<gravivarg::build::Kit>().len();
        if kits > 0 && e.app.loading() == waiting {
            break;
        }
        nap();
    }
    assert_eq!((kits > 0, e.app.loading()), (true, waiting), "only the tables are missing");
    for _ in 0..200 {
        assert_eq!(e.frame(DT), Step::Continue);
        nap();
    }
    let app = &mut e.app;
    assert_eq!(
        (app.world.tick, app.world.store::<gravivarg::build::Kit>().len(), app.world.store::<gravivarg::build::Part>().len()),
        (0, kits, 0)
    );
    assert_eq!(call(app, "world.resource", json!({"name": "body.Materials"})), json!({"default": "", "materials": {}}));
    let bench = app.world.find_by_name("bench")[0];
    for (method, params) in [
        ("body.materials", json!({})),
        ("body.info", json!({"entity": bench})),
        ("body.set", json!({"entity": bench, "material": "steel"})),
        ("body.define_material", json!({"name": "ice", "density": 917.0, "friction": 0.05})),
        ("body.destroy", json!({"entity": bench})),
        ("build.spawn", json!({"kind": "gear_20", "pos": [0.0, 0.1]})),
        ("editor.spawn", json!({"kind": "gear_20"})),
        ("hand.spawn", json!({"kind": "gear_20"})),
    ] {
        let err = fails(app, method, params, codes::BAD_STATE);
        assert!(err.message.contains("the materials table is still loading"), "{method}: {err}");
        assert!(err.hint_text().is_some_and(|h| h.contains("engine.wait_ready")), "{method}: {err}");
        assert_eq!(err.data["loading"], json!({"body": 1}), "{method}: {err}");
    }
    let err = app.call("sim.step", json!({"ticks": 1})).unwrap_err();
    assert_eq!(err.code, codes::BAD_STATE, "no tick while content loads: {err}");

    // The tables arrive.
    release.set(true);
    ready(&mut e);
    let app = &mut e.app;
    assert_eq!((app.world.tick, app.loading(), app.world.store::<gravivarg::build::Kit>().len()), (0, Vec::new(), 0));
    // The same table and the same world as with synchronous IO.
    let cfg = config(&[&root], None, &["--paused"]);
    let boots = cfg.scene.clone();
    let mut s = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    ready(&mut s);
    let (t, t_sync) = (materials(app), materials(&mut s.app));
    assert_eq!(serde_json::to_string(&t).unwrap(), serde_json::to_string(&t_sync).unwrap());
    assert_eq!(t["materials"].as_object().unwrap().len(), 10, "the nine of core and bronze");
    assert_eq!(app.state_hash_hex(), s.app.state_hash_hex());
    for app in [&mut *app, &mut s.app] {
        let gear = spawn(app, "gear_32", [0.1, 0.2], 0);
        call(app, "body.set", json!({"entity": gear, "material": "bronze"}));
        call(app, "editor.start", json!({}));
        step(app, 60);
    }
    assert_eq!(app.state_hash_hex(), s.app.state_hash_hex(), "and it runs the same");
}

// ------------------------------------------------------------------------------------ hostile input

/// A dynamic ball with `body` as its `body.Body`.
fn ball_with(body: Value) -> Value {
    json!({"components": {
        "core.Transform2D": {"pos": [0.0, 0.2]},
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.01}}},
        "physics.MassProps": {"mass": 0.01},
        "body.Body": body,
    }})
}

/// Things a `body.Body` must not say. NaN and the infinities have no JSON: what stands for
/// them on the wire (null where a number is required, a number too large for an f32, text) is
/// here, and tests of the scene files below write the rest.
fn hostile_bodies() -> Vec<Value> {
    let long = "m".repeat(10_000);
    let mut v = vec![
        json!("steel"),
        json!(5),
        json!(null),
        json!([5]),
        json!(["steel", -1.0]),
        json!({"material": 5}),
        json!({"material": null}),
        json!({"material": ["steel"]}),
        json!({"material": long}),
        json!({"material": "steel", "mass": 1.0}),
        json!({"material": "steel", "look": 5}),
        json!({"material": "steel", "look": long}),
    ];
    for bad in [
        json!(0.0),
        json!(-0.0),
        json!(-1.0),
        json!(1.0e38),
        json!(1.0e39),
        json!(1.0e300),
        json!(-1.0e300),
        json!(1.5e6),
        json!("1"),
        json!([1.0]),
        json!(true),
        json!({}),
    ] {
        v.push(json!({"material": "steel", "volume": bad}));
    }
    for bad in [json!(-0.5), json!(10.5), json!(1.0e38), json!(1.0e39), json!(-1.0e300), json!("0.5"), json!([0.5])] {
        v.push(json!({"material": "steel", "friction": bad}));
    }
    for bad in [json!(-0.1), json!(1.01), json!(1.0e38), json!(1.0e39), json!("0"), json!(false)] {
        v.push(json!({"material": "steel", "restitution": bad}));
    }
    v
}

/// A `body.Body` that says what it must not is refused on every way in, with a structured
/// error, and nothing is stored: by entity.spawn, entity.set and entity.patch.
#[test]
fn a_hostile_body_is_refused_on_every_way_in() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 1);
    let (entities, body) = (app.world.entity_count(), component(app, rod, "body.Body"));
    for bad in hostile_bodies() {
        let e = refused(app, "entity.spawn", ball_with(bad.clone()));
        assert_eq!(e.code, codes::INVALID_PARAMS, "entity.spawn {}: {e}", brief(&bad));
        let e = refused(app, "entity.set", json!({"entity": rod, "components": {"body.Body": bad}}));
        assert_eq!(e.code, codes::INVALID_PARAMS, "entity.set {}: {e}", brief(&bad));
        if let Some(o) = bad.as_object().filter(|o| o.len() == 2) {
            let (k, x) = o.iter().find(|(k, _)| *k != "material").unwrap();
            let e = refused(app, "entity.patch", json!({"entity": rod, "component": "body.Body", "pointer": format!("/{k}"), "value": x}));
            assert_eq!(e.code, codes::INVALID_PARAMS, "entity.patch {k} {}: {e}", brief(x));
        }
    }
    assert_eq!((app.world.entity_count(), component(app, rod, "body.Body")), (entities, body));
    // The messages say what the rule is.
    let e = refused(app, "entity.set", json!({"entity": rod, "components": {"body.Body": {"material": "steel", "volume": -1.0}}}));
    assert!(e.message.contains("volume must be > 0"), "{e}");
    let e = refused(app, "entity.set", json!({"entity": rod, "components": {"body.Body": {"material": "m".repeat(10_000)}}}));
    assert!(e.message.contains("at most 64 bytes, got 10000 bytes"), "{e}");
    // Null where a value is optional is "not stated", and the smallest things a body may say.
    for ok in [
        json!({}),
        json!({"material": ""}),
        json!({"material": "steel", "volume": null, "friction": null, "restitution": null, "look": null}),
        json!({"material": "no such thing", "volume": 1.0e-30, "friction": 0.0, "restitution": 1.0, "look": ""}),
        json!({"material": "copper", "volume": 1.0e6, "friction": 10.0, "restitution": 0.0}),
    ] {
        let ball = ent(&call(app, "entity.spawn", ball_with(ok.clone()))["entity"]);
        step(app, 1);
        let i = info(app, ball);
        // A volume whose mass physics cannot take (1e-9..=1e9 kg) is not applied, and says so.
        let volume = ok.get("volume").and_then(Value::as_f64);
        assert_eq!(i.get("problem").is_some(), volume.is_some(), "{ok}: {i}");
        assert_eq!(mass_props(app, ball).mass, 0.01, "{ok}: the mass it had");
        all_finite(app);
        call(app, "entity.despawn", json!({"entity": ball}));
    }
    step(app, 5);
    all_finite(app);
}

/// A materials table that says what it must not is refused by world.set_resource, whole or
/// one field at a time, and the table stays what it was.
#[test]
fn a_hostile_table_is_refused() {
    let mut e = space();
    let app = &mut e.app;
    let was = call(app, "world.resource", json!({"name": "body.Materials"}));
    let long = "m".repeat(10_000);
    let steel = || material(7850.0, 0.5);
    let with = |k: &str, x: Value| {
        let mut m = steel();
        m[k] = x;
        json!({"default": "steel", "materials": {"steel": m}})
    };
    let mut tables = vec![
        json!(null),
        json!("steel"),
        json!([5]),
        json!(["nothing"]),
        json!({"default": 5}),
        json!({"default": "nothing", "materials": {"steel": steel()}}),
        json!({"default": long, "materials": {"steel": steel()}}),
        json!({"default": "steel", "materials": {}}),
        json!({"default": "steel", "materials": []}),
        json!({"default": "steel", "materials": null}),
        json!({"default": "steel", "materials": {"steel": steel()}, "extra": 1}),
        json!({"default": "steel", "materials": {"steel": steel(), "": steel()}}),
        json!({"default": "steel", "materials": {"steel": steel(), "Steel": steel()}}),
        json!({"default": "steel", "materials": {"steel": steel(), "9mm": steel()}}),
        json!({"default": "steel", "materials": {"steel": steel(), "a b": steel()}}),
        json!({"default": "steel", "materials": {"steel": steel(), long.clone(): steel()}}),
        json!({"default": "steel", "materials": {"steel": {"friction": 0.5}}}),
        json!({"default": "steel", "materials": {"steel": {"density": 7850.0}}}),
        json!({"default": "steel", "materials": {"steel": "dense"}}),
        with("colour", json!("grey")),
        with("look", json!(long)),
        with("look", json!(5)),
        with("effects", json!({"": "bang"})),
        with("effects", json!({"destroy": ""})),
        with("effects", json!({"destroy": 5})),
        with("effects", json!({"destroy": long})),
        with("effects", json!((0..33).map(|i| (format!("e{i}"), json!("bang"))).collect::<serde_json::Map<_, _>>())),
        with("tags", json!([""])),
        with("tags", json!([long])),
        with("tags", json!("metal")),
        with("tags", json!((0..33).map(|i| format!("t{i}")).collect::<Vec<_>>())),
        with("props", json!({"x": "y"})),
        with("props", json!({"x": null})),
        with("props", json!({"x": 1.0e39})),
        with("props", json!({"": 1.0})),
        with("props", json!((0..33).map(|i| (format!("p{i}"), json!(1.0))).collect::<serde_json::Map<_, _>>())),
    ];
    for bad in [
        json!(0.0),
        json!(-1.0),
        json!(1.0e-4),
        json!(1.0e7),
        json!(1.0e38),
        json!(1.0e39),
        json!(-1.0e300),
        json!(null),
        json!("7850"),
        json!([7850.0]),
    ] {
        tables.push(with("density", bad));
    }
    for bad in [json!(-0.1), json!(10.1), json!(1.0e38), json!(1.0e39), json!(null), json!("0.5")] {
        tables.push(with("friction", bad));
    }
    for bad in [json!(-0.1), json!(1.1), json!(1.0e39), json!(null), json!("0")] {
        tables.push(with("restitution", bad));
    }
    // 10 000 materials: a table has 256 at most.
    let many: serde_json::Map<String, Value> =
        (0..10_000).map(|i| (format!("m{i}"), steel())).chain([("steel".to_string(), steel())]).collect();
    tables.push(json!({"default": "steel", "materials": many}));
    for bad in tables {
        let e = refused(app, "world.set_resource", json!({"name": "body.Materials", "value": bad}));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{}: {e}", brief(&bad));
    }
    for (pointer, bad) in [
        ("/default", json!("nothing")),
        ("/default", json!(5)),
        ("/materials/steel/density", json!(0.0)),
        ("/materials/steel/density", json!(1.0e39)),
        ("/materials/steel/density", json!(null)),
        ("/materials/steel/friction", json!(-1.0)),
        ("/materials/steel/restitution", json!(2.0)),
        ("/materials/steel/look", json!(long)),
        ("/materials/steel/tags", json!([5])),
        ("/materials/steel", json!(null)),
        ("/materials", json!({})),
    ] {
        let e = refused(app, "world.set_resource", json!({"name": "body.Materials", "pointer": pointer, "value": bad}));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{pointer} {}: {e}", brief(&bad));
    }
    assert_eq!(call(app, "world.resource", json!({"name": "body.Materials"})), was);
    let e = refused(app, "world.set_resource", json!({"name": "body.Materials", "pointer": "/materials/steel/density", "value": -1.0}));
    assert!(e.message.contains("density must be"), "{e}");
    let e = refused(
        app,
        "world.set_resource",
        json!({"name": "body.Materials", "value": {"default": "nothing", "materials": {"steel": steel()}}}),
    );
    assert!(e.message.contains("default is 'nothing', which is not one of the materials (steel)"), "{e}");
    // The edges of what a table may say are fine: 256 materials, the smallest and largest numbers.
    let full: serde_json::Map<String, Value> =
        (0..255).map(|i| (format!("m{i}"), material(1.0e-3, 0.0))).chain([("steel".to_string(), material(1.0e6, 10.0))]).collect();
    call(app, "world.set_resource", json!({"name": "body.Materials", "value": {"default": "steel", "materials": full}}));
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 2);
    assert!(close(mass_props(app, rod).mass, 1.0e6 * f(&component(app, rod, "body.Body")["volume"]), 1e-6));
    assert_eq!(friction(app, rod), 10.0);
    all_finite(app);
}

/// Scene files are input too: one whose bodies or whose table say what they must not does not
/// load, and leaves the world as it was. One that adds a material loads, table and bodies.
#[test]
fn a_hostile_scene_does_not_load() {
    let root = tmp("scenes");
    let scene = |table: Option<&str>, body: Option<&str>| {
        let resources = table.map_or(String::new(), |t| format!(r#""resources": {{"body.Materials": {t}}}, "#));
        let entities = body.map_or(String::new(), |b| {
            format!(
                r#"{{"name": "thing", "components": {{"core.Transform2D": {{"pos": [0.0, 0.2]}}, "physics.RigidBody": {{"kind": "dynamic"}},
                "physics.Collider": {{"shape": {{"circle": {{"radius": 0.01}}}}}}, "physics.MassProps": {{"mass": 0.01}}, "body.Body": {b}}}}}"#
            )
        });
        format!(r#"{{"format": "gv-scene/1", {resources}"entities": [{entities}]}}"#)
    };
    let body = |b: &str| scene(None, Some(b));
    let table = |t: &str| scene(Some(t), None);
    let many: Vec<String> = (0..10_000).map(|i| format!(r#""m{i}": {{"density": 1000.0, "friction": 0.5}}"#)).collect();
    let long = "m".repeat(10_000);
    let scenes: Vec<(&str, String)> = vec![
        ("nan", body(r#"{"material": "steel", "volume": NaN}"#)),
        ("inf", body(r#"{"material": "steel", "volume": Infinity}"#)),
        ("minus_inf", body(r#"{"material": "steel", "friction": -Infinity}"#)),
        ("huge", body(r#"{"material": "steel", "volume": 1e400}"#)),
        ("f32_inf", body(r#"{"material": "steel", "volume": 1e39}"#)),
        ("zero", body(r#"{"material": "steel", "volume": 0}"#)),
        ("negative", body(r#"{"material": "steel", "volume": -1e-6}"#)),
        ("big", body(r#"{"material": "steel", "volume": 1e38}"#)),
        ("slippery", body(r#"{"material": "steel", "friction": -1}"#)),
        ("bouncy", body(r#"{"material": "steel", "restitution": 1.5}"#)),
        ("typed", body(r#"{"material": 7850}"#)),
        ("named", body(&format!(r#"{{"material": "{long}"}}"#))),
        ("looked", body(&format!(r#"{{"material": "steel", "look": "{long}"}}"#))),
        ("extra", body(r#"{"material": "steel", "density": 1.0}"#)),
        ("table_nan", table(r#"{"materials": {"steel": {"density": NaN, "friction": 0.5}}}"#)),
        ("table_zero", table(r#"{"materials": {"steel": {"density": 0}}}"#)),
        ("table_negative", table(r#"{"materials": {"jade": {"density": -3300, "friction": 0.4}}}"#)),
        ("table_f32_inf", table(r#"{"materials": {"jade": {"density": 1e39, "friction": 0.4}}}"#)),
        ("table_friction", table(r#"{"materials": {"jade": {"density": 3300, "friction": 1e38}}}"#)),
        ("table_typed", table(r#"{"materials": {"jade": "green"}}"#)),
        ("table_default", table(r#"{"default": "nothing"}"#)),
        ("table_name", table(&format!(r#"{{"materials": {{"{long}": {{"density": 3300, "friction": 0.4}}}}}}"#))),
        ("table_many", table(&format!(r#"{{"materials": {{{}}}}}"#, many.join(", ")))),
    ];
    let mut files: Vec<(String, String)> = scenes.iter().map(|(name, text)| (format!("scenes/{name}.scene.json"), text.clone())).collect();
    let jade = scene(
        Some(r#"{"materials": {"jade": {"density": 3300, "friction": 0.4, "look": "pm/glass"}}}"#),
        Some(r#"{"material": "jade", "volume": 2e-6}"#),
    );
    files.push(("scenes/jade.scene.json".into(), jade));
    let files: Vec<(&str, String)> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
    package(&root, "hostile", &files);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 1);
    let was = call(app, "world.resource", json!({"name": "body.Materials"}));
    for (name, _) in &scenes {
        for clear in [false, true] {
            let e = refused(app, "scene.load", json!({"path": format!("hostile:/scenes/{name}.scene.json"), "clear": clear}));
            // Refused for what it says of bodies and materials (or for being no JSON at all).
            let what = if name.starts_with("table") { "body.Materials" } else { "body.Body" };
            let no_json = ["nan", "inf", "minus_inf", "huge", "table_nan"].contains(name);
            assert!(e.message.contains(what) != no_json, "{name}: {e}");
        }
    }
    assert_eq!(call(app, "world.resource", json!({"name": "body.Materials"})), was);
    assert_eq!(app.world.find_by_name("thing"), Vec::<Entity>::new());
    // A scene that adds a material and a body of it: both are there, the body applied by the tick.
    call(app, "scene.load", json!({"path": "hostile:/scenes/jade.scene.json"}));
    let t = materials(app);
    assert_eq!(
        (t["materials"].as_object().unwrap().len(), f(&t["materials"]["jade"]["density"]), t["default"].clone()),
        (10, 3300.0, json!("steel"))
    );
    let thing = app.world.find_by_name("thing")[0];
    step(app, 1);
    assert_eq!((mass_props(app, thing).mass, friction(app, thing)), (3300.0 * 2.0e-6, 0.4));
    all_finite(app);
}

/// Every `body.*` method refuses what it must not take, with a structured error and a hint
/// where there is something to do, and changes nothing.
#[test]
fn the_methods_refuse_hostile_params() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    // Something that is no body: an entity without a collider.
    let pin = ent(&call(app, "entity.spawn", json!({"name": "nobody", "components": {"core.Transform2D": {"pos": [0.2, 0.1]}}}))["entity"]);
    call(app, "hand.move", json!({"player": 1, "to": [0.3, 0.3]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    let hand = ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["entity"]);
    assert!(app.world.has::<Collider>(hand), "a solid hand is a body");
    let long = "m".repeat(10_000);
    let gone = "999v0";

    // body.materials
    for bad in [json!({"x": 1}), json!([1]), json!("all")] {
        refused(app, "body.materials", bad);
    }
    // body.info
    for bad in [
        json!({}),
        json!({"entity": 5}),
        json!({"entity": "rod"}),
        json!({"entity": null}),
        json!({"entity": rod, "x": 1}),
        json!([5]),
        json!("0v0"),
    ] {
        assert_eq!(refused(app, "body.info", bad.clone()).code, codes::INVALID_PARAMS, "{}", brief(&bad));
    }
    fails(app, "body.info", json!({"entity": gone}), codes::NOT_FOUND);
    let e = fails(app, "body.info", json!({"entity": pin}), codes::BAD_STATE);
    assert!(e.message.contains("is not a body (it has no physics.Collider)"), "{e}");

    // body.set
    let mut bad_sets = vec![
        json!({}),
        json!({"material": "copper"}),
        json!({"entity": rod, "material": 5}),
        json!({"entity": rod, "material": long}),
        json!({"entity": rod, "material": ["copper"]}),
        json!({"entity": rod, "look": long}),
        json!({"entity": rod, "look": 5}),
        json!({"entity": rod, "mass": 1.0}),
        json!({"entity": rod, "clear": "volume"}),
        json!({"entity": rod, "clear": ["mass"]}),
        json!({"entity": rod, "clear": [5]}),
        json!({"entity": rod, "clear": ["Volume"]}),
    ];
    for bad in [json!(0.0), json!(-1.0), json!(1.0e38), json!(1.0e39), json!(-1.0e300), json!("1e-6"), json!([1.0e-6])] {
        bad_sets.push(json!({"entity": rod, "volume": bad}));
    }
    for bad in [json!(-0.1), json!(10.1), json!(1.0e39), json!("0.5")] {
        bad_sets.push(json!({"entity": rod, "friction": bad}));
    }
    for bad in [json!(-0.1), json!(1.1), json!(1.0e39), json!("0.5")] {
        bad_sets.push(json!({"entity": rod, "restitution": bad}));
    }
    for bad in bad_sets {
        assert_eq!(refused(app, "body.set", bad.clone()).code, codes::INVALID_PARAMS, "{}", brief(&bad));
    }
    fails(app, "body.set", json!({"entity": gone, "material": "copper"}), codes::NOT_FOUND);
    fails(app, "body.set", json!({"entity": pin, "material": "copper"}), codes::BAD_STATE);
    let e = fails(app, "body.set", json!({"entity": rod, "material": "coper"}), codes::INVALID_PARAMS);
    assert_eq!(e.data["similar"], json!(["copper"]), "{e}");
    assert_eq!(e.data["materials"].as_array().unwrap().len(), 9, "{e}");
    let e = fails(app, "body.set", json!({"entity": rod, "volume": 1.0e-6, "clear": ["volume"]}), codes::INVALID_PARAMS);
    assert!(e.message.contains("`volume` is both set and in `clear`"), "{e}");
    // A volume that is one, but whose mass is none a body can have: said before anything is written.
    for volume in [1.0e6, 1.0e-30] {
        let e = fails(app, "body.set", json!({"entity": rod, "volume": volume}), codes::INVALID_PARAMS);
        assert!(e.message.contains("is not a mass a body can have"), "{e}");
    }

    // body.define_material
    let ok = json!({"name": "ice", "density": 917.0, "friction": 0.05});
    let with = |k: &str, x: Value| {
        let mut p = ok.clone();
        p[k] = x;
        p
    };
    let mut bad_materials = vec![
        json!({}),
        json!({"name": "ice"}),
        json!({"name": "ice", "density": 917.0}),
        json!({"density": 917.0, "friction": 0.05}),
        json!(["ice"]),
        json!("ice"),
        with("colour", json!("white")),
    ];
    for bad in
        [json!(""), json!("Ice"), json!("9lives"), json!("dry ice"), json!("ice!"), json!(long), json!(5), json!(null), json!(["ice"])]
    {
        bad_materials.push(with("name", bad));
    }
    for bad in
        [json!(0.0), json!(-917.0), json!(1.0e-4), json!(1.0e7), json!(1.0e38), json!(1.0e39), json!(-1.0e300), json!(null), json!("917")]
    {
        bad_materials.push(with("density", bad));
    }
    for bad in [json!(-0.1), json!(10.1), json!(1.0e39), json!(null), json!("0")] {
        bad_materials.push(with("friction", bad));
    }
    for bad in [json!(-0.1), json!(1.1), json!(1.0e39), json!("0")] {
        bad_materials.push(with("restitution", bad));
    }
    for bad in [json!(long), json!(5), json!(["pm/glass"])] {
        bad_materials.push(with("look", bad));
    }
    for bad in [
        json!({"": "x"}),
        json!({"destroy": ""}),
        json!({"destroy": 5}),
        json!({"destroy": long}),
        json!(["destroy"]),
        json!((0..33).map(|i| (format!("e{i}"), json!("x"))).collect::<serde_json::Map<_, _>>()),
    ] {
        bad_materials.push(with("effects", bad));
    }
    for bad in [json!([""]), json!([5]), json!("brittle"), json!([long]), json!((0..33).map(|i| format!("t{i}")).collect::<Vec<_>>())] {
        bad_materials.push(with("tags", bad));
    }
    for bad in [
        json!({"x": "y"}),
        json!({"x": null}),
        json!({"x": 1.0e39}),
        json!({"": 1.0}),
        json!([1.0]),
        json!((0..33).map(|i| (format!("p{i}"), json!(1.0))).collect::<serde_json::Map<_, _>>()),
    ] {
        bad_materials.push(with("props", bad));
    }
    for bad in bad_materials {
        assert_eq!(refused(app, "body.define_material", bad.clone()).code, codes::INVALID_PARAMS, "{}", brief(&bad));
    }
    let e = refused(app, "body.define_material", with("name", json!(long)));
    assert!(e.message.contains("is not a material name") && e.message.len() < 400, "{e}");
    let e = refused(app, "body.define_material", with("density", json!(0.0)));
    assert!(e.message.contains("density must be"), "{e}");

    // body.destroy
    for bad in [
        json!({}),
        json!({"entity": 5}),
        json!({"entity": rod, "effect": ""}),
        json!({"entity": rod, "effect": long}),
        json!({"entity": rod, "effect": 5}),
        json!({"entity": rod, "now": true}),
    ] {
        assert_eq!(refused(app, "body.destroy", bad.clone()).code, codes::INVALID_PARAMS, "{}", brief(&bad));
    }
    fails(app, "body.destroy", json!({"entity": gone}), codes::NOT_FOUND);
    fails(app, "body.destroy", json!({"entity": pin}), codes::BAD_STATE);
    let e = fails(app, "body.destroy", json!({"entity": hand}), codes::BAD_STATE);
    assert!(e.hint_text().is_some_and(|h| h.contains("hand.leave")), "{e}");

    // 10 000 materials, one call each: the table takes 256, and says so from then on.
    let (mut defined, mut full) = (0, 0);
    for i in 0..10_000 {
        let p = json!({"name": format!("m{i}"), "density": 1000.0 + i as f32, "friction": 0.5});
        match app.call("body.define_material", p.clone()) {
            Ok(_) => defined += 1,
            Err(e) => {
                assert_eq!(e.code, codes::BAD_STATE, "{e}");
                full += 1;
                if full == 1 {
                    let e = fails(app, "body.define_material", p, codes::BAD_STATE);
                    assert!(e.message.contains("the table is full (256 materials)"), "{e}");
                    assert_eq!(e.data["max_materials"], 256, "{e}");
                }
            }
        }
    }
    assert_eq!((defined, full), (256 - 9, 10_000 - (256 - 9)));
    assert_eq!(materials(app)["materials"].as_object().unwrap().len(), 256);
    // One that is there can still be replaced.
    assert_eq!(call(app, "body.define_material", json!({"name": "m7", "density": 5.0, "friction": 0.5}))["replaced"], true);
    step(app, 3);
    all_finite(app);
}

// ------------------------------------------------------------------------------------ scripts

/// At its `vars.wait`-th tick after the first: `gv.try_call(vars.method, vars.params)`, inside
/// the tick (on_tick runs in the Tick stage). What came of it stays in its vars.
const CALLER: &str = r#"
function on_tick(self, dt)
	local wait = self.vars.wait
	if wait == nil then return end
	if wait > 0 then
		self.vars.wait = wait - 1
		return
	end
	self.vars.wait = nil
	local result, err = gv.try_call(self.vars.method, self.vars.params)
	self.vars.ok = err == nil
	if err ~= nil then self.vars.error = err.message end
	self.vars.ran = gv.tick()
end
"#;

/// On a body: tells `vars.witness` what it hears of its own end and what it can still read of
/// itself then. With `vars.also` it destroys that body too, from inside the signal's delivery.
const MOURNER: &str = r#"
function on_destroyed(self, data)
	if self.vars.also ~= nil then
		gv.call("body.destroy", { entity = self.vars.also })
	end
	gv.signal(self.vars.witness, "report", {
		from = self.entity,
		tick = gv.tick(),
		data = data,
		alive = gv.exists(self.entity),
		body = gv.get(self.entity, "body.Body"),
		mark = gv.get(self.entity, "body.Destroy"),
		info = gv.call("body.info", { entity = self.entity }),
	})
end
"#;

/// Keeps what mourners report (its vars are state, so the reports are in the state hash).
const WITNESS: &str = r#"
function on_report(self, data)
	local reports = self.vars.reports or {}
	table.insert(reports, data)
	self.vars.reports = reports
end
"#;

/// A folder with the package of the scripts above.
fn scripted(name: &str) -> PathBuf {
    let root = tmp(name);
    package(
        &root,
        "bodytest",
        &[("scripts/caller.lua", CALLER.into()), ("scripts/mourner.lua", MOURNER.into()), ("scripts/witness.lua", WITNESS.into())],
    );
    root
}

fn witness(app: &mut App) -> Entity {
    let c = json!({"script.Script": {"src": "bodytest:/scripts/witness.lua"}});
    ent(&call(app, "entity.spawn", json!({"name": "witness", "components": c}))["entity"])
}

/// `body` tells `witness` of its end (and takes `also` with it).
fn mourn(app: &mut App, body: Entity, witness: Entity, also: Option<Entity>) {
    let mut vars = json!({"witness": witness});
    if let Some(also) = also {
        vars["also"] = json!(also);
    }
    set_component(app, body, "script.Script", json!({"src": "bodytest:/scripts/mourner.lua", "vars": vars}));
}

/// An entity whose script calls `method` inside its `wait`-th tick from now (0 = the next one).
fn caller(app: &mut App, wait: u32, method: &str, params: Value) -> Entity {
    let c = json!({"script.Script": {"src": "bodytest:/scripts/caller.lua", "vars": {"wait": wait, "method": method, "params": params}}});
    ent(&call(app, "entity.spawn", json!({"name": "caller", "components": c}))["entity"])
}

fn script(app: &mut App, e: Entity) -> Value {
    let s = component(app, e, "script.Script");
    assert_eq!((s["enabled"].clone(), s["error"].clone()), (json!(true), json!(null)), "the script of {e} failed: {s}");
    s
}

fn reports(app: &mut App, witness: Entity) -> Vec<Value> {
    script(app, witness)["vars"].get("reports").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn part_entities(app: &mut App) -> Vec<Entity> {
    call(app, "build.state", json!({}))["parts"].as_array().unwrap().iter().map(|p| ent(&p["entity"])).collect()
}

// ------------------------------------------------------------------------------------ destroy

/// `body.destroy` between ticks only marks the body. The next tick announces it once (the
/// `destroyed` signal with what it was and where), the script on the body hears it while the
/// body is still there to read, and at the end of that tick the body is gone. Saving and
/// restoring at any point in between ends in the same state.
#[test]
fn a_destroyed_body_is_announced_once_and_then_removed() {
    let root = scripted("destroy");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let witness = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    let rod = spawn(app, "rod_7", [0.1, 0.006], 0);
    mourn(app, gear, witness, None);
    step(app, 20);
    assert_eq!(reports(app, witness), Vec::<Value>::new());
    let before = app.snapshot().unwrap();

    let r = call(app, "body.destroy", json!({"entity": gear}));
    assert_eq!(r, json!({"entity": gear, "effect": "destroy_plastic", "already": false}), "POM's destroy effect");
    // That is all the call does: a mark. The body is there, nothing was sent, no tick ran.
    assert!(app.world.is_alive(gear));
    assert_eq!(component(app, gear, "body.Destroy"), json!({"effect": null, "announced": false}));
    assert_eq!(info(app, gear)["destroying"], true);
    assert_eq!(reports(app, witness), Vec::<Value>::new());
    assert_eq!(
        call(app, "body.destroy", json!({"entity": gear, "effect": "pop"})),
        json!({"entity": gear, "effect": "destroy_plastic", "already": true}),
        "marked once"
    );
    let (marked, at, tick) = (app.snapshot().unwrap(), pos(app, gear), app.world.tick);

    step(app, 1);
    let heard = reports(app, witness);
    assert_eq!(heard.len(), 1, "{heard:?}");
    let r = &heard[0];
    assert_eq!(
        (r["from"].clone(), r["data"]["entity"].clone(), r["data"]["material"].clone(), r["data"]["layer"].clone()),
        (json!(gear), json!(gear), json!("pom"), json!(0)),
        "{r}"
    );
    assert_eq!(r["data"]["effect"], "destroy_plastic", "the destroy effect of POM: {r}");
    let there = [f(&r["data"]["pos"][0]), f(&r["data"]["pos"][1])];
    assert!((there[0] - at[0]).abs() < 1e-3 && (there[1] - at[1]).abs() < 1e-3, "it lay at {at:?}, the signal says {there:?}");
    // The script on the body could still read all of it.
    assert_eq!(
        (r["alive"].clone(), r["body"]["material"].clone(), r["mark"]["announced"].clone()),
        (json!(true), json!("pom"), json!(true)),
        "{r}"
    );
    assert_eq!((r["info"]["resolved"].clone(), r["info"]["destroying"].clone()), (json!("pom"), json!(true)), "{r}");
    // At the end of that tick it is gone; nothing else is.
    assert_eq!(app.world.tick, tick + 1);
    assert!(!app.world.is_alive(gear));
    assert_eq!(part_entities(app), vec![rod]);
    let after = app.snapshot().unwrap();
    step(app, 30);
    assert_eq!(reports(app, witness).len(), 1, "announced once");
    let end = app.state_hash_hex();

    // Restored after the tick, at the mark, and before it: the same end.
    app.restore(&after).unwrap();
    step(app, 30);
    assert_eq!(app.state_hash_hex(), end, "restored after the removal");
    app.restore(&marked).unwrap();
    assert!(app.world.is_alive(gear) && reports(app, witness).is_empty());
    step(app, 31);
    assert_eq!(app.state_hash_hex(), end, "restored at the mark");
    assert_eq!(reports(app, witness).len(), 1);
    app.restore(&before).unwrap();
    call(app, "body.destroy", json!({"entity": gear}));
    step(app, 31);
    assert_eq!(app.state_hash_hex(), end, "restored before the call");
    // The image itself, as JSON and back: the mark is state like any other.
    app.restore(&marked).unwrap();
    let image = call(app, "snapshot.export", json!({"format": "json"}));
    call(app, "snapshot.import", json!({"format": "json", "data": image}));
    step(app, 31);
    assert_eq!(app.state_hash_hex(), end, "through a JSON image");
    all_finite(app);
}

/// A body marked while the signals of a tick are delivered (by a script that hears another
/// one's end) was not announced in that tick: it stays, marked, and the next tick announces
/// and removes it. A snapshot between the two ticks has the mark.
#[test]
fn a_body_marked_while_signals_are_delivered_is_announced_by_the_next_tick() {
    let root = scripted("cascade");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let witness = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    let rod = spawn(app, "rod_7", [0.1, 0.006], 0);
    let wheel = spawn(app, "wheel", [-0.1, 0.03], 0);
    mourn(app, gear, witness, Some(rod));
    mourn(app, rod, witness, None);
    step(app, 20);
    call(app, "body.destroy", json!({"entity": gear, "effect": "pop"}));
    step(app, 1);
    let heard = reports(app, witness);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!((heard[0]["from"].clone(), heard[0]["data"]["effect"].clone()), (json!(gear), json!("pop")));
    assert!(!app.world.is_alive(gear));
    assert!(app.world.is_alive(rod), "marked during the delivery: not announced yet, so not removed");
    assert_eq!(component(app, rod, "body.Destroy"), json!({"effect": null, "announced": false}));
    let between = app.snapshot().unwrap();
    step(app, 1);
    let heard = reports(app, witness);
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!((heard[1]["from"].clone(), heard[1]["data"]["material"].clone()), (json!(rod), json!("steel")));
    assert_eq!(heard[1]["tick"].as_u64().unwrap(), heard[0]["tick"].as_u64().unwrap() + 1, "the tick after");
    assert!(!app.world.is_alive(rod));
    assert_eq!(part_entities(app), vec![wheel]);
    step(app, 20);
    let end = app.state_hash_hex();
    assert_eq!(reports(app, witness).len(), 2);
    app.restore(&between).unwrap();
    step(app, 21);
    assert_eq!(app.state_hash_hex(), end);
}

/// A script that destroys a body inside its tick: the same tick announces and removes it.
#[test]
fn a_body_destroyed_by_a_script_in_its_tick_is_gone_after_that_tick() {
    let root = scripted("in_tick");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let witness = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    mourn(app, gear, witness, None);
    let caller = caller(app, 2, "body.destroy", json!({"entity": gear, "effect": "pop"}));
    step(app, 2);
    assert!(app.world.is_alive(gear) && reports(app, witness).is_empty() && script(app, caller)["vars"].get("ok").is_none());
    step(app, 1);
    let s = script(app, caller);
    assert_eq!(s["vars"]["ok"], true, "{s}");
    let heard = reports(app, witness);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(
        (heard[0]["data"]["effect"].clone(), heard[0]["tick"].clone()),
        (json!("pop"), s["vars"]["ran"].clone()),
        "announced in the tick of the call"
    );
    assert!(!app.world.is_alive(gear), "and gone at its end");
    step(app, 5);
    assert_eq!(reports(app, witness).len(), 1);
}

/// A player's hand as `hand.state` reports it.
fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

/// Player 1's hand comes down over `part` and grips it (tests/workshop.rs `pick`).
fn pick(app: &mut App, part: Entity) {
    let c = pos(app, part);
    let layer = app.world.get::<gv_physics::DepthLayer>(part).map(|l| l.index);
    let mut y = c[1] + 0.08;
    loop {
        assert!(y > c[1] - 0.08, "nothing of {part} under x = {}", c[0]);
        let q = json!({"center": [c[0], y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": layer});
        if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            break;
        }
        y -= 0.0005;
    }
    call(app, "hand.move", json!({"player": 1, "to": [c[0], y + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    call(app, "hand.move", json!({"player": 1, "to": [c[0], y]}));
    step(app, 30);
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    let h = hand(app, 1);
    assert_eq!(h["grip"]["target"], json!(part), "the hand grips {part}: {h}");
}

/// A hand that holds a destroyed body lets go; what hung on the body goes with it; a rope goes
/// whole; and `build.delete` stays the silent removal: no signal.
#[test]
fn what_held_a_destroyed_body_lets_go() {
    let root = scripted("held");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let witness = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    step(app, 40);
    pick(app, gear);
    call(app, "hand.move", json!({"player": 1, "to": [0.0, 0.12]}));
    step(app, 60);
    assert!(pos(app, gear)[1] > 0.06, "carried: {:?}", pos(app, gear));
    call(app, "body.destroy", json!({"entity": gear}));
    step(app, 1);
    assert!(!app.world.is_alive(gear));
    let h = hand(app, 1);
    assert_eq!(h["grip"], json!(null), "the hand let go: {h}");
    assert!(app.world.is_alive(ent(&h["entity"])));
    assert_eq!(app.world.store::<gv_physics::Joint>().len(), 0, "its grip joint is gone");
    step(app, 30);

    // A part with a pin in it and a rod screwed to it: the pin and the screw go with it.
    let plate = spawn(app, "rod_11", [0.2, 0.2], 1);
    let rod = spawn(app, "rod_7", [0.2, 0.2], 2);
    // (A screw item did it until stage 7: the screw is joint.make's.)
    call(app, "joint.make", json!({"kind": "screw", "a": plate, "b": rod, "at": [0.2, 0.2]}));
    let st = call(app, "build.state", json!({}));
    assert_eq!(st["fasteners"].as_array().unwrap().len(), 1, "{st}");
    mourn(app, plate, witness, None);
    call(app, "body.destroy", json!({"entity": plate}));
    step(app, 1);
    let st = call(app, "build.state", json!({}));
    assert_eq!((st["fasteners"].clone(), part_entities(app)), (json!([]), vec![rod]), "{st}");
    assert_eq!(reports(app, witness).len(), 1, "only the destroyed body is announced");

    // A rope goes whole when one of its segments is destroyed; one signal, to that segment.
    let rope: Vec<Entity> = call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.2, 0.1], "layer": 2}))["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(ent)
        .collect();
    assert!(rope.len() > 4);
    step(app, 5);
    mourn(app, rope[3], witness, None);
    let i = info(app, rope[3]);
    assert_eq!((i["material"].clone(), i["known"].clone()), (json!("steel"), json!(true)), "rope segments are steel: {i}");
    call(app, "body.destroy", json!({"entity": rope[3]}));
    step(app, 1);
    assert!(rope.iter().all(|s| !app.world.is_alive(*s)));
    let heard = reports(app, witness);
    assert_eq!((heard.len(), heard[1]["from"].clone()), (2, json!(rope[3])));

    // build.delete: the silent removal for editing.
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    mourn(app, gear, witness, None);
    step(app, 2);
    call(app, "build.delete", json!({"entity": gear}));
    step(app, 3);
    assert!(!app.world.is_alive(gear));
    assert_eq!(reports(app, witness).len(), 2, "nothing is announced");
    // A body that is no part (the floor) can be destroyed as well.
    let floor = app.world.find_by_name("floor")[0];
    assert_eq!(call(app, "body.destroy", json!({"entity": floor}))["already"], false);
    step(app, 1);
    assert!(!app.world.is_alive(floor));
    step(app, 10);
    all_finite(app);
}

// ------------------------------------------------------------------------------------ principle 5

/// A small machine in motion: a gear and a marble falling onto a floor beside a rod and a wheel,
/// a witness, and mourners on the gear and the rod. Returns (witness, gear, rod).
fn in_motion(app: &mut App) -> (Entity, Entity, Entity) {
    let witness = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.08], 0);
    let rod = spawn(app, "rod_7", [0.03, 0.03], 0);
    spawn(app, "wheel", [-0.08, 0.05], 0);
    spawn(app, "marble", [0.004, 0.14], 0);
    call(app, "physics.set_velocity", json!({"entity": rod, "linvel": [0.0, 0.0], "angvel": 3.0}));
    mourn(app, gear, witness, None);
    mourn(app, rod, witness, None);
    step(app, 6);
    (witness, gear, rod)
}

/// The methods of the body plugin that change something, with params for the machine above.
fn mutating(gear: Entity, rod: Entity) -> Vec<(&'static str, Value)> {
    vec![
        ("body.set", json!({"entity": rod, "material": "copper", "friction": 0.9, "restitution": 0.6})),
        (
            "body.define_material",
            json!({"name": "pom", "density": 5640.0, "friction": 0.05, "restitution": 0.7, "effects": {"destroy": "crack"}}),
        ),
        ("body.destroy", json!({"entity": gear})),
        // A copy of the turning rod, with its mourner script and vars, beside the machine.
        ("body.copy", json!({"entity": rod, "at": [0.25, 0.05], "turn": 0.4})),
    ]
}

/// The list above is every mutating method of the group.
#[test]
fn the_mutating_methods_are_the_tested_ones() {
    let e = engine_over(&[], Some("none"));
    let mut mutating: Vec<&str> = e.app.api.infos().filter(|i| i.group == "body" && i.mutates).map(|i| i.name).collect();
    mutating.sort_unstable();
    assert_eq!(mutating, ["body.copy", "body.define_material", "body.destroy", "body.set"]);
    let mut tested: Vec<&str> = self::mutating(Entity::from_bits(0), Entity::from_bits(0)).into_iter().map(|(m, _)| m).collect();
    tested.sort_unstable();
    assert_eq!(tested, mutating);
    let all: Vec<&str> = e.app.api.infos().filter(|i| i.group == "body").map(|i| i.name).collect();
    assert_eq!(all.len(), 6, "{all:?}");
}

/// Principle 5 of ADR 0009 for every mutating method, called between ticks: it only writes
/// state, so "call, snapshot, step" ends where "restore, step" ends, and what the call set in
/// motion (the `destroyed` signal) happens in both.
#[test]
fn a_call_between_ticks_only_writes_state() {
    let root = scripted("between");
    for i in 0..4 {
        let mut e = floor_over(&[&root]);
        let app = &mut e.app;
        let (witness, gear, rod) = in_motion(app);
        let (method, params) = mutating(gear, rod).swap_remove(i);
        let untouched = app.state_hash_hex();
        call(app, method, params);
        assert_ne!(app.state_hash_hex(), untouched, "{method} changed the state");
        let image = app.snapshot().unwrap();
        call(app, "snapshot.save", json!({"slot": "called"}));
        step(app, 45);
        let (end, heard) = (app.state_hash_hex(), reports(app, witness));
        assert_eq!(heard.len(), usize::from(method == "body.destroy"), "{method}: {heard:?}");
        app.restore(&image).unwrap();
        step(app, 45);
        assert_eq!((app.state_hash_hex(), reports(app, witness)), (end.clone(), heard.clone()), "{method}: restore, step");
        call(app, "snapshot.load", json!({"slot": "called"}));
        step(app, 45);
        assert_eq!((app.state_hash_hex(), reports(app, witness)), (end, heard), "{method}: snapshot.load, step");
        all_finite(app);
    }
}

/// The same for a call a Luau script makes inside a tick: a snapshot taken after that tick
/// (and one taken before it) steps to the same state as the run that went on.
#[test]
fn a_call_from_a_script_inside_a_tick_only_writes_state() {
    let root = scripted("inside");
    for i in 0..4 {
        let mut e = floor_over(&[&root]);
        let app = &mut e.app;
        let (witness, gear, rod) = in_motion(app);
        let (method, params) = mutating(gear, rod).swap_remove(i);
        let caller = caller(app, 2, method, params);
        step(app, 2);
        assert!(script(app, caller)["vars"].get("ok").is_none(), "{method}: not called yet");
        let before = app.snapshot().unwrap();
        step(app, 1);
        let s = script(app, caller);
        assert_eq!(s["vars"]["ok"], true, "{method}: {s}");
        let after = app.snapshot().unwrap();
        step(app, 45);
        let (end, heard) = (app.state_hash_hex(), reports(app, witness));
        assert_eq!(heard.len(), usize::from(method == "body.destroy"), "{method}: {heard:?}");
        app.restore(&after).unwrap();
        step(app, 45);
        assert_eq!(
            (app.state_hash_hex(), reports(app, witness)),
            (end.clone(), heard.clone()),
            "{method}: restored after the tick of the call"
        );
        app.restore(&before).unwrap();
        step(app, 46);
        assert_eq!((app.state_hash_hex(), reports(app, witness)), (end, heard), "{method}: restored before it");
        all_finite(app);
    }
}

/// What a script gets wrong is an error it can read, not a broken tick: `gv.try_call` returns
/// the refusal, and numbers that are none (NaN, infinity: null on the way in) state nothing.
#[test]
fn a_script_gets_the_same_refusals() {
    let root = scripted("refusals");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    step(app, 2);
    let was = mass_props(app, rod);
    let unknown = caller(app, 0, "body.set", json!({"entity": rod, "material": "coper"}));
    let negative = caller(app, 0, "body.set", json!({"entity": rod, "volume": -1.0}));
    let empty = caller(app, 0, "body.define_material", json!({"name": "", "density": 1.0, "friction": 0.5}));
    let dead = caller(app, 0, "body.destroy", json!({"entity": "999v0"}));
    step(app, 2);
    for (e, says) in
        [(unknown, "unknown material 'coper'"), (negative, "volume must be > 0"), (empty, "is not a material name"), (dead, "999v0")]
    {
        let s = script(app, e);
        assert_eq!(s["vars"]["ok"], false, "{s}");
        assert!(s["vars"]["error"].as_str().unwrap().contains(says), "{s}");
    }
    assert_eq!(mass_props(app, rod), was);
    // NaN and infinity from Lua arrive as null: an optional value not stated.
    let r = call(
        app,
        "script.eval",
        json!({"code": format!("return gv.call('body.set', {{entity = '{rod}', volume = 0/0, friction = 1/0}})")}),
    );
    assert_eq!(r["result"]["overrides"], json!(["volume"]), "{r}");
    assert_eq!(mass_props(app, rod), was);
    let r = app
        .call("script.eval", json!({"code": "return gv.call('body.define_material', {name = 'void', density = 0/0, friction = 0.5})"}))
        .unwrap_err();
    assert!(r.message.contains("body.define_material: invalid type: null, expected f32"), "{r}");
    step(app, 3);
    all_finite(app);
}

// ------------------------------------------------------------------------------------ images

/// `bytes` with every occurrence of the f32 `was` (as postcard writes it) replaced by `now`.
fn with_f32(bytes: &[u8], was: f32, now: f32) -> Vec<u8> {
    let (was, now) = (was.to_le_bytes(), now.to_le_bytes());
    let mut out = bytes.to_vec();
    let mut found = 0;
    for i in 0..out.len().saturating_sub(3) {
        if out[i..i + 4] == was {
            out[i..i + 4].copy_from_slice(&now);
            found += 1;
        }
    }
    assert!(found > 0, "the image does not hold {was:?}");
    out
}

/// An image is a way in like any other: a snapshot whose bodies or table say what they must
/// not (a JSON image edited by hand, a binary one with other bytes) is refused whole, with a
/// message that names the component or the resource and the rule, and the world stays what it
/// was. Saves are read by the same decoder.
#[test]
fn a_hostile_image_is_refused() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 1);
    let volume = f(&component(app, rod, "body.Body")["volume"]);
    let good = call(app, "snapshot.export", json!({"format": "json"}));
    assert!(good["resources"]["body.Materials"]["materials"]["steel"]["density"].is_number(), "the table is in the image");

    let bodies: Vec<(&str, Value, &str)> = vec![
        ("volume", json!(-1.0), "volume must be > 0"),
        ("volume", json!(0.0), "volume must be > 0"),
        ("volume", json!(1.0e30), "volume must be > 0"),
        ("volume", json!("big"), "body.Body"),
        ("friction", json!(11.0), "friction must be 0..=10"),
        ("friction", json!(-0.1), "friction must be 0..=10"),
        ("restitution", json!(1.5), "restitution must be 0..=1"),
        ("look", json!("x".repeat(1000)), "look must be"),
        ("material", json!("m".repeat(100)), "at most 64 bytes"),
        ("material", json!(5), "body.Body"),
        ("colour", json!("red"), "colour"),
    ];
    for (field, bad, says) in bodies {
        let mut image = good.clone();
        image_row(&mut image, "body.Body", rod)[field] = bad.clone();
        let e = refused(app, "snapshot.import", json!({"format": "json", "data": image}));
        assert!(e.message.contains("body.Body") && e.message.contains(says), "body.{field} = {}: {e}", brief(&bad));
    }
    type Spoil = Box<dyn Fn(&mut Value)>;
    let tables: Vec<(&str, Spoil, &str)> = vec![
        ("density 0", Box::new(|t| t["materials"]["steel"]["density"] = json!(0.0)), "density must be"),
        ("huge friction", Box::new(|t| t["materials"]["steel"]["friction"] = json!(1.0e38)), "friction must be"),
        ("bounce 2", Box::new(|t| t["materials"]["steel"]["restitution"] = json!(2.0)), "restitution must be"),
        ("a default that is no material", Box::new(|t| t["default"] = json!("nothing")), "not one of the materials"),
        ("a name that is none", Box::new(|t| t["materials"]["Bad Name"] = material(1000.0, 0.5)), "is not a material name"),
        ("a property that is no number", Box::new(|t| t["materials"]["steel"]["props"] = json!({"x": "y"})), "body.Materials"),
        ("an unknown field", Box::new(|t| t["materials"]["steel"]["colour"] = json!("red")), "colour"),
        ("no density", Box::new(|t| drop(t["materials"]["steel"].as_object_mut().unwrap().remove("density"))), "density"),
    ];
    for (what, spoil, says) in tables {
        let mut image = good.clone();
        spoil(&mut image["resources"]["body.Materials"]);
        let e = refused(app, "snapshot.import", json!({"format": "json", "data": image}));
        assert!(e.message.contains("body.Materials") && e.message.contains(says), "{what}: {e}");
    }

    // The binary image: the rod's volume and steel's density, as other bytes. The refusal names
    // the column or the resource (postcard keeps no message of the rule; the JSON image has it).
    let (bytes, hash) = (app.snapshot().unwrap(), app.state_hash_hex());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 0.0, 1.0e30] {
        let e = app.restore(&with_f32(&bytes, volume, bad)).expect_err("a body with such a volume").to_string();
        assert!(e.contains("snapshot refused") && e.contains("'body.Body'") && e.len() < 1000, "volume {bad}: {e}");
        let e = app.restore(&with_f32(&bytes, 7850.0, bad)).expect_err("a material with such a density").to_string();
        assert!(e.contains("snapshot refused") && e.contains("'body.Materials'") && e.len() < 1000, "density {bad}: {e}");
        assert_eq!(app.state_hash_hex(), hash, "a refused image changes nothing");
    }
    // What was not spoiled is taken: the image itself, and the same volume written again.
    app.restore(&with_f32(&bytes, volume, volume)).unwrap();
    call(app, "snapshot.import", json!({"format": "json", "data": good}));
    assert_eq!(app.state_hash_hex(), hash);
    step(app, 2);
    all_finite(app);
}

// ------------------------------------------------------------------------------------ the tick's pass

/// The row of `e` in a column of a JSON image (`snapshot.export {format: "json"}`).
fn image_row<'a>(image: &'a mut Value, column: &str, e: Entity) -> &'a mut Value {
    let rows = image["components"][column].as_array_mut().unwrap_or_else(|| panic!("no column {column}"));
    let row = rows.iter_mut().find(|r| r[0] == json!(e)).unwrap_or_else(|| panic!("{e} has no {column}"));
    &mut row[1]
}

/// A machine that runs without changing layers writes no visual: `build.follow` (Tick 520)
/// keeps every part and rope (and pin and fastener) drawn where it belongs and borrows a
/// `render.Visual` for writing only when its depth or its drawing changes. That is what lets
/// `body.apply` return at once also when every part states a look (docs/systems/body.md,
/// "Cost": while every part's visual was written every tick, the part limit made of copper
/// cost 1.65 % of the tick). A part that changes its layer is drawn at the new depth.
#[test]
fn a_tick_at_rest_writes_no_visual() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    let gear = spawn(app, "gear_20", [0.1, 0.03], 1);
    call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.2, 0.01], "layer": 0}));
    for part in [rod, gear] {
        call(app, "body.set", json!({"entity": part, "material": "copper"}));
    }
    // Everything comes to rest (the rope's drawing follows its segments while they move).
    step(app, 240);
    let depth = |app: &mut App, e: Entity| component(app, e, "render.Visual")["z"].as_f64().unwrap();
    let (version, rod_z, gear_z) = (app.world.store_version::<gv_render::Visual>(), depth(app, rod), depth(app, gear));
    assert_ne!(rod_z, gear_z, "two layers, two depths");
    step(app, 30);
    assert_eq!(app.world.store_version::<gv_render::Visual>(), version, "30 ticks at rest wrote no visual");
    assert_eq!((look(app, rod), look(app, gear)), ("pm/copper".to_string(), "pm/copper".to_string()));
    // A raw write of a look is still put right by the next tick.
    call(app, "entity.patch", json!({"entity": rod, "component": "render.Visual", "pointer": "/material", "value": "pm/glass"}));
    step(app, 1);
    assert_eq!(look(app, rod), "pm/copper");
    // The gear moves to the rod's layer: it is drawn at that depth by the next tick.
    call(app, "entity.set", json!({"entity": gear, "components": {"physics.DepthLayer": {"index": 0}}}));
    step(app, 1);
    assert_eq!(depth(app, gear), rod_z, "the gear is drawn on its new layer");
}

/// The tick asks every body only when something a body's application reads or writes may have
/// been written since it last asked (the write versions of gv_core). Whatever the way of
/// writing, the next tick puts it right; and what no body speaks for is left as written.
#[test]
fn the_tick_notices_every_way_of_writing() {
    let root = scripted("notices");
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    let gear = spawn(app, "gear_20", [0.1, 0.1], 0);
    call(app, "body.set", json!({"entity": gear, "look": "pm/copper"}));
    let (was, gear_was) = (mass_props(app, rod), mass_props(app, gear));
    // Some quiet ticks before every write: by then the tick has nothing to ask.
    let right = |app: &mut App, what: &str| {
        step(app, 1);
        assert_eq!(
            (friction(app, rod), restitution(app, rod), mass_props(app, rod), look(app, rod)),
            (0.5, 0.0, was.clone(), String::new()),
            "{what}: the rod"
        );
        assert_eq!(
            (friction(app, gear), mass_props(app, gear), look(app, gear)),
            (0.5, gear_was.clone(), "pm/copper".to_string()),
            "{what}: the gear"
        );
        step(app, 4);
    };
    right(app, "as spawned");
    let patch = |app: &mut App, e: Entity, component: &str, pointer: &str, value: Value| {
        call(app, "entity.patch", json!({"entity": e, "component": component, "pointer": pointer, "value": value}));
    };

    patch(app, rod, "physics.Collider", "/friction", json!(0.77));
    assert_eq!(friction(app, rod), 0.77, "a raw write is only that");
    right(app, "entity.patch of the collider");

    let mut c = component(app, rod, "physics.Collider");
    c["restitution"] = json!(0.4);
    set_component(app, rod, "physics.Collider", c);
    right(app, "entity.set of the collider");

    let mut m = component(app, rod, "physics.MassProps");
    m["mass"] = json!(was.mass * 3.0);
    set_component(app, rod, "physics.MassProps", m);
    step(app, 1);
    // The mass is the body's again (the inertia is scaled with it, from three times too much).
    let now = mass_props(app, rod);
    assert!(close(now.mass, was.mass, 1e-6) && close(now.inertia.unwrap(), was.inertia.unwrap() / 3.0, 1e-5), "{now:?} was {was:?}");
    set_component(app, rod, "physics.MassProps", serde_json::to_value(&was).unwrap());
    right(app, "entity.set of the mass");

    call(
        app,
        "script.eval",
        json!({"code": format!("gv.call('entity.patch', {{entity = '{rod}', component = 'physics.Collider', pointer = '/friction', value = 0.11}})")}),
    );
    assert_eq!(friction(app, rod), 0.11);
    right(app, "a script between ticks");

    // A script inside a tick (Tick 100): the same tick applies it (Tick 185), before its physics.
    let inside =
        caller(app, 0, "entity.patch", json!({"entity": rod, "component": "physics.Collider", "pointer": "/friction", "value": 0.22}));
    step(app, 1);
    assert_eq!(script(app, inside)["vars"]["ok"], true);
    assert_eq!(friction(app, rod), 0.5, "applied in the tick of the write");
    call(app, "entity.despawn", json!({"entity": inside}));
    right(app, "a script inside a tick");

    app.world.get_mut::<Collider>(rod).unwrap().friction = 0.33;
    right(app, "a typed write");
    app.world.store_mut::<MassProps>().get_mut(gear).unwrap().mass *= 2.0;
    step(app, 1);
    assert!(close(mass_props(app, gear).mass, gear_was.mass, 1e-6));
    app.world.insert(gear, gear_was.clone());
    right(app, "a typed write to the column");

    // A look: the gear states one, so its visual is the body's; the rod states none, so its
    // visual is whoever wrote it last.
    patch(app, gear, "render.Visual", "/material", json!("pm/steel_brushed"));
    patch(app, rod, "render.Visual", "/material", json!("pm/brass"));
    step(app, 1);
    assert_eq!((look(app, gear), look(app, rod)), ("pm/copper".to_string(), "pm/brass".to_string()));
    step(app, 3);
    assert_eq!(look(app, rod), "pm/brass", "and it stays");
    patch(app, rod, "render.Visual", "/material", json!(""));
    right(app, "a visual written raw");
    let visual = component(app, gear, "render.Visual");
    call(app, "entity.remove", json!({"entity": gear, "components": ["render.Visual"]}));
    step(app, 2);
    let mut other = visual.clone();
    other["material"] = json!("pm/glass");
    set_component(app, gear, "render.Visual", other);
    right(app, "a visual taken away and given back");

    // The table written raw.
    call(app, "world.set_resource", json!({"name": "body.Materials", "pointer": "/materials/steel/friction", "value": 0.31}));
    step(app, 1);
    assert_eq!((friction(app, rod), friction(app, gear)), (0.31, 0.5), "the gear states its own");
    call(app, "world.set_resource", json!({"name": "body.Materials", "pointer": "/materials/steel/friction", "value": 0.5}));
    right(app, "the table written raw");

    // An image taken between a raw write and the tick: restored, the next tick applies it.
    patch(app, rod, "physics.Collider", "/friction", json!(0.77));
    let image = app.snapshot().unwrap();
    call(app, "snapshot.save", json!({"slot": "raw"}));
    right(app, "the run that went on");
    app.restore(&image).unwrap();
    assert_eq!(friction(app, rod), 0.77);
    right(app, "restore");
    call(app, "snapshot.load", json!({"slot": "raw"}));
    assert_eq!(friction(app, rod), 0.77);
    right(app, "snapshot.load");
    // An image edited by hand.
    let mut image = call(app, "snapshot.export", json!({"format": "json"}));
    image_row(&mut image, "physics.Collider", rod)["friction"] = json!(0.66);
    image_row(&mut image, "render.Visual", gear)["material"] = json!("pm/glass");
    call(app, "snapshot.import", json!({"format": "json", "data": image}));
    assert_eq!((friction(app, rod), look(app, gear)), (0.66, "pm/glass".to_string()));
    right(app, "snapshot.import");

    // A body given to something that had none, and taken away again.
    let c = json!({"core.Transform2D": {"pos": [0.3, 0.3]}, "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.01}}, "friction": 0.05, "restitution": 0.9}});
    let ball = ent(&call(app, "entity.spawn", json!({"components": c}))["entity"]);
    step(app, 3);
    assert_eq!((friction(app, ball), restitution(app, ball)), (0.05, 0.9), "no body: its collider is its own");
    set_component(app, ball, "body.Body", json!({"material": "rubber"}));
    step(app, 1);
    let rubber = materials(app)["materials"]["rubber"].clone();
    assert_eq!((friction(app, ball), restitution(app, ball)), (f(&rubber["friction"]), f(&rubber["restitution"])));
    step(app, 3);
    call(app, "entity.remove", json!({"entity": ball, "components": ["body.Body"]}));
    patch(app, ball, "physics.Collider", "/friction", json!(0.07));
    step(app, 3);
    assert_eq!(friction(app, ball), 0.07, "no body again");
    call(app, "entity.despawn", json!({"entity": ball}));
    right(app, "a body come and gone");
    all_finite(app);
}

/// Not asking is the same as asking and finding nothing to write: a run in which things are
/// written raw between and inside ticks ends, tick by tick, in the state of the same run with
/// every body asked before every tick (a restore gives every column a new write version).
#[test]
fn a_tick_that_asks_no_body_is_the_tick_that_asks_them_all() {
    let root = scripted("asks");
    let run = |ask: bool| -> Vec<String> {
        let mut e = floor_over(&[&root]);
        let app = &mut e.app;
        let (_, gear, rod) = in_motion(app);
        call(app, "body.set", json!({"entity": gear, "look": "pm/copper"}));
        caller(app, 7, "entity.patch", json!({"entity": rod, "component": "physics.Collider", "pointer": "/restitution", "value": 0.8}));
        caller(app, 21, "world.set_resource", json!({"name": "body.Materials", "pointer": "/materials/steel/density", "value": 2000.0}));
        let mut hashes = Vec::new();
        for tick in 0..40 {
            match tick {
                3 => drop(call(
                    app,
                    "entity.patch",
                    json!({"entity": rod, "component": "physics.Collider", "pointer": "/friction", "value": 0.02}),
                )),
                9 => drop(call(
                    app,
                    "entity.patch",
                    json!({"entity": gear, "component": "render.Visual", "pointer": "/material", "value": "pm/glass"}),
                )),
                14 => drop(call(
                    app,
                    "entity.patch",
                    json!({"entity": gear, "component": "body.Body", "pointer": "/material", "value": "brass"}),
                )),
                26 => drop(call(
                    app,
                    "entity.patch",
                    json!({"entity": rod, "component": "physics.MassProps", "pointer": "/mass", "value": 0.5}),
                )),
                33 => drop(call(app, "body.destroy", json!({"entity": gear}))),
                _ => {}
            }
            if ask {
                let image = app.snapshot().unwrap();
                app.restore(&image).unwrap();
            }
            step(app, 1);
            hashes.push(app.state_hash_hex());
        }
        all_finite(app);
        hashes
    };
    let (plain, asked) = (run(false), run(true));
    let first = plain.iter().zip(&asked).position(|(a, b)| a != b);
    assert_eq!(first, None, "the runs part at tick {first:?}: {plain:?} / {asked:?}");
    assert_eq!(plain.iter().collect::<std::collections::BTreeSet<_>>().len(), plain.len(), "the machine is in motion");
}

// ------------------------------------------------------------------------------------ impact thresholds

fn threshold(app: &App, e: Entity) -> Option<f32> {
    app.world.get::<gv_physics::Collider>(e).unwrap_or_else(|| panic!("{e} has no collider")).impact_threshold
}

/// `body.apply` writes the impact threshold of every body that can be hit: a dynamic body
/// whose mass is known reports hits harder than 3.5 times its weight at 9.81 m/s² (whatever
/// the world's gravity), at least 0.05 N; a body that states a threshold has that one; a
/// fixed body, and one whose mass physics derives from its shape, reports none of its own.
/// It follows the mass, it is written only when it differs, and a resting world is not
/// written at all.
#[test]
fn apply_writes_the_impact_threshold() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let weight = spawn(app, "weight", [0.0, 0.009], 0);
    // A light part heavier than the rule's floor: a weld rod of 1.7 g (a screw item of 2 g
    // until stage 7; the screw is 0.44 g now, under the floor).
    let screw = spawn(app, "weld_rod", [0.05, 0.02], 0);
    let floor = app.world.find_by_name("floor")[0];
    let light = {
        let c = json!({
            "core.Transform2D": {"pos": [0.1, 0.006]},
            "physics.RigidBody": {"kind": "dynamic"},
            "physics.Collider": {"shape": {"circle": {"radius": 0.005}}},
            "physics.MassProps": {"mass": 0.0005, "center": [0.0, 0.0]},
            "body.Body": {"material": "pom"},
        });
        ent(&call(app, "entity.spawn", json!({"name": "light", "components": c}))["entity"])
    };
    let derived = {
        let c = json!({
            "core.Transform2D": {"pos": [0.15, 0.006]},
            "physics.RigidBody": {"kind": "dynamic"},
            "physics.Collider": {"shape": {"circle": {"radius": 0.005}}},
            "body.Body": {"material": "pom"},
        });
        ent(&call(app, "entity.spawn", json!({"name": "derived", "components": c}))["entity"])
    };
    step(app, 1);
    let weight_of = |mass: f32| 3.5 * 9.81 * mass;
    assert_eq!(threshold(app, weight), Some(weight_of(0.04)));
    let rod_mass = f(&info(app, screw)["mass"]);
    assert!((rod_mass - 0.001665).abs() < 1e-5, "{rod_mass}");
    assert_eq!(threshold(app, screw), Some(weight_of(rod_mass)));
    assert_eq!(threshold(app, light), Some(0.05), "the floor of the rule");
    assert_eq!((threshold(app, floor), threshold(app, derived)), (None, None));
    // body.info says what it is, and `overrides` whether the body states it itself.
    let i = info(app, weight);
    assert_eq!((f(&i["impact_threshold"]), i["overrides"].to_string().contains("impact_threshold")), (weight_of(0.04), false), "{i}");
    assert_eq!(info(app, floor)["impact_threshold"], json!(null));
    // Not the world's gravity.
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -50.0]}));
    step(app, 2);
    assert_eq!(threshold(app, weight), Some(weight_of(0.04)));
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -0.981]}));
    // It follows the mass.
    let volume = f(&info(app, weight)["volume"]);
    call(app, "body.set", json!({"entity": weight, "material": "wood"}));
    let mass = mass_props(app, weight).mass;
    assert!((mass - 700.0 * volume).abs() < 1e-6 && mass < 0.01, "{mass}");
    assert_eq!(threshold(app, weight), Some(weight_of(mass)), "body.set applies at once");
    // A stated one wins, on a fixed body too; clearing it gives the rule back.
    let set = call(app, "body.set", json!({"entity": weight, "impact_threshold": 0.3}));
    assert_eq!((f(&set["impact_threshold"]), threshold(app, weight)), (0.3, Some(0.3)), "{set}");
    assert!(set["overrides"].to_string().contains("impact_threshold"), "{set}");
    assert_eq!(app.world.get::<gravivarg::body::Body>(weight).unwrap().impact_threshold, Some(0.3));
    call(app, "body.set", json!({"entity": floor, "impact_threshold": 2.5}));
    assert_eq!(threshold(app, floor), Some(2.5));
    step(app, 3);
    assert_eq!((threshold(app, weight), threshold(app, floor)), (Some(0.3), Some(2.5)));
    for part in [weight, floor] {
        let cleared = call(app, "body.set", json!({"entity": part, "clear": ["impact_threshold"]}));
        assert!(!cleared["overrides"].to_string().contains("impact_threshold"), "{cleared}");
        assert_eq!(app.world.get::<gravivarg::body::Body>(part).unwrap().impact_threshold, None);
    }
    assert_eq!((threshold(app, weight), threshold(app, floor)), (Some(weight_of(mass)), None));
    // A snapshot holds it: the field and the collider's value come back.
    call(app, "body.set", json!({"entity": screw, "impact_threshold": 0.7}));
    call(app, "snapshot.save", json!({"slot": "t"}));
    call(app, "body.set", json!({"entity": screw, "clear": ["impact_threshold"]}));
    assert_eq!(threshold(app, screw), Some(weight_of(rod_mass)));
    call(app, "snapshot.load", json!({"slot": "t"}));
    assert_eq!((threshold(app, screw), info(app, screw)["impact_threshold"].clone()), (Some(0.7), json!(0.7f32)));
    // What is no threshold.
    for bad in [json!(0), json!(-1), json!(1e39), json!(2e18), json!("hard"), json!([1]), json!(true)] {
        fails(app, "body.set", json!({"entity": screw, "impact_threshold": bad}), codes::INVALID_PARAMS);
    }
    fails(app, "body.set", json!({"entity": screw, "clear": ["threshold"]}), codes::INVALID_PARAMS);
    let c =
        json!({"body.Body": {"material": "steel", "impact_threshold": -1.0}, "physics.Collider": {"shape": {"circle": {"radius": 0.005}}}});
    fails(app, "entity.spawn", json!({"components": c}), codes::INVALID_PARAMS);
    // At rest nothing is written: the colliders' column stays at its version.
    step(app, 240);
    assert_eq!(call(app, "physics.stats", json!({}))["awake"], 0);
    let version = app.world.store_version::<gv_physics::Collider>();
    let hash = app.state_hash_hex();
    step(app, 120);
    assert_eq!(app.world.store_version::<gv_physics::Collider>(), version, "body.apply wrote a collider at rest");
    for part in [weight, screw, light, derived, floor] {
        assert!(!gravivarg::body::apply(app, part), "{part}: applying again writes nothing");
    }
    assert_eq!(app.world.store_version::<gv_physics::Collider>(), version);
    assert_ne!(app.state_hash_hex(), hash, "(the tick counts)");
}

/// The kinds of the catalog carry no threshold in their files: the body gives every part its
/// own when it is made, and a scene saved and loaded gives the same colliders.
#[test]
fn every_part_of_the_workshop_reports_hits() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    step(app, 1);
    let parts: Vec<Entity> = app.world.store::<gravivarg::build::Part>().iter().map(|(p, _)| p).collect();
    assert!(parts.len() > 20);
    for p in &parts {
        let mass = mass_props(app, *p).mass;
        assert_eq!(threshold(app, *p), Some((3.5 * 9.81 * mass).max(0.05)), "{p}: {} kg", mass);
    }
    let bench = app.world.find_by_name("bench")[0];
    assert_eq!(threshold(app, bench), None, "the bench is fixed");
    for hand in app.world.store::<gravivarg::hand::Hand>().iter().map(|(h, _)| h).collect::<Vec<_>>() {
        assert_eq!(threshold(app, hand), None, "a hand has no body.Body");
    }
}
