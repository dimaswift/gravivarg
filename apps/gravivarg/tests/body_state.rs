//! The `body` plugin as state (ADR 0009 §2, docs/systems/body.md): a snapshot taken right after
//! any way of changing a body steps like the run that went on, also after the tick that removed
//! a destroyed body; destroying announces once and never removes unannounced; applying is exact
//! and writes nothing twice; the table survives hostile values by every door. tests/body.rs has
//! the plugin's behaviour; this file its state, determinism and hostile input.
//! Runs natively and as wasm under node (`cargo wtest -p gravivarg --test body_state`).
use gravivarg::body;
use gv_core::snapshot::{fnv1a, hash_hex};
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{Collider, MassProps, Velocity};
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_body_state").join(target).join(name);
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

fn brief(p: &Value) -> String {
    let s = p.to_string();
    if s.len() <= 200 { s } else { format!("{}… ({} bytes)", s.chars().take(160).collect::<String>(), s.len()) }
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
    assert_eq!(app.last_panic, None, "a system panicked");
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

fn component(app: &mut App, e: Entity, name: &str) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"].get(name).cloned().unwrap_or(Value::Null)
}

fn set_component(app: &mut App, e: Entity, name: &str, value: Value) {
    call(app, "entity.set", json!({"entity": e, "components": {name: value}}));
}

fn materials(app: &mut App) -> Value {
    call(app, "body.materials", json!({}))
}

fn sleeping(app: &mut App, e: Entity) -> bool {
    call(app, "physics.body", json!({"entity": e}))["sleeping"] == true
}

/// No number that state holds for a body is anything but a finite one.
fn all_finite(app: &App) {
    let w = &app.world;
    for (e, c) in w.store::<Collider>().iter() {
        assert!(c.friction.is_finite() && c.restitution.is_finite() && c.density.is_finite(), "{e}: {c:?}");
    }
    for (e, m) in w.store::<MassProps>().iter() {
        assert!(m.mass.is_finite() && m.mass > 0.0, "{e}: {m:?}");
        assert!(m.inertia.is_none_or(f32::is_finite) && m.center.is_none_or(|c| c[0].is_finite() && c[1].is_finite()), "{e}: {m:?}");
    }
    for (e, t) in w.store::<Transform2D>().iter() {
        assert!(t.pos[0].is_finite() && t.pos[1].is_finite() && t.rot.is_finite(), "{e}: {t:?}");
    }
    for (e, v) in w.store::<Velocity>().iter() {
        assert!(v.linvel[0].is_finite() && v.linvel[1].is_finite() && v.angvel.is_finite(), "{e}: {v:?}");
    }
    for (e, b) in w.store::<body::Body>().iter() {
        assert!(
            b.volume.is_none_or(f32::is_finite) && b.friction.is_none_or(f32::is_finite) && b.restitution.is_none_or(f32::is_finite),
            "{e}: {b:?}"
        );
    }
    for (name, m) in &w.resource::<body::Materials>().materials {
        assert!(m.density.is_finite() && m.friction.is_finite() && m.restitution.is_finite(), "{name}: {m:?}");
    }
}

/// "Save, step n, hash" against "restore, step n, hash", tick by tick, so that a difference
/// says where the two runs part.
fn exact(app: &mut App, n: u64) -> Result<(), String> {
    exact_run(app, n, true)
}

/// `same_state: false` is for a world saved without a materials table: docs/systems/body.md
/// ("When a world gets its table") fills it "before the next tick", and a restore does that at
/// once, so the restored state is the saved one plus the table; the runs must still agree.
fn exact_run(app: &mut App, n: u64, same_state: bool) -> Result<(), String> {
    let image = app.snapshot().map_err(|e| format!("no snapshot: {e}"))?;
    let saved = app.state_hash_hex();
    let mut went_on = Vec::new();
    for _ in 0..n {
        step(app, 1);
        went_on.push(app.state_hash_hex());
    }
    app.restore(&image).map_err(|e| format!("the image does not restore: {e}"))?;
    if same_state && app.state_hash_hex() != saved {
        return Err(format!("the restored state ({}) is not the saved one ({saved})", app.state_hash_hex()));
    }
    for (i, h) in went_on.iter().enumerate() {
        step(app, 1);
        let now = app.state_hash_hex();
        if now != *h {
            return Err(format!("the run that went on and the restored run part at tick {} of {n} ({h} / {now})", i + 1));
        }
    }
    Ok(())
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

/// On a body: tells `vars.witness` of its own end. With `vars.also` it destroys that body too
/// (twice), and itself again, from inside the signal's delivery.
const MOURNER: &str = r#"
function on_destroyed(self, data)
	if self.vars.also ~= nil then
		gv.call("body.destroy", { entity = self.vars.also })
		gv.call("body.destroy", { entity = self.vars.also, effect = "again" })
		gv.call("body.destroy", { entity = self.entity, effect = "again" })
	end
	gv.signal(self.vars.witness, "report", { from = self.entity, tick = gv.tick(), data = data })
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

/// In its `vars.wait`-th tick: empties the materials table, then asks for things that need one.
const EMPTIER: &str = r#"
function on_tick(self, dt)
	local wait = self.vars.wait
	if wait == nil then return end
	if wait > 0 then
		self.vars.wait = wait - 1
		return
	end
	self.vars.wait = nil
	gv.call("world.set_resource", { name = "body.Materials", value = { default = "" } })
	local errors = {}
	for _, c in ipairs({
		{ "body.materials", {} },
		{ "body.info", { entity = self.vars.body } },
		{ "body.set", { entity = self.vars.body, material = "copper" } },
		{ "body.define_material", { name = "ice", density = 917, friction = 0.05 } },
		{ "body.destroy", { entity = self.vars.body } },
		{ "build.spawn", { kind = "marble", pos = { 0.2, 0.2 }, layer = 0 } },
	}) do
		local result, err = gv.try_call(c[1], c[2])
		table.insert(errors, err and err.message or "ok")
	end
	self.vars.errors = errors
	self.vars.ran = gv.tick()
end
"#;

fn scripted(name: &str) -> PathBuf {
    let root = tmp(name);
    package(
        &root,
        "statetest",
        &[
            ("scripts/caller.lua", CALLER.into()),
            ("scripts/mourner.lua", MOURNER.into()),
            ("scripts/witness.lua", WITNESS.into()),
            ("scripts/emptier.lua", EMPTIER.into()),
        ],
    );
    root
}

fn witness(app: &mut App) -> Entity {
    let c = json!({"script.Script": {"src": "statetest:/scripts/witness.lua"}});
    ent(&call(app, "entity.spawn", json!({"name": "witness", "components": c}))["entity"])
}

/// `body` tells `witness` of its end (and takes `also` with it).
fn mourn(app: &mut App, body: Entity, witness: Entity, also: Option<Entity>) {
    let mut vars = json!({"witness": witness});
    if let Some(also) = also {
        vars["also"] = json!(also);
    }
    set_component(app, body, "script.Script", json!({"src": "statetest:/scripts/mourner.lua", "vars": vars}));
}

/// An entity whose script calls `method` inside its `wait`-th tick from now (0 = the next one).
fn caller(app: &mut App, wait: u32, method: &str, params: Value) -> Entity {
    let c = json!({"script.Script": {"src": "statetest:/scripts/caller.lua", "vars": {"wait": wait, "method": method, "params": params}}});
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

/// How many `destroyed` signals `witness` was told of, per body.
fn heard(app: &mut App, witness: Entity, body: Entity) -> usize {
    reports(app, witness).iter().filter(|r| r["from"] == json!(body)).count()
}

// ------------------------------------------------------------------------------------ scenes

/// Player 1's hand comes down over `part` and grips it (tests/body.rs `pick`).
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
    let h = call(app, "hand.state", json!({"player": 1}))["hands"][0].clone();
    assert_eq!(h["grip"]["target"], json!(part), "the hand grips {part}: {h}");
}

/// A block asleep on the floor with a marble asleep on it and a weight asleep beside it.
fn asleep(app: &mut App) -> Entity {
    let block = spawn(app, "block", [0.0, 0.0125], 0);
    let marble = spawn(app, "marble", [0.001, 0.034], 0);
    let weight = spawn(app, "weight", [0.1, 0.009], 0);
    for _ in 0..40 {
        step(app, 30);
        if sleeping(app, block) && sleeping(app, marble) && sleeping(app, weight) {
            return block;
        }
    }
    panic!("they never fell asleep");
}

/// A gear carried by player 1's solid hand.
fn held(app: &mut App) -> Entity {
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    step(app, 40);
    pick(app, gear);
    call(app, "hand.move", json!({"player": 1, "to": [0.0, 0.12]}));
    step(app, 60);
    assert!(pos(app, gear)[1] > 0.06, "carried: {:?}", pos(app, gear));
    gear
}

/// A rod with a motor pin on it and a wheel locked on the pin, the motor running.
/// Returns (the wheel, the rod, the pin).
fn pinned(app: &mut App) -> (Entity, Entity, Entity) {
    let at = [0.0, 0.085];
    let chassis = spawn(app, "rod_11", at, 2);
    let axle = [at[0] + 0.05, at[1]];
    let item = spawn(app, "motor", axle, 3);
    let wheel = spawn(app, "wheel", axle, 4);
    let used = call(app, "build.use", json!({"item": item}));
    assert_eq!(used["bodies"], json!([chassis]), "the pin sits on the rod: {used}");
    let pin = ent(&used["entity"]);
    assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
    step(app, 30);
    call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": -5.0, "max_torque": 0.02}));
    step(app, 10);
    (wheel, chassis, pin)
}

fn pinned_wheel(app: &mut App) -> Entity {
    pinned(app).0
}

fn pin_host(app: &mut App) -> Entity {
    pinned(app).1
}

/// A rope falling onto the floor; its fourth segment.
fn roped(app: &mut App) -> Entity {
    let rope: Vec<Entity> = call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.2, 0.1], "layer": 2}))["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(ent)
        .collect();
    assert!(rope.len() > 4);
    step(app, 5);
    rope[3]
}

