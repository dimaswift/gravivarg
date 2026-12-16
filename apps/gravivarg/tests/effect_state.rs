//! Effects are presentation (ADR 0009 §4, docs/systems/effect.md): what that means for state,
//! determinism, bounds and hostile input, and the impact threshold `body::apply` writes.
//! `cargo test -p gravivarg --test effect_state`, `cargo wtest -p gravivarg --test effect_state`.
use gravivarg::body;
use gv_core::snapshot::hash_hex;
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{Collider, MassProps, RigidBody, Velocity};
use std::path::{Path, PathBuf};

const DT: f64 = 1.0 / 60.0;
const SHOP: &str = "core:/scenes/workshop.scene.json";

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_effect_state").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

fn package(root: &Path, id: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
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
            std::fs::write(&dst, std::fs::read(&src).unwrap()).unwrap();
        }
    }
}

fn config(roots: &[PathBuf], scene: Option<&str>) -> EngineConfig {
    let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=off"].iter().map(|s| s.to_string()).collect();
    args.push(format!("--packages={}", roots.join(",")));
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    cfg
}

fn wait(e: &mut Engine, scene: Option<&str>) {
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
}

fn engine_from(roots: &[PathBuf], scene: Option<&str>, more: impl FnOnce(&mut App) + 'static) -> Engine {
    let cfg = config(roots, scene);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| {
        gravivarg::add_plugins_for(app, "test", boots.as_deref());
        more(app);
    });
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    wait(&mut e, scene);
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

fn engine(scene: Option<&str>) -> Engine {
    engine_from(&[packages()], scene, |_| {})
}

fn shop_physics() -> Value {
    let path = packages().join("core/scenes/workshop.scene.json");
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    scene["resources"]["physics.Settings"].clone()
}

/// Empty world with the workshop's physics and a floor on every layer (top at y = 0).
fn floor_from(roots: &[PathBuf]) -> Engine {
    let mut e = engine_from(roots, Some("none"), |_| {});
    call(&mut e.app, "physics.settings", shop_physics());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(&mut e.app, "entity.spawn", json!({"name": "floor", "components": c}));
    e
}

fn floor() -> Engine {
    floor_from(&[packages()])
}

fn brief(p: &Value) -> String {
    let s = p.to_string();
    if s.len() <= 200 { s } else { format!("{}… ({} bytes)", s.chars().take(160).collect::<String>(), s.len()) }
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {}: {e}", brief(&p)))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
    assert_eq!(app.last_panic, None, "a system panicked");
}

fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a count: {v}"))
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}"))
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn stats(app: &mut App) -> Value {
    call(app, "effect.stats", json!({}))
}

fn recent(app: &mut App) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256}))["bursts"].as_array().unwrap().clone()
}

fn info(app: &mut App, e: Entity) -> Value {
    call(app, "body.info", json!({"entity": e}))
}

fn component(app: &mut App, e: Entity, name: &str) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"].get(name).cloned().unwrap_or(Value::Null)
}

fn set_component(app: &mut App, e: Entity, name: &str, value: Value) {
    call(app, "entity.set", json!({"entity": e, "components": {name: value}}));
}

fn threshold(app: &App, e: Entity) -> Option<f32> {
    app.world.get::<Collider>(e).and_then(|c| c.impact_threshold)
}

fn sleeping(app: &mut App, e: Entity) -> bool {
    call(app, "physics.body", json!({"entity": e}))["sleeping"] == true
}

fn awake(app: &mut App) -> u64 {
    call(app, "physics.stats", json!({}))["awake"].as_u64().unwrap()
}

/// What the effect counters say became of every burst (effect.md, "API": every emitted burst
/// ends under exactly one outcome, those still waiting excepted).
fn unaccounted(st: &Value) -> i64 {
    let t = &st["total"];
    let decided: u64 =
        ["played", "loading", "merged", "capped", "too_old", "no_audio", "inaudible", "silent", "unknown", "failed", "dropped", "settling"]
            .iter()
            .map(|k| u(&t[*k]))
            .sum();
    u(&t["emitted"]) as i64 - decided as i64 - u(&st["waiting"]) as i64
}

fn pool(app: &mut App) -> (u64, u64, u64) {
    let st = stats(app);
    (u(&st["waiting"]), u(&st["recent"]), u(&st["pairs"]))
}

/// The workshop with marbles falling: after it the pool holds waiting bursts, the recent list
/// and pairs for the chatter rule, and no frame has run since the hits.
fn noisy() -> Engine {
    let mut e = engine(None);
    step(&mut e.app, 120);
    frame(&mut e);
    for i in 0..12 {
        spawn(&mut e.app, "marble", [-0.2 + 0.03 * i as f32, 0.06 + 0.002 * i as f32], 1);
    }
    for _ in 0..80 {
        step(&mut e.app, 1);
        let (w, _, p) = pool(&mut e.app);
        if w > 0 && p > 0 {
            return e;
        }
    }
    panic!("no hit in 80 ticks: {}", stats(&mut e.app));
}

// ------------------------------------------------------------------------------------ sessions

/// In the tick `vars.at`: every call of `vars.calls` ({m, p}) through `gv.try_call`, what came
/// of each kept in `vars.log` (state). With `vars.hostile`, calls of `effect.emit` whose
/// numbers JSON cannot carry (NaN, infinities), their replies kept too. With `vars.flood`,
/// that many `effect.emit` in the tick `vars.flood_at`. With `vars.sound`, `audio.play` of it
/// in the tick `vars.at`, the reply kept whole when `vars.keep` says so, else only whether it
/// went through.
const ACTOR: &str = r#"
function on_tick(self, dt)
	local t = gv.tick()
	local v = self.vars
	if v.at ~= nil and t == v.at then
		local log = {}
		for i, c in ipairs(v.calls or {}) do
			local r, err = gv.try_call(c.m, c.p)
			table.insert(log, { ok = err == nil, r = r, e = err and err.message or "" })
		end
		v.log = log
		if v.hostile then
			local nan, inf = 0/0, math.huge
			local msgs = {}
			for i, p in ipairs({
				{ effect = "impact_metal", pos = { nan, 0 } },
				{ effect = "impact_metal", pos = { inf, 0 } },
				{ effect = "impact_metal", pos = { 0, -inf } },
				{ effect = "impact_metal", pos = { 0, 0 }, strength = nan },
				{ effect = "impact_metal", pos = { 0, 0 }, strength = inf },
				{ effect = "impact_metal", pos = { 0, 0 }, pitch = nan },
				{ effect = "impact_metal", pos = { 0, 0 }, pitch = -inf },
				{ effect = "impact_metal", pos = { 0, 0 }, dir = { nan, inf } },
				{ effect = "impact_metal", pos = { 0, 0 }, layer = nan },
				{ effect = "impact_metal", pos = { 0, 0 }, layer = inf },
				{ effect = string.rep("a", 100000), pos = { 0, 0 } },
				{ effect = "", pos = { 0, 0 } },
				{ effect = 5, pos = { 0, 0 } },
				{ effect = "impact_metal", pos = "here" },
				{ effect = "impact_metal", pos = { 0 } },
				{ effect = "impact_metal", pos = { 0, 0, 0 } },
				{ effect = "impact_metal", pos = { 0, 0 }, extra = 1 },
				{ effect = "impact_metal", pos = { 1e38, 0 } },
				{ effect = "impact_metal", pos = { 0, 0 }, strength = -1 },
				{ effect = "impact_metal", pos = { 0, 0 }, strength = 1e38 },
				{ effect = "impact_metal", pos = { 0, 0 }, pitch = 0 },
				{ effect = "impact_metal", pos = { 0, 0 }, pitch = 1e38 },
				{ effect = "impact_metal", pos = { 0, 0 }, layer = 2147483648 },
				{ effect = "impact_metal", pos = { 0, 0 }, layer = 0.5 },
			}) do
				local r, err = gv.try_call("effect.emit", p)
				table.insert(msgs, err and (tostring(err.code) .. ": " .. string.sub(err.message, 1, 300)) or "ok")
			end
			v.msgs = msgs
		end
		if v.target ~= nil then
			local nan, inf = 0/0, math.huge
			local out = {}
			for i, c in ipairs({
				{ "audio.play", { sound = "synth:clink", pos = { nan, 0 } } },
				{ "audio.play", { sound = "synth:clink", pos = { 0, inf } } },
				{ "audio.play", { sound = "synth:clink", pos = { -inf, 0 } } },
				{ "audio.play", { sound = "synth:clink", pos = { 1e38, 0 } } },
				{ "audio.play", { sound = "synth:clink", pos = nan } },
				{ "audio.play", { sound = "synth:clink", pos = { 0, 0 }, volume = nan } },
				{ "audio.play", { sound = "synth:clink", pos = { 0, 0 }, pitch = inf } },
				{ "body.set", { entity = v.target, impact_threshold = nan } },
				{ "body.set", { entity = v.target, impact_threshold = inf } },
				{ "body.set", { entity = v.target, impact_threshold = -inf } },
				{ "body.set", { entity = v.target, impact_threshold = 0 } },
				{ "body.set", { entity = v.target, impact_threshold = -1 } },
				{ "body.set", { entity = v.target, impact_threshold = 1e38 } },
				{ "body.set", { entity = v.target, impact_threshold = "x" } },
				{ "body.set", { entity = v.target, clear = { "impact_threshold" }, impact_threshold = 1 } },
				{ "body.destroy", { entity = v.target, effect = string.rep("b", 100000) } },
				{ "entity.patch", { entity = v.target, components = { ["body.Body"] = { impact_threshold = nan } } } },
				{ "entity.patch", { entity = v.target, components = { ["body.Body"] = { impact_threshold = inf } } } },
				{ "entity.patch", { entity = v.target, components = { ["physics.Collider"] = { impact_threshold = -inf } } } },
				{ "entity.patch", { entity = v.target, components = { ["physics.Collider"] = { impact_threshold = nan } } } },
			}) do
				local r, err = gv.try_call(c[1], c[2])
				table.insert(out, c[1] .. ": " .. (err and (tostring(err.code) .. ": " .. string.sub(err.message, 1, 200)) or "ok"))
			end
			v.out = out
		end
		if v.sound ~= nil then
			local r, err = gv.try_call("audio.play", { sound = v.sound, pos = v.sound_pos })
			if v.keep then v.played = r else v.played = err == nil end
		end
		v.ran = t
	end
	if v.flood ~= nil and t == v.flood_at then
		for i = 1, v.flood do
			gv.call("effect.emit", { effect = v.flood_effect or "impact_metal", pos = { (i % 100) * 0.001, 0.1 }, strength = (i % 17) / 17 })
		end
		v.flooded = t
	end
end

function on_destroyed(self, data)
	self.vars.destroyed = data
end
"#;

fn scripted(name: &str) -> PathBuf {
    let root = tmp(name);
    package(&root, "revstate", &[("scripts/actor.lua", ACTOR.into())]);
    root
}

fn actor(app: &mut App, vars: Value) -> Entity {
    let c = json!({"script.Script": {"src": "revstate:/scripts/actor.lua", "vars": vars}});
    ent(&call(app, "entity.spawn", json!({"name": "actor", "components": c}))["entity"])
}

fn script(app: &mut App, e: Entity) -> Value {
    let s = component(app, e, "script.Script");
    assert_eq!((s["enabled"].clone(), s["error"].clone()), (json!(true), json!(null)), "the script of {e} failed: {s}");
    s
}

/// How a session is heard.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ears {
    /// A frame after every tick.
    Frames,
    /// No frame at all between the ticks of the session.
    NoFrames,
    /// Three frames after every tick.
    Thrice,
    /// A frame after every seventh tick.
    Seventh,
    /// The output suspended.
    Suspended,
    /// No audio runtime.
    Absent,
}

