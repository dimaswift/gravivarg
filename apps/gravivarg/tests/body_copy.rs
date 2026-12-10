//! `body.copy` (docs/systems/body.md, "Copying"): a loose copy of one part, where there is
//! room. It is the part (its kind and sockets, look, material, collider, mass, script with its
//! `vars`) at rest, on its layer and joined to nothing; it is refused, changing nothing, with a
//! hint where `build.spawn` refuses a part of its kind (the room, the workshop's bounds, its
//! layers, its number of parts) and for what is not a part; and it only writes state, so a
//! snapshot taken right after the call steps where the run that went on steps (ADR 0009,
//! principle 5). Runs natively and as wasm under node (`cargo wtest -p gravivarg`).
use gravivarg::build::{LAYER_SPACING, MAX_PARTS};
use gv_core::{ApiError, App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{Collider, DepthLayer, Joint, MassProps, RigidBody};
use std::path::{Path, PathBuf};

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_body_copy").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// Scripts for the copies, in a package `copytest` under a folder of their own.
const COUNTER: &str = r#"
function on_spawn(self)
	if self.vars.fail_on == self.entity then error("the original fails") end
	self.vars.spawned = (self.vars.spawned or 0) + 1
	self.vars.at = gv.tick()
end
"#;

fn scripts(name: &str) -> PathBuf {
    let root = tmp(name);
    let dir = root.join("copytest");
    write(&dir.join("package.toml"), "[package]\nid = \"copytest\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n");
    write(&dir.join("scripts/counter.lua"), COUNTER);
    root
}

fn nap() {
    #[cfg(not(target_os = "emscripten"))]
    std::thread::sleep(std::time::Duration::from_micros(100));
}

/// A paused nogpu engine like the game's over the repo's packages (and `roots`), with an empty
/// world, loaded; the workshop's physics settings; gravity on or off; a floor (top at y = 0,
/// on every layer) with gravity.
fn engine(roots: &[&Path], gravity: bool) -> Engine {
    let mut all = vec![packages().display().to_string()];
    all.extend(roots.iter().map(|r| r.display().to_string()));
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--log=off", "--paused", "--scene=none", &format!("--packages={}", all.join(","))]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    let mut ready = false;
    for _ in 0..20_000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            assert_eq!(e.frame(0.0), Step::Continue);
            ready = true;
            break;
        }
        nap();
    }
    assert!(ready, "never ready: {:?}", e.app.loading());
    let app = &mut e.app;
    let path = packages().join("core/scenes/workshop.scene.json");
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    call(app, "physics.settings", scene["resources"]["physics.Settings"].clone());
    if gravity {
        let c = json!({
            "core.Transform2D": {"pos": [0.0, -0.01]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.01]}}, "friction": 0.8},
        });
        call(app, "entity.spawn", json!({"name": "floor", "components": c}));
    } else {
        call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    }
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {p}: {e}"))
}

/// Refused as input is (a structured error with a hint, never a panic or an internal error),
/// and the state is what it was.
fn refused(app: &mut App, p: Value, code: i32) -> ApiError {
    let before = app.state_hash_hex();
    let e = match app.call("body.copy", p.clone()) {
        Err(e) => e,
        Ok(r) => panic!("body.copy {p} should be refused, it answered {r}"),
    };
    assert_eq!(e.code, code, "body.copy {p}: {e}");
    assert!(code == codes::NOT_FOUND || e.message.starts_with("body.copy"), "body.copy {p}: {e}");
    assert!(e.hint_text().is_some_and(|h| !h.is_empty()), "body.copy {p}: no hint: {e}");
    assert_eq!(app.state_hash_hex(), before, "body.copy {p}: refused, but the state changed");
    e
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn copy(app: &mut App, p: Value) -> (Entity, Value) {
    let r = call(app, "body.copy", p);
    (ent(&r["entity"]), r)
}

fn components(app: &mut App, e: Entity) -> serde_json::Map<String, Value> {
    call(app, "entity.get", json!({"entity": e}))["components"].as_object().unwrap().clone()
}

fn live(app: &mut App, e: Entity) -> Value {
    call(app, "physics.body", json!({"entity": e}))
}

fn pose(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).unwrap()
}