/// The material that stands for `e` now.
fn made_of(app: &mut App, e: Entity) -> String {
    info(app, e)["resolved"].as_str().unwrap().to_string()
}

type Change = fn(&mut App, Entity);

/// Every way of changing a body between two ticks: (what, through the body API, the change).
fn changes() -> Vec<(&'static str, bool, Change)> {
    vec![
        ("body.set {material}", true, |app, e| {
            call(app, "body.set", json!({"entity": e, "material": "copper"}));
        }),
        ("body.set {volume, friction, restitution, look}", true, |app, e| {
            call(app, "body.set", json!({"entity": e, "volume": 3.0e-6, "friction": 0.05, "restitution": 0.9, "look": "pm/copper"}));
        }),
        ("body.set {clear}", true, |app, e| {
            call(app, "body.set", json!({"entity": e, "clear": ["volume", "friction"]}));
        }),
        ("body.define_material of its material", true, |app, e| {
            let m = made_of(app, e);
            call(app, "body.define_material", json!({"name": m, "density": 19300.0, "friction": 0.02, "restitution": 0.8}));
        }),
        ("body.destroy", true, |app, e| {
            call(app, "body.destroy", json!({"entity": e, "effect": "pop"}));
        }),
        ("entity.set body.Body", false, |app, e| {
            set_component(app, e, "body.Body", json!({"material": "rubber", "volume": 4.0e-6, "restitution": 0.7, "look": "pm/rubber"}));
        }),
        ("entity.patch body.Body", false, |app, e| {
            call(app, "entity.patch", json!({"entity": e, "component": "body.Body", "pointer": "/material", "value": "glass"}));
        }),
        ("entity.remove body.Body", false, |app, e| {
            call(app, "entity.remove", json!({"entity": e, "components": ["body.Body"]}));
        }),
        ("world.set_resource of its material", false, |app, e| {
            let m = made_of(app, e);
            let p = json!({"name": "body.Materials", "pointer": format!("/materials/{m}/density"), "value": 123.0});
            call(app, "world.set_resource", p);
        }),
        ("world.set_resource: no table", false, |app, _| {
            call(app, "world.set_resource", json!({"name": "body.Materials", "value": {"default": "", "materials": {}}}));
        }),
        ("entity.set body.Destroy", false, |app, e| {
            set_component(app, e, "body.Destroy", json!({}));
        }),
    ]
}

/// ADR 0009 principle 5 at the awkward moments: right after each way of changing a body, while
/// the body is asleep, held by a hand, locked on a pin, the host of a pin, part of a rope:
/// "save, step, hash" is "restore, step, hash". And what the body API wrote is applied: a pass
/// over every body right after it finds nothing to write. (The tick that removes a destroyed
/// body has its own tests below.)
#[test]
fn a_snapshot_is_exact_right_after_every_way_of_changing_a_body() {
    let mut failures = Vec::new();
    for (scene, build) in SCENES {
        let mut e = floor_over(&[]);
        let app = &mut e.app;
        let subject = build(app);
        let base = app.snapshot().unwrap();
        for (what, api, change) in changes() {
            // What the API wrote is applied: nothing is left for a pass to do.
            app.restore(&base).unwrap();
            change(app, subject);
            if api {
                let before = app.state_hash_hex();
                let changed = body::apply_all(app);
                if changed != 0 || app.state_hash_hex() != before {
                    failures.push(format!("{scene} / {what}: a pass right after it changed {changed} bodies"));
                }
            }
            // Save, step == restore, step.
            app.restore(&base).unwrap();
            change(app, subject);
            let no_table = what == "world.set_resource: no table";
            if let Err(why) = exact_run(app, 40, !no_table) {
                failures.push(format!("{scene} / {what}: {why}"));
            }
            valid_table(app, what);
            all_finite(app);
            // And once the tick has applied it, a pass finds nothing either.
            let before = app.state_hash_hex();
            let changed = body::apply_all(app);
            if changed != 0 || app.state_hash_hex() != before {
                failures.push(format!("{scene} / {what}: a pass after 40 ticks changed {changed} bodies"));
            }
        }
    }
    assert!(failures.is_empty(), "{} of them:\n{}", failures.len(), failures.join("\n"));
}

// ------------------------------------------------------------------------------------ destroy

/// The destroy sequence on things that are awkward to destroy: exactly one `destroyed` signal
/// each, nothing left behind, no panic, and the world steps on.
#[test]
fn awkward_things_are_destroyed_once() {
    let root = scripted("awkward");
    // The bench of the workshop: a fixed body with the starter kit lying on it.
    let mut e = engine_over(&[&root], None);
    let app = &mut e.app;
    step(app, 30);
    let w = witness(app);
    let bench = app.world.find_by_name("bench")[0];
    mourn(app, bench, w, None);
    let r = call(app, "body.destroy", json!({"entity": bench}));
    assert_eq!(r["already"], false, "{r}");
    assert!(app.world.is_alive(bench));
    step(app, 1);
    assert!(!app.world.is_alive(bench), "the bench is gone after the tick");
    let told = reports(app, w);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!((told[0]["data"]["entity"].clone(), told[0]["data"]["material"].clone()), (json!(bench), json!("wood")), "{told:?}");
    exact(app, 60).unwrap();
    assert_eq!(reports(app, w).len(), 1);
    all_finite(app);

    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let w = witness(app);
    // Marked, then removed by something else before the tick: no signal, nothing to remove.
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    mourn(app, gear, w, None);
    step(app, 5);
    call(app, "body.destroy", json!({"entity": gear}));
    call(app, "build.delete", json!({"entity": gear}));
    step(app, 2);
    assert_eq!((app.world.is_alive(gear), heard(app, w, gear)), (false, 0));
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    mourn(app, gear, w, None);
    call(app, "body.destroy", json!({"entity": gear}));
    call(app, "entity.despawn", json!({"entity": gear}));
    step(app, 2);
    assert_eq!((app.world.is_alive(gear), heard(app, w, gear)), (false, 0));
    // ... or by a script inside the tick, before the announcement.
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    mourn(app, gear, w, None);
    call(app, "body.destroy", json!({"entity": gear}));
    let c = caller(app, 0, "build.delete", json!({"entity": gear}));
    step(app, 1);
    assert_eq!(script(app, c)["vars"]["ok"], true);
    assert_eq!((app.world.is_alive(gear), heard(app, w, gear)), (false, 0));
    step(app, 3);

    // Destroyed twice between ticks, twice by a script inside a tick, and (the mourner of the
    // first) twice more from inside the delivery of the signal, itself included: one signal each.
    let a = spawn(app, "gear_20", [0.0, 0.023], 0);
    let b = spawn(app, "rod_7", [0.1, 0.006], 0);
    mourn(app, a, w, Some(b));
    mourn(app, b, w, None);
    step(app, 5);
    call(app, "body.destroy", json!({"entity": a}));
    call(app, "body.destroy", json!({"entity": a, "effect": "pop"}));
    let c1 = caller(app, 0, "body.destroy", json!({"entity": a}));
    let c2 = caller(app, 0, "body.destroy", json!({"entity": a, "effect": "bang"}));
    step(app, 1);
    assert_eq!((script(app, c1)["vars"]["ok"].clone(), script(app, c2)["vars"]["ok"].clone()), (json!(true), json!(true)));
    assert_eq!((app.world.is_alive(a), heard(app, w, a), app.world.is_alive(b), heard(app, w, b)), (false, 1, true, 0));
    exact(app, 30).unwrap();
    assert_eq!((heard(app, w, a), app.world.is_alive(b), heard(app, w, b)), (1, false, 1));

    // A rope segment: the whole rope goes, one signal, to that segment. Two segments of one
    // rope marked: one signal each, and the rope goes once.
    let rope: Vec<Entity> = call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.2, 0.1], "layer": 2}))["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(ent)
        .collect();
    step(app, 5);
    for s in [rope[2], rope[7]] {
        mourn(app, s, w, None);
        call(app, "body.destroy", json!({"entity": s}));
    }
    step(app, 1);
    assert!(rope.iter().all(|s| !app.world.is_alive(*s)));
    assert_eq!((heard(app, w, rope[2]), heard(app, w, rope[7])), (1, 1));
    exact(app, 30).unwrap();

    // What is no body is refused, with what to do.
    let nobody =
        ent(&call(app, "entity.spawn", json!({"name": "nobody", "components": {"core.Transform2D": {"pos": [0.2, 0.1]}}}))["entity"]);
    let err = app.call("body.destroy", json!({"entity": nobody})).unwrap_err();
    assert_eq!(err.code, codes::BAD_STATE, "{err}");
    assert!(err.hint_text().is_some_and(|h| !h.is_empty()), "{err}");
    step(app, 5);
    assert!(app.world.is_alive(nobody));
    all_finite(app);
}