/// A core package whose effects table is `table` (None: it has no table file).
fn core_with(name: &str, table: Option<String>) -> PathBuf {
    let root = tmp(name);
    copy_dir(&packages(), &root);
    let file = root.join("core/tables/effects.json");
    std::fs::remove_file(&file).unwrap();
    if let Some(text) = table {
        write(&file, &text);
    }
    root
}

fn shipped_table() -> Value {
    serde_json::from_str(&std::fs::read_to_string(packages().join("core/tables/effects.json")).unwrap()).unwrap()
}

/// The shipped table with every effect under another name (so no material's effect exists)
/// and a rule that makes a burst of every reported hit.
fn renamed_table() -> String {
    let mut t = shipped_table();
    let effects = t["effects"].as_object().unwrap().clone();
    t["effects"] = Value::Object(effects.into_iter().map(|(k, v)| (format!("x_{k}"), v)).collect());
    t["impact"] = json!({"min_speed": 0.0, "full_energy": 1.0e-9, "pitch_mass": 1.0e-6, "pitch_power": 2.0, "refractory_ticks": 0});
    t.to_string()
}

/// The shipped table with every sound a long, costly one and particles on every effect.
fn heavy_table() -> String {
    let mut t = shipped_table();
    for (i, (_, def)) in t["effects"].as_object_mut().unwrap().iter_mut().enumerate() {
        def["sound"] = json!({"ref": [format!("synth:shatter?pieces=48&dur=1.5&seed={i}"), format!("synth:clank?freq={}", 300 + 40 * i)], "volume": 4.0, "pitch": 0.05, "jitter": 0.5, "bus": "music"});
        def["particles"] = json!([{"count": 256, "life": 10.0, "speed": 100.0}, {"count": 1, "shape": "spark", "blend": "add"}]);
    }
    t["impact"] = json!({"min_speed": 0.0, "refractory_ticks": 600});
    t.to_string()
}

/// One long scripted session: parts spawned and dropped, a hand that carries, scripts that
/// emit inside ticks (also with numbers that are none, and 300 in one tick), `effect.emit`
/// and `effect.define` between ticks, bodies destroyed and deleted, a snapshot loaded in the
/// middle. Returns the state hash after every leg, what the scripts kept, and the effect
/// counters.
fn session(roots: &[PathBuf], ears: Ears) -> (Vec<String>, Value, Value) {
    let mut e = engine_from(roots, None, |_| {});
    match ears {
        Ears::Suspended => gv_audio::set_suspended(&mut e.app, true),
        Ears::Absent => drop(e.app.world.take_runtime::<gv_audio::AudioRuntime>()),
        _ => {}
    }
    let mut hashes = Vec::new();
    let go = |e: &mut Engine, ticks: u64, hashes: &mut Vec<String>| {
        for _ in 0..ticks {
            step(&mut e.app, 1);
            let t = e.app.world.tick;
            match ears {
                Ears::NoFrames => {}
                Ears::Thrice => (0..3).for_each(|_| frame(e)),
                Ears::Seventh if !t.is_multiple_of(7) => {}
                _ => frame(e),
            }
        }
        hashes.push(e.app.state_hash_hex());
    };
    go(&mut e, 120, &mut hashes);
    let marble = spawn(&mut e.app, "marble", [0.05, 0.15], 1);
    let weight = spawn(&mut e.app, "weight", [0.0, 0.2], 1);
    let gear = spawn(&mut e.app, "gear_12", [-0.05, 0.1], 1);
    for i in 0..10 {
        spawn(&mut e.app, "marble", [-0.2 + 0.035 * i as f32, 0.08 + 0.004 * i as f32], 2);
    }
    let a1 = actor(
        &mut e.app,
        json!({"at": 131, "hostile": true, "calls": [
            {"m": "effect.emit", "p": {"effect": "impact_metal", "pos": [0.0, 0.1], "strength": 0.7}},
            {"m": "effect.emit", "p": {"effect": "no_such_effect", "pos": [0.0, 0.1]}},
            {"m": "effect.emit", "p": {"effect": "ping", "pos": [0.0, 0.1], "layer": -3, "dir": [0, -2], "pitch": 8}},
            {"m": "effect.list", "p": {}},
            {"m": "effect.info", "p": {"name": "impact_metal"}},
            {"m": "effect.recent", "p": {}},
            {"m": "effect.stats", "p": {}},
            {"m": "effect.define", "p": {"name": "mine"}},
            {"m": "body.info", "p": {"entity": weight}},
        ]}),
    );
    let a2 = actor(&mut e.app, json!({"flood": 300, "flood_at": 140}));
    set_component(&mut e.app, marble, "script.Script", json!({"src": "revstate:/scripts/actor.lua", "vars": {}}));
    go(&mut e, 30, &mut hashes);
    // Between ticks.
    for (effect, strength) in [("impact_glass", 1.0), ("nope", 0.5), ("destroy_metal", 0.0), ("impact_wood", 0.3)] {
        assert_eq!(
            call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": [0.1, 0.1], "strength": strength})),
            json!({"emitted": true})
        );
    }
    call(
        &mut e.app,
        "effect.define",
        json!({"name": "ping", "sound": {"ref": "synth:clink?freq=3200", "volume": 0.5}, "particles": [{"count": 3}]}),
    );
    call(&mut e.app, "effect.define", json!({"name": "impact_glass"}));
    call(&mut e.app, "snapshot.save", json!({"slot": "mid"}));
    go(&mut e, 25, &mut hashes);
    call(&mut e.app, "body.destroy", json!({"entity": marble}));
    call(&mut e.app, "body.destroy", json!({"entity": gear, "effect": "ping"}));
    go(&mut e, 5, &mut hashes);
    call(&mut e.app, "build.delete", json!({"entity": weight}));
    // A hand picks a marble up and lets it fall.
    call(&mut e.app, "hand.move", json!({"player": 1, "to": [0.1, 0.2]}));
    go(&mut e, 2, &mut hashes);
    call(&mut e.app, "hand.materialize", json!({"player": 1}));
    go(&mut e, 40, &mut hashes);
    call(&mut e.app, "hand.move", json!({"player": 1, "to": [0.1, 0.02]}));
    go(&mut e, 60, &mut hashes);
    call(&mut e.app, "hand.materialize", json!({"player": 1, "on": false}));
    go(&mut e, 20, &mut hashes);
    let kept = json!([script(&mut e.app, a1)["vars"], script(&mut e.app, a2)["vars"]]);
    // Back to the middle, and on.
    call(&mut e.app, "snapshot.load", json!({"slot": "mid"}));
    hashes.push(e.app.state_hash_hex());
    for i in 0..40 {
        call(&mut e.app, "effect.emit", json!({"effect": "impact_metal", "pos": [0.0, 0.1], "strength": 0.01 * i as f32}));
    }
    go(&mut e, 60, &mut hashes);
    let st = stats(&mut e.app);
    assert_eq!(e.app.last_panic, None);
    (hashes, kept, st)
}

// ------------------------------------------------------------------------------------ the hand (tests/workshop.rs)

fn pos(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).pos
}

fn layer(app: &App, e: Entity) -> Option<i32> {
    app.world.get::<gv_physics::DepthLayer>(e).map(|l| l.index)
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// A player's hand as `hand.state` reports it.
fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

fn hand_entity(app: &mut App, player: u32) -> Entity {
    ent(&hand(app, player)["entity"])
}

fn note(app: &mut App, player: u32) -> String {
    hand(app, player)["note"].as_str().unwrap().to_string()
}

fn parts(app: &mut App, kind: &str) -> Vec<Entity> {
    let st = call(app, "build.state", json!({}));
    st["parts"].as_array().unwrap().iter().filter(|p| p["kind"] == kind).map(|p| ent(&p["entity"])).collect()
}

/// Move player `p`'s cursor to `to` and run `ticks`.
fn go(app: &mut App, p: u32, to: [f32; 2], ticks: u64) {
    call(app, "hand.move", json!({"player": p, "to": to}));
    step(app, ticks);
}

/// Player `p`'s ghost hand goes to `layer`.
fn ghost_to_layer(app: &mut App, p: u32, layer: i64) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.grab", json!({"player": p, "on": false}));
    step(app, 1);
    for _ in 0..8 {
        let now = hand(app, p)["layer"].as_i64().unwrap();
        if now == layer {
            return;
        }
        call(app, "hand.hop", json!({"player": p, "delta": if layer > now { 1 } else { -1 }}));
        step(app, 1);
    }
    panic!("hand {p} did not reach layer {layer}: {}", hand(app, p));
}

/// Materialize player `p`'s hand at `at` (the cursor goes there first).
fn appear(app: &mut App, p: u32, at: [f32; 2]) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.move", json!({"player": p, "to": at}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p}));
    step(app, 2);
    assert_eq!(hand(app, p)["solid"], true, "hand {p} materializes at {at:?}: {}", hand(app, p));
}

/// The lowest height at which a hand centred on `x` is clear of `part` (found the way an agent
/// would: `physics.query_circle` on the part's layer, coming down in half-millimetre steps).
fn clear_above(app: &mut App, part: Entity, x: f32) -> f32 {
    let (c, l) = (pos(app, part), layer(app, part));
    let mut y = c[1] + 0.08;
    while y > c[1] - 0.08 {
        let q = json!({"center": [x, y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": l});
        let hits = call(app, "physics.query_circle", q);
        if hits["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            return y;
        }
        y -= 0.0005;
    }
    panic!("nothing of {part} under x = {x}");
}

/// Player `p` (a ghost on the part's layer) comes down over `part`, hovers just above it and
/// grips it.
fn pick(app: &mut App, p: u32, part: Entity) {
    call(app, "hand.grab", json!({"player": p, "on": false}));
    let x = pos(app, part)[0];
    let y = clear_above(app, part, x);
    appear(app, p, [x, y + 0.02]);
    go(app, p, [x, y], 30);
    call(app, "hand.grab", json!({"player": p}));
    step(app, 1);
    let h = hand(app, p);
    assert_eq!(h["grip"]["target"], json!(part), "hand {p} grips {part}: {h}");
}

/// Player `p`, holding `part`, brings the part's origin to `target` (within 0.3 mm): like a
/// player watching the part, it moves the cursor by what is still missing.
fn carry(app: &mut App, p: u32, part: Entity, target: [f32; 2]) {
    for _ in 0..16 {
        let (cursor, c) = (hand(app, p)["cursor"].clone(), pos(app, part));
        go(app, p, [f(&cursor[0]) + target[0] - c[0], f(&cursor[1]) + target[1] - c[1]], 30);
        if dist(pos(app, part), target) < 0.0003 {
            return;
        }
    }
    panic!("{part} did not reach {target:?}: it is at {:?}", pos(app, part));
}

/// Player 1 spawns a tool item, picks it up and uses it at `at`. Only hand actions.
fn place_tool(app: &mut App, kind: &str, at: [f32; 2]) {
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [-0.2, 0.03], 1);
    call(app, "hand.spawn", json!({"kind": kind}));
    step(app, 40);
    let item = *parts(app, kind).last().unwrap_or_else(|| panic!("no {kind} spawned: {}", note(app, 1)));
    pick(app, 1, item);
    carry(app, 1, item, at);
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with(&format!("use: {kind}")), "{}", note(app, 1));
}

/// Player 1 spawns a gear on its layer, carries it over `at` and snaps it down onto the pin
/// there, trying again until the teeth of the turning neighbour let it in. Only hand actions.
fn mount_gear(app: &mut App, kind: &str, at: [f32; 2]) -> Entity {
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [-0.2, 0.05], 1);
    call(app, "hand.spawn", json!({"kind": kind}));
    step(app, 60);
    let gear = *parts(app, kind).last().unwrap_or_else(|| panic!("no {kind} spawned: {}", note(app, 1)));
    pick(app, 1, gear);
    carry(app, 1, gear, at);
    for _ in 0..240 {
        call(app, "hand.snap", json!({"delta": -1}));
        step(app, 1);
        if layer(app, gear) == Some(0) {
            assert!(
                note(app, 1).contains("locked 1"),
                "{} / gear at {:?} / {}",
                note(app, 1),
                pos(app, gear),
                call(app, "build.state", json!({}))
            );
            return gear;
        }
        assert!(note(app, 1).starts_with("snap: blocked by"), "{}", note(app, 1));
    }
    panic!("{kind} never fitted at {at:?}: {}", note(app, 1));
}