/// The copy is the part: every component the same but where it is (its pose, its layer and
/// the depth it is drawn at), at rest in the physics world with the same mass, joined to
/// nothing; `by`, `at`, `turn` and `layer` put it where they say.
#[test]
fn a_copy_is_the_part_where_it_is_put() {
    let mut e = engine(&[], false);
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.1, 0.2], 1);
    call(app, "body.set", json!({"entity": gear, "material": "copper", "friction": 0.9, "restitution": 0.25, "look": "pm/brass"}));
    call(app, "physics.set_velocity", json!({"entity": gear, "linvel": [0.3, 0.0], "angvel": 2.0}));
    step(app, 5);
    let at = pose(app, gear);
    assert!(at.rot != 0.0 && at.pos[0] > 0.1, "the original moves: {at:?}");
    let original = components(app, gear);

    // by: beside it, on its layer, turned as it is.
    let (c, r) = copy(app, json!({"entity": gear, "by": [0.1, 0.05]}));
    let want = [at.pos[0] + 0.1, at.pos[1] + 0.05];
    assert_eq!(r, json!({"entity": c, "of": gear, "kind": "gear_20", "pos": want, "rot": at.rot, "layer": 1, "dropped": []}), "the reply");
    assert_eq!(pose(app, c), Transform2D { pos: want, rot: at.rot });
    let mut copied = components(app, c);
    assert_eq!(copied.remove("core.Transform2D"), Some(json!({"pos": want, "rot": at.rot})));
    let mut same = original.clone();
    same.remove("core.Transform2D");
    assert_eq!(copied, same, "every other component is the original's");
    let (a, b) = (live(app, gear), live(app, c));
    assert_eq!((b["linvel"].clone(), b["angvel"].clone()), (json!([0.0, 0.0]), json!(0.0)), "at rest: {b}");
    assert_ne!(a["angvel"], json!(0.0), "the original still turns: {a}");
    assert_eq!((b["mass"].clone(), b["inertia"].clone(), b["depth_layer"].clone()), (a["mass"].clone(), a["inertia"].clone(), json!(1)));
    assert_eq!(b["joints"], json!([]), "joined to nothing");
    assert_eq!(call(app, "body.info", json!({"entity": c}))["overrides"], call(app, "body.info", json!({"entity": gear}))["overrides"]);

    // at, turn and layer: where they say, drawn at the depth of its layer.
    let (d, r) = copy(app, json!({"entity": gear, "at": [-0.2, 0.3], "turn": 0.5, "layer": 4}));
    assert_eq!((r["pos"].clone(), r["layer"].clone()), (json!([-0.2f32, 0.3f32]), json!(4)));
    assert_eq!(pose(app, d), Transform2D { pos: [-0.2, 0.3], rot: at.rot + 0.5 });
    assert_eq!(app.world.get::<DepthLayer>(d).unwrap().index, 4);
    assert_eq!(app.world.get::<gv_render::Visual>(d).unwrap().z, 4.0 * LAYER_SPACING);
    assert_eq!(live(app, d)["depth_layer"], json!(4));
    // In place on another layer.
    let (i, _) = copy(app, json!({"entity": gear, "by": [0.0, 0.0], "layer": 3}));
    assert_eq!(pose(app, i), pose(app, gear));
    assert_eq!(call(app, "build.state", json!({}))["parts"].as_array().unwrap().len(), 4, "four parts");
    // A copy of a copy is the part too.
    let (j, _) = copy(app, json!({"entity": c, "by": [0.0, 0.1], "turn": -at.rot}));
    let mut twice = components(app, j);
    assert_eq!(twice.remove("core.Transform2D"), Some(json!({"pos": [want[0], want[1] + 0.1], "rot": 0.0})));
    assert_eq!(twice, same);
    step(app, 30);
    for x in [gear, c, d, i, j] {
        let p = pose(app, x);
        assert!(p.pos.iter().all(|v| v.is_finite()) && p.rot.is_finite(), "{x}: {p:?}");
    }
}