/// Marks written raw on what `body.destroy` refuses (a hand, a pin, an entity that is no body):
/// input like any other. No panic, the world steps on, and save / restore stays exact.
#[test]
fn a_mark_written_raw_never_breaks_a_tick() {
    let root = scripted("raw_marks");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let w = witness(app);
    let (wheel, chassis, pin) = pinned(app);
    let gear = held(app);
    let hand = ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["entity"]);
    let nobody =
        ent(&call(app, "entity.spawn", json!({"name": "nobody", "components": {"core.Transform2D": {"pos": [0.2, 0.1]}}}))["entity"]);
    let base = app.snapshot().unwrap();
    for (what, target) in [("a solid hand that holds a gear", hand), ("a pin", pin), ("no body", nobody), ("the witness", w)] {
        app.restore(&base).unwrap();
        set_component(app, target, "body.Destroy", json!({"effect": "pop"}));
        exact(app, 30).unwrap_or_else(|why| panic!("{what}: {why}"));
        all_finite(app);
        assert!(!app.world.is_alive(target) || target == hand, "{what}: marked, so removed");
        let st = call(app, "build.state", json!({}));
        assert!(st["parts"].as_array().unwrap().iter().any(|p| p["entity"] == json!(gear)), "{what}: the gear stays: {st}");
        let _ = (wheel, chassis);
    }
    // Things a mark must not say.
    for bad in [
        json!({"effect": ""}),
        json!({"effect": "e".repeat(10_000)}),
        json!({"effect": 5}),
        json!({"announced": "yes"}),
        json!({"announced": 1}),
        json!({"when": "now"}),
        json!("now"),
        json!(5),
    ] {
        app.restore(&base).unwrap();
        let before = app.state_hash_hex();
        let err = app.call("entity.set", json!({"entity": gear, "components": {"body.Destroy": bad}})).unwrap_err();
        assert_eq!(err.code, codes::INVALID_PARAMS, "{}: {err}", brief(&bad));
        assert!(err.message.len() < 4000, "{}: {} bytes", brief(&bad), err.message.len());
        assert_eq!(app.state_hash_hex(), before);
    }
}

/// `body.Destroy.announced` is the tick's own note, kept in the state: a mark cannot claim it.
/// A mark that arrives saying `announced: true` (entity.set, a scene, a script, an image) is
/// announced like any other before its body is removed (ADR 0009 §2: destroy "sends
/// `destroyed` to it ... and removes it"). The remove system used to go by the flag, so such
/// a body was removed without anyone being told.
#[test]
fn nothing_is_removed_unannounced() {
    let root = scripted("unannounced");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let w = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    mourn(app, gear, w, None);
    step(app, 5);
    set_component(app, gear, "body.Destroy", json!({"announced": true}));
    step(app, 3);
    let (alive, told) = (app.world.is_alive(gear), heard(app, w, gear));
    assert!(alive || told == 1, "the gear was removed by the destroy sequence and `destroyed` was sent {told} times");
}

