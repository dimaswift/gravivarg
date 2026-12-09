//! The part catalog against what it made before it was data (docs/systems/workshop.md, "The
//! catalog is data"). `tests/data/kinds_v0.json` holds, for every kind, each component of each entity a
//! spawn makes, the state hash right after it and after a fall onto a floor, the `build.catalog`
//! reply, and what is in the way of every kind on a grid over the workshop's start scene. The
//! tests here make all of it again and compare. Runs natively and as wasm under node
//! (`cargo wtest -p gravivarg`): the same file must come out on both.
//!
//! When what a kind is made of changes on purpose, write the file again and say so in the commit:
//! `cargo test -p gravivarg --test kinds -- --ignored record_kinds_v0`.
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

const DT: f64 = 1.0 / 60.0;
const FIXTURE: &str = include_str!("data/kinds_v0.json");

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game executable, loaded. `scene`: None = the game's
/// default (the workshop), "none" = an empty world.
fn engine(scene: Option<&str>) -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

/// The workshop scene's `physics.Settings`, for the empty worlds below.
fn shop_physics() -> Value {
    let path = format!("{}/core/scenes/workshop.scene.json", packages());
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap();
    let s = scene["resources"]["physics.Settings"].clone();
    assert!(s.is_object(), "{path} has no physics.Settings");
    s
}