/// A copy takes nothing that joins the original to anything: no joint, no connector, no
/// `joint.Stress` (a part holds no reference to them); a part on a pin, welded, held by a hand
/// and marked for destruction is copied as one loose part, which stays when the original goes.
#[test]
fn a_copy_is_joined_to_nothing() {
    let mut e = engine(&[], false);
    let app = &mut e.app;
    // A block on a motor's axle with a block welded below it.
    let rod = spawn(app, "block", [0.0, 0.2], 0);
    let block = spawn(app, "block", [0.0, 0.1755], 0);
    call(app, "build.axle", json!({"at": [0.0, 0.2], "motor": true, "speed": 1.0}));
    call(app, "joint.make", json!({"kind": "weld", "a": rod, "b": block, "at": [0.0, 0.18775], "strength": 2.0}));
    step(app, 3);
    assert_ne!(live(app, rod)["joints"], json!([]));
    let joints = app.world.store::<Joint>().len();
    let stress = app.world.store::<gravivarg::joint::Stress>().len();
    assert!(joints >= 2 && stress >= 1, "{joints} joints, {stress} stressed");
    call(app, "body.destroy", json!({"entity": rod}));
    let (c, r) = copy(app, json!({"entity": rod, "at": [0.3, 0.3]}));
    assert_eq!(r["dropped"], json!([]));
    assert_eq!((app.world.store::<Joint>().len(), app.world.store::<gravivarg::joint::Stress>().len()), (joints, stress));
    assert!(!app.world.has::<gravivarg::body::Destroy>(c), "the copy is not marked");
    assert_eq!(call(app, "joint.connected", json!({"entity": c, "rule": "tied"}))["bodies"], json!([c]));
    step(app, 1);
    assert!(!app.world.is_alive(rod) && app.world.is_alive(c), "the original went, the copy stays");
    for _ in 0..30 {
        step(app, 1);
        assert_eq!(pose(app, c).pos, [0.3, 0.3], "nothing pulls it");
    }
}

/// The copy's script starts afresh with the same `vars`: its `on_spawn` runs in the next
/// tick; ids and strings in `vars` are as they were (a copy does not remap them, ADR 0009 §5);
/// a script the engine stopped for an error runs again, one switched off on purpose does not.
#[test]
fn a_copy_starts_its_script_afresh_with_the_same_vars() {
    let root = scripts("afresh");
    let mut e = engine(&[&root], false);
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.2], 0);
    let other = spawn(app, "block", [0.2, 0.2], 0);
    let vars = json!({"friend": other, "me": gear, "note": "@board", "list": [other, "@x", 3], "fail_on": gear});
    let script = json!({"src": "copytest:/scripts/counter.lua", "vars": vars});
    call(app, "entity.set", json!({"entity": gear, "components": {"script.Script": script}}));
    step(app, 2);
    let s = &components(app, gear)["script.Script"];
    assert_eq!(s["enabled"], json!(false), "the original failed: {s}");
    assert!(s["error"].as_str().is_some_and(|m| m.contains("the original fails")), "{s}");

    let (c, r) = copy(app, json!({"entity": gear, "by": [0.0, 0.1]}));
    assert_eq!(r["dropped"], json!([]), "vars are not references to drop");
    let s = &components(app, c)["script.Script"];
    assert_eq!(s, &json!({"src": "copytest:/scripts/counter.lua", "vars": vars, "enabled": true, "started": false, "error": null}));
    // The next tick (gv.tick() counts from 0: it is the number of ticks run before it).
    let tick = app.world.tick;
    step(app, 1);
    let s = &components(app, c)["script.Script"];
    assert_eq!((s["error"].clone(), s["vars"]["spawned"].clone(), s["vars"]["at"].clone()), (json!(null), json!(1), json!(tick)), "{s}");
    assert_eq!((s["vars"]["friend"].clone(), s["vars"]["me"].clone()), (json!(other), json!(gear)), "ids stay as they were");

    // Switched off on purpose: the copy's is off too.
    call(app, "entity.patch", json!({"entity": c, "component": "script.Script", "pointer": "/enabled", "value": false}));
    let (d, _) = copy(app, json!({"entity": c, "by": [0.1, 0.0]}));
    step(app, 2);
    let s = &components(app, d)["script.Script"];
    assert_eq!((s["enabled"].clone(), s["vars"]["spawned"].clone()), (json!(false), json!(1)), "{s}");
}