/// A script empties the materials table inside a tick and goes on asking for things that need
/// one, while a marked body waits for its announcement: errors it can read, no panic, the tick
/// ends, and the world has its table again before the next one.
#[test]
fn a_tick_that_loses_the_table_ends_well() {
    let root = scripted("emptied");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let w = witness(app);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    let rod = spawn(app, "rod_7", [0.1, 0.006], 0);
    mourn(app, gear, w, None);
    step(app, 5);
    call(app, "body.destroy", json!({"entity": gear}));
    let c = json!({"script.Script": {"src": "statetest:/scripts/emptier.lua", "vars": {"wait": 0, "body": rod}}});
    let emptier = ent(&call(app, "entity.spawn", json!({"name": "emptier", "components": c}))["entity"]);
    step(app, 1);
    let s = script(app, emptier);
    let errors: Vec<&str> = s["vars"]["errors"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert_eq!(errors.len(), 6, "{s}");
    for (i, e) in errors.iter().enumerate() {
        assert!(e.contains("the materials table is still loading"), "call {i}: {e}");
    }
    assert!(!app.world.is_alive(gear), "the marked gear went with that tick");
    assert_eq!(heard(app, w, gear), 1);
    let t = materials(app);
    assert_eq!((t["default"].clone(), t["materials"].as_object().unwrap().len()), (json!("steel"), 9), "the table is back");
    exact(app, 30).unwrap();
    all_finite(app);
}

// ------------------------------------------------------------------------------------ apply

/// The single-body kinds (the welder item went in stage 7; the tools and what they use up came).
const KINDS: [&str; 20] = [
    "anchor",
    "block",
    "bolt",
    "crank",
    "drum",
    "gear_12",
    "gear_20",
    "gear_32",
    "marble",
    "motor",
    "nut",
    "rod_11",
    "rod_5",
    "rod_7",
    "screw",
    "screwdriver",
    "torch",
    "weight",
    "weld_rod",
    "wheel",
];

/// Empty world without gravity: parts stay where they are put.
fn space() -> Engine {
    let mut e = engine_over(&[], Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn bits(m: &MassProps) -> (u32, Option<u32>, Option<[u32; 2]>) {
    (m.mass.to_bits(), m.inertia.map(f32::to_bits), m.center.map(|c| [c[0].to_bits(), c[1].to_bits()]))
}

/// Material round trips (`body.set` to another material and back, a thousand times): the centre
/// of mass never moves, the mass is density × volume every time, the inertia keeps its ratio to
/// the mass, and nothing drifts: the thousandth trip ends where the first one did.
#[test]
fn a_thousand_material_round_trips_do_not_drift() {
    let mut e = space();
    let app = &mut e.app;
    let mut notes = Vec::new();
    for (i, kind) in KINDS.iter().enumerate() {
        let part = spawn(app, kind, [-0.4 + 0.05 * i as f32, 0.1 + 0.06 * (i % 3) as f32], (i % 4) as i32);
        step(app, 1);
        let (was, material) = (mass_props(app, part), made_of(app, part));
        let other = if material == "copper" { "brass" } else { "copper" };
        let (d_other, d_own) = {
            let t = materials(app);
            (f(&t["materials"][other]["density"]), f(&t["materials"][&material]["density"]))
        };
        let volume = f(&component(app, part, "body.Body")["volume"]);
        let trips = if ["rod_7", "gear_20", "block", "crank"].contains(kind) { 1000 } else { 3 };
        let mut first = None;
        for trip in 0..trips {
            call(app, "body.set", json!({"entity": part, "material": other}));
            let there = mass_props(app, part);
            assert_eq!(there.mass, d_other * volume, "{kind}: its mass is density × volume");
            assert_eq!(bits(&there).2, bits(&was).2, "{kind}: the centre of mass moved on trip {trip}");
            if let (Some(a), Some(b)) = (there.inertia, was.inertia) {
                let (ratio, wanted) = (f64::from(a) / f64::from(there.mass), f64::from(b) / f64::from(was.mass));
                assert!((ratio - wanted).abs() <= 1e-6 * wanted, "{kind}: inertia / mass was {wanted:e}, is {ratio:e} on trip {trip}");
            } else {
                assert_eq!(there.inertia, was.inertia, "{kind}");
            }
            call(app, "body.set", json!({"entity": part, "material": material}));
            let back = mass_props(app, part);
            assert_eq!(bits(&back).2, bits(&was).2, "{kind}: the centre of mass moved on trip {trip}");
            assert!((f64::from(back.mass) - f64::from(d_own * volume)).abs() <= 1e-6 * f64::from(back.mass), "{kind}");
            match &first {
                None => {
                    if bits(&back) != bits(&was) {
                        notes.push(format!("{kind}: one round trip: {was:?} -> {back:?}"));
                    }
                    first = Some(back);
                }
                Some(f) => assert_eq!(bits(&back), bits(f), "{kind}: trip {trip} ended elsewhere than trip 0: drift"),
            }
        }
        // What the physics world has is what the components say.
        step(app, 1);
        let live = call(app, "physics.body", json!({"entity": part}));
        let m = mass_props(app, part);
        assert!((f64::from(f(&live["mass"])) - f64::from(m.mass)).abs() <= 1e-6 * f64::from(m.mass), "{kind}: {live}");
    }
    all_finite(app);
    // Said, not failed: a first round trip that lands an ulp away is the documented tolerance.
    for n in &notes {
        eprintln!("NOTE {n}");
    }
}

/// `body::apply` on what is applied writes nothing: not the state (the hash stays), and not a
/// component (the write versions of the columns it owns stay, so physics is not woken either).
#[test]
fn applying_what_is_applied_writes_nothing() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    step(app, 30);
    let gear = spawn(app, "gear_32", [0.1, 0.2], 1);
    call(app, "body.set", json!({"entity": gear, "material": "brass", "friction": 0.9}));
    step(app, 3);
    let seen = |app: &App| {
        let w = &app.world;
        (
            w.store_version::<Collider>(),
            w.store_version::<MassProps>(),
            w.store_version::<gv_render::Visual>(),
            w.store_version::<body::Body>(),
            w.resource_version::<body::Materials>(),
            app.state_hash_hex(),
        )
    };
    let before = seen(app);
    let bodies: Vec<Entity> = app.world.store::<body::Body>().iter().map(|(e, _)| e).collect();
    assert!(bodies.len() > 10, "the workshop has bodies: {}", bodies.len());
    for b in &bodies {
        assert!(!body::apply(app, *b), "{b} was applied again");
    }
    assert_eq!(body::apply_all(app), 0);
    assert_eq!(body::apply_all(app), 0);
    assert_eq!(seen(app), before, "applying again wrote something");
    // And the physics world, synced again, is the same bytes.
    gv_physics::sync_world(&mut app.world);
    assert_eq!(app.state_hash_hex(), before.5);
    // A sleeping world stays asleep through it.
    step(app, 600);
    let awake = call(app, "physics.stats", json!({}))["awake"].clone();
    for b in &bodies {
        body::apply(app, *b);
    }
    body::apply_all(app);
    step(app, 1);
    assert_eq!(call(app, "physics.stats", json!({}))["awake"], awake);
}

/// Bodies that are awkward to apply: one with a volume and no `physics.MassProps`, one with a
/// `body.Body` and nothing physical, a fixed one with a volume, one whose density × volume is
/// no mass a body can have (raw, and after `body.define_material`). No panic, nothing that is
/// no number, and each says what it is.
#[test]
fn awkward_bodies_are_applied_or_say_why_not() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let ball = |body: Value, more: Value| {
        let mut c = json!({
            "core.Transform2D": {"pos": [0.0, 0.2]},
            "physics.RigidBody": {"kind": "dynamic"},
            "physics.Collider": {"shape": {"circle": {"radius": 0.01}}},
            "body.Body": body,
        });
        for (k, v) in more.as_object().unwrap() {
            c[k] = v.clone();
        }
        json!({"components": c})
    };
    // No MassProps: it gets the mass its volume gives; the centre and the inertia are the shape's.
    let light = ent(&call(app, "entity.spawn", ball(json!({"material": "copper", "volume": 2.0e-6}), json!({})))["entity"]);
    step(app, 1);
    let m = mass_props(app, light);
    assert_eq!((m.mass, m.center, m.inertia), (8960.0 * 2.0e-6, None, None), "{m:?}");
    let live = call(app, "physics.body", json!({"entity": light}));
    assert!((f(&live["mass"]) - 0.01792).abs() < 1e-7, "{live}");
    exact(app, 20).unwrap();
    // A fixed body with a volume.
    let wall = json!({"components": {
        "core.Transform2D": {"pos": [0.4, 0.1]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.1]}}},
        "body.Body": {"material": "glass", "volume": 1.0e-3},
    }});
    let wall = ent(&call(app, "entity.spawn", wall)["entity"]);
    step(app, 2);
    let i = info(app, wall);
    assert_eq!((i["resolved"].clone(), i.get("problem")), (json!("glass"), None), "{i}");
    assert_eq!(pos(app, wall), [0.4, 0.1]);
    exact(app, 20).unwrap();
    // Density × volume that is no mass (7.85e9 kg): nothing of the mass is written, and it says so.
    let heavy = ent(&call(
        app,
        "entity.spawn",
        ball(json!({"material": "steel", "volume": 1.0e6}), json!({"physics.MassProps": {"mass": 0.01, "inertia": 1.0e-6}})),
    )["entity"]);
    step(app, 2);
    let i = info(app, heavy);
    assert!(i["problem"].as_str().is_some_and(|p| p.contains("is not a mass a body can have")), "{i}");
    assert_eq!(
        bits(&mass_props(app, heavy)),
        bits(&MassProps { mass: 0.01, center: None, inertia: Some(1.0e-6), mode: Default::default() })
    );
    // A material redefined so that a body's mass is none: the body is named, its mass stands.
    let big = ent(&call(app, "entity.spawn", ball(json!({"material": "wood", "volume": 5.0e3}), json!({})))["entity"]);
    step(app, 1);
    assert_eq!(mass_props(app, big).mass, 700.0 * 5.0e3);
    let before = mass_props(app, big);
    let r = call(app, "body.define_material", json!({"name": "wood", "density": 1.0e6, "friction": 0.6}));
    assert_eq!(r["refused"], json!([big]), "{r}");
    assert_eq!(bits(&mass_props(app, big)), bits(&before));
    exact(app, 20).unwrap();
    assert_eq!(body::apply_all(app), 0);
    // The inertia that follows the mass out of physics' range is refused like the mass.
    let tiny = ent(&call(
        app,
        "entity.spawn",
        ball(json!({"material": "steel", "volume": 1.0e-12}), json!({"physics.MassProps": {"mass": 1.0, "inertia": 1.0e-9}})),
    )["entity"]);
    step(app, 2);
    let i = info(app, tiny);
    assert!(i.get("problem").is_some(), "7.85e-9 kg with an inertia of 7.85e-18: {i}");
    assert_eq!(mass_props(app, tiny).mass, 1.0);
    all_finite(app);
    step(app, 30);
    all_finite(app);
}

/// docs/systems/body.md, "volume: with one, the body's mass is density × volume" (ADR 0009 §2),
/// whatever its `physics.MassProps` said before: mass properties of `mode: "add"` (added to
/// the collider's own density × area) become `mode: "replace"` with that mass. `apply` used to
/// keep the mode, so such a body weighed more than its material and volume give, and
/// `body.info` reported that mass beside `density` and `volume` with no `problem`.
#[test]
fn a_body_with_a_volume_weighs_density_times_volume() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let c = json!({"components": {
        "core.Transform2D": {"pos": [0.0, 0.2]},
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": {"shape": {"circle": {"radius": 0.05}}, "density": 100.0},
        "physics.MassProps": {"mass": 0.5, "mode": "add"},
        "body.Body": {"material": "steel", "volume": 1.0e-4},
    }});
    let ball = ent(&call(app, "entity.spawn", c)["entity"]);
    step(app, 2);
    let i = info(app, ball);
    let (mass, wanted) = (f(&i["mass"]), 7850.0 * 1.0e-4);
    assert_eq!(mass_props(app, ball).mass, wanted, "apply wrote the mass");
    assert!(
        (mass - wanted).abs() <= 1e-5 * wanted,
        "a steel body of 1e-4 m³ weighs {wanted} kg; body.info says {mass} kg and no problem: {i}"
    );
}

// ------------------------------------------------------------------------------------ the table

/// The table a world boots with is the same bytes natively and in wasm: the JSON of the
/// resource and the state hash of the empty world that holds nothing else of the game.
const GOLDEN_BOOT_TABLE: &str = "e4ad7ddb679542ed";
const GOLDEN_EMPTY_WORLD: &str = "f070827a9799a74b";

