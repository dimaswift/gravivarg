//! The part catalog is data (docs/systems/workshop.md, "The catalog is data"): every
//! `<package>:/prefabs/kinds/<name>.prefab.json` of a mounted package is a kind, and adding one
//! needs no Rust. Packages written into a temporary folder next to the repo's `packages/` add
//! kinds, replace them and hold files that are not kinds; the same content through asynchronous
//! IO (the browser's) is complete before the first tick. What the kinds of the core package make
//! is checked against a recording in tests/kinds.rs. Runs natively and as wasm under node
//! (`cargo wtest -p gravivarg`).
use gv_assets::io::{IoBackend, IoCompletion, IoId, IoRequest, SyncBackend};
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step, exit};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const DT: f64 = 1.0 / 60.0;
/// State hash of the workshop's start scene with its `build.Kit` placeholders made into parts,
/// in stasis at tick 0: `room` of tests/data/kinds_v1_hashes.json (tests/kinds.rs checks that
/// the room is the one recorded before the catalog was data, plus a `body.Body` on every part
/// and fixture and the materials table). It was e7bca1c218470df0 until `physics.World` began
/// to carry what a sync leaves for rapier's next step (format 6, physics.md): at tick 0 no
/// step has run, so the scene's joints are still pending island edits, and those are state now.
/// It was a2b8ad95e1fd03a0 until the materials named their effects and every part's collider
/// got its impact threshold (stage 2 of ADR 0009, docs/systems/effect.md): poses, velocities
/// and everything else in the state stayed bit for bit what they were.
/// It was 362ff1c236ffb623 until `build.Fastener` got four more kinds (stage 4 of ADR 0009,
/// docs/systems/joint.md): the layout fingerprint stored next to the column changed and no
/// other byte did (`oracle::hash_before_stage_4` put the old one back and got that hash, until
/// stage 7). It was bb1cf0ccdd63a3ce until stage 7 put a tool shelf into the scene with the kit
/// on it (the torch, the screwdriver and what they use up, in place of the welder and the
/// screw items) and every world got the packages' `tool.Kit`: a scene of other entities, whose
/// hash of before stage 4 cannot be made again. It was 2bdf22e2b50e6475 until stage 7's review
/// changed the kit's table, which the `tool.Kit` holds (the torch's load got a point, its jaw;
/// the screwdriver's verbs an effect): no entity changed.
const WORKSHOP_HASH: &str = "d42e9e048d47d4d3";

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target: tests run side by
/// side, and natively and under node at once).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_catalog").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// `<root>/<id>/`: a package that depends on core, with `files` (paths relative to it).
fn package(root: &Path, id: &str, manifest_extra: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    write(
        &dir.join("package.toml"),
        &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n{manifest_extra}\n[dependencies]\ncore = \">=0.1\"\n"),
    );
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

/// A kind file: one dynamic body with `collider`, plus `more` top-level members (doc, meta).
fn kind_file(collider: Value, more: Value) -> String {
    let mut v = json!({"components": {
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": collider,
        "physics.MassProps": {"mass": 0.004},
        "render.Visual": {"mesh": "builtin:/prim/box?w=0.01&h=0.01&d=0.006", "material": "pm/wood"},
    }});
    for (k, x) in more.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::to_string_pretty(&v).unwrap()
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

/// Frames without time passing until content is booted and every loading gate is open.
fn ready(e: &mut Engine) {
    for _ in 0..20_000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            // One more: the editor makes a scene's kit into parts in the frame after the gates open.
            assert_eq!(e.frame(0.0), Step::Continue);
            return;
        }
        #[cfg(not(target_os = "emscripten"))]
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    panic!("never ready: {:?}", e.app.loading());
}

/// Paused nogpu engine set up like the game executable over the repo's packages and the ones
/// under `roots`, loaded. `scene`: None = the workshop, "none" = an empty world.
fn engine(roots: &[&Path], scene: Option<&str>) -> Engine {
    let repo = packages();
    let mut all: Vec<&Path> = vec![&repo];
    all.extend(roots);
    let cfg = config(&all, scene, &["--paused"]);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    ready(&mut e);
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

fn shop_physics() -> Value {
    let path = packages().join("core/scenes/workshop.scene.json");
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    scene["resources"]["physics.Settings"].clone()
}

/// The world emptied of gravity: parts stay where they are put.
fn weightless(app: &mut App) {
    call(app, "physics.settings", shop_physics());
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
}

/// A floor on every layer (top at y = 0).
fn add_floor(app: &mut App) {
    call(app, "physics.settings", shop_physics());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(app, "entity.spawn", json!({"name": "floor", "components": c}));
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).pos
}

fn catalog(app: &mut App) -> Value {
    call(app, "build.catalog", json!({}))
}

fn names(catalog: &Value) -> Vec<&str> {
    catalog["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap()).collect()
}

fn kind<'a>(catalog: &'a Value, name: &str) -> &'a Value {
    catalog["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == name).unwrap_or_else(|| panic!("no kind {name} in {catalog}"))
}

/// The kinds of the core package and the rope, in toolbox order.
const CORE_KINDS: [&str; 26] = [
    "gear_12",
    "gear_20",
    "gear_32",
    "rod_5",
    "rod_7",
    "rod_11",
    "crank",
    "wheel",
    "marble",
    "drum",
    "block",
    "weight",
    "rope",
    "anchor",
    "motor",
    "battery",
    "electric_motor",
    "wire",
    "button",
    "lamp",
    "torch",
    "weld_rod",
    "screwdriver",
    "screw",
    "bolt",
    "nut",
];