/// Every refusal says why with a hint and changes nothing: no room (the original itself is in
/// the way), outside the workshop, a layer that is none, `at` with `by` or neither, numbers that
/// are none, what is not a part (a dead entity, a body made raw, a hand, a rope's segment) and
/// a full workshop.
#[test]
fn a_copy_is_refused_where_a_part_would_be() {
    let mut e = engine(&[], false);
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.2], 0);
    let rod = spawn(app, "rod_7", [0.2, 0.2], 0);
    step(app, 2);
    let err = refused(app, json!({"entity": gear, "by": [0.0, 0.0]}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([gear]), "{err}");
    assert!(err.message.contains("no room"), "{err}");
    let err = refused(app, json!({"entity": gear, "at": [0.21, 0.2]}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([rod]), "{err}");
    let err = refused(app, json!({"entity": gear, "by": [0.0, 0.0], "layer": 0}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([gear]), "{err}");
    for bad in [
        json!({"entity": gear, "at": [10.5, 0.0]}),
        json!({"entity": gear, "by": [0.0, -10.5]}),
        json!({"entity": gear, "at": [1.0e39, 0.0]}),
        json!({"entity": gear, "by": [3.0e38, 0.0]}),
        json!({"entity": gear, "by": [0.1, 0.0], "turn": 1.0e39}),
        json!({"entity": gear, "by": [0.1, 0.0], "layer": 8}),
        json!({"entity": gear, "by": [0.1, 0.0], "layer": -1}),
        json!({"entity": gear, "at": [0.1, 0.0], "by": [0.1, 0.0]}),
        json!({"entity": gear}),
        json!({"entity": gear, "by": [0.1]}),
        json!({"entity": gear, "by": [0.1, 0.0], "rot": 1.0}),
        json!({"entity": gear, "by": "east"}),
        json!({"entity": "gear", "by": [0.1, 0.0]}),
        json!({"by": [0.1, 0.0]}),
        json!([gear]),
    ] {
        refused(app, bad, codes::INVALID_PARAMS);
    }
    // NaN and infinity from Luau arrive as null: a value not stated.
    let (c, _) = copy(app, json!({"entity": gear, "by": [0.1, 0.0], "turn": null, "layer": null}));
    assert_eq!(pose(app, c).rot, pose(app, gear).rot);
    refused(app, json!({"entity": "999v0", "by": [0.1, 0.0]}), codes::NOT_FOUND);
    let gone = spawn(app, "block", [0.4, 0.4], 0);
    call(app, "build.delete", json!({"entity": gone}));
    refused(app, json!({"entity": gone, "by": [0.1, 0.0]}), codes::NOT_FOUND);
    // Not a part: no collider, a body made raw, a hand, a rope's segments.
    let marker = ent(&call(app, "entity.spawn", json!({"components": {"core.Transform2D": {"pos": [0.5, 0.5]}}}))["entity"]);
    let err = refused(app, json!({"entity": marker, "by": [0.1, 0.0]}), codes::BAD_STATE);
    assert!(err.message.contains("is not a body"), "{err}");
    let made = json!({
        "core.Transform2D": {"pos": [-0.5, 0.5]},
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.01}}},
    });
    let raw = ent(&call(app, "entity.spawn", json!({"name": "raw", "components": made}))["entity"]);
    let err = refused(app, json!({"entity": raw, "by": [0.1, 0.0]}), codes::BAD_STATE);
    assert!(err.message.contains("is not a part"), "{err}");
    call(app, "hand.move", json!({"player": 1, "to": [0.6, 0.6]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    let hand = ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["entity"]);
    assert!(app.world.has::<Collider>(hand), "a solid hand is a body");
    let err = refused(app, json!({"entity": hand, "by": [0.0, 0.1]}), codes::BAD_STATE);
    assert!(err.message.contains("is a hand"), "{err}");
    let loose = ent(&call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.3, -0.3]}))["entity"]);
    let weight = spawn(app, "block", [-0.3, 0.1], 0);
    let tied = ent(&call(app, "build.rope", json!({"from": [-0.3, 0.3], "to": {"at": [-0.3, 0.1], "body": weight}}))["cable"]);
    let segment = app.world.get::<gravivarg::connect::Cable>(tied).unwrap().segments[0];
    let err = refused(app, json!({"entity": loose, "by": [0.0, 0.05]}), codes::BAD_STATE);
    assert!(err.message.contains("segment of a rope"), "{err}");
    // A tied rope and its segments (which have no collider of their own).
    for s in [tied, segment] {
        let err = refused(app, json!({"entity": s, "by": [0.0, 0.05]}), codes::BAD_STATE);
        assert!(err.message.contains("segment of a rope") || err.message.contains("is not a body"), "{err}");
    }

    // A full workshop.
    let have = call(app, "build.state", json!({}))["parts"].as_array().unwrap().len();
    for i in 0..MAX_PARTS - have {
        let at = [-0.9 + (i % 100) as f32 * 0.015, -0.9 + (i / 100) as f32 * 0.015];
        spawn(app, "screw", at, 7);
    }
    let err = refused(app, json!({"entity": gear, "at": [0.6, -0.6]}), codes::BAD_STATE);
    assert!(err.message.contains("is full") && err.data["max_parts"] == json!(MAX_PARTS), "{err}");
    call(app, "build.delete", json!({"entity": c}));
    copy(app, json!({"entity": gear, "at": [0.6, -0.6]}));
}