#[test]
fn golden_boot_table_hash() {
    let mut e = engine_over(&[], Some("none"));
    let app = &mut e.app;
    let t = call(app, "world.resource", json!({"name": "body.Materials"}));
    let text = serde_json::to_string(&t).unwrap();
    assert_eq!(t["materials"].as_object().unwrap().len(), 9, "{text}");
    assert_eq!(
        (hash_hex(fnv1a(text.as_bytes())), app.state_hash_hex()),
        (GOLDEN_BOOT_TABLE.to_string(), GOLDEN_EMPTY_WORLD.to_string()),
        "the boot table changed (native vs wasm drift, or packages/core/tables/materials.json): {text}"
    );
}

fn material(density: f32, friction: f32) -> Value {
    json!({"density": density, "friction": friction})
}

/// The world has a table and its default material is one of its materials: `body.materials`
/// answers it, and that read changes no state. What it answers is what the world stores, unless
/// the world was just written a table that is none (no default that is one of its materials)
/// and nothing has given it one yet: the prefetch before a tick does, and every method that
/// changes the world, never a read. Then the answer is the table it is about to get: what the
/// stored one says, with the built-in materials under it.
fn valid_table(app: &mut App, when: &str) -> Value {
    let before = app.state_hash_hex();
    let t = materials(app);
    assert_eq!(app.state_hash_hex(), before, "{when}: body.materials is a read");
    let default = t["default"].as_str().unwrap_or_else(|| panic!("{when}: {t}"));
    assert!(!default.is_empty() && t["materials"].get(default).is_some(), "{when}: the default is no material: {t}");
    let raw = call(app, "world.resource", json!({"name": "body.Materials"}));
    let stored = raw["default"].as_str().is_some_and(|d| !d.is_empty() && raw["materials"].get(d).is_some());
    if stored {
        assert_eq!((raw["default"].clone(), raw["materials"].clone()), (t["default"].clone(), t["materials"].clone()), "{when}");
    } else {
        for (name, m) in raw["materials"].as_object().unwrap() {
            assert_eq!(&t["materials"][name], m, "{when}: {name} of the stored table stays");
        }
    }
    t
}

/// A restored snapshot keeps its own table, also in an engine whose packages give another one
/// (another default, another steel, a material more), and runs there as it runs at home.
#[test]
fn a_snapshot_keeps_its_table_where_the_packages_differ() {
    let mut home = engine_over(&[], None);
    let a = &mut home.app;
    step(a, 20);
    let rod = spawn(a, "rod_7", [0.1, 0.2], 1);
    call(a, "body.define_material", json!({"name": "ice", "density": 917.0, "friction": 0.05}));
    call(a, "body.set", json!({"entity": rod, "material": "ice"}));
    step(a, 5);
    let (image, saved, table) = (a.snapshot().unwrap(), a.state_hash_hex(), valid_table(a, "home"));
    step(a, 60);
    let end = a.state_hash_hex();

    let root = tmp("abroad");
    let other =
        json!({"default": "lead", "materials": {"lead": material(11340.0, 0.4), "steel": material(1.0, 0.01), "wood": material(5.0, 9.0)}});
    package(&root, "abroad", &[("tables/materials.json", other.to_string())]);
    let mut abroad = engine_over(&[&root], None);
    let b = &mut abroad.app;
    let theirs = valid_table(b, "abroad");
    assert_eq!((theirs["default"].clone(), f(&theirs["materials"]["steel"]["density"])), (json!("lead"), 1.0));
    step(b, 3);
    b.restore(&image).unwrap();
    assert_eq!(b.state_hash_hex(), saved, "the restored world is the saved one");
    assert_eq!(valid_table(b, "restored abroad"), table);
    step(b, 60);
    assert_eq!(b.state_hash_hex(), end, "and runs as at home");
    assert_eq!(valid_table(b, "after 60 ticks abroad"), table);
    // Through a saved project as well.
    b.restore(&image).unwrap();
    call(b, "project.save", json!({"name": "from_home"}));
    call(b, "project.new", json!({}));
    let fresh = valid_table(b, "project.new abroad");
    assert_eq!((fresh["default"].clone(), fresh["materials"].get("ice")), (json!("lead"), None), "a new project has the packages' table");
    call(b, "project.open", json!({"name": "from_home"}));
    assert_eq!(valid_table(b, "project.open abroad"), table);
    all_finite(b);
}

/// Scene load and the project's new / save / open leave a world with a valid table, whatever
/// the table was before (defined materials, another default, none at all).
#[test]
fn scenes_and_projects_leave_a_valid_table() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    step(app, 5);
    call(app, "body.define_material", json!({"name": "ice", "density": 917.0, "friction": 0.05}));
    call(app, "world.set_resource", json!({"name": "body.Materials", "pointer": "/default", "value": "ice"}));
    valid_table(app, "another default");
    call(app, "scene.load", json!({"path": gravivarg::START_SCENE, "clear": true}));
    let t = valid_table(app, "scene.load");
    assert_eq!(t["default"], "ice", "resources stay over a scene load");
    step(app, 3);
    call(app, "project.save", json!({"name": "icy"}));
    // No table at all, saved like that.
    call(app, "world.set_resource", json!({"name": "body.Materials", "value": {}}));
    call(app, "project.save", json!({"name": "bare"}));
    call(app, "project.new", json!({}));
    let t = valid_table(app, "project.new");
    assert_eq!((t["default"].clone(), t["materials"].as_object().unwrap().len()), (json!("steel"), 9));
    step(app, 3);
    call(app, "project.open", json!({"name": "icy"}));
    assert_eq!(valid_table(app, "project.open")["default"], "ice");
    step(app, 3);
    call(app, "project.open", json!({"name": "bare"}));
    let t = valid_table(app, "project.open of a save without a table");
    assert_eq!(t["default"], "steel");
    step(app, 3);
    exact(app, 20).unwrap();
    all_finite(app);
}

/// Tables that are not refused must leave a world that works: every one of these is either
/// refused with a structured error (and changes nothing) or leaves a valid table, and bodies
/// spawned, set, asked about and stepped afterwards never see a number that is none.
#[test]
fn a_hostile_table_is_refused_or_leaves_a_valid_one() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    step(app, 3);
    let base = app.snapshot().unwrap();
    let steel = || material(7850.0, 0.5);
    let full = |prefix: &str| -> Value {
        json!((0..256).map(|i| (format!("{prefix}{i}"), material(1.0e-3, 0.0))).collect::<serde_json::Map<_, _>>())
    };
    let megabyte = "m".repeat(1 << 20);
    let tables = vec![
        json!({}),
        json!({"default": ""}),
        json!({"materials": {}}),
        json!({"default": "", "materials": {"jade": material(3300.0, 0.4)}}),
        json!({"default": "", "materials": full("x")}),
        json!({"default": "", "materials": full("a")}),
        json!({"default": "x7", "materials": full("x")}),
        json!({"default": "steel", "materials": {"steel": material(1.0e6, 10.0)}}),
        json!({"default": "steel", "materials": {"steel": material(1.0e-3, 0.0)}}),
        json!({"default": "steel", "materials": {"steel": {"density": 7850.0, "friction": 0.5, "restitution": 1.0, "props": {"x": 3.0e38, "y": -3.0e38}}}}),
        json!({"default": megabyte, "materials": {"steel": steel()}}),
        json!({"default": "steel", "materials": {"steel": steel(), megabyte.clone(): steel()}}),
        json!({"default": "steel", "materials": {"steel": {"density": 7850.0, "friction": 0.5, "look": megabyte}}}),
        json!({"default": "steel", "materials": {"steel": {"density": 7850.0, "friction": 0.5, megabyte.clone(): 1}}}),
        json!({"default": "steel", "materials": {"steel": {"density": 7850.0, "friction": 0.5, "tags": [megabyte]}}}),
        json!({"default": "steel", "materials": {"steel": {"density": -0.0, "friction": 0.5}}}),
        json!({"default": "steel", "materials": {"steel": {"density": 7850.0, "friction": -0.0}}}),
        json!({"default": "steel", "materials": {"steel": {"density": 1.0e38, "friction": 0.5}}}),
        json!({"default": "steel", "materials": {"steel": {"density": 5e-324, "friction": 0.5}}}),
        json!({"default": "steel\u{0}", "materials": {"steel\u{0}": steel()}}),
        json!({"default": "stéel", "materials": {"stéel": steel()}}),
        json!({"default": ["steel"], "materials": {"steel": steel()}}),
        json!({"default": "steel", "materials": [["steel", steel()]]}),
        json!([["steel", {"steel": steel()}]]),
        json!(["steel", {"steel": steel()}]),
    ];
    let (mut refused, mut taken) = (0, 0);
    for t in tables {
        app.restore(&base).unwrap();
        let before = app.state_hash_hex();
        match app.call("world.set_resource", json!({"name": "body.Materials", "value": t})) {
            Err(err) => {
                assert_eq!(err.code, codes::INVALID_PARAMS, "{}: {err}", brief(&t));
                assert!(!err.message.is_empty(), "{}", brief(&t));
                assert_eq!(app.state_hash_hex(), before, "{}: refused, but the state changed", brief(&t));
                refused += 1;
            }
            Ok(_) => {
                taken += 1;
                let when = brief(&t);
                valid_table(app, &when);
                let i = info(app, rod);
                assert!(f(&i["density"]).is_finite() && f(&i["mass"]).is_finite(), "{when}: {i}");
                let gear = spawn(app, "gear_20", [0.1, 0.03], 0);
                let name = valid_table(app, &when)["default"].as_str().unwrap().to_string();
                call(app, "body.set", json!({"entity": gear, "material": name}));
                step(app, 5);
                all_finite(app);
                valid_table(app, &when);
                exact(app, 10).unwrap_or_else(|why| panic!("{when}: {why}"));
            }
        }
    }
    assert!(refused >= 10 && taken >= 8, "{refused} refused, {taken} taken");
}