/// Warnings of the catalog about files of package `id` since `cursor`.
fn warnings(app: &mut App, cursor: u64, id: &str) -> Vec<String> {
    let tail = call(app, "log.tail", json!({"after": cursor, "level": "warn", "target": "build", "limit": 1000}));
    tail["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["msg"].as_str().unwrap().to_string())
        .filter(|m| m.contains(&format!("kind file {id}:/")))
        .collect()
}

// ------------------------------------------------------------------------------------ a hand

fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

fn go(app: &mut App, p: u32, to: [f32; 2], ticks: u64) {
    call(app, "hand.move", json!({"player": p, "to": to}));
    step(app, ticks);
}

/// Materialize player `p`'s hand at `at`.
fn appear(app: &mut App, p: u32, at: [f32; 2]) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.move", json!({"player": p, "to": at}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p}));
    step(app, 2);
    assert_eq!(hand(app, p)["solid"], true, "hand {p} materializes at {at:?}: {}", hand(app, p));
}

/// The lowest height at which a hand centred on `x` is clear of `part`.
fn clear_above(app: &mut App, part: Entity, x: f32) -> f32 {
    let c = pos(app, part);
    let layer = app.world.get::<gv_physics::DepthLayer>(part).map(|l| l.index);
    let mut y = c[1] + 0.08;
    while y > c[1] - 0.08 {
        let q = json!({"center": [x, y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": layer});
        let hits = call(app, "physics.query_circle", q);
        if hits["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            return y;
        }
        y -= 0.0005;
    }
    panic!("nothing of {part} under x = {x}");
}

// ------------------------------------------------------------------------------------ the tests

/// A kind is a file: a prefab with one body and nothing else (no `meta`, no `build.Part`)
/// dropped into a package's `prefabs/kinds/` is in `build.catalog`, spawns through
/// `build.spawn` as a part of the workshop (on its layer, hardened), needs the room of its own
/// collider (turned with the part, off-centre as the collider is), and a hand spawns it, picks
/// it up and drops it.
#[test]
fn a_kind_file_added_to_a_package_is_a_kind() {
    let root = tmp("paddle");
    // A flat bar held at one end: its collider's middle is 10 mm from the part's origin.
    let paddle = kind_file(
        json!({"shape": {"cuboid": {"half_extents": [0.015, 0.004]}}, "offset": [0.01, 0.0], "friction": 0.6}),
        json!({"doc": "A paddle: a flat bar held at one end"}),
    );
    package(&root, "shop_mod", "", &[("prefabs/kinds/paddle.prefab.json", paddle)]);
    let mut e = engine(&[&root], Some("none"));
    let app = &mut e.app;
    weightless(app);

    // In the catalog: after the kinds that state an order, with the room of its collider.
    let cat = catalog(app);
    let mut want: Vec<&str> = CORE_KINDS.to_vec();
    want.push("paddle");
    assert_eq!(names(&cat), want);
    assert!(cat.get("skipped").is_none(), "{cat}");
    let k = kind(&cat, "paddle");
    let expect = json!({
        "kind": "paddle", "doc": "A paddle: a flat bar held at one end", "item": false, "sockets": [], "bar": null, "rope": null,
        "source": "shop_mod:/prefabs/kinds/paddle.prefab.json", "package": "shop_mod",
        // No spawn key and no tool def (stage 7: `meta.kind.key`, `tool.Tool.def`).
        "key": null, "kit": null,
        // Its collider's box, from -5 to +25 mm of the origin (in f32: 15 mm less one bit), and
        // the distance of that box's far corners from the origin.
        "box": [0.014999999f32, 0.004f32], "box_center": [0.01f32, 0.0], "radius": 0.025317976f32,
    });
    // The same numbers natively and in wasm, to the bit: compared as text.
    assert_eq!(serde_json::to_string(k).unwrap(), serde_json::to_string(&expect).unwrap());

    // Spawned: what the file says, and what the workshop makes of every part.
    let r = call(app, "build.spawn", json!({"kind": "paddle", "pos": [0.2, 0.1], "rot": 0.5, "layer": 2}));
    assert_eq!(r["entities"].as_array().unwrap().len(), 1, "{r}");
    let p = ent(&r["entity"]);
    let c = app.world.entity_json(p, None).unwrap();
    assert_eq!(c["core.Name"], "paddle");
    assert_eq!(c["build.Part"], json!({"kind": "paddle", "sockets": []}));
    assert_eq!(c["physics.DepthLayer"]["index"], 2);
    assert_eq!(c["core.Transform2D"], json!({"pos": [0.2f32, 0.1f32], "rot": 0.5}));
    assert_eq!(c["physics.RigidBody"]["soft_ccd"], json!(gravivarg::build::SOFT_CCD));
    assert_eq!(c["render.Visual"]["z"], json!(gravivarg::build::layer_z(2)));
    assert_eq!(c["physics.Collider"]["offset"], json!([0.01f32, 0.0]));
    assert_eq!(c["physics.MassProps"]["mass"], json!(0.004f32));
    let state = call(app, "build.state", json!({}));
    assert!(state["parts"].as_array().unwrap().iter().any(|x| x["entity"] == json!(p) && x["kind"] == "paddle"), "{state}");

    // The room it needs is its collider's box: x from -5 to +25 mm of its origin, 8 mm high.
    // A block (24 mm) with its middle at x = 0.1 reaches from 0.088 to 0.112.
    let block = ent(&call(app, "build.spawn", json!({"kind": "block", "pos": [0.1, 0.05]}))["entity"]);
    let try_at = |app: &mut App, pos: [f32; 2], rot: f32| app.call("build.spawn", json!({"kind": "paddle", "pos": pos, "rot": rot}));
    // Its far end is 2 mm inside the block (a box about its origin would end 8 mm short of it).
    let err = try_at(app, [0.065, 0.05], 0.0).unwrap_err();
    assert_eq!(err.code, codes::BAD_STATE, "{err}");
    assert!(err.message.contains("no room for a paddle"), "{err}");
    assert_eq!(err.data["blocked_by"], json!([block]), "{err}");
    assert!(err.hint_text().is_some_and(|h| h.contains("its 30.0 x 8.0 mm box clear")), "{err}");
    // Its near end is 3 mm clear of the block (a box about its origin would be 7 mm inside it).
    let free = ent(&try_at(app, [0.12, 0.05], 0.0).unwrap()["entity"]);
    call(app, "build.delete", json!({"entity": free}));
    // The room turns with the part: standing up below the block it reaches into it ...
    let err = try_at(app, [0.1, 0.02], std::f32::consts::FRAC_PI_2).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([block]), "{err}");
    // ... lying there it does not, and neither standing on its head (the far end points down).
    let lying = ent(&try_at(app, [0.1, 0.02], 0.0).unwrap()["entity"]);
    call(app, "build.delete", json!({"entity": lying}));
    let head = ent(&try_at(app, [0.1, 0.02], -std::f32::consts::FRAC_PI_2).unwrap()["entity"]);
    call(app, "build.delete", json!({"entity": head}));
    // On another layer nothing is in its way; force puts it into the block.
    assert!(app.call("build.spawn", json!({"kind": "paddle", "pos": [0.065, 0.05], "layer": 1})).is_ok());
    assert!(app.call("build.spawn", json!({"kind": "paddle", "pos": [0.065, 0.05], "force": true})).is_ok());

    // A hand spawns one beside itself, picks it up, carries it and lets it fall.
    let mut e = engine(&[&root], Some("none"));
    let app = &mut e.app;
    add_floor(app);
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [0.0, 0.03], 1);
    call(app, "hand.spawn", json!({"kind": "paddle"}));
    step(app, 60);
    let state = call(app, "build.state", json!({}));
    let made: Vec<Entity> =
        state["parts"].as_array().unwrap().iter().filter(|x| x["kind"] == "paddle").map(|x| ent(&x["entity"])).collect();
    assert_eq!(made.len(), 1, "hand.spawn made a paddle: {}", hand(app, 1)["note"]);
    let paddle = made[0];
    let rest = pos(app, paddle);
    assert!((rest[1] - 0.004).abs() < 0.001, "it lies on the floor: {rest:?}");
    let x = rest[0] + 0.01;
    let y = clear_above(app, paddle, x);
    appear(app, 1, [x, y + 0.02]);
    go(app, 1, [x, y], 30);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(paddle), "{}", hand(app, 1));
    go(app, 1, [x, 0.1], 90);
    assert!(pos(app, paddle)[1] > 0.08, "carried up: {:?}", pos(app, paddle));
    call(app, "hand.grab", json!({"on": false}));
    step(app, 90);
    assert_eq!(hand(app, 1)["grip"], json!(null));
    let fell = pos(app, paddle);
    assert!(fell[1] < 0.02, "dropped, it fell back to the floor: {fell:?}");
}

