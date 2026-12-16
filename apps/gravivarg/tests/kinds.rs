//! The part catalog against what it made before it was data (docs/systems/workshop.md, "The
//! catalog is data") and before parts stated what they are made of (docs/systems/body.md).
//! `tests/data/kinds_v0.json` holds, for every kind, each component of each entity a spawn made
//! then, the state hash right after it and after a fall onto a floor, the `build.catalog` reply,
//! and what is in the way of every kind on a grid over the workshop's start scene. The tests
//! here make all of it again and compare: every component of every part is what it was, to the
//! last bit (mass, inertia, centre, friction, restitution, shape, mesh, material, damping,
//! collision bits), and the one thing a part has more is its `body.Body` and the impact
//! threshold that gives its collider (`physics.Collider.impact_threshold`, docs/systems/body.md).
//! Bodies, thresholds and the materials table (which names every material's effects) are state,
//! so the state hashes are other ones: those are in `tests/data/kinds_v1_hashes.json` (the
//! file's own hashes are the ones before bodies and are not compared). Runs natively and as wasm under node (`cargo wtest -p gravivarg`): the same
//! files must come out on both.
//!
//! When what a kind is made of changes on purpose, write the files again and say so in the commit:
//! `cargo test -p gravivarg --test kinds -- --ignored record_kinds`.
//!
//! Stage 7 of ADR 0009 retired two of the recorded kinds, the `screw` and `welder` items (the
//! screwdriver and the torch do their work, and `screw` names a consumable since), and added
//! the hand tools and what they use up (`KIT`, kind files with nothing recorded before them):
//! the other fifteen are compared as before. It also changed the start scene (the tool shelf
//! and its kit), so the room was recorded again over it (`record_kinds_room`).
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

const DT: f64 = 1.0 / 60.0;
const FIXTURE: &str = include_str!("data/kinds_v0.json");
const HASHES: &str = include_str!("data/kinds_v1_hashes.json");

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