// ------------------------------------------------------------------------------------ neutrality

fn varint(mut x: u64, out: &mut Vec<u8>) {
    loop {
        let b = (x & 0x7f) as u8;
        x >>= 7;
        if x == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// The `motion` digest of the implementers' proof (their temporary hook in `World::state_hash`,
/// kept in the session's scratch folder as snapshot.rs.with_hook): FNV-1a over the name and the
/// postcard bytes of the `core.Transform2D` column, then of the `physics.Velocity` column. A
/// column is a sequence of (entity as u64, value); postcard writes lengths and u64 as varints
/// and f32 as four little-endian bytes.
fn motion_digest(app: &App) -> String {
    let mix = |h: u64, bytes: &[u8]| bytes.iter().fold(h, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    let mut h = 0xcbf29ce484222325u64;
    let w = &app.world;
    let tfs = w.store::<Transform2D>();
    if !tfs.is_empty() {
        let mut bytes = Vec::new();
        varint(tfs.len() as u64, &mut bytes);
        for (e, t) in tfs.iter() {
            varint(e.to_bits(), &mut bytes);
            for x in [t.pos[0], t.pos[1], t.rot] {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
        h = mix(mix(h, b"core.Transform2D"), &bytes);
    }
    let vels = w.store::<Velocity>();
    if !vels.is_empty() {
        let mut bytes = Vec::new();
        varint(vels.len() as u64, &mut bytes);
        for (e, v) in vels.iter() {
            varint(e.to_bits(), &mut bytes);
            for x in [v.linvel[0], v.linvel[1], v.angvel] {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
        h = mix(mix(h, b"physics.Velocity"), &bytes);
    }
    hash_hex(h)
}

/// The rover run of tests/workshop.rs (`rover_run`, without its read-only checks).
fn rover_run(app: &mut App) {
    step(app, 90);
    for row in 0..3 {
        for i in 0..29 - (row % 2) {
            let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
            spawn(app, "marble", at, 3);
        }
    }
    step(app, 150);
    let at = [-0.12, 0.085];
    spawn(app, "rod_11", at, 2);
    let mut pins = Vec::new();
    for dx in [-0.05, 0.05] {
        let axle = [at[0] + dx, at[1]];
        let item = spawn(app, "motor", axle, 3);
        let wheel = spawn(app, "wheel", axle, 4);
        let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
        assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
        pins.push(pin);
    }
    step(app, 60);
    for speed in [-5.0, 5.0] {
        for pin in &pins {
            call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": speed, "max_torque": 0.02}));
        }
        step(app, 160);
    }
}

/// The stage's claim that no behaviour changed, checked on the rover golden: every pose and
/// every velocity after the 620 ticks of `golden_rover_on_a_marble_pile_hash` has the bits it
/// had before the stage. The pre-stage digests were the two lines of that test in the baseline
/// the implementers recorded before part B (scratch: stage1/d1.sorted): cb5b79f7db097895 at
/// tick 0 and d5c86d8582c62185 at tick 620; their full hashes there were the ones committed
/// before the stage (06628040a1d03427 for the room in tests/catalog.rs, 7dc8acf4ce31db4f for
/// the rover in tests/workshop.rs at f31a67e), which tied the baseline to the pre-stage tree.
/// They held, through stage 4's new fingerprint of `build.Fastener`, until stage 7 put a tool
/// shelf with its kit into the start scene: a run before the stage cannot be made over that
/// scene. What is held since is the run's motion as stage 7 left it, next to its state hash
/// (today's GOLDEN_ROVER_HASH of tests/workshop.rs): a change to either is seen apart.
#[test]
fn the_rover_golden_moves_bit_for_bit_as_pinned() {
    const MOTION_TICK_0: &str = "1d2c95bf14a6342d";
    const MOTION_TICK_620: &str = "f8f89620d68f3d05";
    // 3ede046a445fab3d until stage 7's review changed the kit's table (`tool.Kit`); the motion
    // held.
    const GOLDEN_ROVER_HASH: &str = "db4235e8897ae37b";
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    let at_start = motion_digest(app);
    rover_run(app);
    assert_eq!(app.world.tick, 620);
    let got = (at_start, app.state_hash_hex(), motion_digest(app));
    eprintln!("ROVER motion at 0, hash and motion at 620: {got:?}");
    assert_eq!(got.0, MOTION_TICK_0, "the room at tick 0");
    assert_eq!(got.1, GOLDEN_ROVER_HASH, "this is the run of golden_rover_on_a_marble_pile_hash");
    assert_eq!(got.2, MOTION_TICK_620, "poses and velocities after the rover's trip");
}

// ------------------------------------------------------------------------------------ after the removal

/// A scene by name: it builds itself and returns the body the test is about.
type Scene = (&'static str, fn(&mut App) -> Entity);

/// What a body can be when it is changed or destroyed.
const SCENES: [Scene; 5] = [
    ("asleep", asleep),
    ("held by a hand", held),
    ("locked on a pin", pinned_wheel),
    ("the host of a pin", pin_host),
    ("a rope segment", roped),
];

/// A snapshot taken after the tick that removed a destroyed body is exact, also when the body
/// was joined to something that stays (the hand that held it, the pin it was locked on, the
/// wheel on its pin): restore, step, and `physics.World` is the one of the run that went on.
///
/// `body::remove` (PostTick 910) deletes the body and calls `gv_physics::sync_world` after the
/// tick's physics step. That removes the joint from rapier, whose island manager learns of it
/// through `ImpulseJointSet::island_events`, a queue that is drained at the start of the next
/// step and that rapier does not serialize. `physics.World` saves it (format 6,
/// docs/systems/physics.md "A sync that no step follows"); before that the restored island
/// manager kept the link of a joint that was gone, from the first tick on.
#[test]
fn a_snapshot_is_exact_after_the_tick_that_removed_a_destroyed_body() {
    let mut failures = Vec::new();
    for (scene, build) in SCENES {
        let mut e = floor_over(&[]);
        let app = &mut e.app;
        let subject = build(app);
        call(app, "body.destroy", json!({"entity": subject}));
        step(app, 1);
        assert!(!app.world.is_alive(subject), "{scene}");
        if let Err(why) = exact(app, 40) {
            failures.push(format!("{scene}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{} of 5 scenes:\n{}", failures.len(), failures.join("\n"));
}

/// A rod on two motor pins with a wheel on each, at rest. Returns (the rod, the wheels).
fn two_wheels(app: &mut App, at: [f32; 2]) -> (Entity, Vec<Entity>) {
    let chassis = spawn(app, "rod_11", at, 2);
    let mut wheels = Vec::new();
    for dx in [-0.05, 0.05] {
        let axle = [at[0] + dx, at[1]];
        let item = spawn(app, "motor", axle, 3);
        let wheel = spawn(app, "wheel", axle, 4);
        let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
        assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
        wheels.push(wheel);
    }
    step(app, 120);
    (chassis, wheels)
}

/// Steps one tick at a time and says where a system panicked.
fn steps_without_a_panic(app: &mut App, ticks: u64) -> Result<(), String> {
    for t in 1..=ticks {
        let r = app.call("sim.step", json!({"ticks": 1}));
        if let Some(p) = &app.last_panic {
            return Err(format!("{t} ticks on: {p}"));
        }
        r.map_err(|e| format!("{t} ticks on: sim.step: {e}"))?;
    }
    Ok(())
}

/// Where the lost queue ended: `body.destroy` of a rod that carries two wheels, the tick that
/// removes it, a snapshot, a restore, and 438 ticks later `physics.step` panicked in rapier's
/// island check ("assertion failed: member(link.body1) || member(link.body2)",
/// persistent.rs:844, compiled in with debug assertions: the build agents launch and the tests
/// run; without them the islands were silently wrong). The restored run steps on like the one
/// that was not restored.
#[test]
fn a_world_restored_after_a_destroy_steps_on_without_a_panic() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let (chassis, wheels) = two_wheels(app, [0.0, 0.03]);
    call(app, "body.destroy", json!({"entity": chassis}));
    step(app, 1);
    assert!(!app.world.is_alive(chassis) && wheels.iter().all(|w| app.world.is_alive(*w)));
    let image = app.snapshot().unwrap();
    steps_without_a_panic(app, 1500).expect("the run that goes on");
    app.restore(&image).unwrap();
    if let Err(why) = steps_without_a_panic(app, 1500) {
        panic!("restored after body.destroy and its tick, {why}");
    }
}

/// The same through a saved project in the workshop: destroy the rod, one tick,
/// `project.save`, `project.new`, `project.open`, and the world steps on (`physics.step` used
/// to panic 116 ticks later).
#[test]
fn a_project_saved_after_a_destroy_steps_on_without_a_panic() {
    let mut e = engine_over(&[], None);
    let app = &mut e.app;
    step(app, 30);
    let (chassis, _) = two_wheels(app, [-0.12, 0.085]);
    call(app, "body.destroy", json!({"entity": chassis}));
    step(app, 1);
    call(app, "project.save", json!({"name": "wheels"}));
    call(app, "project.new", json!({}));
    call(app, "project.open", json!({"name": "wheels"}));
    if let Err(why) = steps_without_a_panic(app, 1500) {
        panic!("a project saved after body.destroy and its tick, opened again, {why}");
    }
}

// ------------------------------------------------------------------------------------ more of apply

/// The 1e-6 edge (`body::MASS_TOLERANCE`): a material whose density moves by half a millionth
/// leaves the mass of its bodies as it is (no write: the same bits), one that moves by more
/// writes density × volume; both are exact over a snapshot, and a pass finds nothing after.
#[test]
fn the_mass_tolerance_edge() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    step(app, 1);
    assert_eq!(made_of(app, rod), "steel");
    let volume = f(&component(app, rod, "body.Body")["volume"]);
    let was = mass_props(app, rod);
    assert_eq!(was.mass, 7850.0 * volume);
    let define =
        |app: &mut App, density: f32| call(app, "body.define_material", json!({"name": "steel", "density": density, "friction": 0.5}));
    // 7850.004 is 0.5e-6 above 7850.
    let version = app.world.store_version::<MassProps>();
    let r = define(app, 7850.004);
    assert_eq!(bits(&mass_props(app, rod)), bits(&was), "half a millionth: the mass stands ({r})");
    assert_eq!(app.world.store_version::<MassProps>(), version, "and nothing was written");
    assert_eq!(body::apply_all(app), 0);
    exact(app, 10).unwrap();
    assert_eq!(bits(&mass_props(app, rod)), bits(&was));
    // 7850.02 is 2.5e-6 above.
    define(app, 7850.02);
    let now = mass_props(app, rod);
    assert_eq!(now.mass, 7850.02_f32 * volume);
    assert_eq!(bits(&now).2, bits(&was).2);
    assert_eq!(body::apply_all(app), 0);
    exact(app, 10).unwrap();
    // Back by half a millionth of what it has now: it stands again.
    define(app, 7850.016);
    assert_eq!(bits(&mass_props(app, rod)), bits(&now));
    assert_eq!(body::apply_all(app), 0);
    all_finite(app);
}

/// A sleeping pile wakes when what it rests on is destroyed: the marble on the block falls.
#[test]
fn what_rested_on_a_destroyed_body_falls() {
    let root = scripted("pile");
    let mut e = floor_over(&[&root]);
    let app = &mut e.app;
    let block = asleep(app);
    let w = witness(app);
    mourn(app, block, w, None);
    let marble = app
        .world
        .store::<gravivarg::build::Part>()
        .iter()
        .map(|(p, _)| p)
        .find(|p| *p != block && (pos(app, *p)[0]).abs() < 0.01)
        .expect("the marble");
    let y = pos(app, marble)[1];
    assert!(sleeping(app, marble) && y > 0.03, "{y}");
    call(app, "body.destroy", json!({"entity": block}));
    assert!(sleeping(app, marble), "a mark wakes nothing");
    step(app, 1);
    assert!(!app.world.is_alive(block));
    step(app, 60);
    assert_eq!(heard(app, w, block), 1);
    assert!(pos(app, marble)[1] < y - 0.015, "the marble fell: {y} -> {}", pos(app, marble)[1]);
    exact(app, 30).unwrap();
    all_finite(app);
}

/// A `body.Body` on an entity with nothing physical, and on a rigid body without a collider
/// (a body is an entity with a collider): the tick never panics on them, nothing that is no
/// number appears, `body.info` / `body.set` / `body.destroy` refuse them with BAD_STATE and a
/// hint and change nothing, the snapshot is exact and a pass after the tick writes nothing.
#[test]
fn a_body_without_a_collider() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let ghost = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"core.Transform2D": {"pos": [0.1, 0.2]}, "body.Body": {"material": "copper", "volume": 2.0e-6, "friction": 0.9, "look": "pm/copper"}}}),
    )["entity"]);
    let bare = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"core.Transform2D": {"pos": [0.2, 0.2]}, "physics.RigidBody": {"kind": "dynamic"}, "body.Body": {"material": "nothing known", "volume": 2.0e-6}}}),
    )["entity"]);
    step(app, 3);
    for (what, e) in [("no physics", ghost), ("no collider", bare)] {
        let before = app.state_hash_hex();
        for (m, p) in [
            ("body.info", json!({"entity": e})),
            ("body.destroy", json!({"entity": e})),
            ("body.set", json!({"entity": e, "material": "glass", "volume": 5.0e-6})),
            ("body.set", json!({"entity": e, "clear": ["volume"]})),
        ] {
            let err = app.call(m, p).expect_err("what has no collider is no body");
            assert_eq!(err.code, codes::BAD_STATE, "{what} / {m}: {err}");
            assert!(err.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what} / {m}: {err}");
        }
        assert_eq!(app.state_hash_hex(), before, "{what}: refused, but the state changed");
    }
    step(app, 3);
    assert_eq!(pos(app, ghost), [0.1, 0.2], "what has no rigid body stays");
    assert_eq!(body::apply_all(app), 0);
    assert!(!body::apply(app, ghost) && !body::apply(app, bare));
    exact(app, 20).unwrap();
    all_finite(app);
    eprintln!(
        "NOTE a body with a volume and no collider: physics.MassProps = {} (nothing physical) / {} (a rigid body)",
        component(app, ghost, "physics.MassProps"),
        component(app, bare, "physics.MassProps")
    );
}