/// Principle 5 (ADR 0009): the call only writes state. A snapshot taken right after it, one
/// in a slot and a saved image step to where the run that went on steps, also while the
/// original moves, carries a script and is marked for destruction.
#[test]
fn a_copy_made_between_ticks_is_state_and_nothing_else() {
    let root = scripts("state");
    let mut e = engine(&[&root], true);
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.05], 0);
    let rod = spawn(app, "rod_7", [0.05, 0.03], 1);
    spawn(app, "marble", [0.01, 0.14], 0);
    call(app, "physics.set_velocity", json!({"entity": rod, "linvel": [0.0, 0.0], "angvel": 3.0}));
    let script = json!({"src": "copytest:/scripts/counter.lua", "vars": {"note": "x"}});
    call(app, "entity.set", json!({"entity": rod, "components": {"script.Script": script}}));
    step(app, 6);
    for (n, params) in [
        json!({"entity": rod, "by": [0.15, 0.04], "turn": 0.3}),
        json!({"entity": gear, "at": [-0.15, 0.1], "layer": 2}),
        json!({"entity": rod, "by": [0.0, 0.05], "layer": 5}),
    ]
    .into_iter()
    .enumerate()
    {
        if n == 2 {
            call(app, "body.destroy", json!({"entity": rod}));
        }
        let untouched = app.state_hash_hex();
        let (c, _) = copy(app, params.clone());
        assert_ne!(app.state_hash_hex(), untouched, "{params}: the copy is state");
        let image = app.snapshot().unwrap();
        call(app, "snapshot.save", json!({"slot": "copied"}));
        step(app, 45);
        let end = app.state_hash_hex();
        assert!(app.world.is_alive(c));
        app.restore(&image).unwrap();
        step(app, 45);
        assert_eq!(app.state_hash_hex(), end, "{params}: restore, step");
        call(app, "snapshot.load", json!({"slot": "copied"}));
        step(app, 45);
        assert_eq!(app.state_hash_hex(), end, "{params}: snapshot.load, step");
    }
}