/// The session of the machine test: a motor, an anchor, and two gears that mesh. Returns the
/// pinion and the driven gear.
fn build_gear_train(app: &mut App) -> (Entity, Entity) {
    // Centre distance of a z12 and a z20, module 2 mm: 2 * (12 + 20) / 2 = 32 mm.
    let (drive, driven) = ([-0.02, 0.12], [0.012, 0.12]);
    place_tool(app, "motor", drive);
    place_tool(app, "anchor", driven);
    ghost_to_layer(app, 1, 1);
    let pinion = mount_gear(app, "gear_12", drive);
    let gear = mount_gear(app, "gear_20", driven);
    call(app, "hand.materialize", json!({"on": false}));
    step(app, 240);
    (pinion, gear)
}

/// tests/workshop.rs, `duo_session`.
fn duo_session(app: &mut App) -> String {
    call(app, "input.record", json!({"action": "start", "name": "duo"}));
    let rod = *parts(app, "rod_7").first().unwrap();
    let gear = *parts(app, "gear_20").first().unwrap();
    pick(app, 1, rod);
    go(app, 1, [-0.05, 0.1], 40);
    call(app, "hand.hop", json!({"player": 1, "delta": 1}));
    pick(app, 2, gear);
    go(app, 2, [0.1, 0.12], 40);
    call(app, "hand.turn", json!({"player": 1, "steps": 3}));
    call(app, "hand.spawn", json!({"player": 2, "kind": "wheel"}));
    step(app, 30);
    call(app, "hand.snap", json!({"player": 1, "delta": -1}));
    go(app, 2, [-0.05, 0.1], 30);
    call(app, "hand.grab", json!({"player": 2, "on": false}));
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    go(app, 1, [0.2, 0.05], 1);
    call(app, "hand.spawn", json!({"player": 1, "kind": "rope"}));
    step(app, 60);
    call(app, "hand.leave", json!({"player": 2}));
    step(app, 30);
    call(app, "input.record", json!({"action": "stop", "include": true}));
    app.state_hash_hex()
}

// ------------------------------------------------------------------------------------ motion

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

/// The `motion` digest of the implementers' proof (tests/body_state.rs `motion_digest`): FNV-1a
/// over the name and the postcard bytes of the `core.Transform2D` column, then of the
/// `physics.Velocity` column.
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

// ------------------------------------------------------------------------------------ exactness