// ------------------------------------------------------------------------------------ hostile values

/// Every field of a body and of a material, fed numbers and types that are none of its own,
/// by every door: `body.set`, `entity.set`, `entity.patch`, `entity.spawn`,
/// `body.define_material`, `world.set_resource` (whole and by pointer). Each is either refused
/// with a structured error that has a hint or a schema and changes nothing, or taken, and then
/// the world steps on with finite numbers only and an exact snapshot.
#[test]
fn hostile_values_by_every_door() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    step(app, 3);
    let base = app.snapshot().unwrap();
    let long = "m".repeat(200_000);
    let values = vec![
        json!(-1.0),
        json!(0),
        json!(-0.0),
        json!(1.0e-40),
        json!(5e-324),
        json!(1.0e38),
        json!(3.5e38),
        json!(1.0e308),
        json!(-1.0e308),
        json!(u64::MAX),
        json!(i64::MIN),
        json!("1"),
        json!(""),
        json!("NaN"),
        json!(true),
        json!([1.0]),
        json!({"x": 1}),
        Value::Null,
        json!(long),
    ];
    let (mut refused, mut taken) = (0, 0);
    let mut doors: Vec<(String, &str, Value)> = Vec::new();
    for v in &values {
        for field in ["material", "volume", "friction", "restitution", "look", "density"] {
            let mut b = json!({"material": "steel"});
            b[field] = v.clone();
            doors.push((format!("body.set {field}"), "body.set", {
                let mut p = json!({"entity": rod});
                p[field] = v.clone();
                p
            }));
            doors.push((format!("entity.set {field}"), "entity.set", json!({"entity": rod, "components": {"body.Body": b.clone()}})));
            doors.push((
                format!("entity.patch {field}"),
                "entity.patch",
                json!({"entity": rod, "component": "body.Body", "pointer": format!("/{field}"), "value": v.clone()}),
            ));
            doors.push((
                format!("entity.spawn {field}"),
                "entity.spawn",
                json!({"components": {
                    "core.Transform2D": {"pos": [0.2, 0.2]},
                    "physics.RigidBody": {"kind": "dynamic"},
                    "physics.Collider": {"shape": {"circle": {"radius": 0.01}}},
                    "body.Body": b,
                }}),
            ));
        }
        for field in ["name", "density", "friction", "restitution", "look", "effects", "tags", "props", "volume"] {
            let mut p = json!({"name": "steel", "density": 7850.0, "friction": 0.5});
            p[field] = v.clone();
            doors.push((format!("body.define_material {field}"), "body.define_material", p.clone()));
            let mut m = json!({"density": 7850.0, "friction": 0.5});
            if field != "name" {
                m[field] = v.clone();
                doors.push((
                    format!("world.set_resource /materials/steel/{field}"),
                    "world.set_resource",
                    json!({"name": "body.Materials", "pointer": format!("/materials/steel/{field}"), "value": v.clone()}),
                ));
            }
            doors.push((
                format!("world.set_resource {field}"),
                "world.set_resource",
                json!({"name": "body.Materials", "value": {"default": "steel", "materials": {"steel": m}}}),
            ));
        }
        doors.push(("body.destroy effect".into(), "body.destroy", json!({"entity": rod, "effect": v.clone()})));
        doors.push(("body.destroy entity".into(), "body.destroy", json!({"entity": v.clone()})));
        doors.push((
            "entity.set body.Destroy".into(),
            "entity.set",
            json!({"entity": rod, "components": {"body.Destroy": {"effect": v.clone(), "announced": v.clone()}}}),
        ));
        doors.push(("body.info".into(), "body.info", json!({"entity": v.clone()})));
        doors.push((
            "world.set_resource /default".into(),
            "world.set_resource",
            json!({"name": "body.Materials", "pointer": "/default", "value": v.clone()}),
        ));
    }
    for (what, method, params) in doors {
        app.restore(&base).unwrap();
        let before = app.state_hash_hex();
        match app.call(method, params.clone()) {
            Err(err) => {
                refused += 1;
                assert!(
                    [codes::INVALID_PARAMS, codes::BAD_STATE, codes::NOT_FOUND].contains(&err.code),
                    "{what} {}: not an input error: {err}",
                    brief(&params)
                );
                assert!(
                    err.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()) || err.data.get("params_schema").is_some(),
                    "{what} {}: an error without a hint: {err} {}",
                    brief(&params),
                    brief(&err.data)
                );
                // (A refused value is echoed whole in the message, whatever its size: that is
                // gv_core's and known, docs/agent-friction.md item 76.)
                assert_eq!(app.state_hash_hex(), before, "{what} {}: refused, but the state changed", brief(&params));
            }
            Ok(_) => {
                taken += 1;
                step(app, 2);
                all_finite(app);
                valid_table(app, &what);
                exact(app, 3).unwrap_or_else(|why| panic!("{what} {}: {why}", brief(&params)));
            }
        }
    }
    assert!(refused > 300 && taken > 20, "{refused} refused, {taken} taken");
}