/// Empty world without gravity: parts stay where they are put.
fn space() -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Empty world with gravity and a floor on every layer (top at y = 0).
fn floor() -> Engine {
    let mut e = engine(Some("none"));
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
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

// ------------------------------------------------------------------------------------ the capture

/// The catalog's kinds by name, in toolbox order.
fn kind_names(app: &mut App) -> Vec<String> {
    call(app, "build.catalog", json!({}))["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap().to_string()).collect()
}

/// What is in the way of a new `kind` there (`build::spawn_blockers`).
fn blockers(app: &mut App, kind: &str, pos: [f32; 2], rot: f32, layer: i32) -> Vec<Entity> {
    let k = gravivarg::build::kind(app, "test", kind).unwrap_or_else(|e| panic!("{e}"));
    gravivarg::build::spawn_blockers(app, &k, pos, rot, layer)
}

/// Every component of every entity that `make` adds to the world, in entity order.
fn made(app: &mut App, make: impl FnOnce(&mut App) -> Value) -> Value {
    let before: Vec<Entity> = app.world.entities().collect();
    let reply = make(app);
    let mut new: Vec<Entity> = app.world.entities().filter(|e| !before.contains(e)).collect();
    new.sort();
    let entities: Vec<Value> = new.iter().map(|e| json!({"entity": e, "components": app.world.entity_json(*e, None).unwrap()})).collect();
    json!({"reply": reply, "entities": entities, "hash": app.state_hash_hex()})
}

/// One kind alone: spawned in an empty world at a pose that is not trivial, then a second one
/// with a name on another layer, then one at a pose with negative zeros (a prefab's placement
/// adds the pose to its own, which turns -0 into 0; a body made in code kept it); and one
/// dropped onto a floor.
fn capture_kind(kind: &str) -> Value {
    let mut e = space();
    let app = &mut e.app;
    let spawn = made(app, |app| call(app, "build.spawn", json!({"kind": kind, "pos": [0.123, 0.071], "rot": 0.37, "layer": 1})));
    let named = made(app, |app| call(app, "build.spawn", json!({"kind": kind, "pos": [-0.2, 0.05], "layer": 0, "name": "named_one"})));
    let negzero = made(app, |app| call(app, "build.spawn", json!({"kind": kind, "pos": [-0.0f32, -0.15], "rot": -0.0f32, "layer": 2})));
    step(app, 3);
    let stepped = app.state_hash_hex();

    let mut e = floor();
    let app = &mut e.app;
    let r = call(app, "build.spawn", json!({"kind": kind, "pos": [0.05, 0.08], "rot": 0.37, "layer": 1}));
    step(app, 90);
    let root: Entity = serde_json::from_value(r["entity"].clone()).unwrap();
    let dropped = json!({"hash": app.state_hash_hex(), "pose": app.world.get_json(root, "core.Transform2D").unwrap()});
    json!({"spawn": spawn, "named": named, "negzero": negzero, "stepped": stepped, "dropped": dropped})
}

/// The grid of the room check: positions over the bench and the starter kit, on the kit's layer
/// and (coarser) on the empty one above it, at three rotations.
const GRID_X: (f32, f32, usize) = (-0.264, 0.011, 49);
const GRID_Y: (f32, f32, usize) = (-0.004, 0.006, 17);
const GRID_ROTS: [f32; 3] = [0.0, 0.6, std::f32::consts::FRAC_PI_2];
/// (layer, every n-th grid point).
const GRID_LAYERS: [(i32, usize); 2] = [(0, 1), (1, 2)];

/// `build::spawn_blockers` of every kind over the grid in the workshop's start scene with its
/// kit expanded (in stasis, tick 0). A cell is the set of entities in the way; a row of cells is
/// written as indices into `sets`, runs as `index*count`.
fn capture_room() -> Value {
    let mut e = engine(None);
    let app = &mut e.app;
    assert_eq!(app.world.tick, 0);
    assert_eq!(call(app, "world.query", json!({"with": ["build.Kit"]}))["total"], 0, "the kit is expanded in stasis");
    let state = call(app, "build.state", json!({}));
    let parts: Vec<Value> =
        state["parts"].as_array().unwrap().iter().map(|p| json!([p["entity"], p["kind"], p["layer"], p["pos"], p["rot"]])).collect();
    let mut sets: Vec<String> = vec![String::new()];
    let mut kinds = serde_json::Map::new();
    for kind in kind_names(app) {
        let mut rows = Vec::new();
        for (layer, every) in GRID_LAYERS {
            for rot in GRID_ROTS {
                for iy in (0..GRID_Y.2).step_by(every) {
                    let mut cells: Vec<usize> = Vec::new();
                    for ix in (0..GRID_X.2).step_by(every) {
                        let pos = [GRID_X.0 + GRID_X.1 * ix as f32, GRID_Y.0 + GRID_Y.1 * iy as f32];
                        let set = blockers(app, &kind, pos, rot, layer).iter().map(|e| e.to_string()).collect::<Vec<_>>().join(",");
                        let i = sets.iter().position(|s| *s == set).unwrap_or_else(|| {
                            sets.push(set);
                            sets.len() - 1
                        });
                        cells.push(i);
                    }
                    rows.push(run_length(&cells));
                }
            }
        }
        kinds.insert(kind, json!(rows));
    }
    json!({
        "scene": gravivarg::START_SCENE,
        "hash": app.state_hash_hex(),
        "parts": parts,
        "grid": {"x": [GRID_X.0, GRID_X.1, GRID_X.2], "y": [GRID_Y.0, GRID_Y.1, GRID_Y.2], "rots": GRID_ROTS, "layers": GRID_LAYERS},
        "sets": sets,
        "kinds": kinds,
    })
}

fn run_length(cells: &[usize]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        let n = cells[i..].iter().take_while(|c| **c == cells[i]).count();
        out.push(if n == 1 { cells[i].to_string() } else { format!("{}*{n}", cells[i]) });
        i += n;
    }
    out.join(" ")
}

fn capture() -> Value {
    let mut e = engine(Some("none"));
    let catalog = call(&mut e.app, "build.catalog", json!({}));
    let names = kind_names(&mut e.app);
    drop(e);
    let kinds: serde_json::Map<String, Value> = names.iter().map(|k| (k.clone(), capture_kind(k))).collect();
    json!({
        "about": "What the part catalog made before it became data (stage 1 of ADR 0009), written by tests/kinds.rs: do not edit by hand.",
        "catalog": catalog,
        "kinds": kinds,
        "room": capture_room(),
    })
}

/// JSON laid out for reading and for diffs: a value that fits a line is written on one, a
/// longer one with a line per member.
fn layout(v: &Value, indent: usize, out: &mut String) {
    const LINE: usize = 1500;
    let compact = serde_json::to_string(v).unwrap();
    let pad = " ".repeat(indent + 1);
    match v {
        Value::Object(o) if compact.len() > LINE || indent == 0 => {
            out.push_str("{\n");
            for (i, (k, x)) in o.iter().enumerate() {
                out.push_str(&format!("{pad}{}: ", serde_json::to_string(k).unwrap()));
                layout(x, indent + 1, out);
                out.push_str(if i + 1 < o.len() { ",\n" } else { "\n" });
            }
            out.push_str(&format!("{}}}", " ".repeat(indent)));
        }
        Value::Array(a) if compact.len() > LINE => {
            out.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                out.push_str(&pad);
                layout(x, indent + 1, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            out.push_str(&format!("{}]", " ".repeat(indent)));
        }
        _ => out.push_str(&compact),
    }
}

/// Writes the fixture from what the code makes now. Only when a kind changes on purpose.
#[test]
#[ignore = "rewrites tests/data/kinds_v0.json"]
fn record_kinds_v0() {
    let path = format!("{}/tests/data/kinds_v0.json", env!("CARGO_MANIFEST_DIR"));
    let made = capture();
    let mut text = String::new();
    layout(&made, 0, &mut text);
    text.push('\n');
    assert_eq!(serde_json::to_string(&serde_json::from_str::<Value>(&text).unwrap()).unwrap(), serde_json::to_string(&made).unwrap());
    std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    println!("wrote {path}");
}

// ------------------------------------------------------------------------------------ the checks

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("tests/data/kinds_v0.json parses")
}

/// JSON text: tells -0.0 from 0.0, which `Value`'s equality does not.
fn text(v: &Value) -> String {
    serde_json::to_string(v).unwrap()
}

/// Where two JSON values differ, as paths (the first few).
fn differences(path: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
    if out.len() >= 12 {
        return;
    }
    match (want, got) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for k in keys {
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => differences(&format!("{path}/{k}"), x, y, out),
                    (Some(x), None) => out.push(format!("{path}/{k}: was {x}, now missing")),
                    (None, Some(y)) => out.push(format!("{path}/{k}: was missing, now {y}")),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                differences(&format!("{path}/{i}"), x, y, out);
            }
        }
        _ if text(want) != text(got) => out.push(format!("{path}: was {want}, now {got}")),
        _ => {}
    }
}