/// "Save, step n (a frame after every tick when `frames.0`), hash" against "restore, step n (a
/// frame after every tick when `frames.1`), hash", tick by tick.
fn exact(e: &mut Engine, n: u64, frames: (bool, bool)) -> Result<(), String> {
    let image = e.app.snapshot().map_err(|x| format!("no snapshot: {x}"))?;
    let saved = e.app.state_hash_hex();
    let mut went_on = Vec::new();
    for _ in 0..n {
        step(&mut e.app, 1);
        if frames.0 {
            frame(e);
        }
        went_on.push(e.app.state_hash_hex());
    }
    e.app.restore(&image).map_err(|x| format!("the image does not restore: {x}"))?;
    if e.app.state_hash_hex() != saved {
        return Err(format!("the restored state ({}) is not the saved one ({saved})", e.app.state_hash_hex()));
    }
    for (i, h) in went_on.iter().enumerate() {
        step(&mut e.app, 1);
        if frames.1 {
            frame(e);
        }
        let now = e.app.state_hash_hex();
        if now != *h {
            return Err(format!("the run that went on and the restored run part at tick {} of {n} ({h} / {now})", i + 1));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------------------------ bounds

fn rss_kb() -> u64 {
    #[cfg(not(target_os = "emscripten"))]
    {
        let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
        out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
    }
    #[cfg(target_os = "emscripten")]
    {
        0
    }
}

// ------------------------------------------------------------------------------------ hostile input

/// How `m` took the hostile `p`: it must fail with a structured error that has a hint, change
/// no state and panic nowhere (Err says what went wrong). Ok: the size of the error and how
/// long the answer took.
fn refusal(app: &mut App, m: &str, p: Value) -> Result<(usize, std::time::Duration), String> {
    let before = app.state_hash_hex();
    let t = std::time::Instant::now();
    let r = app.call(m, p.clone());
    let took = t.elapsed();
    let what = format!("{m} {}", brief(&p));
    if app.last_panic.is_some() {
        return Err(format!("{what}: a panic: {:?}", app.last_panic));
    }
    if app.state_hash_hex() != before {
        return Err(format!("{what}: the state changed ({})", if r.is_ok() { "it went through" } else { "and it was refused" }));
    }
    let e = match r {
        Ok(v) => return Err(format!("{what}: went through: {}", brief(&v))),
        Err(e) => e,
    };
    if !e.hint_text().is_some_and(|h| !h.is_empty()) {
        return Err(format!("{what}: no hint: [{}] {}", e.code, brief(&json!(e.message))));
    }
    Ok((e.message.len() + e.data.to_string().len(), took))
}

fn warnings(app: &mut App, word: &str) -> Vec<String> {
    let r = call(app, "log.tail", json!({"level": "warn", "after": 0, "limit": 1000}));
    let lines = r["records"].as_array().unwrap().iter().filter(|r| r["target"] != "panic");
    lines.map(|r| format!("{} {}", s(&r["target"]), s(&r["msg"]))).filter(|l| l.contains(word)).collect()
}

/// A marble kind file whose body and collider state the given thresholds.
fn kind_file(body_thr: Option<Value>, collider_thr: Option<Value>) -> String {
    let mut k = json!({
        "doc": "a marble that says how hard a hit must be",
        "meta": {"kind": {"order": 900, "radius": 0.008}},
        "components": {
            "body.Body": {"material": "glass", "volume": 2.1600001e-06},
            "build.Part": {"sockets": []},
            "physics.Collider": {"shape": {"circle": {"radius": 0.008}}, "friction": 0.4, "layer": 1, "mask": 4294967295u32},
            "physics.MassProps": {"mass": 0.0054, "center": [0.0, 0.0]},
            "physics.RigidBody": {"kind": "dynamic", "linear_damping": 0.0, "angular_damping": 0.0},
            "render.Visual": {"mesh": "builtin:/prim/sphere?r=0.008", "material": "pm/glass"}
        }
    });
    if let Some(t) = body_thr {
        k["components"]["body.Body"]["impact_threshold"] = t;
    }
    if let Some(t) = collider_thr {
        k["components"]["physics.Collider"]["impact_threshold"] = t;
    }
    k.to_string()
}

// ------------------------------------------------------------------------------------ old images

/// `body.Body` as it was before the stage (commit 71316bd): no `impact_threshold`.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Debug, Default)]
struct OldBody {
    material: String,
    volume: Option<f32>,
    friction: Option<f32>,
    restitution: Option<f32>,
    look: Option<String>,
}
impl gv_core::Component for OldBody {
    const NAME: &'static str = "body.Body";
}

// ====================================================================================
// 1. Effects never touch the state
// ====================================================================================

/// One long scripted session (spawns, drops, a carrying hand, scripts that emit inside ticks,
/// 300 bursts in one tick, numbers that are none, `effect.emit` and `effect.define` between
/// ticks, destroyed and deleted bodies, a snapshot loaded in the middle) ends every leg in the
/// same state whatever the table says, whether there is audio, and however many frames run
/// between the ticks.
#[test]
fn the_state_of_a_long_session_does_not_depend_on_the_table_the_audio_or_the_frames() {
    let scripts = scripted("sessions");
    let shipped = vec![packages(), scripts.clone()];
    let (base, kept, st) = session(&shipped, Ears::Frames);
    assert_eq!(base.len(), 10);
    eprintln!("SESSION the state after each leg: {base:?}");
    assert!(
        u(&st["total"]["played"]) > 20 && u(&st["impacts"]["heard"]) > 20 && u(&st["total"]["dropped"]) > 200,
        "the session is a noisy one: {st}"
    );
    // What the scripts saw: emits go through, everything else of the group is refused.
    let log: Vec<bool> = kept[0]["log"].as_array().unwrap().iter().map(|r| r["ok"] == true).collect();
    assert_eq!(log, [true, true, true, false, false, false, false, false, true], "{}", kept[0]["log"]);
    let msgs = kept[0]["msgs"].as_array().unwrap();
    assert_eq!(msgs.len(), 24);
    assert!(msgs.iter().all(|m| s(m).starts_with("-32602: effect.emit:")), "every hostile emit of a script is refused: {msgs:?}");
    assert_eq!((kept[0]["ran"].clone(), kept[1]["flooded"].clone()), (json!(131), json!(140)));
    let mut variants: Vec<(String, Vec<PathBuf>, Ears)> = Vec::new();
    for ears in [Ears::NoFrames, Ears::Thrice, Ears::Seventh, Ears::Suspended, Ears::Absent] {
        variants.push((format!("shipped/{ears:?}"), shipped.clone(), ears));
    }
    for (name, table) in [
        ("none", None),
        ("empty", Some(r#"{"effects": {}}"#.to_string())),
        ("renamed", Some(renamed_table())),
        ("heavy", Some(heavy_table())),
    ] {
        let root = core_with(&format!("sessions_{name}"), table);
        for ears in [Ears::Frames, Ears::NoFrames] {
            variants.push((format!("{name}/{ears:?}"), vec![root.clone(), scripts.clone()], ears));
        }
    }
    let mut wrong = Vec::new();
    for (name, roots, ears) in &variants {
        let (hashes, k, st) = session(roots, *ears);
        let first = hashes.iter().zip(&base).position(|(a, b)| a != b);
        eprintln!(
            "SESSION {name}: first differing leg {first:?}; emitted {} played {} unknown {} dropped {}; impacts {}",
            st["total"]["emitted"], st["total"]["played"], st["total"]["unknown"], st["total"]["dropped"], st["impacts"]
        );
        if hashes != base || k != kept {
            wrong.push(format!("{name}: first differing leg {first:?}, the scripts kept the same {}", k == kept));
        }
        if name.starts_with("renamed") {
            assert_eq!(st["impacts"]["heard"], st["impacts"]["seen"], "{name}: this table makes a burst of every hit");
        }
        if *ears == Ears::Absent || *ears == Ears::Suspended || *ears == Ears::NoFrames {
            assert_eq!(u(&st["total"]["played"]), 0, "{name}");
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A script that plays a sound and keeps only whether the call went through ends in the same
/// state with and without effects being heard. (What `audio.play` answers is host state by
/// docs/systems/audio.md: the voice id it returns counts the effect voices started by frames,
/// so a script that keeps the id keeps a number of frames. Printed, not asserted.)
#[test]
fn a_script_that_plays_a_sound_sees_no_frames_unless_it_keeps_the_voice_id() {
    let scripts = scripted("voices");
    let run = |roots: &[PathBuf], ears: Ears, keep: bool| {
        let mut e = engine_from(roots, None, |_| {});
        let a = actor(&mut e.app, json!({"at": 60, "sound": "synth:tone?freq=440", "keep": keep}));
        for _ in 0..90 {
            step(&mut e.app, 1);
            if ears == Ears::Frames {
                frame(&mut e);
            }
        }
        (e.app.state_hash_hex(), script(&mut e.app, a)["vars"]["played"].clone(), u(&stats(&mut e.app)["total"]["played"]))
    };
    let shipped = [packages(), scripts.clone()];
    let empty = [core_with("voices_empty", Some(r#"{"effects": {}}"#.into())), scripts.clone()];
    let mut plain = Vec::new();
    for (name, roots) in [("shipped", &shipped), ("empty", &empty)] {
        for ears in [Ears::Frames, Ears::NoFrames] {
            let (h, played, n) = run(roots, ears, false);
            assert_eq!(played, json!(true));
            plain.push(h);
            let (h, kept, _) = run(roots, ears, true);
            eprintln!(
                "VOICE {name}/{ears:?}: {n} effect sounds started; a script that keeps the reply keeps voice {} (state {h})",
                kept["voice"]
            );
        }
    }
    assert!(plain.windows(2).all(|w| w[0] == w[1]), "{plain:?}");
}

// ====================================================================================
// 2. Snapshots at awkward moments; what a new world inherits
// ====================================================================================

#[test]
fn a_snapshot_is_exact_at_awkward_moments() {
    let scripts = scripted("exact");
    let roots = [packages(), scripts];
    // In the tick of a hit, no frame since: bursts wait and the chatter rule remembers pairs.
    let mut e = noisy();
    let p = pool(&mut e.app);
    assert!(p.0 > 0 && p.2 > 0, "{p:?}");
    exact(&mut e, 40, (true, false)).unwrap();
    // Right after effect.emit between ticks, 200 of them (known and unknown).
    let mut e = noisy();
    for i in 0..200 {
        let effect = if i % 3 == 0 { "nope" } else { "impact_metal" };
        call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": [0.0, 0.1], "strength": (i % 50) as f32 / 50.0}));
    }
    assert!(pool(&mut e.app).0 >= 64);
    exact(&mut e, 40, (false, true)).unwrap();
    // In the tick that announces destroyed bodies (one of them scripted, one with its own effect).
    let mut e = engine_from(&roots, None, |_| {});
    step(&mut e.app, 120);
    let gear = parts(&mut e.app, "gear_32")[0];
    let rod = parts(&mut e.app, "rod_11")[0];
    set_component(&mut e.app, gear, "script.Script", json!({"src": "revstate:/scripts/actor.lua", "vars": {}}));
    call(&mut e.app, "body.destroy", json!({"entity": gear}));
    call(&mut e.app, "body.destroy", json!({"entity": rod, "effect": "impact_glass"}));
    step(&mut e.app, 1);
    let told: Vec<String> = recent(&mut e.app).iter().filter(|b| b["source"] == "destroyed").map(|b| s(&b["effect"]).to_string()).collect();
    assert_eq!(told, ["destroy_plastic", "impact_glass"], "announced in this tick");
    assert_eq!(pool(&mut e.app).0, 2, "and not heard yet");
    exact(&mut e, 10, (false, true)).unwrap();
    // A body marked and not announced yet, with a burst emitted between ticks.
    let mut e = engine_from(&roots, None, |_| {});
    step(&mut e.app, 120);
    let gear = parts(&mut e.app, "gear_32")[0];
    call(&mut e.app, "body.destroy", json!({"entity": gear}));
    call(&mut e.app, "effect.emit", json!({"effect": "destroy_glass", "pos": [0.0, 0.1]}));
    exact(&mut e, 10, (true, false)).unwrap();
    // The pool as full as it gets: a script emitted 5 000 in the last tick, 80 more came between
    // ticks.
    let mut e = engine_from(&roots, None, |_| {});
    step(&mut e.app, 120);
    let a = actor(&mut e.app, json!({"flood": 5000, "flood_at": 124}));
    step(&mut e.app, 5);
    for _ in 0..80 {
        call(&mut e.app, "effect.emit", json!({"effect": "impact_metal", "pos": [0.0, 0.1], "strength": 1.0}));
    }
    assert_eq!(script(&mut e.app, a)["vars"]["flooded"], json!(124));
    assert_eq!(pool(&mut e.app).0, 128, "64 of the tick and 64 of between the ticks wait");
    exact(&mut e, 20, (true, false)).unwrap();
}

/// `scene.load {clear: true}` makes a new world, and the effect pool notices: the bursts of
/// the old world's last tick are not played in the new one, `effect.recent` does not list
/// them, the chatter rule forgets the pairs of bodies that are gone (`project.new` is the same
/// scene load).
#[test]
fn scene_load_clear_leaves_nothing_of_the_old_world_to_hear() {
    let mut e = noisy();
    call(&mut e.app, "effect.emit", json!({"effect": "destroy_glass", "pos": [0.0, 0.1]}));
    let before = stats(&mut e.app);
    assert!(u(&before["waiting"]) > 1 && u(&before["pairs"]) > 0, "{before}");
    let r = call(&mut e.app, "scene.load", json!({"path": SHOP, "clear": true}));
    assert!(u(&r["cleared"]) > 40, "the old world is gone: {r}");
    let (waiting, listed, pairs) = pool(&mut e.app);
    frame(&mut e);
    let after = stats(&mut e.app);
    let played = u(&after["total"]["played"]) - u(&before["total"]["played"]);
    assert_eq!(
        (waiting, listed, pairs, played),
        (0, 0, 0, 0),
        "after scene.load {{clear: true}}: (bursts waiting, bursts listed by effect.recent, pairs of the chatter rule, sounds of the old world started in the new one)"
    );
}

/// The counters' rule (effect.md, "API": every emitted burst ends under exactly one outcome,
/// those still waiting excepted) holds through a restore: the bursts that were waiting are
/// counted as `dropped` when the pool forgets them. A failed atomic `rpc.batch` is a restore
/// too.
#[test]
fn a_restore_counts_the_bursts_it_drops() {
    type Way = (&'static str, fn(&mut Engine));
    let ways: [Way; 4] = [
        ("snapshot.load", |e| drop(call(&mut e.app, "snapshot.load", json!({"slot": "before"})))),
        ("project.open", |e| drop(call(&mut e.app, "project.open", json!({"name": "kept"})))),
        ("editor.reset", |e| drop(call(&mut e.app, "editor.reset", json!({})))),
        ("a failed atomic rpc.batch", |e| {
            let calls = json!([{"method": "world.stats", "params": {}}, {"method": "entity.get", "params": {"entity": "99999v0"}}]);
            let r = call(&mut e.app, "rpc.batch", json!({"atomic": true, "calls": calls}));
            assert_eq!(r["failed"], json!(1), "{r}");
        }),
    ];
    let mut wrong = Vec::new();
    for (name, way) in ways {
        let mut e = engine(None);
        step(&mut e.app, 120);
        frame(&mut e);
        call(&mut e.app, "snapshot.save", json!({"slot": "before"}));
        call(&mut e.app, "project.save", json!({"name": "kept"}));
        call(&mut e.app, "editor.start", json!({}));
        call(&mut e.app, "sim.pause", json!({}));
        for i in 0..12 {
            spawn(&mut e.app, "marble", [-0.2 + 0.03 * i as f32, 0.06 + 0.002 * i as f32], 1);
        }
        for _ in 0..80 {
            step(&mut e.app, 1);
            if pool(&mut e.app).0 > 0 {
                break;
            }
        }
        let before = stats(&mut e.app);
        assert!(u(&before["waiting"]) > 0, "{name}: bursts wait for a frame");
        assert_eq!(unaccounted(&before), 0, "{name}: {before}");
        way(&mut e);
        frame(&mut e);
        let after = stats(&mut e.app);
        eprintln!(
            "RESTORE {name}: {} bursts waited; after it {} wait, {} of {} emitted are under no outcome",
            before["waiting"],
            after["waiting"],
            unaccounted(&after),
            after["total"]["emitted"]
        );
        if unaccounted(&after) != 0 {
            wrong.push(format!(
                "{name}: {} bursts waited, {} of the {} emitted are under no outcome afterwards",
                before["waiting"],
                unaccounted(&after),
                after["total"]["emitted"]
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ====================================================================================
// 3. The motion of the golden scenes
// ====================================================================================

/// The three golden runs of tests/workshop.rs move bit for bit as they did at 71316bd: the
/// motion digests were taken from a build of the commit before the stage, the state hashes
/// are the constants the stage's commit message names. (Stage 4 changed the state hashes of
/// the two runs that hold a rope part, by the layout fingerprint of `build.Fastener` alone:
/// tests/workshop.rs has what they were. The motion digests here are still those of 71316bd
/// for the first two.) The third runs in the start scene, which stage 7 changed (the tool
/// shelf and its kit): its digests were cb5b79f7db097895 at tick 0 and c95694e034b25c3b at
/// tick 414 (state a2a2bb94df33643f), those of 71316bd, until then; they are stage 7's now.
/// Stage 7's review changed the third's state hash (6a36e8c8194a5c2b until then) and not its
/// motion: the kit's table, every world's `tool.Kit`, gave the torch's load a point and the
/// screwdriver's verbs an effect.
#[test]
fn three_golden_runs_move_bit_for_bit_as_before_the_stage() {
    let mut e = floor();
    build_gear_train(&mut e.app);
    step(&mut e.app, 120);
    assert_eq!(
        (e.app.world.tick, motion_digest(&e.app).as_str(), e.app.state_hash_hex().as_str()),
        (886, "fe9f63a4ec47356b", "dcd6ffef972030d4")
    );
    let mut e = floor();
    spawn(&mut e.app, "rod_7", [-0.1, 0.006], 0);
    spawn(&mut e.app, "gear_20", [0.1, 0.023], 0);
    step(&mut e.app, 40);
    let hash = duo_session(&mut e.app);
    assert_eq!((e.app.world.tick, motion_digest(&e.app).as_str(), hash.as_str()), (339, "f3f2dfd674b06331", "76d1c13fd472e551"));
    let mut e = engine(None);
    let at_start = motion_digest(&e.app);
    let app = &mut e.app;
    step(app, 300);
    let wheel = parts(app, "wheel")[0];
    pick(app, 1, wheel);
    go(app, 1, [0.1, 0.16], 60);
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 20);
    let got = (at_start.as_str(), app.world.tick, motion_digest(app), app.state_hash_hex());
    eprintln!("GOLDEN the start scene: {got:?}");
    assert_eq!((got.0, got.1, got.2.as_str(), got.3.as_str()), ("1d2c95bf14a6342d", 414, "f6910b3cea89aaa7", "87b4f6e7f89e0561"));
}

// ====================================================================================
// 4. The threshold body::apply writes
// ====================================================================================

fn rule(mass: f32) -> Option<f32> {
    Some((3.5f32 * 9.81 * mass).max(0.05))
}

fn raw(app: &mut App, name: &str, at: [f32; 2], more: Value) -> Entity {
    let mut c = json!({"core.Transform2D": {"pos": at}, "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}});
    for (k, v) in more.as_object().unwrap() {
        c[k] = v.clone();
    }
    ent(&call(app, "entity.spawn", json!({"name": name, "components": c}))["entity"])
}

/// Every dynamic body of the workshop whose mass is stated has 3.5 weights exactly, the rope
/// segments and a held part included; fixtures, pins, hands, kinematic bodies and bodies whose
/// mass physics derives have none; a collider without a `body.Body` keeps what it states.
#[test]
fn every_body_has_the_threshold_of_its_weight_and_nothing_else_has_one() {
    let mut e = engine(None);
    step(&mut e.app, 1);
    let app = &mut e.app;
    call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.2, 0.2], "layer": 2}));
    let wheel = parts(app, "wheel")[0];
    pick(app, 1, wheel);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(wheel), "{}", hand(app, 1));
    let h = hand_entity(app, 1);
    assert!(app.world.get::<body::Body>(h).is_none() && threshold(app, h).is_none(), "a hand is no body and reports nothing by itself");
    let kin = raw(
        app,
        "kin",
        [0.3, 0.3],
        json!({"physics.RigidBody": {"kind": "kinematic_position"}, "physics.MassProps": {"mass": 0.04}, "body.Body": {"material": "steel"}}),
    );
    let fixed = raw(
        app,
        "fixed",
        [0.33, 0.3],
        json!({"physics.RigidBody": {"kind": "fixed"}, "physics.MassProps": {"mass": 0.04}, "body.Body": {"material": "steel"}}),
    );
    let massless = raw(app, "massless", [0.36, 0.3], json!({"physics.RigidBody": {}, "body.Body": {"material": "steel"}}));
    let added = raw(
        app,
        "added",
        [0.39, 0.3],
        json!({"physics.RigidBody": {}, "physics.MassProps": {"mass": 0.04, "mode": "add"}, "body.Body": {"material": "steel"}}),
    );
    let bare = raw(app, "bare", [0.42, 0.3], json!({"physics.RigidBody": {}, "physics.MassProps": {"mass": 0.04}}));
    set_component(app, bare, "physics.Collider", json!({"shape": {"circle": {"radius": 0.01}}, "impact_threshold": 0.25}));
    let owned = raw(
        app,
        "owned",
        [0.45, 0.3],
        json!({"physics.RigidBody": {}, "physics.MassProps": {"mass": 0.04}, "body.Body": {"material": "steel"}}),
    );
    set_component(app, owned, "physics.Collider", json!({"shape": {"circle": {"radius": 0.01}}, "impact_threshold": 0.25}));
    step(app, 2);
    let ents: Vec<Entity> = app.world.store::<Collider>().entities().to_vec();
    let (mut weighed, mut none, mut wrong) = (0, 0, Vec::new());
    for x in ents {
        let dynamic = app.world.get::<RigidBody>(x).is_some_and(|r| r.kind == gv_physics::BodyKind::Dynamic);
        let mass = app.world.get::<MassProps>(x).filter(|m| m.mode == gv_physics::MassMode::Replace).map(|m| m.mass);
        let is_body = app.world.get::<body::Body>(x).is_some();
        let want = match (is_body && dynamic, mass) {
            (true, Some(m)) => rule(m),
            _ if x == bare => Some(0.25),
            _ => None,
        };
        let got = threshold(app, x);
        if got.map(f32::to_bits) != want.map(f32::to_bits) {
            wrong.push(format!("{x} ({:?}): {got:?}, the rule says {want:?}", app.world.get::<gv_core::Name>(x).map(|n| n.0.clone())));
        }
        if want.is_some() { weighed += 1 } else { none += 1 }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(weighed >= 28 && none >= 9, "{weighed} weighed, {none} without");
    assert_eq!(threshold(app, wheel).map(f32::to_bits), rule(0.03).map(f32::to_bits), "a held part keeps the threshold of its weight");
    for x in [kin, fixed, massless, added] {
        assert_eq!((threshold(app, x), info(app, x)["impact_threshold"].clone()), (None, json!(null)), "{x}");
    }
    assert_eq!(
        threshold(app, owned).map(f32::to_bits),
        rule(0.04).map(f32::to_bits),
        "the collider of a dynamic body is the body's to write (body.md, Applying)"
    );
}

/// The threshold follows the material, the volume, the mass, the table and the override, and
/// a collider's own value on a dynamic body is put back.
#[test]
fn the_threshold_follows_material_volume_mass_table_and_override() {
    let mut e = floor();
    let app = &mut e.app;
    let g = spawn(app, "gear_20", [-0.2, 0.03], 0);
    step(app, 1);
    let mass = |app: &App| app.world.get::<MassProps>(g).unwrap().mass;
    let same = |app: &App, what: &str| {
        assert_eq!(threshold(app, g).map(f32::to_bits), rule(mass(app)).map(f32::to_bits), "{what}: mass {}", mass(app))
    };
    same(app, "as spawned");
    let pom = mass(app);
    call(app, "body.set", json!({"entity": g, "material": "steel"}));
    assert!(mass(app) > 5.0 * pom);
    same(app, "steel");
    let vol = f(&component(app, g, "body.Body")["volume"]);
    call(app, "body.set", json!({"entity": g, "volume": vol * 2.0}));
    same(app, "twice the volume");
    let r = call(app, "body.set", json!({"entity": g, "impact_threshold": 7.5}));
    assert_eq!(
        (threshold(app, g), f(&r["impact_threshold"]), r["overrides"].as_array().unwrap().contains(&json!("impact_threshold"))),
        (Some(7.5), 7.5, true)
    );
    step(app, 3);
    assert_eq!(threshold(app, g), Some(7.5), "a stated threshold stays");
    call(app, "body.set", json!({"entity": g, "material": "pom"}));
    assert_eq!(threshold(app, g), Some(7.5), "and does not follow the material");
    call(app, "body.set", json!({"entity": g, "clear": ["impact_threshold"]}));
    same(app, "the override cleared");
    call(app, "body.define_material", json!({"name": "pom", "density": 100.0, "friction": 0.5}));
    assert!(mass(app) < pom / 5.0);
    same(app, "the material redefined");
    assert_eq!(threshold(app, g), Some(0.05), "a body this light has the floor");
    // A collider edited behind the body's back is put right by the next tick.
    let mut c = component(app, g, "physics.Collider");
    c["impact_threshold"] = json!(3.0);
    set_component(app, g, "physics.Collider", c);
    step(app, 1);
    same(app, "the collider edited");
    // A body without a volume: its mass is what physics.MassProps state.
    let w = raw(
        app,
        "w",
        [0.2, 0.05],
        json!({"physics.RigidBody": {}, "physics.MassProps": {"mass": 0.04}, "body.Body": {"material": "steel"}}),
    );
    step(app, 1);
    assert_eq!(threshold(app, w).map(f32::to_bits), rule(0.04).map(f32::to_bits));
    set_component(app, w, "physics.MassProps", json!({"mass": 0.08}));
    step(app, 1);
    assert_eq!(threshold(app, w).map(f32::to_bits), rule(0.08).map(f32::to_bits), "the mass written");
}

/// The threshold follows the body's kind: a part made fixed (or kinematic) loses the 3.5
/// weights it had as a dynamic body, like the same body spawned fixed has none ("Fixed bodies
/// get none and take the other's", effect.md; body.md, "Applying"). The collider's state does
/// not depend on the body's history, and `body.info` reports what the rule gives.
#[test]
fn a_part_made_fixed_has_no_threshold_of_its_own() {
    let mut e = floor();
    let app = &mut e.app;
    let w = spawn(app, "weight", [0.0, 0.02], 0);
    step(app, 2);
    assert_eq!(threshold(app, w).map(f32::to_bits), rule(0.04).map(f32::to_bits));
    let born = raw(
        app,
        "born_fixed",
        [0.2, 0.05],
        json!({"physics.RigidBody": {"kind": "fixed"}, "physics.MassProps": {"mass": 0.04}, "body.Body": {"material": "steel"}}),
    );
    let mut rb = component(app, w, "physics.RigidBody");
    let mut got = Vec::new();
    for kind in ["fixed", "kinematic_position"] {
        rb["kind"] = json!(kind);
        set_component(app, w, "physics.RigidBody", rb.clone());
        step(app, 2);
        got.push((kind, threshold(app, w), info(app, w)["impact_threshold"].clone()));
    }
    assert_eq!(threshold(app, born), None, "a body spawned fixed has none");
    assert_eq!(
        got,
        [("fixed", None, json!(null)), ("kinematic_position", None, json!(null))],
        "the same body made fixed, then kinematic: (kind, collider threshold, body.info)"
    );
}

/// A world at rest is not written: over 600 idle ticks no store that `body::apply` writes gets
/// a new version, the bodies stay asleep, and saying again what a body already is changes no
/// state and wakes nothing.
#[test]
fn a_resting_world_is_not_written() {
    let mut e = floor();
    let app = &mut e.app;
    let block = spawn(app, "block", [0.0, 0.0125], 0);
    let marble = spawn(app, "marble", [0.001, 0.034], 0);
    for _ in 0..40 {
        step(app, 30);
        if sleeping(app, block) && sleeping(app, marble) {
            break;
        }
    }
    assert!(sleeping(app, block) && sleeping(app, marble));
    let versions = |app: &App| {
        (
            app.world.store_version::<Collider>(),
            app.world.store_version::<MassProps>(),
            app.world.store_version::<RigidBody>(),
            app.world.store_version::<body::Body>(),
        )
    };
    let v0 = versions(app);
    // Everything of the state but the clock: every component column and every resource, as
    // JSON (the rapier world as its bytes).
    let image = |app: &mut App| {
        let j = call(app, "snapshot.export", json!({"format": "json", "full": true}));
        let mut parts = std::collections::BTreeMap::new();
        for group in ["components", "resources", "opaque"] {
            for (name, v) in j[group].as_object().into_iter().flatten() {
                parts.insert(format!("{group}/{name}"), serde_json::to_string(v).unwrap());
            }
        }
        parts.insert("alloc".into(), j["alloc"].to_string());
        parts
    };
    let i0 = image(app);
    step(app, 600);
    assert_eq!(versions(app), v0, "no store that body::apply writes was written in 600 idle ticks");
    let i1 = image(app);
    let moved: Vec<&String> = i0.keys().filter(|k| i0.get(*k) != i1.get(*k)).collect();
    eprintln!("REST parts of the state: {:?}; moved in 600 idle ticks: {moved:?}", i0.keys().collect::<Vec<_>>());
    assert!(
        i0.len() == i1.len()
            && moved.iter().all(|k| ["resources/core.Time", "resources/physics.World", "opaque/physics.World"].contains(&k.as_str())),
        "moved in 600 idle ticks: {moved:?}"
    );
    assert_eq!(awake(app), 0);
    for p in [
        json!({"entity": block}),
        json!({"entity": block, "clear": ["impact_threshold"]}),
        json!({"entity": marble, "clear": ["impact_threshold"]}),
    ] {
        let h = app.state_hash_hex();
        call(app, "body.set", p.clone());
        assert_eq!(app.state_hash_hex(), h, "body.set {p} says nothing new");
        step(app, 1);
        assert!(sleeping(app, block) && sleeping(app, marble), "body.set {p} woke a body");
    }
    call(app, "body.set", json!({"entity": block, "impact_threshold": 2.0}));
    step(app, 60);
    let h = app.state_hash_hex();
    call(app, "body.set", json!({"entity": block, "impact_threshold": 2.0}));
    assert_eq!(app.state_hash_hex(), h, "the same threshold stated again");
}

/// An image of before the stage is refused or read, never misread. Binary: `body.Body` rows
/// of the old layout are refused by the column's name and the world is untouched. JSON: an
/// image without any `impact_threshold` (no body states one, no collider has one) is read, and
/// one tick later every collider has what the rule says and the world is, bit for bit, the one
/// the same image with its thresholds gives.
#[test]
fn an_image_of_before_the_stage_is_refused_or_read() {
    let mut old = App::new();
    old.world.register::<OldBody>("the body of before the stage");
    for i in 0..3 {
        let x = old.world.spawn();
        old.world.insert(x, OldBody { material: "steel".into(), volume: Some(1.0e-6 * (i + 1) as f32), ..Default::default() });
    }
    let image = old.snapshot().unwrap();
    let mut e = engine(None);
    step(&mut e.app, 30);
    let before = e.app.state_hash_hex();
    let err = e.app.restore(&image).expect_err("rows of the old layout are not read as the new one").to_string();
    assert!(err.contains("column 'body.Body'") && err.contains("different layout") && err.contains("snapshot.export"), "{err}");
    assert_eq!(e.app.state_hash_hex(), before, "a refused image changes nothing");
    step(&mut e.app, 1);

    let mut e = engine(None);
    step(&mut e.app, 30);
    let modern = call(&mut e.app, "snapshot.export", json!({"format": "json"}));
    let mut image = modern.clone();
    fn strip(v: &mut Value, n: &mut u32) {
        match v {
            Value::Object(m) => {
                if m.remove("impact_threshold").is_some() {
                    *n += 1;
                }
                m.values_mut().for_each(|x| strip(x, n));
            }
            Value::Array(a) => a.iter_mut().for_each(|x| strip(x, n)),
            _ => {}
        }
    }
    let mut stripped = 0;
    strip(&mut image["components"], &mut stripped);
    assert!(stripped > 50, "{stripped}");
    let mut with = engine(None);
    let mut without = engine(None);
    call(&mut with.app, "snapshot.import", json!({"format": "json", "data": modern}));
    call(&mut without.app, "snapshot.import", json!({"format": "json", "data": image}));
    assert_eq!(without.app.world.store::<Collider>().iter().filter(|(_, c)| c.impact_threshold.is_some()).count(), 0);
    let mut parted = None;
    for tick in 1..=120 {
        step(&mut with.app, 1);
        step(&mut without.app, 1);
        if tick == 1 {
            let app = &without.app;
            let wrong: Vec<String> = app
                .world
                .store::<Collider>()
                .iter()
                .filter_map(|(x, c)| {
                    let dynamic = app.world.get::<RigidBody>(x).is_some_and(|r| r.kind == gv_physics::BodyKind::Dynamic);
                    let want = if dynamic && app.world.get::<body::Body>(x).is_some() {
                        app.world.get::<MassProps>(x).and_then(|m| rule(m.mass))
                    } else {
                        None
                    };
                    (c.impact_threshold.map(f32::to_bits) != want.map(f32::to_bits))
                        .then(|| format!("{x}: {:?}, the rule says {want:?}", c.impact_threshold))
                })
                .collect();
            assert!(wrong.is_empty(), "one tick after the import: {wrong:#?}");
        }
        if parted.is_none() && with.app.state_hash_hex() != without.app.state_hash_hex() {
            parted = Some((tick, motion_digest(&with.app) == motion_digest(&without.app)));
        }
    }
    assert_eq!(parted, None, "the image without thresholds and the one with them part at (tick, same motion)");
}

// ====================================================================================
// 5. Bounds
// ====================================================================================

/// A script that emits 100 000 bursts in one tick, then 100 000 calls between ticks: every one
/// is counted, 64 of each stay, a frame starts 12 sounds at most, the mixer keeps 64 voices at
/// most, the script lives.
#[test]
fn a_flood_of_bursts_is_bounded_and_counted() {
    let scripts = scripted("flood");
    let mut e = engine_from(&[packages(), scripts], None, |_| {});
    // The script's tick of 100 000 emits takes about 1 s here (test profile); the default 2 s
    // watchdog fired when the machine was busy (agent-friction #141). This test measures bounds
    // and counts, not time: a wide watchdog.
    gv_script::set_hook_timeout(&mut e.app, 60.0);
    step(&mut e.app, 120);
    frame(&mut e);
    let a = actor(&mut e.app, json!({"flood": 100000, "flood_at": 124}));
    step(&mut e.app, 4);
    let rss0 = rss_kb();
    let before = stats(&mut e.app);
    let t = std::time::Instant::now();
    step(&mut e.app, 1);
    let took = t.elapsed();
    let st = stats(&mut e.app);
    let sc = script(&mut e.app, a);
    eprintln!("FLOOD 100 000 emits of a script in one tick: {took:?}; rss {rss0} -> {} kB; {}", rss_kb(), st["total"]);
    assert_eq!(sc["vars"]["flooded"], json!(124));
    assert_eq!(u(&st["total"]["emitted"]) - u(&before["total"]["emitted"]), 100_000);
    assert_eq!(u(&st["total"]["dropped"]) - u(&before["total"]["dropped"]), 100_000 - 64);
    assert_eq!((u(&st["waiting"]), unaccounted(&st)), (64, 0));
    assert!(u(&st["recent"]) <= 256);
    frame(&mut e);
    let heard = stats(&mut e.app);
    assert!(u(&heard["total"]["played"]) - u(&st["total"]["played"]) <= 12, "{heard}");
    assert_eq!((u(&heard["waiting"]), unaccounted(&heard)), (0, 0), "{heard}");
    let t = std::time::Instant::now();
    for i in 0..100_000u32 {
        e.app.call("effect.emit", json!({"effect": if i % 7 == 0 { "nope" } else { "impact_metal" }, "pos": [0.0, 0.1], "strength": (i % 100) as f32 / 100.0})).unwrap();
    }
    let st = stats(&mut e.app);
    eprintln!("FLOOD 100 000 emits between ticks: {:?}; rss {} kB; {}", t.elapsed(), rss_kb(), st["total"]);
    assert_eq!((u(&st["waiting"]), u(&st["recent"]), unaccounted(&st)), (64, 256, 0));
    for _ in 0..30 {
        for i in 0..64 {
            let effect = ["impact_metal", "impact_glass", "impact_wood", "destroy_glass"][i % 4];
            call(
                &mut e.app,
                "effect.emit",
                json!({"effect": effect, "pos": [0.001 * i as f32, 0.1], "strength": 1.0, "pitch": 0.5 + 0.02 * i as f32}),
            );
        }
        frame(&mut e);
    }
    let st = stats(&mut e.app);
    let audio = call(&mut e.app, "audio.status", json!({}));
    eprintln!("FLOOD after 30 frames of 64 bursts each: rss {} kB; {}; audio {}", rss_kb(), st["total"], audio["stats"]);
    let voices = call(&mut e.app, "audio.voices", json!({}));
    let playing = voices["voices"].as_array().map_or(0, |v| v.len());
    assert!(playing <= 64 && u(&audio["max_voices"]) == 64, "{playing} voices");
    assert_eq!(unaccounted(&st), 0);
    assert_eq!(e.app.last_panic, None);
}

/// 10 000 ticks fast-forwarded in a scene where marbles keep falling and bodies keep being
/// destroyed, with a frame every 1 000 ticks: the pool stays small and every burst is counted.
/// (The resident memory of the process is printed, not asserted: the tests of this file share
/// one process. Read it from a run of this test alone.)
#[test]
fn ten_thousand_noisy_ticks_keep_the_pool_small() {
    let mut e = engine(None);
    step(&mut e.app, 120);
    frame(&mut e);
    let rss0 = rss_kb();
    let mut peak = (0, 0, 0);
    let mut live = Vec::new();
    for round in 0..100 {
        for i in 0..6 {
            let at = [-0.2 + 0.07 * i as f32, 0.2 + 0.001 * (round % 20) as f32];
            if let Ok(r) = e.app.call("build.spawn", json!({"kind": "marble", "pos": at, "layer": 1 + (round % 3), "force": true})) {
                live.push(ent(&r["entity"]));
            }
        }
        for _ in 0..10 {
            step(&mut e.app, 10);
            let p = pool(&mut e.app);
            peak = (peak.0.max(p.0), peak.1.max(p.1), peak.2.max(p.2));
        }
        if round % 10 == 9 {
            frame(&mut e);
        }
        while live.len() > 30 {
            let x = live.remove(0);
            call(&mut e.app, "body.destroy", json!({"entity": x}));
        }
    }
    let st = stats(&mut e.app);
    eprintln!(
        "LONG tick {}: peak (waiting, recent, pairs) {peak:?}; {}; impacts {}; rss {rss0} -> {} kB",
        e.app.world.tick,
        st["total"],
        st["impacts"],
        rss_kb()
    );
    assert_eq!(e.app.world.tick, 10_120);
    assert!(u(&st["impacts"]["heard"]) > 1000 && u(&st["total"]["emitted"]) > 3000, "a noisy run: {st}");
    assert!(peak.0 <= 64 && peak.1 <= 256 && peak.2 <= 1024, "{peak:?}");
    assert_eq!(unaccounted(&st), 0, "{st}");
    assert_eq!(e.app.last_panic, None);
}

/// 5 000 names no table has are counted as `unknown` and nothing is kept per name; the table
/// read again 1 000 times (a good file and a broken one in turn) stays the same table, with
/// the broken file listed once and warned of once. (Resident memory: printed, as above.)
#[test]
fn five_thousand_unknown_names_and_a_thousand_reloads_stay_bounded() {
    let root = tmp("reload");
    package(&root, "badtable", &[("tables/effects.json", r#"{"effects": {"x": {"sound": {"ref": "synth:nope"}}}}"#.into())]);
    let mut e = engine_from(&[packages(), root], None, |_| {});
    step(&mut e.app, 10);
    frame(&mut e);
    let rss0 = rss_kb();
    for i in 0..5000 {
        call(&mut e.app, "effect.emit", json!({"effect": format!("unknown_{i}"), "pos": [0.0, 0.1]}));
        if i % 50 == 49 {
            step(&mut e.app, 1);
            frame(&mut e);
        }
    }
    let st = stats(&mut e.app);
    assert_eq!((u(&st["total"]["unknown"]), unaccounted(&st)), (5000, 0), "{st}");
    assert!(
        st["effects"].as_object().unwrap().len() <= 12 && st.to_string().len() < 4096,
        "nothing is kept per unknown name: {} bytes",
        st.to_string().len()
    );
    let list0 = call(&mut e.app, "effect.list", json!({}));
    for i in 0..1000 {
        call(
            &mut e.app,
            "assets.reload",
            json!({"path": if i % 2 == 0 { "core:/tables/effects.json" } else { "badtable:/tables/effects.json" }}),
        );
        frame(&mut e);
        frame(&mut e);
        if i % 100 == 0 {
            step(&mut e.app, 1);
        }
    }
    wait(&mut e, None);
    let list = call(&mut e.app, "effect.list", json!({}));
    assert_eq!(list, list0, "the same table after 1 000 reloads");
    assert_eq!(list["skipped"].as_array().unwrap().len(), 1);
    let warned = warnings(&mut e.app, "badtable:/tables");
    eprintln!("RELOAD rss {rss0} -> {} kB; warnings of the broken file: {}", rss_kb(), warned.len());
    assert_eq!(warned.len(), 1, "{warned:#?}");
}

/// The per-effect counters follow the table: the names of effects it no longer has are given
/// back when a table file is read again, so in a long session of `effect.define` (2 970 names
/// here, more than the 2 048 that are counted at once; 990 a round, as the table holds 1 024
/// with the 27 shipped) an effect defined later is still counted by `effect.info` and
/// `effect.stats`.
#[test]
fn an_effect_defined_after_two_thousand_others_is_still_counted() {
    let mut e = engine(None);
    step(&mut e.app, 10);
    frame(&mut e);
    for round in 0..3 {
        for i in 0..990 {
            let name = format!("made_{round}_{i}");
            call(&mut e.app, "effect.define", json!({"name": name, "sound": {"ref": "synth:clink"}}));
            call(&mut e.app, "effect.emit", json!({"effect": name, "pos": [0.0, 0.1], "strength": 0.5}));
            if i % 50 == 49 {
                step(&mut e.app, 1);
                frame(&mut e);
            }
        }
        // The table file read again: what the API defined is gone.
        call(&mut e.app, "assets.reload", json!({"path": "core:/tables/effects.json"}));
        wait(&mut e, None);
        assert_eq!(call(&mut e.app, "effect.list", json!({}))["effects"].as_array().unwrap().len(), 27);
    }
    call(&mut e.app, "effect.define", json!({"name": "late", "sound": {"ref": "synth:clink"}}));
    for _ in 0..3 {
        call(&mut e.app, "effect.emit", json!({"effect": "late", "pos": [0.0, 0.1], "strength": 0.5}));
        step(&mut e.app, 1);
        frame(&mut e);
    }
    let last = recent(&mut e.app).last().cloned().unwrap();
    assert_eq!((s(&last["effect"]), s(&last["outcome"])), ("late", "played"), "it is heard");
    let st = stats(&mut e.app);
    assert_eq!(unaccounted(&st), 0, "the totals are right");
    let inf = call(&mut e.app, "effect.info", json!({"name": "late"}));
    eprintln!(
        "NAMES effect.stats lists {} effects in {} bytes; 'late': {}",
        st["effects"].as_object().unwrap().len(),
        st.to_string().len(),
        inf["stats"]
    );
    assert_eq!(
        (u(&inf["stats"]["emitted"]), u(&inf["stats"]["played"])),
        (3, 3),
        "effect.info of an effect emitted and played 3 times: {}",
        inf["stats"]
    );
}

// ====================================================================================
// 6. Hostile input
// ====================================================================================

/// Every new parameter and field given what it cannot be, a megabyte of text included: a
/// structured error with a hint, no panic, no change of state.
#[test]
fn hostile_values_are_refused_with_a_hint() {
    let mut e = engine(None);
    step(&mut e.app, 120);
    frame(&mut e);
    let app = &mut e.app;
    let gear = parts(app, "gear_20")[0];
    let big = "x".repeat(1 << 20);
    let zeros = (0..100_000).map(|_| 0).collect::<Vec<_>>();
    let mut bad: Vec<String> = Vec::new();
    let mut large: Vec<String> = Vec::new();
    let mut n = 0;
    let mut check = |app: &mut App, m: &str, p: Value| {
        n += 1;
        match refusal(app, m, p.clone()) {
            Err(why) => bad.push(why),
            Ok((size, _)) if size > 8192 => large.push(format!("{m} {}: an error of {size} bytes", brief(&p))),
            Ok(_) => {}
        }
    };
    let material = |effects: Value| json!({"name": "m1", "density": 1000.0, "friction": 0.5, "effects": effects});
    for (m, p) in [
        ("effect.emit", json!({"effect": big, "pos": [0, 0]})),
        ("effect.emit", json!({"effect": "impact_metal", "pos": zeros})),
        ("effect.define", json!({"name": big})),
        ("effect.define", json!({"name": "probe", "doc": big})),
        ("effect.define", json!({"name": "probe", "sound": {"ref": big}})),
        ("effect.define", json!({"name": "probe", "sound": {"ref": format!("synth:clink?freq={big}")}})),
        ("effect.define", json!({"name": "probe", "sound": {"ref": "synth:clink", "bus": big}})),
        ("effect.define", json!({"name": "probe", "sound": {"ref": (0..100_000).map(|_| "synth:clink").collect::<Vec<_>>()}})),
        ("effect.define", json!({"name": "probe", "particles": (0..100_000).map(|_| json!({})).collect::<Vec<_>>()})),
        ("effect.recent", json!({"limit": big})),
        ("body.destroy", json!({"entity": gear, "effect": big})),
        ("body.destroy", json!({"entity": gear, "effect": ""})),
        ("body.destroy", json!({"entity": gear, "effect": 5})),
        ("body.define_material", material(json!({"impact": big}))),
        ("body.define_material", material(json!({big.clone(): "x"}))),
        ("body.define_material", material(json!({"impact": 5}))),
        ("body.define_material", material(json!({"impact": ""}))),
        ("body.define_material", material(json!(["impact"]))),
        ("body.define_material", material(Value::Object((0..5000).map(|i| (format!("e{i}"), json!("x"))).collect()))),
    ] {
        check(app, m, p);
    }
    for pos in [
        json!([1e38, 0]),
        json!([0, -1e38]),
        json!([1.0e6 + 1.0, 0]),
        json!([1e39, 0]),
        json!(["a", 0]),
        json!([null, 0]),
        json!([0]),
        json!([0, 0, 0]),
        json!([]),
        json!({"x": 0, "y": 0}),
        json!("here"),
        json!(5),
        json!(true),
        json!([[0, 0]]),
        json!(zeros),
    ] {
        check(app, "audio.play", json!({"sound": "synth:clink", "pos": pos}));
    }
    for (k, v) in [("pan", json!(0.5)), ("volume", json!(-1)), ("volume", json!(1e38)), ("pitch", json!(0))] {
        let mut p = json!({"sound": "synth:clink", "pos": [0, 0]});
        p[k] = v;
        check(app, "audio.play", p);
    }
    for sound in [
        big.as_str(),
        "synth:thud?mass=1e38",
        "synth:thud?mass=-1",
        "synth:shatter?pieces=1000000",
        "synth:shatter?dur=1e9",
        "synth:snap?dur=-1",
        "synth:clink?freq=0",
        "synth:clink?freq=NaN",
        "synth:clink?freq=inf",
    ] {
        check(app, "audio.play", json!({"sound": sound, "pos": [0, 0]}));
    }
    let thresholds = [
        json!(0),
        json!(-1),
        json!(-0.0),
        json!(1e19),
        json!(1e38),
        json!(1e39),
        json!(1e-46),
        json!("hard"),
        json!([1]),
        json!(true),
        json!({}),
    ];
    for thr in &thresholds {
        check(app, "body.set", json!({"entity": gear, "impact_threshold": thr}));
    }
    for (k, v) in [
        ("clear", json!(["threshold"])),
        ("clear", json!("impact_threshold")),
        ("clear", json!([5])),
        ("clear", json!([big])),
        ("clear", json!((0..100_000).map(|_| "nope").collect::<Vec<_>>())),
        ("material", json!(big)),
    ] {
        let mut p = json!({"entity": gear});
        p[k] = v;
        check(app, "body.set", p);
    }
    check(app, "body.set", json!({"entity": gear, "impact_threshold": 1.0, "clear": ["impact_threshold"]}));
    check(app, "body.set", json!({"entity": "99999v0", "impact_threshold": 1.0}));
    let body = component(app, gear, "body.Body");
    let collider = component(app, gear, "physics.Collider");
    let thing = |more: Value| {
        let mut c = json!({"core.Transform2D": {"pos": [0.3, 0.3]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}});
        for (k, v) in more.as_object().unwrap() {
            c[k] = v.clone();
        }
        json!({"name": "hostile", "components": c})
    };
    for thr in &thresholds {
        let (mut b, mut c) = (body.clone(), collider.clone());
        b["impact_threshold"] = thr.clone();
        c["impact_threshold"] = thr.clone();
        check(app, "entity.set", json!({"entity": gear, "components": {"body.Body": b}}));
        check(app, "entity.set", json!({"entity": gear, "components": {"physics.Collider": c}}));
        check(app, "entity.patch", json!({"entity": gear, "component": "body.Body", "pointer": "/impact_threshold", "value": thr}));
        check(app, "entity.patch", json!({"entity": gear, "component": "physics.Collider", "pointer": "/impact_threshold", "value": thr}));
        check(app, "entity.spawn", thing(json!({"body.Body": {"material": "steel", "impact_threshold": thr}})));
        check(app, "entity.spawn", thing(json!({"physics.Collider": {"shape": {"circle": {"radius": 0.01}}, "impact_threshold": thr}})));
    }
    eprintln!("HOSTILE {n} calls; {} not refused as they should be; {} answered with more than 8 kB:", bad.len(), large.len());
    large.iter().for_each(|l| eprintln!("HOSTILE   {l}"));
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(app.world.find_by_name("hostile").is_empty());
    // The edges that go through.
    let r = call(app, "body.set", json!({"entity": gear, "impact_threshold": 1e18}));
    assert_eq!((threshold(app, gear), f(&r["impact_threshold"])), (Some(1e18), 1e18));
    call(app, "body.set", json!({"entity": gear, "impact_threshold": null}));
    assert_eq!(threshold(app, gear), Some(1e18), "null states nothing");
    call(app, "body.set", json!({"entity": gear, "clear": ["impact_threshold", "impact_threshold"]}));
    assert_eq!(threshold(app, gear).map(f32::to_bits), rule(app.world.get::<MassProps>(gear).unwrap().mass).map(f32::to_bits));
    let far = call(app, "audio.play", json!({"sound": "synth:clink", "pos": [1.0e6, -1.0e6]}));
    assert_eq!((s(&far["state"]), far["voice"].clone()), ("inaudible", json!(null)));
    step(app, 5);
    assert_eq!(app.last_panic, None);
}

/// `effect.info` looks at the length of a name before it looks for similar ones: a name of a
/// megabyte (no effect can have more than 64 bytes) is answered at once, like `effect.emit`,
/// `effect.define` and `body.set` answer it (it took about a second, the whole table of edit
/// distances for every effect).
#[test]
fn effect_info_answers_a_megabyte_of_name_at_once() {
    let mut e = engine(None);
    step(&mut e.app, 1);
    let app = &mut e.app;
    let time = |app: &mut App, m: &str, p: Value| {
        let t = std::time::Instant::now();
        let err = app.call(m, p).expect_err("refused");
        (t.elapsed(), err.message.len() + err.data.to_string().len())
    };
    let big = "x".repeat(1 << 20);
    let emit = time(app, "effect.emit", json!({"effect": big, "pos": [0, 0]}));
    let define = time(app, "effect.define", json!({"name": big}));
    let gear = parts(app, "gear_20")[0];
    let set = time(app, "body.set", json!({"entity": gear, "material": big}));
    let short = time(app, "effect.info", json!({"name": "x".repeat(64)}));
    let rss0 = rss_kb();
    let quarter = time(app, "effect.info", json!({"name": "x".repeat(1 << 18)}));
    let rss1 = rss_kb();
    let info = time(app, "effect.info", json!({"name": big}));
    eprintln!(
        "MEGABYTE effect.info of 256 kB {quarter:?}; resident memory {rss0} kB before, {rss1} kB after 256 kB, {} kB after a megabyte",
        rss_kb()
    );
    eprintln!(
        "MEGABYTE effect.emit {emit:?}, effect.define {define:?}, body.set {set:?}, effect.info of 64 bytes {short:?}, effect.info of a megabyte {info:?}"
    );
    assert!(info.1 < 1024, "the answer is short: {} bytes", info.1);
    let others = emit.0.max(define.0).max(set.0);
    assert!(
        info.0 < std::time::Duration::from_millis(100).max(others * 10),
        "effect.info took {:?} for a name of a megabyte; effect.emit, effect.define and body.set took {others:?} at most",
        info.0
    );
}

/// Kind files and scenes that state a threshold that is none: the kind is skipped with one
/// warning, the scene is refused with a hint and nothing of it is loaded. Scripts that pass
/// NaN and infinities change nothing and live.
#[test]
fn hostile_files_are_skipped_or_refused_and_hostile_scripts_change_nothing() {
    let root = tmp("files");
    let hostile = [json!(0), json!(-1), json!(1e19), json!("hard"), json!([1]), json!(true), json!({}), json!(-0.0)];
    let mut files: Vec<(String, String)> = Vec::new();
    let mut kinds = Vec::new();
    for (i, t) in hostile.iter().enumerate() {
        files.push((format!("prefabs/kinds/hb{i}.prefab.json"), kind_file(Some(t.clone()), None)));
        files.push((format!("prefabs/kinds/hc{i}.prefab.json"), kind_file(None, Some(t.clone()))));
        kinds.extend([format!("hb{i}"), format!("hc{i}")]);
    }
    // Numbers JSON can write and f32 cannot hold.
    files.push((
        "prefabs/kinds/hb_big.prefab.json".into(),
        kind_file(None, None).replace("\"material\":\"glass\"", "\"material\":\"glass\",\"impact_threshold\":1e39"),
    ));
    files.push((
        "prefabs/kinds/hc_big.prefab.json".into(),
        kind_file(None, None).replace("\"friction\":0.4", "\"friction\":0.4,\"impact_threshold\":1e39"),
    ));
    files.push((
        "prefabs/kinds/hb_huge.prefab.json".into(),
        kind_file(None, None).replace("\"material\":\"glass\"", "\"material\":\"glass\",\"impact_threshold\":1e999"),
    ));
    kinds.extend(["hb_big".to_string(), "hc_big".to_string(), "hb_huge".to_string()]);
    files.push(("prefabs/kinds/good_body.prefab.json".into(), kind_file(Some(json!(2.5)), None)));
    files.push(("prefabs/kinds/good_collider.prefab.json".into(), kind_file(None, Some(json!(0.25)))));
    files.push(("prefabs/kinds/good_both.prefab.json".into(), kind_file(Some(json!(2.5)), Some(json!(0.25)))));
    let scene = |thr: &str, on: &str| {
        let (b, c) = if on == "body" {
            (format!(", \"impact_threshold\": {thr}"), String::new())
        } else {
            (String::new(), format!(", \"impact_threshold\": {thr}"))
        };
        format!(
            r#"{{"format": "gv-scene/1", "entities": [{{"name": "thing", "components": {{"core.Transform2D": {{"pos": [0.0, 0.3]}}, "physics.RigidBody": {{}}, "physics.Collider": {{"shape": {{"circle": {{"radius": 0.01}}}}{c}}}, "physics.MassProps": {{"mass": 0.01}}, "body.Body": {{"material": "steel"{b}}}}}}}]}}"#
        )
    };
    let scene_bad = ["0", "-1", "1e19", "1e39", "1e999", "\"hard\"", "[1]", "true", "NaN", "Infinity", "-0.0"];
    for (i, t) in scene_bad.iter().enumerate() {
        files.push((format!("scenes/sb{i}.scene.json"), scene(t, "body")));
        files.push((format!("scenes/sc{i}.scene.json"), scene(t, "collider")));
    }
    files.push(("scenes/good.scene.json".into(), scene("4.5", "body")));
    let files: Vec<(&str, String)> = files.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
    package(&root, "hostile", &files);
    let scripts = scripted("files_scripts");
    let mut e = engine_from(&[packages(), root, scripts], None, |_| {});
    let app = &mut e.app;
    step(app, 5);
    let cat = call(app, "build.catalog", json!({}));
    let skipped: Vec<(String, String)> =
        cat["skipped"].as_array().unwrap().iter().map(|k| (s(&k["file"]).to_string(), s(&k["reason"]).to_string())).collect();
    assert_eq!(skipped.len(), kinds.len(), "{skipped:#?}");
    for k in &kinds {
        let file = format!("hostile:/prefabs/kinds/{k}.prefab.json");
        let reasons: Vec<&String> = skipped.iter().filter(|(f, _)| *f == file).map(|(_, r)| r).collect();
        assert_eq!((reasons.len(), warnings(app, &file).len()), (1, 1), "{k}: skipped once, warned of once");
        assert!(
            reasons[0].contains("impact_threshold") || reasons[0].contains("expected f32") || reasons[0].contains("out of range"),
            "{k}: {}",
            reasons[0]
        );
        assert!(reasons[0].len() < 400);
        let err = app.call("build.spawn", json!({"kind": k, "pos": [0.15, 0.25], "layer": 3})).expect_err("no such kind");
        assert!(err.hint_text().is_some(), "{err}");
    }
    let mass = 0.0054;
    for (k, want) in [("good_body", Some(2.5)), ("good_collider", rule(mass)), ("good_both", Some(2.5))] {
        let x = ent(&call(app, "build.spawn", json!({"kind": k, "pos": [0.15, 0.25], "layer": 3, "force": true}))["entity"]);
        assert_eq!(threshold(app, x).map(f32::to_bits), want.map(f32::to_bits), "{k} at the spawn");
        step(app, 2);
        assert_eq!(threshold(app, x).map(f32::to_bits), want.map(f32::to_bits), "{k} two ticks later");
        call(app, "build.delete", json!({"entity": x}));
    }
    for (i, t) in scene_bad.iter().enumerate() {
        for w in ["sb", "sc"] {
            let before = app.state_hash_hex();
            let err = app
                .call("scene.load", json!({"path": format!("hostile:/scenes/{w}{i}.scene.json")}))
                .expect_err(&format!("{w}{i}: a threshold of {t}"));
            assert!(err.hint_text().is_some_and(|h| !h.is_empty()) && err.message.len() < 400, "{w}{i} ({t}): {err}");
            assert_eq!(app.state_hash_hex(), before, "{w}{i} ({t}): a refused scene changed the state");
        }
    }
    call(app, "scene.load", json!({"path": "hostile:/scenes/good.scene.json"}));
    let thing = app.world.find_by_name("thing")[0];
    step(app, 1);
    assert_eq!(threshold(app, thing), Some(4.5));
    // Luau: numbers that are none (JSON has no NaN: they arrive as null, "not stated").
    let gear = parts(app, "gear_20")[0];
    let now = app.world.tick;
    let a = actor(app, json!({"at": now, "target": gear}));
    let before = (component(app, gear, "body.Body"), component(app, gear, "physics.Collider"));
    step(app, 3);
    let sc = script(app, a);
    let out: Vec<&str> = sc["vars"]["out"].as_array().unwrap().iter().map(s).collect();
    assert_eq!(sc["vars"]["ran"], json!(now));
    let went: Vec<bool> = out.iter().map(|l| l.ends_with(": ok")).collect();
    assert_eq!(
        &went[..16],
        [false, false, false, false, true, false, false, true, true, true, false, false, false, false, false, false],
        "{out:#?}"
    );
    assert!(out.iter().filter(|l| !l.ends_with(": ok")).all(|l| l.contains(": -32602: ")), "{out:#?}");
    assert_eq!(
        (component(app, gear, "body.Body"), component(app, gear, "physics.Collider")),
        before,
        "a NaN or an infinity from a script states nothing"
    );
    assert_eq!(app.last_panic, None);
}

// ====================================================================================
// The 335 state hashes that differ outside motion
// ====================================================================================

/// The `rest` digest of the stage's proof (made then with a temporary hook in
/// `World::state_hash`), computed here from this build's binary image: FNV-1a
/// over the tick, the entity allocator, then name and bytes of every column but `body.*`,
/// `physics.Collider`, `core.Transform2D` and `physics.Velocity`, then name and bytes of every
/// resource but `body.*` and `physics.World`.
#[cfg(not(target_os = "emscripten"))]
fn rest_digest(app: &App) -> String {
    let img = app.snapshot().unwrap();
    let mix = |h: u64, bytes: &[u8]| bytes.iter().fold(h, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    fn rd(b: &[u8], i: &mut usize) -> u64 {
        let (mut x, mut shift) = (0u64, 0);
        loop {
            let byte = b[*i];
            *i += 1;
            x |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return x;
            }
            shift += 7;
        }
    }
    let mut i = 0;
    let _format = rd(&img, &mut i);
    let tick = rd(&img, &mut i);
    assert_eq!(tick, app.world.tick);
    let alloc_start = i;
    for _ in 0..rd(&img, &mut i) {
        rd(&img, &mut i); // generations
    }
    i += rd(&img, &mut i) as usize; // alive: a byte each
    for _ in 0..rd(&img, &mut i) {
        rd(&img, &mut i); // free
    }
    let mut h = mix(mix(0xcbf29ce484222325u64, &tick.to_le_bytes()), &img[alloc_start..i]);
    for section in 0..2 {
        for _ in 0..rd(&img, &mut i) {
            let len = rd(&img, &mut i) as usize;
            let name = std::str::from_utf8(&img[i..i + len]).unwrap();
            i += len;
            let tag = img[i];
            i += 1;
            if tag == 1 {
                rd(&img, &mut i); // the layout fingerprint
            }
            let len = rd(&img, &mut i) as usize;
            let bytes = &img[i..i + len];
            i += len;
            let skip = name.starts_with("body.")
                || (section == 0 && ["physics.Collider", "core.Transform2D", "physics.Velocity"].contains(&name))
                || (section == 1 && name == "physics.World");
            if !skip {
                h = mix(mix(h, name.as_bytes()), bytes);
            }
        }
    }
    assert_eq!(i, img.len(), "the image is read to its end");
    hash_hex(h)
}

/// The implementer attributes the 335 of 12 094 state hashes that differ outside motion to
/// test scripts that keep what the engine told them. This runs the start of
/// tests/body_state.rs `awkward_things_are_destroyed_once` (246 of the 335) up to its second
/// state hash (tick 31: the bench was destroyed and a script kept the `destroyed` signal's
/// data) and computes the proof's `rest` digest:
/// - at tick 0 it is the one of both runs: the digest is computed right;
/// - at tick 31 with the test's own scripts it is the one of the run after the stage;
/// - at tick 31 with a mourner that takes the effect's name out of the data before it passes
///   it on, it was the one of the run before the stage: the name of the effect (the materials
///   name theirs since this stage) is all that differs.
///
/// Those were digests of the start scene as it was (41e01b168a0d6c38 and cb5b79f7db097895 at
/// tick 0, motion 1e989ed6a28c99c7 at tick 31, rest b5a504b72eff2bd6 after the stage and
/// de40fdb0c3a16d03 before it), and they held until stage 7 put the tool shelf and its kit
/// into the scene. A run before stage 2 cannot be made over the new scene, so what is held now
/// is what needs no old build: both runs are one at tick 0 and move alike to tick 31, and their
/// `rest` differs by what the script kept (the digests are stage 7's). Stage 7's review changed
/// the `rest` digests on purpose (3acf303ffa2597a4 at tick 0, 465fe64fe5dd435c and
/// d37127142cdcf607 at tick 31 until then): the kit's table, which every world holds as its
/// `tool.Kit`, gave the torch's load a point and the screwdriver's verbs an effect; the motion
/// digests held.
#[cfg(not(target_os = "emscripten"))]
#[test]
fn what_differs_outside_motion_is_what_a_script_kept_of_a_signal() {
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
    const WITNESS: &str = r#"
function on_report(self, data)
	local reports = self.vars.reports or {}
	table.insert(reports, data)
	self.vars.reports = reports
end
"#;
    let run = |name: &str, mourner: String| {
        let root = tmp(name);
        package(
            &root,
            "statetest",
            &[
                ("scripts/caller.lua", "function on_tick(self, dt) end\n".to_string()),
                ("scripts/mourner.lua", mourner),
                ("scripts/witness.lua", WITNESS.to_string()),
                ("scripts/emptier.lua", "function on_tick(self, dt) end\n".to_string()),
            ],
        );
        // tests/body_state.rs `engine_over`.
        let roots = format!("{},{}", packages().display(), root.display());
        let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--log=off", &format!("--packages={roots}"), "--paused"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
        gravivarg::configure(&mut cfg);
        let boots = cfg.scene.clone();
        let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
        e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
        for i in 0..20_000 {
            assert_eq!(e.frame(0.0), Step::Continue);
            if e.booted() && e.app.loading_total() == 0 {
                assert_eq!(e.frame(0.0), Step::Continue);
                break;
            }
            assert!(i < 19_999, "never ready");
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        let app = &mut e.app;
        let at_start = (rest_digest(app), motion_digest(app));
        step(app, 30);
        let c = json!({"script.Script": {"src": "statetest:/scripts/witness.lua"}});
        let w = ent(&call(app, "entity.spawn", json!({"name": "witness", "components": c}))["entity"]);
        let bench = app.world.find_by_name("bench")[0];
        set_component(app, bench, "script.Script", json!({"src": "statetest:/scripts/mourner.lua", "vars": {"witness": w}}));
        call(app, "body.destroy", json!({"entity": bench}));
        step(app, 1);
        let told = script(app, w)["vars"]["reports"].clone();
        (at_start, rest_digest(app), motion_digest(app), told)
    };
    let (start, rest, motion, told) = run("awkward", MOURNER.to_string());
    eprintln!("ATTRIBUTION the witness kept {told}; digests {start:?} {rest} {motion}");
    assert_eq!(start, ("7d66ae201313a208".to_string(), "1d2c95bf14a6342d".to_string()), "tick 0: the digests of both runs");
    assert_eq!(motion, "7599189260643f06", "tick 31: the motion of both runs");
    assert_eq!(rest, "7f4c2f9032a015e0", "tick 31: `rest` of the run with the effect's name kept");
    let kept = rest;
    assert_eq!(told[0]["data"]["effect"], json!("destroy_wood"));
    let silent = MOURNER.replace("\tgv.signal(", "\tdata.effect = nil\n\tgv.signal(");
    assert!(silent.contains("data.effect = nil"));
    let (start, rest, motion, told) = run("awkward", silent);
    eprintln!("ATTRIBUTION without the effect's name it kept {told}; digests {start:?} {rest} {motion}");
    assert_eq!(start.0, "7d66ae201313a208");
    assert_eq!(motion, "7599189260643f06");
    assert_ne!(rest, kept, "the name the script kept is in `rest`");
    assert_eq!(rest, "c067e72b3d592f43", "tick 31: `rest` once the script does not keep the effect's name");
}