/// A package loaded later replaces a kind of the same name; a file of its that cannot be used
/// leaves the kind below it alone. Enabling and disabling a package rebuilds the catalog.
#[test]
fn a_later_package_replaces_a_kind_of_the_same_name() {
    let root = tmp("override");
    let big = kind_file(
        json!({"shape": {"circle": {"radius": 0.012}}}),
        json!({"doc": "A big marble", "meta": {"kind": {"order": 90, "radius": 0.012}}, }),
    );
    let extra = kind_file(json!({"shape": {"circle": {"radius": 0.003}}}), json!({"doc": "A bead", "meta": {"kind": {"order": 5}}}));
    package(
        &root,
        "big_mod",
        "",
        &[("prefabs/kinds/marble.prefab.json", big), ("prefabs/kinds/block.prefab.json", "{\"components\": {".to_string())],
    );
    package(&root, "late_mod", "enabled = false", &[("prefabs/kinds/bead.prefab.json", extra)]);
    let cursor = gv_core::log::cursor();
    let mut e = engine(&[&root], Some("none"));
    let app = &mut e.app;
    weightless(app);

    let cat = catalog(app);
    assert_eq!(names(&cat), CORE_KINDS, "the same kinds in the same places");
    let m = kind(&cat, "marble");
    assert_eq!(m["source"], "big_mod:/prefabs/kinds/marble.prefab.json");
    assert_eq!(m["package"], "big_mod");
    assert_eq!(m["doc"], "A big marble");
    assert_eq!(m["radius"], json!(0.012f32));
    assert_eq!(m["sockets"], json!([]));
    let made = ent(&call(app, "build.spawn", json!({"kind": "marble", "pos": [0.0, 0.1]}))["entity"]);
    assert_eq!(app.world.get_json(made, "physics.Collider").unwrap()["shape"], json!({"circle": {"radius": 0.012f32}}));
    assert_eq!(app.world.get_json(made, "build.Part").unwrap()["kind"], "marble");
    // Its room is the new one: 12 + 8 mm from a core marble is too close for it, 21 mm is not.
    let near = app.call("build.spawn", json!({"kind": "marble", "pos": [0.0195, 0.1]})).unwrap_err();
    assert_eq!(near.data["blocked_by"], json!([made]), "{near}");
    call(app, "build.spawn", json!({"kind": "marble", "pos": [0.0245, 0.1]}));

    // The broken block of the mod is skipped (said once); core's block is still the kind.
    let b = kind(&cat, "block");
    assert_eq!((b["source"].as_str(), b["package"].as_str()), (Some("core:/prefabs/kinds/block.prefab.json"), Some("core")));
    assert_eq!(cat["skipped"].as_array().unwrap().len(), 1, "{cat}");
    assert_eq!(cat["skipped"][0]["file"], "big_mod:/prefabs/kinds/block.prefab.json");
    let w = warnings(app, cursor, "big_mod");
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].starts_with("kind file big_mod:/prefabs/kinds/block.prefab.json skipped: "), "{w:?}");

    // Packages mounted again: the catalog is built again, before anything else can use it.
    let r = call(app, "assets.enable_package", json!({"id": "late_mod", "enabled": true}));
    assert_eq!(r["package"]["state"], "loaded", "{r}");
    let cat = catalog(app);
    assert_eq!(names(&cat)[0], "bead", "order 5: first in the toolbox");
    assert_eq!(names(&cat).len(), CORE_KINDS.len() + 1);
    assert_eq!(kind(&cat, "bead")["package"], "late_mod");
    assert_eq!(kind(&cat, "bead")["box"], json!([0.003f32, 0.003f32]), "no room stated: its collider's box");
    call(app, "build.spawn", json!({"kind": "bead", "pos": [0.1, 0.1]}));
    call(app, "assets.enable_package", json!({"id": "big_mod", "enabled": false}));
    let cat = catalog(app);
    assert_eq!(kind(&cat, "marble")["source"], "core:/prefabs/kinds/marble.prefab.json", "core's marble is back");
    assert_eq!(kind(&cat, "marble")["radius"], json!(0.008f32));
    assert!(cat.get("skipped").is_none(), "{cat}");
    call(app, "assets.enable_package", json!({"id": "late_mod", "enabled": false}));
    let cat = catalog(app);
    assert_eq!(names(&cat), CORE_KINDS);
    let err = app.call("build.spawn", json!({"kind": "bead", "pos": [0.15, 0.1]})).unwrap_err();
    assert!(err.message.contains("unknown kind 'bead'"), "{err}");
    // The bead made while its kind was there is still a part; it is no tool.
    assert_eq!(call(app, "build.state", json!({}))["parts"].as_array().unwrap().iter().filter(|p| p["kind"] == "bead").count(), 1);
    step(app, 5);
    // Nothing was said twice.
    assert_eq!(warnings(app, cursor, "big_mod").len(), 1);
}