fn same(what: &str, want: &Value, got: &Value) {
    let mut diff = Vec::new();
    differences("", want, got, &mut diff);
    assert!(diff.is_empty(), "{what} is not what tests/data/kinds_v0.json recorded:\n  {}", diff.join("\n  "));
    assert_eq!(text(want), text(got), "{what}");
}

/// Every kind spawns component for component what it spawned before the catalog was data, with
/// the same state hash, and falls the same way.
#[test]
fn every_kind_spawns_what_it_did_before() {
    let fx = fixture();
    let mut e = engine(Some("none"));
    let names = kind_names(&mut e.app);
    drop(e);
    let recorded: Vec<&String> = fx["kinds"].as_object().unwrap().keys().collect();
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    assert_eq!(sorted, recorded, "the catalog's kinds");
    for k in &names {
        same(&format!("kind {k}"), &fx["kinds"][k], &capture_kind(k));
    }
}

/// `build.catalog` answers what it did before the catalog was data, to the last digit and in the
/// same order, plus the two fields that say where each kind comes from.
#[test]
fn the_catalog_reply_is_what_it_was_plus_where_each_kind_comes_from() {
    let fx = fixture();
    let mut e = engine(Some("none"));
    let mut got = call(&mut e.app, "build.catalog", json!({}));
    let mut want = fx["catalog"].clone();
    // The new fields, taken out of the reply (and of a fixture recorded after they were added).
    let mut from = Vec::new();
    for (reply, keep) in [(&mut got, true), (&mut want, false)] {
        for k in reply["kinds"].as_array_mut().unwrap() {
            let k = k.as_object_mut().unwrap();
            let (source, package) = (k.remove("source"), k.remove("package"));
            if keep {
                from.push((k["kind"].as_str().unwrap().to_string(), source, package));
            }
        }
    }
    same("build.catalog", &want, &got);
    assert_eq!(from.len(), 17);
    for (kind, source, package) in from {
        let (want_source, want_package) = match kind.as_str() {
            "rope" => (json!("builtin"), Value::Null),
            _ => (json!(format!("core:/prefabs/kinds/{kind}.prefab.json")), json!("core")),
        };
        assert_eq!((source, package), (Some(want_source), Some(want_package)), "where {kind} comes from");
    }
}

/// `build::spawn_blockers` answers as before for every kind over the grid: the room check did
/// not move. The scene's `build.Kit` placeholders expanded to the same world (its state hash).
#[test]
fn the_room_check_did_not_move() {
    let fx = fixture();
    let got = capture_room();
    for k in ["scene", "hash", "parts", "grid", "sets"] {
        same(&format!("room.{k}"), &fx["room"][k], &got[k]);
    }
    for (kind, rows) in fx["room"]["kinds"].as_object().unwrap() {
        same(&format!("room of {kind}"), rows, &got["kinds"][kind]);
    }
    same("room", &fx["room"], &got);
}