/// The same by the door that was there before the body plugin: `build.delete` of the rod
/// between two ticks (it syncs physics at once), a snapshot, a restore, and the world steps on
/// (`physics.step` used to panic 439 ticks later). What `sync_world` leaves for rapier's next
/// step is in the image.
#[test]
fn a_world_restored_after_build_delete_between_ticks_steps_on_without_a_panic() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let (chassis, _) = two_wheels(app, [0.0, 0.03]);
    call(app, "build.delete", json!({"entity": chassis}));
    let image = app.snapshot().unwrap();
    steps_without_a_panic(app, 1500).expect("the run that goes on");
    app.restore(&image).unwrap();
    if let Err(why) = steps_without_a_panic(app, 1500) {
        panic!("restored after build.delete between ticks, {why}");
    }
}

// ------------------------------------------------------------------------------------ images

/// A JSON image (`snapshot.export`) whose bodies, marks or table were edited by hand: each is
/// refused with a structured error and the world stays what it was, or taken and then valid:
/// a table with a default that is one of its materials, finite numbers, and it steps on.
#[test]
fn an_edited_image_is_refused_or_leaves_a_valid_world() {
    let mut e = floor_over(&[]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    spawn(app, "gear_20", [0.1, 0.03], 0);
    step(app, 2);
    call(app, "body.destroy", json!({"entity": rod}));
    let image = call(app, "snapshot.export", json!({"format": "json"}));
    assert_eq!(image["components"]["body.Body"][0][0], json!(rod), "{}", brief(&image["components"]["body.Body"]));
    let base = app.snapshot().unwrap();
    let edit = |pointer: &str, value: Value| {
        let mut i = image.clone();
        *i.pointer_mut(pointer).unwrap_or_else(|| panic!("no {pointer} in the image")) = value;
        (pointer.to_string(), i)
    };
    let without = |pointer: &str, key: &str| {
        let mut i = image.clone();
        i.pointer_mut(pointer).and_then(Value::as_object_mut).unwrap().remove(key).unwrap_or_else(|| panic!("no {key} at {pointer}"));
        (format!("{pointer} without {key}"), i)
    };
    let long = "m".repeat(100_000);
    let many: serde_json::Map<String, Value> = (0..10_000).map(|i| (format!("m{i}"), material(1000.0, 0.5))).collect();
    let mut images = vec![
        without("/resources", "body.Materials"),
        without("/components", "body.Body"),
        without("/components", "body.Destroy"),
        without("/resources/body.Materials", "default"),
        without("/resources/body.Materials", "materials"),
        without("/resources/body.Materials/materials", "steel"),
        without("/resources/body.Materials/materials/steel", "density"),
        edit("/resources/body.Materials", json!({})),
        edit("/resources/body.Materials", json!([])),
        edit("/resources/body.Materials", Value::Null),
        edit("/resources/body.Materials/default", json!("nothing")),
        edit("/resources/body.Materials/default", json!("")),
        edit("/resources/body.Materials/default", json!(long)),
        edit("/resources/body.Materials/materials", json!({})),
        edit("/resources/body.Materials/materials", Value::Object(many)),
        edit("/components/body.Body/0/0", json!("999v9")),
        edit("/components/body.Body/0/0", json!("1v7")),
        edit("/components/body.Body/0/1", json!({})),
        edit("/components/body.Body/0/1", Value::Null),
        edit("/components/body.Body/1", image["components"]["body.Body"][0].clone()),
        edit("/components/body.Destroy/0/1/announced", json!(true)),
        edit("/components/body.Destroy/0/1/announced", json!("yes")),
        edit("/components/body.Destroy/0/1/effect", json!(long)),
        edit("/components/body.Destroy/0/0", json!("999v9")),
    ];
    for v in [
        json!(-1.0),
        json!(0),
        json!(1.0e-40),
        json!(1.0e38),
        json!(3.5e38),
        json!(1.0e308),
        json!("1"),
        json!(true),
        json!([1]),
        Value::Null,
    ] {
        for field in ["density", "friction", "restitution", "look", "tags", "props", "effects"] {
            images.push(edit(&format!("/resources/body.Materials/materials/steel/{field}"), v.clone()));
        }
        for field in ["material", "volume", "friction", "restitution", "look"] {
            images.push(edit(&format!("/components/body.Body/0/1/{field}"), v.clone()));
        }
    }
    let (mut refused, mut taken) = (0, 0);
    for (what, edited) in images {
        app.restore(&base).unwrap();
        let before = app.state_hash_hex();
        match app.call("snapshot.import", json!({"format": "json", "data": edited})) {
            Err(err) => {
                refused += 1;
                assert_eq!(err.code, codes::INVALID_PARAMS, "{what}: {err}");
                assert!(err.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: no hint: {err}");
                assert_eq!(app.state_hash_hex(), before, "{what}: refused, but the state changed");
            }
            Ok(_) => {
                taken += 1;
                valid_table(app, &what);
                steps_without_a_panic(app, 5).unwrap_or_else(|why| panic!("{what}: {why}"));
                all_finite(app);
                valid_table(app, &what);
                exact(app, 5).unwrap_or_else(|why| panic!("{what}: {why}"));
            }
        }
    }
    assert!(refused > 60 && taken > 10, "{refused} refused, {taken} taken");
}