/// The catalog's part kinds by name, in toolbox order: the kinds the fixture holds. The machine
/// kinds of the core package (the devices of stage 6 C: battery, electric motor, wire, button,
/// lamp) came after it and are left out here (tests/devices.rs holds them).
fn kind_names(app: &mut App) -> Vec<String> {
    call(app, "build.catalog", json!({}))["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| k.get("machine").is_none())
        .map(|k| k["kind"].as_str().unwrap().to_string())
        .collect()
}

/// The devices of stage 6 C: the core package's machine kinds, in toolbox order.
const DEVICES: [&str; 5] = ["battery", "electric_motor", "wire", "button", "lamp"];

/// The hand tools of stage 7 and what they use up, last in toolbox order: kind files of the
/// core package that came after the fixture (tests/hand_tools.rs and tests/workshop.rs hold
/// them).
const KIT: [&str; 6] = ["torch", "weld_rod", "screwdriver", "screw", "bolt", "nut"];

/// The recorded kinds that stage 7 retired: the `screw` item (the name is the consumable's
/// now: another kind file) and the `welder` item.
const RETIRED: [&str; 2] = ["screw", "welder"];

/// The part kinds the fixture holds and the catalog still has as they were: [`kind_names`]
/// without the kit.
fn recorded_names(app: &mut App) -> Vec<String> {
    kind_names(app).into_iter().filter(|k| !KIT.contains(&k.as_str())).collect()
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

/// `build::spawn_blockers` of every kind the fixture holds ([`recorded_names`]: not the tools of
/// stage 7 and what they use) over the grid in the workshop's start scene with its kit expanded
/// (in stasis, tick 0). A cell is the set of entities in the way; a row of cells is written as
/// indices into `sets`, runs as `index*count`.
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
    for kind in recorded_names(app) {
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
    let names = recorded_names(&mut e.app);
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

fn write(file: &str, made: &Value) {
    let path = format!("{}/tests/data/{file}", env!("CARGO_MANIFEST_DIR"));
    let mut text = String::new();
    layout(made, 0, &mut text);
    text.push('\n');
    assert_eq!(serde_json::to_string(&serde_json::from_str::<Value>(&text).unwrap()).unwrap(), serde_json::to_string(made).unwrap());
    std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    println!("wrote {path}");
}

/// Writes the fixture from what the code makes now. Only when a kind changes on purpose.
#[test]
#[ignore = "rewrites tests/data/kinds_v0.json"]
fn record_kinds_v0() {
    write("kinds_v0.json", &capture());
}

/// Writes the room of the fixture again, over the start scene as it is now, and keeps the rest
/// of it (stage 7 changed that scene: the tool shelf and its kit). Only when the scene changes
/// on purpose; then `record_kinds_v1_hashes` for its hash.
#[test]
#[ignore = "rewrites the room of tests/data/kinds_v0.json"]
fn record_kinds_room() {
    let mut fx = fixture();
    fx["room"] = capture_room();
    fx["about"] = json!(
        "What the part catalog made before it became data (stage 1 of ADR 0009), written by tests/kinds.rs: do not edit by hand. The room was written again in stage 7, over the start scene with the tool shelf and its kit, for the kinds it held then but the screw and welder items, which stage 7 retired (not for the tools and consumables of stage 7)."
    );
    write("kinds_v0.json", &fx);
}

/// Writes the state hashes of what the code makes now. Only when state changes on purpose,
/// and only after every other check here passes: they say that nothing but the hashes moved.
#[test]
#[ignore = "rewrites tests/data/kinds_v1_hashes.json"]
fn record_kinds_v1_hashes() {
    let made = capture();
    let kinds: serde_json::Map<String, Value> = made["kinds"].as_object().unwrap().iter().map(|(k, c)| (k.clone(), hashes_of(c))).collect();
    let hashes = json!({
        "about": "State hashes of what tests/kinds.rs makes, with bodies and the materials table in the state (stage 1 of ADR 0009); written again in stage 2 (effects), when the materials came to name their effects and every part's collider got its impact threshold; in stage 4 (joint), when build.Fastener got four more kinds: the layout fingerprint of that column changed the hashes of the rope kind (its links) and of the room (it holds a rope), and no other; and in stage 7 (tools), when the start scene got its tool shelf (the tools on it fill tool.Kit, which is in the state once it is not empty: the room's hash) and the screw and welder items were retired (their hashes went; a world without a tool hashes as it did); and in stage 7's review, when the kit's table changed (the torch's load got a point, the screwdriver's verbs an effect: tool.Kit, so the room's hash and no other): do not edit by hand. kinds_v0.json holds everything else.",
        "kinds": kinds,
        "room": made["room"]["hash"],
    });
    write("kinds_v1_hashes.json", &hashes);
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

/// The state hashes of one kind's capture.
fn hashes_of(c: &Value) -> Value {
    json!({
        "spawn": c["spawn"]["hash"], "named": c["named"]["hash"], "negzero": c["negzero"]["hash"],
        "stepped": c["stepped"], "dropped": c["dropped"]["hash"],
    })
}

/// One kind's capture without what bodies add to the state: the state hashes, the
/// `body.Body` of each entity and the impact threshold the body gives its collider
/// (`physics.Collider.impact_threshold`: null in the file, which is from before bodies), and
/// nothing else. The bodies are returned with their threshold and the entity's other
/// components.
fn without_bodies(c: &Value) -> (Value, Vec<(Value, Value, Value)>) {
    let mut c = c.clone();
    let mut bodies = Vec::new();
    for spawn in ["spawn", "named", "negzero"] {
        let s = c[spawn].as_object_mut().unwrap_or_else(|| panic!("{spawn} is recorded"));
        s.remove("hash").expect("a hash");
        for e in s["entities"].as_array_mut().unwrap() {
            let comps = e["components"].as_object_mut().unwrap();
            if let Some(body) = comps.remove("body.Body") {
                let threshold = comps["physics.Collider"]
                    .as_object_mut()
                    .expect("a body has a collider")
                    .insert("impact_threshold".into(), Value::Null);
                bodies.push((body, threshold.unwrap_or(Value::Null), Value::Object(comps.clone())));
            }
        }
    }
    let c_obj = c.as_object_mut().unwrap();
    c_obj.remove("stepped").expect("a hash");
    c_obj["dropped"].as_object_mut().unwrap().remove("hash").expect("a hash");
    (c, bodies)
}

/// Every kind spawns component for component what it spawned before the catalog was data and
/// before parts had bodies, and falls the same way: mass, inertia, centre, friction,
/// restitution, shape, mesh, material, damping and collision bits are the recorded ones to the
/// last bit. The one thing more is the `body.Body` of every part, which says the same: a
/// material the table has, whose density × the stated volume is the part's mass and whose
/// friction (or the body's own) is the collider's.
#[test]
fn every_kind_spawns_what_it_did_before() {
    let fx = fixture();
    let hashes: Value = serde_json::from_str(HASHES).expect("tests/data/kinds_v1_hashes.json parses");
    let mut e = engine(Some("none"));
    let names = recorded_names(&mut e.app);
    let table = call(&mut e.app, "body.materials", json!({}));
    drop(e);
    let recorded: Vec<&String> = fx["kinds"].as_object().unwrap().keys().filter(|k| !RETIRED.contains(&k.as_str())).collect();
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    assert_eq!(sorted, recorded, "the catalog's kinds (but the kit of stage 7), and those of the fixture but the two it retired");
    assert_eq!(hashes["kinds"].as_object().unwrap().keys().collect::<Vec<_>>(), recorded, "the kinds of kinds_v1_hashes.json");
    for k in &names {
        let got = capture_kind(k);
        let (was, none) = without_bodies(&fx["kinds"][k]);
        assert!(none.is_empty(), "{k}: the file is from before bodies");
        let (now, bodies) = without_bodies(&got);
        same(&format!("kind {k}"), &was, &now);
        // Every part of it has a body, and no other entity has.
        let parts: usize = ["spawn", "named", "negzero"]
            .iter()
            .map(|s| got[*s]["entities"].as_array().unwrap().iter().filter(|e| e["components"].get("build.Part").is_some()).count())
            .sum();
        assert!(parts >= 3 && bodies.len() == parts, "{k}: {parts} parts, {} bodies", bodies.len());
        for (body, threshold, comps) in &bodies {
            assert!(comps.get("build.Part").is_some(), "{k}: a body.Body on something that is no part: {comps}");
            let m = &table["materials"][body["material"].as_str().unwrap()];
            assert!(m.is_object(), "{k}: {body} names no material of the table");
            // Its mass is density x volume (within 1e-7), so applying the body writes nothing.
            let f = |v: &Value| v.as_f64().unwrap_or_else(|| panic!("{k}: a number, got {v}")) as f32;
            let (density, volume, mass) = (f(&m["density"]), f(&body["volume"]), f(&comps["physics.MassProps"]["mass"]));
            assert!(
                (density * volume - mass).abs() <= 1e-7 * mass,
                "{k}: {density} x {volume} = {} is not its mass {mass}",
                density * volume
            );
            // Its collider reports hits harder than 3.5 times its weight on Earth (at least
            // 0.05 N): the rule of `body.apply`, the body states none of its own.
            assert_eq!(f(threshold), (3.5 * 9.81 * mass).max(0.05), "{k}: the impact threshold of {mass} kg");
            assert_eq!(body["impact_threshold"], Value::Null, "{k}: {body}");
            // Its friction and restitution are the body's own, else the material's; no look.
            let friction = if body["friction"].is_null() { &m["friction"] } else { &body["friction"] };
            assert_eq!(f(friction), f(&comps["physics.Collider"]["friction"]), "{k}: friction of {body}");
            assert_eq!(f(&m["restitution"]), f(&comps["physics.Collider"]["restitution"]), "{k}: restitution of {body}");
            assert_eq!((&body["restitution"], &body["look"]), (&Value::Null, &Value::Null), "{k}: {body}");
        }
        // The state with bodies in it: the same on every platform, and from run to run.
        same(&format!("the state hashes of {k}"), &hashes["kinds"][k], &hashes_of(&got));
    }
}

/// `build.catalog` answers what it did before the catalog was data, to the last digit and in the
/// same order, plus the two fields that say where each kind comes from, and after them the five
/// devices of stage 6 C (machine kinds, counted in `machines`) and the kit of stage 7; the
/// two kinds stage 7 retired are left out of what it answered then, and the rope's doc names
/// the Rope mode since.
#[test]
fn the_catalog_reply_is_what_it_was_plus_where_each_kind_comes_from() {
    let fx = fixture();
    let mut e = engine(Some("none"));
    let mut got = call(&mut e.app, "build.catalog", json!({}));
    let mut want = fx["catalog"].clone();
    // The kit: the last six rows, kind files of the core package with a key of their own.
    let rows = got["kinds"].as_array_mut().unwrap();
    let kit: Vec<Value> = rows.split_off(rows.len() - KIT.len());
    let names: Vec<&str> = kit.iter().map(|k| k["kind"].as_str().unwrap()).collect();
    assert_eq!(names, KIT, "the kit comes last, by its order");
    for k in &kit {
        let kind = k["kind"].as_str().unwrap();
        assert_eq!((&k["source"], &k["package"]), (&json!(format!("core:/prefabs/kinds/{kind}.prefab.json")), &json!("core")), "{k}");
        assert!(k["key"].as_str().is_some_and(|key| key.len() == 1) && k["item"] == false && k["machine"].is_null(), "{k}");
    }
    want["kinds"].as_array_mut().unwrap().retain(|k| !RETIRED.contains(&k["kind"].as_str().unwrap()));
    // Stage 7: the editor's tools became edit modes, and the rope's doc says so.
    let rope = want["kinds"].as_array_mut().unwrap().iter_mut().find(|k| k["kind"] == "rope").unwrap();
    let doc = rope["doc"].as_str().unwrap().replace("made with the Rope tool", "made in the Rope mode");
    rope["doc"] = json!(doc);
    // Stage 7's review: the flag of the items is `item` (a tool is what a hand works), and the
    // anchor's and the motor's docs no longer begin "Tool item.".
    for k in want["kinds"].as_array_mut().unwrap() {
        let k = k.as_object_mut().unwrap();
        let flag = k.remove("tool").expect("the fixture's rows have the flag `tool`");
        k.insert("item".into(), flag);
        let doc = match k["kind"].as_str().unwrap() {
            "anchor" => {
                "Anchor pin, an item used up where it is used: above a body (or the bare board) it leaves a pin there; parts \
                         snapped onto the pin's layer lock on it"
            }
            "motor" => "Motor pin, an item used up where it is used: like an anchor, but its pin drives the part locked on it",
            _ => continue,
        };
        k.insert("doc".into(), json!(doc));
    }
    // The devices: the five rows before, machine kinds; taken out with their count.
    let devices: Vec<Value> = rows.split_off(rows.len() - DEVICES.len());
    let names: Vec<&str> = devices.iter().map(|k| k["kind"].as_str().unwrap()).collect();
    assert_eq!(names, DEVICES, "the devices come last, by their order");
    assert!(devices.iter().all(|k| k["machine"]["root"] == json!(false)), "{devices:?}");
    assert_eq!(got.as_object_mut().unwrap().remove("machines"), Some(json!(DEVICES.len())), "the machine kinds are counted");
    // The new fields, taken out of the reply (and of a fixture recorded after they were added).
    let mut from = Vec::new();
    for (reply, keep) in [(&mut got, true), (&mut want, false)] {
        for k in reply["kinds"].as_array_mut().unwrap() {
            let k = k.as_object_mut().unwrap();
            let (source, package) = (k.remove("source"), k.remove("package"));
            // Stage 7: the spawn key a kind file states (until then a Rust table) and the tool
            // def of a tool kind (none of these).
            let (key, kit) = (k.remove("key"), k.remove("kit"));
            if keep {
                let kind = k["kind"].as_str().unwrap().to_string();
                let keys = ["gear_12", "gear_20", "gear_32", "rod_5", "rod_7", "rod_11", "crank", "wheel", "rope"];
                let want_key = match keys.iter().position(|n| *n == kind) {
                    Some(i) => json!(((i + 1) % 10).to_string()),
                    None if kind == "anchor" => json!("b"),
                    None if kind == "motor" => json!("m"),
                    None => Value::Null,
                };
                assert_eq!((key, kit), (Some(want_key), Some(Value::Null)), "{kind}");
                from.push((kind, source, package));
            }
        }
    }
    same("build.catalog", &want, &got);
    assert_eq!(from.len(), 15);
    for (kind, source, package) in from {
        let (want_source, want_package) = match kind.as_str() {
            "rope" => (json!("builtin"), Value::Null),
            _ => (json!(format!("core:/prefabs/kinds/{kind}.prefab.json")), json!("core")),
        };
        assert_eq!((source, package), (Some(want_source), Some(want_package)), "where {kind} comes from");
    }
}

/// `build::spawn_blockers` answers as before for every kind over the grid: the room check did
/// not move. The scene's `build.Kit` placeholders expanded to the same parts at the same places
/// (its state hash is the one with bodies, `kinds_v1_hashes.json`).
#[test]
fn the_room_check_did_not_move() {
    let fx = fixture();
    let hashes: Value = serde_json::from_str(HASHES).expect("tests/data/kinds_v1_hashes.json parses");
    let got = capture_room();
    for k in ["scene", "parts", "grid", "sets"] {
        same(&format!("room.{k}"), &fx["room"][k], &got[k]);
    }
    for (kind, rows) in fx["room"]["kinds"].as_object().unwrap() {
        same(&format!("room of {kind}"), rows, &got["kinds"][kind]);
    }
    let (mut was, mut now) = (fx["room"].clone(), got.clone());
    for room in [&mut was, &mut now] {
        room.as_object_mut().unwrap().remove("hash").expect("a hash");
    }
    same("room", &was, &now);
    same("room.hash", &hashes["room"], &got["hash"]);
}