/// The columns a world of 20 blocks writes in 600 ticks once every block sleeps on the floor
/// (on four layers): the blocks made by `copy` (true) or by `build.spawn`.
fn written_at_rest(copies: bool) -> Vec<&'static str> {
    let mut e = engine(&[], true);
    let app = &mut e.app;
    let block = spawn(app, "block", [0.0, 0.0125], 0);
    let mut all = vec![block];
    for i in 1..20 {
        let (at, layer) = ([0.03 * i as f32, 0.0125], i % 4);
        all.push(if copies { copy(app, json!({"entity": block, "at": at, "layer": layer})).0 } else { spawn(app, "block", at, layer) });
    }
    let mut t = 0;
    while !all.iter().all(|b| live(app, *b)["sleeping"] == json!(true)) {
        step(app, 10);
        t += 10;
        assert!(t < 1200, "not asleep after {t} ticks");
    }
    step(app, 2);
    let versions = |app: &App| {
        let w = &app.world;
        [
            ("core.Transform2D", w.store_version::<Transform2D>()),
            ("physics.RigidBody", w.store_version::<RigidBody>()),
            ("physics.Collider", w.store_version::<Collider>()),
            ("physics.MassProps", w.store_version::<MassProps>()),
            ("physics.DepthLayer", w.store_version::<DepthLayer>()),
            ("render.Visual", w.store_version::<gv_render::Visual>()),
            ("body.Body", w.store_version::<gravivarg::body::Body>()),
            ("build.Part", w.store_version::<gravivarg::build::Part>()),
        ]
    };
    let before = versions(app);
    step(app, 600);
    before.iter().zip(versions(app)).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect()
}

/// A world at rest costs nothing more for being made of copies: asleep on the floor, copies
/// write what spawned parts write in 600 ticks (core.Transform2D, which `physics.writeback`
/// borrows every tick whatever moved: not this method's, tests/joint_state.rs says the same).
#[test]
fn copies_at_rest_write_what_parts_write() {
    let (copies, parts) = (written_at_rest(true), written_at_rest(false));
    eprintln!("STATE at rest, 600 ticks: 20 copies wrote {copies:?}; 20 spawned parts {parts:?}");
    assert_eq!(copies, parts);
    assert_eq!(copies, ["core.Transform2D"]);
}

/// A map with keys that are not strings: a component with a binary form and no JSON one.
#[derive(gv_core::Serialize, gv_core::Deserialize, gv_core::JsonSchema, Clone, Debug, PartialEq, Default)]
struct Grid {
    cells: std::collections::BTreeMap<[u8; 2], u8>,
}
impl gv_core::Component for Grid {
    const NAME: &'static str = "test.Grid";
}

/// A part that carries a component the capture cannot write as JSON is refused, naming the
/// component, with a hint an agent can follow (not the Rust options of the capture), and
/// nothing changes; without it, the part is copied.
#[test]
fn a_part_with_a_component_without_json_is_refused_with_a_hint() {
    let mut e = engine(&[], false);
    let app = &mut e.app;
    app.world.register::<Grid>("test: no JSON form");
    let gear = spawn(app, "gear_20", [0.0, 0.2], 0);
    app.world.insert(gear, Grid { cells: std::collections::BTreeMap::from([([1, 2], 3)]) });
    let err = refused(app, json!({"entity": gear, "by": [0.1, 0.0]}), codes::UNSUPPORTED);
    assert_eq!(err.data["component"], json!("test.Grid"), "{err}");
    let hint = err.hint_text().unwrap();
    assert!(!hint.contains("CaptureOptions") && hint.contains("entity.remove"), "{hint}");
    app.world.remove::<Grid>(gear);
    copy(app, json!({"entity": gear, "by": [0.1, 0.0]}));
}