/// Files in a kinds folder that are not kinds: each is skipped with one warning that names the
/// file and says why; nothing panics, loading is not held up, and the other kinds are all there.
#[test]
fn files_that_are_not_kinds_are_skipped_and_logged() {
    let root = tmp("junk");
    let circle = || json!({"shape": {"circle": {"radius": 0.005}}});
    let with_meta = |meta: Value| kind_file(circle(), json!({"meta": {"kind": meta}}));
    let entity = |components: Value| serde_json::to_string(&json!({"components": components})).unwrap();
    let body = |more: Value| {
        let mut c = json!({"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()});
        for (k, x) in more.as_object().unwrap() {
            c[k] = x.clone();
        }
        entity(c)
    };
    let two = json!({"entities": [
        {"name": "a", "components": {"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()}},
        {"name": "b", "components": {"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()}},
    ]});
    let many_sockets: Vec<[f32; 2]> = (0..65).map(|i| [i as f32 * 0.001, 0.0]).collect();
    // (file, text, what its warning says)
    let files: Vec<(&str, String, &str)> = vec![
        ("broken", "{\"components\": {".into(), "EOF"),
        ("not_json", "this is not JSON".into(), "expected"),
        ("empty", "{\"entities\": []}".into(), "it has no body"),
        ("machine", two.to_string(), "entities[1] 'b' is not joined to entities[0] 'a'"),
        ("machine_outside", json!({"entities": [
            {"name": "a", "components": {"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()}},
            {"name": "w", "components": {"build.Fastener": {"kind": "weld"},
                "physics.Joint": {"a": "@a", "b": "@nobody", "kind": {"fixed": {"anchor_a": [0.0, 0.0], "anchor_b": [0.0, 0.0], "angle": 0.0}}}}},
        ]}).to_string(), "'@nobody' names no entity of the file"),
        ("machine_board_pin", json!({"entities": [
            {"name": "a", "components": {"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()}},
            {"name": "b", "components": {"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()}},
            {"name": "p", "components": {"build.Anchor": {"host": null, "local": [0.0, 0.0], "layer": 0}}},
        ]}).to_string(), "is a pin of the board"),
        (
            "no_body",
            entity(json!({"render.Visual": {"mesh": "builtin:/prim/box?w=0.01&h=0.01&d=0.006", "material": "pm/wood"}})),
            "it has no body",
        ),
        ("no_collider", entity(json!({"physics.RigidBody": {"kind": "dynamic"}})), "it has no body"),
        ("fixed", entity(json!({"physics.RigidBody": {"kind": "fixed"}, "physics.Collider": circle()})), "must be dynamic"),
        ("ghost", json!({"entities": [{"prefab": "core:/prefabs/parts/no_such_part.prefab.json"}]}).to_string(), "no_such_part"),
        ("unknown_component", body(json!({"nope.Thing": {}})), "nope.Thing"),
        (
            "bad_component",
            entity(json!({"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": {"shape": {"circle": {"radius": -1.0}}}})),
            "physics.Collider",
        ),
        (
            "bad_collider_file",
            entity(
                json!({"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": {"shape": {"asset": {"path": "core:/colliders/no_such.gvcol"}}}}),
            ),
            "collider",
        ),
        ("moved", body(json!({"core.Transform2D": {"pos": [0.1, 0.0]}})), "sits at the prefab's origin"),
        ("other_kind", body(json!({"build.Part": {"kind": "gear_20"}})), "build.Part.kind is 'gear_20'"),
        ("part_typo", body(json!({"build.Part": {"socket": [[0.0, 0.0]]}})), "build.Part: unknown field `socket`"),
        ("far_socket", body(json!({"build.Part": {"sockets": [[0.0, 1e20]]}})), "a socket's y must be within"),
        ("many_sockets", body(json!({"build.Part": {"sockets": many_sockets}})), "65 sockets, 64 at most"),
        ("far", kind_file(json!({"shape": {"circle": {"radius": 0.005}}, "offset": [5.0, 0.0]}), json!({})), "its collider reaches 5.005"),
        // Each side within a metre, the corner not: said as what it is, the collider's reach.
        ("wide", kind_file(json!({"shape": {"cuboid": {"half_extents": [0.9, 0.9]}}}), json!({})), "its collider reaches 1.2727"),
        ("long_bar", with_meta(json!({"bar": [-0.9, 0.9, 0.2]})), "its room reaches 1.1 m from its origin"),
        ("placeholder", body(json!({"build.Kit": {"kind": "placeholder"}})), "build.Kit"),
        ("huge", with_meta(json!({"radius": 1e30})), "meta.kind.radius must be a length in metres"),
        ("negative", with_meta(json!({"box": [-1.0, 0.01]})), "meta.kind.box hx must be a length in metres"),
        ("zero", with_meta(json!({"radius": 0.0})), "meta.kind.radius must be a length in metres"),
        ("thin_bar", with_meta(json!({"bar": [-0.9, 0.9, 1e-7]})), "times longer than it is wide"),
        ("backwards_bar", with_meta(json!({"bar": [0.02, -0.02, 0.005]})), "x0 <= x1"),
        ("bar_and_box", with_meta(json!({"bar": [-0.02, 0.02, 0.005], "box": [0.01, 0.01]})), "both bar and box"),
        ("meta_typo", with_meta(json!({"raduis": 0.01})), "meta.kind: unknown field `raduis`"),
        ("meta_type", with_meta(json!({"order": "first"})), "meta.kind: invalid type"),
        ("bad-name", kind_file(circle(), json!({})), "is not a kind name"),
        ("sub/deep", kind_file(circle(), json!({})), "is not a kind name"),
        ("rope", kind_file(circle(), json!({})), "is a kind made in code"),
    ];
    let mut written: Vec<(String, String)> =
        files.iter().map(|(n, text, _)| (format!("prefabs/kinds/{n}.prefab.json"), text.clone())).collect();
    // One that is a kind, between them; and a file that is no prefab at all.
    written.push(("prefabs/kinds/good.prefab.json".into(), kind_file(circle(), json!({"doc": "A good one"}))));
    written.push(("prefabs/kinds/readme.txt".into(), "notes are not kinds and nobody warns about them".into()));
    let refs: Vec<(&str, String)> = written.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
    package(&root, "junk", "", &refs);

    let cursor = gv_core::log::cursor();
    let mut e = engine(&[&root], None);
    let app = &mut e.app;

    // Nothing was held up: the workshop is loaded, its kit expanded to the world it always was.
    assert_eq!(app.loading(), Vec::<(&'static str, usize)>::new());
    assert_eq!(app.state_hash_hex(), WORKSHOP_HASH);
    let cat = catalog(app);
    let mut want: Vec<&str> = CORE_KINDS.to_vec();
    want.push("good");
    assert_eq!(names(&cat), want, "every other kind is there");
    assert_eq!(kind(&cat, "rope")["source"], "builtin");

    // Each file is in `skipped` with its reason, and was warned about once.
    let skipped = cat["skipped"].as_array().unwrap();
    let w = warnings(app, cursor, "junk");
    for (name, _, says) in &files {
        let file = format!("junk:/prefabs/kinds/{name}.prefab.json");
        let s: Vec<&Value> = skipped.iter().filter(|s| s["file"] == file.as_str()).collect();
        assert_eq!(s.len(), 1, "{file} is skipped once: {skipped:?}");
        let reason = s[0]["reason"].as_str().unwrap();
        assert!(reason.contains(says), "{file}: '{reason}' does not say '{says}'");
        let mine: Vec<&String> = w.iter().filter(|m| m.starts_with(&format!("kind file {file} skipped: "))).collect();
        assert_eq!(mine.len(), 1, "one warning about {file}: {w:#?}");
        assert!(mine[0].ends_with(reason), "the warning says why: {}", mine[0]);
    }
    assert_eq!(skipped.len(), files.len(), "{skipped:#?}");
    assert_eq!(w.len(), files.len(), "{w:#?}");

    // A skipped file is no kind; the error says why its file was not taken.
    let err = app.call("build.spawn", json!({"kind": "huge", "pos": [0.0, 0.15]})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS, "{err}");
    assert!(err.message.contains("unknown kind 'huge'"), "{err}");
    assert_eq!(err.data["skipped"]["file"], "junk:/prefabs/kinds/huge.prefab.json", "{err}");
    assert!(err.data["skipped"]["reason"].as_str().unwrap().contains("meta.kind.radius"), "{err}");
    // The rope is still the rope made in code.
    let r = call(app, "build.spawn", json!({"kind": "rope", "pos": [0.0, 0.25]}));
    assert_eq!(r["entities"].as_array().unwrap().len(), 12, "{r}");
    call(app, "build.spawn", json!({"kind": "good", "pos": [0.0, 0.2]}));

    // The simulation runs; asking again and again warns no more.
    step(app, 30);
    for _ in 0..5 {
        assert_eq!(e.frame(DT), Step::Continue);
        catalog(&mut e.app);
    }
    call(&mut e.app, "assets.reload", json!({}));
    ready(&mut e);
    assert_eq!(catalog(&mut e.app)["skipped"].as_array().unwrap().len(), files.len());
    assert_eq!(warnings(&mut e.app, cursor, "junk").len(), files.len(), "each file is warned about once");
}

/// A kind file that is read again changes the kind (hot reload, `assets.reload`): the catalog
/// follows the files it was read from, the nested ones too.
#[test]
fn the_catalog_follows_its_files() {
    let root = tmp("reload");
    let peg = |r: f32| kind_file(json!({"shape": {"circle": {"radius": r}}}), json!({"doc": format!("A peg of {r}")}));
    let inner = |r: f32| {
        serde_json::to_string(&json!({"components": {
        "physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": {"shape": {"circle": {"radius": r}}}}}))
        .unwrap()
    };
    let outer = json!({"doc": "A knob", "entities": [{"prefab": "pegs:/prefabs/knob_body.prefab.json"}]}).to_string();
    // A kind whose shape is a collider file of its package, and one whose nested prefab is
    // broken from the start.
    let cam = json!({"doc": "A cam", "components": {
        "physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": {"shape": {"asset": {"path": "pegs:/colliders/cam.gvcol"}}}}})
    .to_string();
    let latch = json!({"doc": "A latch", "entities": [{"prefab": "pegs:/prefabs/latch_body.prefab.json"}]}).to_string();
    let cog = json!({"doc": "A cog", "components": {
        "physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": {"shape": {"asset": {"path": "pegs:/colliders/cog.gvcol"}}}}})
    .to_string();
    package(
        &root,
        "pegs",
        "",
        &[
            ("prefabs/kinds/peg.prefab.json", peg(0.004)),
            ("prefabs/kinds/knob.prefab.json", outer),
            ("prefabs/knob_body.prefab.json", inner(0.006)),
            ("prefabs/kinds/cam.prefab.json", cam),
            ("prefabs/kinds/latch.prefab.json", latch),
            ("prefabs/latch_body.prefab.json", "{".into()),
            ("prefabs/kinds/cog.prefab.json", cog),
            ("colliders/cog.gvcol", "not a collider".into()),
        ],
    );
    let collider = |stem: &str| std::fs::read(packages().join(format!("core/colliders/{stem}.gvcol"))).unwrap();
    let cam_file = root.join("pegs/colliders/cam.gvcol");
    std::fs::create_dir_all(cam_file.parent().unwrap()).unwrap();
    std::fs::write(&cam_file, collider("crank_arm")).unwrap();
    let reason = |cat: &Value, file: &str| -> String {
        let s: Vec<&Value> = cat["skipped"].as_array().map(|a| a.iter().filter(|s| s["file"] == file).collect()).unwrap_or_default();
        assert_eq!(s.len(), 1, "{file} is skipped once: {}", cat["skipped"]);
        s[0]["reason"].as_str().unwrap().to_string()
    };
    let mut e = engine(&[&root], Some("none"));
    let app = &mut e.app;
    let cat = catalog(app);
    assert_eq!(kind(&cat, "peg")["box"], json!([0.004f32, 0.004f32]));
    assert_eq!(kind(&cat, "knob")["box"], json!([0.006f32, 0.006f32]));
    assert_eq!(kind(&cat, "knob")["doc"], "A knob");
    let arm_box = kind(&cat, "cam")["box"].clone();
    assert!(arm_box[0].as_f64().unwrap() > 0.02 && arm_box[1].as_f64().unwrap() < 0.015, "the crank arm's box: {arm_box}");
    assert!(reason(&cat, "pegs:/prefabs/kinds/latch.prefab.json").contains("latch_body.prefab.json"), "{}", cat["skipped"]);
    let why = reason(&cat, "pegs:/prefabs/kinds/cog.prefab.json");
    assert!(why.contains("its collider cannot be built") && why.contains("pegs:/colliders/cog.gvcol"), "{why}");

    write(&root.join("pegs/prefabs/kinds/peg.prefab.json"), &peg(0.007));
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/kinds/peg.prefab.json"}));
    let cat = catalog(app);
    assert_eq!(kind(&cat, "peg")["box"], json!([0.007f32, 0.007f32]), "the file was read again: so was the kind");
    assert_eq!(kind(&cat, "peg")["doc"], "A peg of 0.007");
    let made = ent(&call(app, "build.spawn", json!({"kind": "peg", "pos": [0.0, 0.1]}))["entity"]);
    assert_eq!(app.world.get_json(made, "physics.Collider").unwrap()["shape"], json!({"circle": {"radius": 0.007f32}}));

    // The prefab a kind nests.
    write(&root.join("pegs/prefabs/knob_body.prefab.json"), &inner(0.009));
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/knob_body.prefab.json"}));
    assert_eq!(kind(&catalog(app), "knob")["box"], json!([0.009f32, 0.009f32]));

    // A kind file that became unusable: the kind is gone (and said so), the others stay.
    write(&root.join("pegs/prefabs/kinds/peg.prefab.json"), "{");
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/kinds/peg.prefab.json"}));
    let cat = catalog(app);
    assert_eq!(names(&cat).len(), CORE_KINDS.len() + 2, "{:?}", names(&cat));
    assert!(!names(&cat).contains(&"peg"), "{:?}", names(&cat));
    assert!(reason(&cat, "pegs:/prefabs/kinds/peg.prefab.json").contains("EOF"), "{}", cat["skipped"]);
    // The peg made before is still a part.
    assert!(app.world.is_alive(made));
    step(app, 3);
    // Mended, it is a kind again.
    write(&root.join("pegs/prefabs/kinds/peg.prefab.json"), &peg(0.003));
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/kinds/peg.prefab.json"}));
    assert_eq!(kind(&catalog(app), "peg")["box"], json!([0.003f32, 0.003f32]));

    // The files of a kind that was skipped are followed too: a nested prefab that was broken
    // when the catalog was built makes the kind when it is mended ...
    write(&root.join("pegs/prefabs/latch_body.prefab.json"), &inner(0.005));
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/latch_body.prefab.json"}));
    let cat = catalog(app);
    assert_eq!(kind(&cat, "latch")["box"], json!([0.005f32, 0.005f32]), "skipped: {}", cat["skipped"]);
    assert_eq!(kind(&cat, "latch")["doc"], "A latch");
    // ... and one that breaks takes its kind away until it is mended.
    write(&root.join("pegs/prefabs/knob_body.prefab.json"), "{");
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/knob_body.prefab.json"}));
    let cat = catalog(app);
    assert!(!names(&cat).contains(&"knob"), "{:?}", names(&cat));
    assert!(reason(&cat, "pegs:/prefabs/kinds/knob.prefab.json").contains("knob_body.prefab.json"), "{}", cat["skipped"]);
    write(&root.join("pegs/prefabs/knob_body.prefab.json"), &inner(0.008));
    call(app, "assets.reload", json!({"path": "pegs:/prefabs/knob_body.prefab.json"}));
    assert_eq!(kind(&catalog(app), "knob")["box"], json!([0.008f32, 0.008f32]));

    // A collider file is one of a kind's files: another shape in it is another room ...
    std::fs::write(&cam_file, collider("spur_gear")).unwrap();
    call(app, "assets.reload", json!({"path": "pegs:/colliders/cam.gvcol"}));
    let gear_box = kind(&catalog(app), "cam")["box"].clone();
    assert_ne!(gear_box, arm_box, "the room is the new collider's box");
    assert!((gear_box[0].as_f64().unwrap() - gear_box[1].as_f64().unwrap()).abs() < 0.002, "a gear is as wide as high: {gear_box}");
    // A broken edit of a collider file keeps the version before it (assets.md, "Hot reload"),
    // so the kind stays what it was; the next good one is followed again.
    std::fs::write(&cam_file, b"not a collider").unwrap();
    let broken = app.call("assets.reload", json!({"path": "pegs:/colliders/cam.gvcol"}));
    let cat = catalog(app);
    assert_eq!(kind(&cat, "cam")["box"], gear_box, "reload said {broken:?}; skipped: {}", cat["skipped"]);
    std::fs::write(&cam_file, collider("crank_arm")).unwrap();
    call(app, "assets.reload", json!({"path": "pegs:/colliders/cam.gvcol"}));
    let cat = catalog(app);
    assert_eq!(kind(&cat, "cam")["box"], arm_box, "skipped: {}", cat["skipped"]);
    // A collider file that could not be read when the catalog was built makes its kind when
    // it is mended.
    std::fs::write(root.join("pegs/colliders/cog.gvcol"), collider("spur_gear")).unwrap();
    call(app, "assets.reload", json!({"path": "pegs:/colliders/cog.gvcol"}));
    let cat = catalog(app);
    assert_eq!(kind(&cat, "cog")["box"], gear_box, "skipped: {}", cat["skipped"]);
    call(app, "build.spawn", json!({"kind": "cog", "pos": [0.1, 0.2]}));
    let cam = ent(&call(app, "build.spawn", json!({"kind": "cam", "pos": [0.0, 0.2]}))["entity"]);
    step(app, 3);
    assert!(app.world.is_alive(cam));
    assert_eq!(names(&catalog(app)).len(), CORE_KINDS.len() + 5, "the 26 of core, peg, knob, cam, latch, cog");
    assert_eq!(catalog(app).get("skipped"), None, "nothing is skipped any more");
}

/// The browser's IO on any platform: completions only in poll, no synchronous reads. The reads
/// of kind files are kept back until `release` is set: the rest of the content (the scene with
/// its `build.Kit` placeholders) is there first, as on a slow connection.
struct SlowKinds {
    inner: SyncBackend,
    held: Vec<(IoId, IoRequest)>,
    release: Rc<Cell<bool>>,
}
impl IoBackend for SlowKinds {
    fn name(&self) -> &'static str {
        "slow_kinds"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        if !self.release.get() && req.location.contains("/prefabs/kinds/") {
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
    /// The reads kept back do not take the places of the others.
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

/// A copy of the core package (and a mod with a kind of its own and a broken one) served like
/// a web server would: an `index.json`, and reads that complete later.
fn async_root(name: &str) -> PathBuf {
    let root = tmp(name);
    copy_dir(&packages().join("core"), &root.join("core"));
    let paddle =
        kind_file(json!({"shape": {"cuboid": {"half_extents": [0.015, 0.004]}}, "offset": [0.01, 0.0]}), json!({"doc": "A paddle"}));
    package(&root, "shop_mod", "", &[("prefabs/kinds/paddle.prefab.json", paddle), ("prefabs/kinds/broken.prefab.json", "{".into())]);
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(&root).unwrap()).unwrap();
    root
}

/// The game over `root` with asynchronous IO from the first read on, as in the browser
/// (`gv_engine::build_app` installs its backend the same way: an `Assets` that has read
/// nothing yet). Kind files arrive once the returned flag is set.
fn async_engine(root: &Path, scene: Option<&str>, extra: &[&str]) -> (Engine, Rc<Cell<bool>>) {
    let cfg = config(&[root], scene, extra);
    let boots = cfg.scene.clone();
    let release = Rc::new(Cell::new(false));
    let flag = release.clone();
    let e = Engine::new(cfg, move |app| {
        let (roots, assets_config) = {
            let a = app.world.runtime::<gv_assets::Assets>().unwrap();
            (a.roots().iter().map(PathBuf::from).collect::<Vec<_>>(), a.config().clone())
        };
        let io = SlowKinds { inner: SyncBackend::new(), held: Vec::new(), release: flag };
        let fresh = gv_assets::Assets::with_backend(roots, Box::new(io), assets_config);
        assert_eq!(fresh.stats().ready, 0, "nothing is read yet");
        assert!(!fresh.is_mounted(), "not even the package list");
        app.world.insert_runtime(fresh);
        gravivarg::add_plugins_for(app, "test", boots.as_deref());
    });
    (e, release)
}

fn sync_engine(root: &Path, scene: Option<&str>, extra: &[&str]) -> Engine {
    let cfg = config(&[root], scene, extra);
    let boots = cfg.scene.clone();
    Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()))
}

fn nap() {
    #[cfg(not(target_os = "emscripten"))]
    std::thread::sleep(std::time::Duration::from_micros(100));
}

/// With asynchronous IO (the browser) the kind files arrive over frames, here long after the
/// scene. Until the catalog is complete no tick runs, `build.catalog` and everything that makes
/// parts say that it is still loading, and the scene's `build.Kit` placeholders stay
/// placeholders; then they become the same world as with synchronous IO, with the same catalog.
#[test]
fn with_async_io_the_catalog_is_complete_before_the_first_tick() {
    let root = async_root("async");
    let (mut e, release) = async_engine(&root, None, &["--paused"]);
    let still_loading = |app: &mut App| {
        for (method, params) in [
            ("build.catalog", json!({})),
            ("build.spawn", json!({"kind": "gear_20", "pos": [0.0, 0.1]})),
            ("build.spawn", json!({"kind": "no_such_kind", "pos": [0.0, 0.1]})),
            ("editor.spawn", json!({"kind": "gear_20"})),
            ("hand.spawn", json!({"kind": "gear_20"})),
        ] {
            let err = app.call(method, params).unwrap_err();
            assert_eq!(err.code, codes::BAD_STATE, "{method}: {err}");
            assert!(err.message.contains("the part catalog is still loading"), "{method}: {err}");
            assert!(err.hint_text().is_some_and(|h| h.contains("engine.wait_ready")), "{method}: {err}");
        }
        assert!(app.loading().iter().any(|(gate, n)| *gate == "build" && *n > 0), "the build gate holds: {:?}", app.loading());
        let err = app.call("sim.step", json!({"ticks": 1})).unwrap_err();
        assert_eq!(err.code, codes::BAD_STATE, "no tick while content loads: {err}");
        assert_eq!(app.world.tick, 0);
        assert_eq!(app.world.store::<gravivarg::build::Part>().len(), 0, "nothing was made into parts");
    };
    // Before the first frame nothing is loaded at all.
    still_loading(&mut e.app);

    // The scene arrives, its placeholders with it; the kind files do not.
    let mut kits = 0;
    for _ in 0..20_000 {
        assert_eq!(e.frame(DT), Step::Continue);
        kits = e.app.world.store::<gravivarg::build::Kit>().len();
        if kits > 0 {
            break;
        }
        nap();
    }
    assert!(kits > 0, "the workshop scene is loaded: {:?}", e.app.loading());
    // However long that takes: no tick, no part, the placeholders wait.
    for _ in 0..200 {
        assert_eq!(e.frame(DT), Step::Continue);
        assert_eq!(
            e.app.world.store::<gravivarg::build::Kit>().len(),
            kits,
            "placeholders are not expanded before the catalog is complete"
        );
        nap();
    }
    still_loading(&mut e.app);
    assert_eq!(e.app.world.store::<gravivarg::build::Kit>().len(), kits);

    // The kind files arrive.
    release.set(true);
    ready(&mut e);
    let app = &mut e.app;
    assert_eq!(app.world.tick, 0);
    assert_eq!(app.loading(), Vec::<(&'static str, usize)>::new());
    assert_eq!(app.world.store::<gravivarg::build::Kit>().len(), 0, "the kit is parts now");

    // The same catalog and the same world as with synchronous IO, and as before it was data.
    let mut s = sync_engine(&root, None, &["--paused"]);
    ready(&mut s);
    let (cat, cat_sync) = (catalog(app), catalog(&mut s.app));
    assert_eq!(serde_json::to_string(&cat).unwrap(), serde_json::to_string(&cat_sync).unwrap());
    let mut want: Vec<&str> = CORE_KINDS.to_vec();
    want.push("paddle");
    assert_eq!(names(&cat), want);
    assert_eq!(cat["skipped"].as_array().unwrap().len(), 1, "{cat}");
    assert_eq!(app.state_hash_hex(), WORKSHOP_HASH, "the kit expanded to the world it always was");
    assert_eq!(s.app.state_hash_hex(), WORKSHOP_HASH);
    for app in [&mut *app, &mut s.app] {
        call(app, "build.spawn", json!({"kind": "paddle", "pos": [0.0, 0.2]}));
        call(app, "build.spawn", json!({"kind": "gear_32", "pos": [0.1, 0.2]}));
        call(app, "editor.start", json!({}));
        step(app, 60);
    }
    assert_eq!(app.state_hash_hex(), s.app.state_hash_hex(), "and it runs the same");
}

/// A run that ticks by itself (`--ticks`) with asynchronous IO: the first tick, which makes the
/// scene's kit into parts, waits for the catalog however late it comes. Same state as with
/// synchronous IO.
#[test]
fn a_fast_run_with_async_io_ends_in_the_same_state() {
    let root = async_root("async_fast");
    let mut fast = sync_engine(&root, None, &["--ticks=45"]);
    assert_eq!(fast.run_to_exit(), exit::OK);
    assert_eq!(fast.app.world.tick, 45);
    assert!(fast.app.world.store::<gravivarg::build::Part>().len() > 20, "the kit is parts");
    assert_eq!(fast.app.world.store::<gravivarg::build::Kit>().len(), 0);

    let (mut a, release) = async_engine(&root, None, &["--ticks=45"]);
    let mut kits = 0;
    for frame in 0..20_000 {
        assert_eq!(a.frame(DT), Step::Continue, "frame {frame}: the run waits for the catalog");
        assert_eq!(a.app.world.tick, 0, "no tick before the catalog is complete");
        kits = a.app.world.store::<gravivarg::build::Kit>().len();
        if kits > 0 && frame > 300 {
            break;
        }
        nap();
    }
    assert!(kits > 0, "the scene was loaded and waiting: {:?}", a.app.loading());
    assert_eq!(a.app.world.store::<gravivarg::build::Part>().len(), 0);
    release.set(true);
    assert_eq!(a.run_to_exit(), exit::OK);
    assert_eq!(a.app.world.tick, 45);
    assert_eq!(a.app.state_hash_hex(), fast.app.state_hash_hex(), "async IO, same state");

    // The repo's packages give that state too (the copy and the mod's kinds change nothing).
    let repo = packages();
    let mut plain = sync_engine(&repo, None, &["--ticks=45"]);
    assert_eq!(plain.run_to_exit(), exit::OK);
    assert_eq!(plain.app.state_hash_hex(), fast.app.state_hash_hex());
}

/// Without any package the catalog is what code makes: the rope. Nothing waits for files that
/// will never come.
#[test]
fn without_packages_the_catalog_is_the_builtin_kinds() {
    let none = tmp("no_packages");
    let cfg = config(&[&none], Some("none"), &["--paused"]);
    let mut e = Engine::new(cfg, |app| gravivarg::add_plugins_for(app, "test", Some("none")));
    ready(&mut e);
    let cat = catalog(&mut e.app);
    assert_eq!(names(&cat), ["rope"]);
    let r = call(&mut e.app, "build.spawn", json!({"kind": "rope", "pos": [0.0, 0.1]}));
    assert_eq!(r["entities"].as_array().unwrap().len(), 12);
    let err = e.app.call("build.spawn", json!({"kind": "gear_20", "pos": [0.0, 0.2]})).unwrap_err();
    assert!(err.message.contains("unknown kind 'gear_20'"), "{err}");
    step(&mut e.app, 3);
}
