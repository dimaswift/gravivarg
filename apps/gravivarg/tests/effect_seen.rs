//! Effects that are seen and effects that run (docs/systems/effect.md, "Particles" and
//! "Streams"): the records and the closed forms of the particles, the emissions of streams,
//! and that none of it is state. Everything here is numbers, not pixels (the picture is
//! tests/effect_look.rs), and runs natively and as wasm under node
//! (`cargo test -p gravivarg --test effect_seen`, `cargo wtest -p gravivarg --test effect_seen`):
//! the counts are pinned and must be the same in both.
use gravivarg::effect::particles::{self, Clock};
use gravivarg::effect::{ParticleDef, Stream, stream};
use gv_core::{App, Entity, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_render::{Sprite, SpriteShape};
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

const DT: f64 = 1.0 / 60.0;
/// The workshop's gravity, m/s².
const G: f32 = 0.981;

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_effect_seen").join(target).join(name);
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

/// Paused nogpu engine set up like the game executable over the package folders `roots`, loaded.
fn engine_from(roots: &[PathBuf], scene: Option<&str>) -> Engine {
    let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=off"].iter().map(|s| s.to_string()).collect();
    args.push(format!("--packages={}", roots.join(",")));
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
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

fn engine(scene: Option<&str>) -> Engine {
    engine_from(&[packages()], scene)
}

/// An empty world.
fn empty() -> Engine {
    engine(Some("none"))
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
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

fn streams(app: &mut App) -> Value {
    call(app, "effect.streams", json!({}))
}

fn stream_of(app: &mut App, e: Entity) -> Value {
    call(app, "effect.streams", json!({"entity": e}))["streams"][0].clone()
}

/// A thing that only has a place, a depth layer and a stream.
fn streamer(app: &mut App, name: &str, at: [f32; 2], stream: Value) -> Entity {
    let c = json!({"core.Transform2D": {"pos": at, "rot": 0.0}, "physics.DepthLayer": {"index": 1}, "effect.Stream": stream});
    ent(&call(app, "entity.spawn", json!({"name": name, "components": c}))["entity"])
}

fn brief(p: &Value) -> String {
    let t = p.to_string();
    if t.len() > 300 { format!("{}… ({} bytes)", &t[..t.char_indices().nth(300).map_or(t.len(), |(i, _)| i)], t.len()) } else { t }
}

/// A core package whose effects table is `table` (None: the shipped one).
fn core_with(name: &str, table: Option<String>) -> PathBuf {
    let root = tmp(name);
    copy_dir(&packages(), &root);
    if let Some(text) = table {
        write(&root.join("core/tables/effects.json"), &text);
    }
    root
}

fn shipped_table() -> Value {
    serde_json::from_str(&std::fs::read_to_string(packages().join("core/tables/effects.json")).unwrap()).unwrap()
}

/// A particle recipe from JSON (the checks of the table apply).
fn recipe(v: Value) -> ParticleDef {
    serde_json::from_value(v).unwrap()
}

fn bits(sprites: &[Sprite]) -> Vec<[u32; 11]> {
    sprites
        .iter()
        .map(|s| {
            let a = s.axis.unwrap_or([0.0, 0.0]);
            [
                s.pos[0].to_bits(),
                s.pos[1].to_bits(),
                s.pos[2].to_bits(),
                s.half_length.to_bits(),
                s.half_width.to_bits(),
                a[0].to_bits(),
                a[1].to_bits(),
                s.color[0].to_bits(),
                s.color[1].to_bits(),
                s.color[2].to_bits(),
                s.color[3].to_bits(),
            ]
        })
        .collect()
}

/// The picture's clock at `ticks` (which may be a fraction) in a world with the workshop's
/// gravity.
fn at(ticks: f64) -> Clock {
    Clock { time: ticks, dt: DT as f32, gravity: [0.0, -G] }
}

// ------------------------------------------------------------------------------------ the session

/// In every tick: the calls of `vars.calls` whose `at` is this tick ({at, m, p}), through
/// `gv.try_call`; whether each went through is kept in `vars.log` (state). With `vars.hostile`
/// (a tick), patches of the stream of `vars.target` with numbers JSON cannot carry.
const ACTOR: &str = r#"
function on_tick(self, dt)
	local t = gv.tick()
	local v = self.vars
	for i, c in ipairs(v.calls or {}) do
		if c.at == t then
			local r, err = gv.try_call(c.m, c.p)
			local log = v.log or {}
			table.insert(log, err == nil)
			v.log = log
		end
	end
	if v.hostile == t then
		local nan, inf = 0/0, math.huge
		local out = {}
		for i, c in ipairs({
			{ "/strength", nan }, { "/strength", inf }, { "/strength", -inf }, { "/pitch", nan }, { "/pitch", inf },
			{ "/rate", nan }, { "/rate", inf }, { "/rate", -inf }, { "/offset/0", nan }, { "/offset/1", inf },
			{ "/dir/0", nan }, { "/dir/1", -inf }, { "/on", nan }, { "/effect", nan },
			{ "/drive", { component = "physics.Velocity", pointer = "/angvel", scale = nan } },
			{ "/drive", { component = "physics.Velocity", pointer = "/angvel", scale = inf } },
			{ "/drive", { component = "physics.Velocity", pointer = "/angvel", pitch = { nan, 1 } } },
			{ "/drive", { component = "physics.Velocity", pointer = "/angvel", volume = { 1, inf } } },
			{ "/drive", { component = "physics.Velocity", pointer = string.rep("/a", 50000) } },
			{ "/drive", { component = string.rep("c", 100000), pointer = "/angvel" } },
		}) do
			local r, err = gv.try_call("entity.patch", { entity = v.target, component = "effect.Stream", pointer = c[1], value = c[2] })
			table.insert(out, err and (tostring(err.code) .. ": " .. string.sub(err.message, 1, 160)) or "ok")
		end
		local r, err = gv.try_call("entity.set", { entity = v.target, components = { ["effect.Stream"] = { effect = "arc", strength = nan, rate = inf } } })
		table.insert(out, err and (tostring(err.code) .. ": " .. string.sub(err.message, 1, 160)) or "ok")
		v.out = out
	end
end
"#;

fn scripted(name: &str) -> PathBuf {
    let root = tmp(name);
    package(&root, "seen", &[("scripts/actor.lua", ACTOR.into())]);
    root
}

fn actor(app: &mut App, vars: Value) -> Entity {
    let c = json!({"script.Script": {"src": "seen:/scripts/actor.lua", "vars": vars}});
    ent(&call(app, "entity.spawn", json!({"name": "actor", "components": c}))["entity"])
}

fn script_vars(app: &mut App, e: Entity) -> Value {
    let sc = call(app, "entity.get", json!({"entity": e}))["components"]["script.Script"].clone();
    assert_eq!((sc["enabled"].clone(), sc["error"].clone()), (json!(true), json!(null)), "the script of {e} failed: {sc}");
    sc["vars"].clone()
}

/// How a session is watched.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Watch {
    /// A frame after every tick.
    Frames,
    /// No frame between the ticks.
    NoFrames,
    /// A frame after every seventh tick.
    Seventh,
    /// A frame after every tick, with a renderer: the particles are computed and fed.
    Drawn,
    /// A frame after every tick, without an audio runtime.
    Deaf,
    /// The simulation runs: every frame runs one tick, as in the game, and holds the loops.
    Running,
}

/// The length of a tick as the world has it (an f32): a frame of exactly this runs one tick.
const TICK: f64 = (1.0f32 / 60.0) as f64;

/// One scripted session in the workshop: streams switched from Luau and through the API (on,
/// off, rate, strength, a whole new component, numbers that are none), a stream on a part that
/// falls and is destroyed, a driven loop, a stream of an effect nobody has, drops, bodies
/// destroyed, a snapshot loaded in the middle. Returns the state hash after every leg, what
/// the script kept, and the effect counters.
fn session(roots: &[PathBuf], watch: Watch) -> (Vec<String>, Value, Value) {
    let mut e = engine_from(roots, None);
    match watch {
        Watch::Drawn => gv_render::set_renderer_active(&mut e.app, "test"),
        Watch::Deaf => drop(e.app.world.take_runtime::<gv_audio::AudioRuntime>()),
        Watch::Running => drop(call(&mut e.app, "sim.resume", json!({}))),
        _ => {}
    }
    let mut hashes = Vec::new();
    let go = |e: &mut Engine, ticks: u64, hashes: &mut Vec<String>| {
        for _ in 0..ticks {
            if watch == Watch::Running {
                let tick = e.app.world.tick;
                assert_eq!(e.frame(TICK), Step::Continue);
                assert_eq!(e.app.world.tick, tick + 1, "a frame of one tick's length runs one tick");
                continue;
            }
            step(&mut e.app, 1);
            match watch {
                Watch::NoFrames => {}
                Watch::Seventh if !e.app.world.tick.is_multiple_of(7) => {}
                _ => frame(e),
            }
        }
        hashes.push(e.app.state_hash_hex());
    };
    go(&mut e, 60, &mut hashes);
    let app = &mut e.app;
    let welder = streamer(app, "welder", [0.1, 0.05], json!({"effect": "arc", "rate": 60.0, "dir": [0.3, 1.0]}));
    let gear = spawn(app, "gear_12", [-0.05, 0.1], 1);
    let drive = json!({"component": "physics.Velocity", "pointer": "/angvel", "scale": 0.05, "pitch": [0.6, 1.8], "volume": [0.4, 1.0]});
    call(app, "entity.set", json!({"entity": gear, "components": {"effect.Stream": {"effect": "motor_hum", "on": true, "drive": drive}}}));
    let marble = spawn(app, "marble", [0.05, 0.15], 1);
    call(
        app,
        "entity.set",
        json!({"entity": marble, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 30.0, "strength": 0.5}}}),
    );
    streamer(app, "nobody", [0.0, 0.2], json!({"effect": "no_such_effect", "on": true, "rate": 7.5}));
    streamer(app, "broken", [0.0, 0.25], json!({"effect": "motor_hum", "on": true, "drive": {"component": "no.Such", "pointer": "/x"}}));
    for i in 0..10 {
        spawn(app, "marble", [-0.2 + 0.035 * i as f32, 0.08 + 0.004 * i as f32], 2);
    }
    let patch = |pointer: &str, value: Value| json!({"entity": welder, "component": "effect.Stream", "pointer": pointer, "value": value});
    let a = actor(
        app,
        json!({"target": welder, "hostile": 72, "calls": [
            {"at": 70, "m": "entity.patch", "p": patch("/on", json!(true))},
            {"at": 85, "m": "entity.patch", "p": patch("/rate", json!(7.5))},
            {"at": 90, "m": "entity.set", "p": {"entity": welder, "components": {"effect.Stream": {"effect": "arc", "rate": 60.0}}}},
            {"at": 95, "m": "entity.patch", "p": patch("/on", json!(true))},
            {"at": 96, "m": "effect.streams", "p": {}},
            {"at": 97, "m": "entity.patch", "p": patch("/rate", json!(61.0))},
            {"at": 98, "m": "entity.patch", "p": patch("/drive", json!({"component": "core.Transform2D", "pointer": "/rot"}))},
        ]}),
    );
    go(&mut e, 45, &mut hashes);
    let app = &mut e.app;
    // Between ticks, through the API.
    call(app, "entity.patch", patch("/strength", json!(0.3)));
    for (effect, strength) in [("impact_metal", 1.0), ("destroy_glass", 1.0), ("nope", 0.5), ("impact_wood", 0.3)] {
        assert_eq!(
            call(app, "effect.emit", json!({"effect": effect, "pos": [0.1, 0.1], "strength": strength, "dir": [0.0, 1.0]})),
            json!({"emitted": true})
        );
    }
    call(app, "snapshot.save", json!({"slot": "mid"}));
    go(&mut e, 25, &mut hashes);
    // A part whose stream is on is destroyed; so is the gear that hums.
    call(&mut e.app, "body.destroy", json!({"entity": marble}));
    call(&mut e.app, "body.destroy", json!({"entity": gear}));
    go(&mut e, 30, &mut hashes);
    call(&mut e.app, "entity.patch", patch("/on", json!(false)));
    go(&mut e, 20, &mut hashes);
    let kept = script_vars(&mut e.app, a);
    // Back to the middle, and on.
    call(&mut e.app, "snapshot.load", json!({"slot": "mid"}));
    hashes.push(e.app.state_hash_hex());
    go(&mut e, 60, &mut hashes);
    let st = stats(&mut e.app);
    assert_eq!(e.app.last_panic, None);
    (hashes, kept, st)
}

/// What the ticks of the session counted: (emitted, streamed, particles, records made,
/// records dropped, emissions of streams, streams seen to turn on). Pinned: the same in every
/// way of watching, natively and in wasm.
/// [302, 228, 587, 233, 0, 228, 6] until stage 7 changed the workshop's kit (the shelf, the
/// torch and the screwdriver with what they use, the welder and screw items gone).
const GOLDEN_SESSION: [u64; 7] = [299, 229, 590, 234, 0, 229, 6];

fn counted(st: &Value) -> [u64; 7] {
    [
        u(&st["total"]["emitted"]),
        u(&st["total"]["streamed"]),
        u(&st["total"]["particles"]),
        u(&st["particles"]["records_made"]),
        u(&st["particles"]["records_dropped"]),
        u(&st["streams"]["emissions"]),
        u(&st["streams"]["started"]),
    ]
}

/// Presentation is never state: the state after every leg of the session is the same with a
/// frame after every tick, with none, with one every seventh tick, with a renderer that draws
/// the particles, without audio, and over an effects table that has no effect at all; and what
/// the ticks counted is the same however the session is watched.
#[test]
fn golden_the_state_of_a_session_does_not_depend_on_who_watches() {
    let scripts = scripted("session");
    let shipped = vec![packages(), scripts.clone()];
    let (base, kept, st) = session(&shipped, Watch::Frames);
    assert_eq!(base.len(), 7);
    eprintln!("SESSION the state after each leg: {base:?}");
    eprintln!("SESSION counted {:?} {} {}", counted(&st), st["particles"], st["streams"]);
    // What the script did: its switches went through (one asked for a rate over the limit, one
    // listed the streams, which is the host's), its numbers that are none were refused.
    assert_eq!(kept["log"], json!([true, true, true, true, false, false, true]), "{kept}");
    let out = kept["out"].as_array().unwrap();
    assert_eq!(out.len(), 21);
    assert!(out.iter().all(|m| s(m).starts_with("-32602: ")), "every hostile switch of a script is refused: {out:?}");
    // The session is a lively one.
    let c = counted(&st);
    assert!(c[1] > 200 && c[2] > 500 && c[6] >= 5, "{c:?}");
    // The emissions of the stream whose effect nobody has are counted in all, under no name.
    assert!(u(&st["effects"]["arc"]["streamed"]) > 150 && c[1] > u(&st["effects"]["arc"]["streamed"]) + 20, "{st}");
    assert!(st["effects"].get("no_such_effect").is_none());
    assert_eq!(u(&st["streams"]["drive_faults"]), 0, "stepped while paused: no loop is held, no drive is read: {st}");
    let mut wrong = Vec::new();
    for watch in [Watch::NoFrames, Watch::Seventh, Watch::Drawn, Watch::Deaf, Watch::Running] {
        let (hashes, k, other) = session(&shipped, watch);
        if hashes != base || k != kept {
            wrong.push(format!("{watch:?}: {hashes:?}"));
        }
        assert_eq!(counted(&other), c, "{watch:?} counts what the ticks did the same");
        assert_eq!(other["particles"]["records"], st["particles"]["records"], "{watch:?}");
        let frames = u(&other["particles"]["frames"]);
        assert_eq!(frames > 0, watch == Watch::Drawn, "{watch:?}: particles are computed when a renderer draws them, and only then");
        // The drive is read by the frames that hold loops while the simulation runs, never
        // by a tick: the broken drive of the session is counted there and nowhere else.
        let faults = u(&other["streams"]["drive_faults"]);
        assert_eq!(faults > 100, watch == Watch::Running, "{watch:?}: {faults}");
    }
    let empty = core_with("session_empty", Some(r#"{"effects": {}}"#.to_string()));
    for watch in [Watch::Frames, Watch::NoFrames] {
        let (hashes, k, other) = session(&[empty.clone(), scripts.clone()], watch);
        if hashes != base || k != kept {
            wrong.push(format!("empty table, {watch:?}: {hashes:?}"));
        }
        assert_eq!((u(&other["total"]["particles"]), u(&other["particles"]["records_made"])), (0, 0), "nothing is known: {other}");
        assert_eq!(other["streams"]["emissions"], st["streams"]["emissions"], "a stream emits whatever the table says");
    }
    assert!(wrong.is_empty(), "the state depends on who watches: {wrong:#?}\nbase {base:?}");
    assert_eq!(c, GOLDEN_SESSION, "what the ticks of the session counted");
}

// ------------------------------------------------------------------------------------ streams

/// A snapshot taken while streams run restores exactly: the ticks after it give the same state
/// before and after the restore, the pool forgets its particles with the restore, and the
/// streams that are on in the restored world are not seen to turn on again.
#[test]
fn a_snapshot_while_a_stream_runs_restores_exactly() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 60);
    let welder = streamer(app, "welder", [0.1, 0.05], json!({"effect": "arc", "on": true, "rate": 60.0}));
    let marble = spawn(app, "marble", [0.0, 0.2], 1);
    call(app, "entity.set", json!({"entity": marble, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 30.0}}}));
    step(app, 50);
    let image = app.snapshot().unwrap();
    let (hash, before) = (app.state_hash_hex(), stats(app));
    assert_eq!(u(&before["streams"]["started"]), 2, "{before}");
    assert!(u(&before["particles"]["records"]) > 50, "{before}");
    step(app, 100);
    let (later, emitted) = (app.state_hash_hex(), u(&stream_of(app, welder)["emissions"]));
    assert_eq!(emitted, 150);
    app.restore(&image).unwrap();
    assert_eq!(app.state_hash_hex(), hash);
    assert_eq!(app.snapshot().unwrap(), image, "the image of the restored world is the image");
    let st = stats(app);
    assert_eq!(u(&st["particles"]["records"]), 0, "the particles of the world before are gone with the pool: {st}");
    assert_eq!(stream_of(app, welder)["emissions"], 0, "and so is what was counted for each stream");
    step(app, 100);
    assert_eq!(app.state_hash_hex(), later, "the same 100 ticks after the restore");
    let st = stats(app);
    assert_eq!(u(&st["streams"]["started"]), 2, "a stream that is on in a restored world was not seen to turn on: {st}");
    assert_eq!(u(&stream_of(app, welder)["emissions"]), 100);
    assert!(recent(app).iter().all(|b| b["source"] != "stream_start"), "no start sound after the restore");
    // One that is switched on after the restore is seen.
    call(app, "entity.patch", json!({"entity": welder, "component": "effect.Stream", "pointer": "/on", "value": false}));
    step(app, 2);
    call(app, "entity.patch", json!({"entity": welder, "component": "effect.Stream", "pointer": "/on", "value": true}));
    step(app, 1);
    let starts: Vec<Value> = recent(app).into_iter().filter(|b| b["source"] == "stream_start").collect();
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!((ent(&starts[0]["entity"]), s(&starts[0]["effect"]), u(&starts[0]["particles"])), (welder, "arc", 0));
    assert_eq!(u(&stats(app)["streams"]["started"]), 3);
}

/// A stream never writes: 600 ticks of streams that run, with frames, leave the version of the
/// component's store where it was (and so the dirty flags of everything that watches it).
#[test]
fn a_stream_never_writes_its_component() {
    let mut e = engine(None);
    step(&mut e.app, 60);
    let app = &mut e.app;
    streamer(app, "welder", [0.1, 0.05], json!({"effect": "arc", "on": true, "rate": 60.0}));
    streamer(
        app,
        "slow",
        [0.0, 0.05],
        json!({"effect": "arc", "on": true, "rate": 7.5, "drive": {"component": "core.Transform2D", "pointer": "/rot"}}),
    );
    streamer(app, "hum", [-0.1, 0.05], json!({"effect": "motor_hum", "on": true}));
    streamer(app, "off", [-0.2, 0.05], json!({"effect": "arc", "rate": 60.0}));
    let (version, before) =
        (app.world.store_version::<Stream>(), call(app, "world.query", json!({"with": ["effect.Stream"], "include": ["effect.Stream"]})));
    for _ in 0..600 {
        step(&mut e.app, 1);
        frame(&mut e);
    }
    let app = &mut e.app;
    assert_eq!(app.world.store_version::<Stream>(), version, "600 ticks of running streams wrote no stream");
    assert_eq!(call(app, "world.query", json!({"with": ["effect.Stream"], "include": ["effect.Stream"]})), before);
    let st = stats(app);
    assert_eq!(u(&st["streams"]["emissions"]), 600 + 75, "{st}");
    // The four and the workshop torch's arc, off (stage 7).
    assert_eq!((u(&st["streams"]["streams"]), u(&st["streams"]["on"])), (5, 3));
}

/// Emissions of the 16 streams of `golden_emissions_follow_the_rate` over 600 ticks, in the
/// order they were made (rates 0, 0, 1, 1, six of 7.5, 30, 30, 60, 60, 0.1 and 59.9), and
/// the tick of the first emission of each of the six. Pinned: the same natively and in wasm.
const GOLDEN_EMISSIONS: ([u64; 16], [u64; 6]) = ([0, 0, 10, 10, 75, 75, 75, 75, 75, 75, 300, 300, 600, 600, 1, 599], [1, 1, 3, 6, 0, 2]);

/// Over 600 ticks a stream emits rate × 10 bursts, within one; in a tick it emits the whole
/// numbers its count passes, from the tick alone, with no accumulator; two streams of one rate
/// on two entities are not in step.
#[test]
fn golden_emissions_follow_the_rate() {
    let mut e = empty();
    let app = &mut e.app;
    let rates = [0.0f32, 0.0, 1.0, 1.0, 7.5, 7.5, 7.5, 7.5, 7.5, 7.5, 30.0, 30.0, 60.0, 60.0, 0.1, 59.9];
    let made: Vec<Entity> = rates
        .iter()
        .enumerate()
        .map(|(i, r)| streamer(app, "s", [0.01 * i as f32, 0.0], json!({"effect": "arc", "on": true, "rate": r})))
        .collect();
    // The ticks in which each emitted.
    let mut when: Vec<Vec<u64>> = vec![Vec::new(); made.len()];
    let mut last = vec![0u64; made.len()];
    for _ in 0..600 {
        let tick = app.world.tick;
        step(app, 1);
        let rows = streams(app);
        for (i, e) in made.iter().enumerate() {
            let row = rows["streams"].as_array().unwrap().iter().find(|r| ent(&r["entity"]) == *e).unwrap();
            let n = u(&row["emissions"]);
            // What the tick made is what the formula says for that tick, alone.
            assert_eq!(n - last[i], stream::emissions(tick, *e, rates[i], DT), "tick {tick}, rate {}", rates[i]);
            if n > last[i] {
                when[i].push(tick);
            }
            last[i] = n;
        }
    }
    for (i, rate) in rates.iter().enumerate() {
        let want = f64::from(*rate) * 10.0;
        assert!((last[i] as f64 - want).abs() <= 1.0, "rate {rate}: {} emissions in 600 ticks, {want} expected", last[i]);
    }
    assert_eq!((last[12], last[13]), (600, 600), "60 a second is one in every tick");
    assert!(when[12].len() == 600 && when[10].len() == 300 && when[4].len() == 75, "never two in a tick at 60 a second or less");
    // Entities of one rate are not in step: each has the phase of its entity (at 7.5 a second
    // there are 8 ticks to start in, so two of six may share one; all six do not).
    let firsts: Vec<u64> = (4..10).map(|i| when[i][0]).collect();
    let mut distinct = firsts.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert!(distinct.len() >= 3 && firsts.iter().all(|t| *t < 8), "six streams of 7.5 a second start in {firsts:?}");
    assert_ne!(when[2], when[3], "two streams of 1 a second are not in step");
    // Evenly: at 7.5 a second every 8th tick, whatever the phase.
    for ticks in &when[4..10] {
        assert!(ticks.windows(2).all(|w| w[1] - w[0] == 8), "{ticks:?}");
    }
    let st = stats(app);
    assert_eq!(u(&st["streams"]["emissions"]), last.iter().sum::<u64>());
    assert_eq!((u(&st["streams"]["over_rate"]), u(&st["total"]["streamed"]), u(&st["total"]["dropped"])), (0, last.iter().sum::<u64>(), 0));
    // No stream is listed burst by burst: what `effect.recent` has are the 16 that turned on.
    let listed = recent(app);
    assert!(listed.len() == 16 && listed.iter().all(|b| b["source"] == "stream_start" && b["tick"] == 0), "{listed:?}");
    eprintln!("EMISSIONS {last:?} {firsts:?}");
    assert_eq!((last.as_slice(), firsts.as_slice()), (&GOLDEN_EMISSIONS.0[..], &GOLDEN_EMISSIONS.1[..]));
}

/// A burst of a stream is made where the entity is: at its pose with the offset, the direction
/// turned with it, on its depth layer, at the stream's strength. A stream without a place emits
/// nothing; one whose effect nobody has is counted.
#[test]
fn a_stream_emits_at_the_pose_of_its_entity() {
    let mut e = empty();
    let app = &mut e.app;
    call(app, "effect.define", json!({"name": "puffs", "particles": [{"count": 4, "life": 1.0, "speed": 0.0, "shape": "puff"}]}));
    let quarter = std::f32::consts::FRAC_PI_2;
    let c = json!({
        "core.Transform2D": {"pos": [0.3, 0.2], "rot": quarter},
        "physics.DepthLayer": {"index": 3},
        "effect.Stream": {"effect": "puffs", "on": true, "rate": 60.0, "strength": 0.5, "offset": [0.1, 0.0], "dir": [0.0, 2.0]},
    });
    let turned = ent(&call(app, "entity.spawn", json!({"name": "turned", "components": c}))["entity"]);
    let nowhere = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "nowhere", "components": {"effect.Stream": {"effect": "puffs", "on": true, "rate": 60.0}}}),
    )["entity"]);
    step(app, 1);
    let live = particles::live(app);
    assert_eq!(live.len(), 1, "{live:?}");
    let r = &live[0];
    // The offset [0.1, 0] turned a quarter is [0, 0.1]; the direction [0, 1] turned is [-1, 0].
    assert!((r.pos[0] - 0.3).abs() < 1e-6 && (r.pos[1] - 0.3).abs() < 1e-6, "{r:?}");
    assert!((r.dir[0] + 1.0).abs() < 1e-6 && r.dir[1].abs() < 1e-6, "{r:?}");
    assert_eq!((r.layer, r.strength, r.made, r.born), (3, 0.5, 2, 1));
    let row = stream_of(app, turned);
    assert!(
        (f(&row["pos"][1]) - 0.3).abs() < 1e-6 && (f(&row["dir"][0]) + 1.0).abs() < 1e-6 && row["layer"] == 3 && row["emissions"] == 1,
        "{row}"
    );
    let row = stream_of(app, nowhere);
    assert_eq!((row["pos"].clone(), row["emissions"].clone(), row["on"].clone()), (Value::Null, json!(0), json!(true)), "{row}");
    // The sprites are at the depth of the layer, a little towards the camera.
    let z = gravivarg::build::layer_z(3) + particles::Z_OFFSET;
    let sprites = particles::sprites_at(app, &at(1.0));
    assert!(sprites.len() == 2 && sprites.iter().all(|sp| sp.pos[2] == z), "{sprites:?}");
    assert_eq!(particles::Z_OFFSET, 0.004);
}

// ------------------------------------------------------------------------------------ particles

/// A burst makes, for every recipe whose `from` its strength reaches, count × strength
/// particles, rounded up: counted when the burst is kept, the same with and without frames.
#[test]
fn a_burst_makes_count_times_strength_particles_from_its_threshold() {
    let mut e = empty();
    let app = &mut e.app;
    let dust = json!([{"count": 10, "life": 0.5}, {"count": 3, "from": 0.5, "life": 2.0}, {"count": 256, "from": 1.0, "life": 0.1}]);
    call(app, "effect.define", json!({"name": "dust", "particles": dust}));
    let info = call(app, "effect.info", json!({"name": "dust"}));
    assert_eq!(
        (f(&info["particles"][0]["from"]), f(&info["particles"][1]["from"]), info["loop"].clone()),
        (0.0, 0.5, Value::Null),
        "{info}"
    );
    let cases = [(0.0f32, 0u64), (0.01, 1), (0.2, 2), (0.45, 5), (0.4999, 5), (0.5, 5 + 2), (0.99, 10 + 3), (1.0, 10 + 3 + 256)];
    for (strength, want) in cases {
        assert_eq!(
            particles::count_of(&recipe(dust[0].clone()), strength)
                + particles::count_of(&recipe(dust[1].clone()), strength)
                + particles::count_of(&recipe(dust[2].clone()), strength),
            want as u32
        );
        call(app, "effect.emit", json!({"effect": "dust", "pos": [0.0, 0.0], "strength": strength}));
    }
    // Between ticks: counted at once, no frame needed.
    let listed = recent(app);
    let made: Vec<u64> = listed.iter().map(|b| u(&b["particles"])).collect();
    assert_eq!(made, cases.map(|c| c.1));
    let st = stats(app);
    let total: u64 = cases.iter().map(|c| c.1).sum();
    assert_eq!(
        (u(&st["effects"]["dust"]["particles"]), u(&st["particles"]["made"]), u(&st["particles"]["records_made"])),
        (total, total, 7),
        "{st}"
    );
    assert_eq!((u(&st["particles"]["records"]), u(&st["particles"]["frames"]), u(&st["particles"]["drawn"])), (7, 0, 0), "{st}");
    // The records live as long as their longest recipe that takes part, and no longer.
    let live = particles::live(app);
    let until: Vec<u64> = live.iter().map(|r| r.until - r.born).collect();
    assert_eq!(until, [31, 31, 31, 31, 121, 121, 121], "0.5 s is 30 ticks, 2 s is 120, and one more for the picture between two ticks");
    step(app, 31);
    assert_eq!(u(&stats(app)["particles"]["records"]), 3);
    assert_eq!(particles::sprites(app).len(), 2 + 3 + 3, "what is left of the three strong bursts: their slow recipe");
    step(app, 90);
    assert_eq!((u(&stats(app)["particles"]["records"]), particles::sprites(app).len()), (0, 0));
    // An effect nobody has, one without particles and a strength of nothing leave no record.
    call(app, "effect.define", json!({"name": "mute"}));
    for effect in ["nobody_has_it", "mute"] {
        call(app, "effect.emit", json!({"effect": effect, "pos": [0.0, 0.0]}));
    }
    assert_eq!(u(&stats(app)["particles"]["records"]), 0);
}

/// What a recipe says about where and when it is drawn (`held`, `behind`, `hard`) and how soft
/// an effect is (`soft`) is checked, kept and does what the document says:
/// - `soft` outside 0..1 is refused with a hint, and `effect.info` gives it back;
/// - a `behind` recipe is drawn half a layer behind its layer's plane, the others in front;
/// - a `held` recipe is no particle of a stream's emissions: the stream holds one sprite of
///   it at its place in every frame (at the recipe's first size and colour), at any rate;
///   emitted once, it is a flash that lasts its `life`;
/// - a `hard` recipe counts with strength x (1 - soft of what was hit).
#[test]
fn a_recipe_says_where_and_when_it_is_drawn() {
    let mut e = empty();
    let app = &mut e.app;
    let lamp = |soft: f32| {
        json!({"name": "lamp", "soft": soft, "particles": [
            {"count": 1, "life": 0.1, "speed": 0.0, "size": [0.02, 0.01], "color": [[1, 2, 3, 0.5], [0, 0, 0, 0]], "blend": "add", "shape": "puff", "held": true},
            {"count": 4, "life": 0.5, "speed": 0.2, "behind": true},
            {"count": 8, "life": 0.5, "speed": 0.2, "hard": true, "shape": "spark"},
        ]})
    };
    for soft in [-0.1f32, 1.5] {
        let err = app.call("effect.define", lamp(soft)).unwrap_err();
        assert_eq!(err.code, codes::INVALID_PARAMS, "{err}");
        assert!(err.message.contains("soft") && err.data["hint"].is_string(), "{err}: {}", err.data);
    }
    let made = call(app, "effect.define", lamp(0.25));
    let info = call(app, "effect.info", json!({"name": "lamp"}));
    assert_eq!(made["effect"]["soft"], 0.25);
    let flags =
        |i: usize| (info["particles"][i]["held"].clone(), info["particles"][i]["behind"].clone(), info["particles"][i]["hard"].clone());
    assert_eq!(
        [flags(0), flags(1), flags(2)],
        [(json!(true), json!(false), json!(false)), (json!(false), json!(true), json!(false)), (json!(false), json!(false), json!(true))],
        "{info}"
    );
    // Emitted once on layer 2: the flash, four behind the layer's plane, eight sparks in front.
    call(app, "effect.emit", json!({"effect": "lamp", "pos": [0.0, 0.1], "layer": 2}));
    step(app, 1);
    let z = gravivarg::build::layer_z(2);
    let sprites = particles::sprites(app);
    let count = |pick: &dyn Fn(&Sprite) -> bool| sprites.iter().filter(|s| pick(s)).count();
    assert_eq!(sprites.len(), 13);
    assert_eq!(count(&|s| s.pos[2] == z - particles::Z_OFFSET), 4, "behind");
    assert_eq!(count(&|s| s.pos[2] == z + particles::Z_OFFSET), 9, "in front");
    assert_eq!(count(&|s| s.shape == SpriteShape::Puff), 1, "the flash");
    step(app, 6);
    assert_eq!(
        particles::sprites(app).iter().filter(|s| s.shape == SpriteShape::Puff).count(),
        0,
        "a flash of 0.1 s is over after 7 ticks"
    );
    step(app, 60);
    assert!(particles::sprites(app).is_empty());
    // A stream of it at 3 a second: the glow in every frame, and its emissions are the
    // other two recipes only.
    let lit = streamer(app, "lit", [0.3, 0.2], json!({"effect": "lamp", "on": true, "rate": 3.0}));
    call(app, "entity.set", json!({"entity": lit, "components": {"physics.DepthLayer": {"index": 1}}}));
    let z = gravivarg::build::layer_z(1);
    for tick in 0..40 {
        let held: Vec<Sprite> = particles::sprites(app).into_iter().filter(|s| s.shape == SpriteShape::Puff).collect();
        assert_eq!(held.len(), 1, "tick {tick}");
        let h = &held[0];
        assert_eq!((h.pos, h.half_length, h.color), ([0.3, 0.2, z + particles::Z_OFFSET], 0.01, [1.0, 2.0, 3.0, 0.5]), "tick {tick}");
        step(app, 1);
    }
    assert_eq!(u(&stream_of(app, lit)["emissions"]), 2, "two emissions in 40 ticks at 3 a second");
    let live = particles::live(app);
    assert!(!live.is_empty() && live.iter().all(|r| r.streamed && r.made == 12), "four behind and eight sparks each: {live:?}");
    // Off: the glow is gone at once, what was thrown flies on.
    call(app, "entity.patch", json!({"entity": lit, "component": "effect.Stream", "pointer": "/on", "value": false}));
    let after = particles::sprites(app);
    assert!(!after.is_empty() && after.iter().all(|s| s.shape != SpriteShape::Puff));
    // A hard recipe against something soft: count x strength x (1 - soft).
    let sparks = recipe(info["particles"][2].clone());
    assert_eq!([0.0f32, 0.25, 0.5, 1.0].map(|soft| particles::count_in(&sparks, 1.0, soft)), [8, 6, 4, 0]);
    let dust = recipe(info["particles"][1].clone());
    assert_eq!(particles::count_in(&dust, 1.0, 1.0), 4, "what is not hard does not ask");
}

/// What an effect of the shipped table makes at each strength (the sum over its recipes),
/// by name: taps show nothing, hard hits more.
#[test]
fn the_shipped_effects_show_nothing_at_a_tap() {
    let mut e = engine(None);
    let app = &mut e.app;
    let list = call(app, "effect.list", json!({}));
    assert!(list.get("skipped").is_none(), "{list}");
    let mut seen = Vec::new();
    for row in list["effects"].as_array().unwrap() {
        let name = s(&row["name"]).to_string();
        let info = call(app, "effect.info", json!({"name": name}));
        let recipes: Vec<ParticleDef> = info["particles"].as_array().unwrap().iter().map(|p| recipe(p.clone())).collect();
        let made = |strength: f32| recipes.iter().map(|p| particles::count_of(p, strength)).sum::<u32>();
        seen.push((name.clone(), made(0.1), made(0.5), made(1.0)));
        if name.starts_with("impact_") {
            assert_eq!(made(0.15), 0, "{name}: a tap shows nothing");
            assert!(
                recipes.iter().all(|p| p.surface == gravivarg::effect::Surface::Slide),
                "{name}: what a hit throws off stays on its side of the surface"
            );
        }
        if name.starts_with("destroy_") {
            assert!(made(1.0) >= 14, "{name}: a body that breaks is seen to");
        }
        // Whatever a recipe says, its particles end invisible; and none is larger than a part.
        for p in &recipes {
            assert!(p.size[0] <= 0.05 && p.size[1] <= 0.05 && p.life <= 2.0, "{name}: {p:?}");
        }
        assert_eq!(row["loop"].is_string(), ["arc", "motor_hum", "screw_drive"].contains(&name.as_str()), "{row}");
    }
    eprintln!("SHIPPED particles at strength 0.1 / 0.5 / 1: {seen:?}");
    let of = |n: &str| seen.iter().find(|x| x.0 == n).cloned().unwrap();
    assert_eq!((of("impact_metal").2, of("impact_metal").3), (4, 7), "a few sparks, on something hard");
    // On the wooden bench (soft 0.5) the sparks, a `hard` recipe, count half the strength: none
    // from a part that is set down, four from one that is thrown.
    let steel = call(app, "effect.info", json!({"name": "impact_metal"}));
    let sparks = recipe(steel["particles"][0].clone());
    let wood = f(&call(app, "effect.info", json!({"name": "impact_wood"}))["soft"]);
    assert!(sparks.hard && sparks.behind && wood == 0.5 && steel["soft"] == 0.0, "{steel}");
    assert_eq!([0.37, 0.5, 0.73, 1.0].map(|strength| particles::count_in(&sparks, strength, wood)), [0, 0, 3, 4]);
    assert_eq!((of("impact_plastic").2, of("impact_rubber").2, of("impact_glass").2), (1, 2, 2), "next to nothing");
    assert!(of("impact_plastic").3 <= 2 && of("impact_rubber").3 <= 3);
    assert_eq!(of("motor_hum").3, 0, "a hum is heard, not seen");
    assert_eq!((of("screw_drive").1, of("screw_drive").3), (1, 1), "a screwdriver: a fleck of steel now and then");
    assert_eq!(of("destroy_glass").3, 41, "many shards and a glint");
}

/// The bounds: under a flood (64 bursts of 256 particles in every tick, for 600 ticks) the
/// pool keeps `MAX_RECORDS` records of them and a frame draws `MAX_DRAWN` particles; the
/// oldest records give way, counted, and every record (they are all alike) draws as many of
/// its particles as the others: the frame's 4 096 exactly.
#[test]
fn the_bounds_hold_under_a_flood() {
    let root = tmp("flood");
    let flood = r#"
function on_tick(self, dt)
	local t = gv.tick()
	for i = 1, self.vars.n do
		gv.call("effect.emit", { effect = "flood", pos = { (i % 8) * 0.01, 0.1 }, strength = 1, dir = { 0, 1 } })
	end
end
"#;
    package(&root, "seen", &[("scripts/flood.lua", flood.into())]);
    let mut e = engine_from(&[packages(), root], Some("none"));
    gv_render::set_renderer_active(&mut e.app, "test");
    let app = &mut e.app;
    call(
        app,
        "effect.define",
        json!({"name": "flood", "particles": [{"count": 256, "life": 0.5, "speed": 0.3, "spread": TAU, "shape": "spark", "stretch": 2.0}]}),
    );
    call(
        app,
        "entity.spawn",
        json!({"name": "flooder", "components": {"script.Script": {"src": "seen:/scripts/flood.lua", "vars": {"n": 64}}}}),
    );
    let (mut most_records, mut most_drawn) = (0, 0);
    for t in 0..600 {
        step(&mut e.app, 1);
        if t % 50 == 49 {
            frame(&mut e);
        }
        let st = stats(&mut e.app);
        most_records = most_records.max(u(&st["particles"]["records"]));
        most_drawn = most_drawn.max(u(&st["particles"]["drawn"]));
    }
    frame(&mut e);
    let app = &mut e.app;
    let st = stats(app);
    let p = &st["particles"];
    assert_eq!((u(&p["max_records"]), u(&p["max_drawn"])), (particles::MAX_RECORDS as u64, particles::MAX_DRAWN as u64));
    assert_eq!((most_records, u(&p["records"])), (512, 512), "{p}");
    assert_eq!(u(&p["made"]), 600 * 64 * 256, "every burst was kept and counted: {p}");
    assert_eq!(u(&p["records_made"]), 600 * 64);
    // 512 stay of the 64 × 31 that would be alive: all the others gave way while they lived
    // or were let go at the end of their time.
    assert_eq!(u(&p["records_dropped"]), 600 * 64 - 512, "{p}");
    // The 512 are the newest: 8 ticks of 64.
    let live = particles::live(app);
    assert!(
        live.iter().all(|r| r.born > 600 - 8) && live.len() == 512,
        "the oldest gave way: born {:?}",
        live.iter().map(|r| r.born).min()
    );
    // A frame draws 4096 of the 131 072: eight of every record.
    assert_eq!((u(&p["drawn"]), u(&p["thinned"]), most_drawn), (4096, 512 * 256 - 4096, 4096), "{p}");
    assert_eq!(particles::sprites(app).len(), 4096);
    let fed = app
        .world
        .runtime::<gv_render::Sprites>()
        .map(|sp| sp.feeders().iter().map(|f| (f.name, f.fed, f.dropped, f.invalid)).collect::<Vec<_>>());
    assert_eq!(fed, Some(vec![(particles::FEEDER, 4096, 0, 0)]), "the frame's sprites are the particles");
}

/// Which record gives way when its half of the pool is full: the oldest, whatever its
/// strength, counted. What gave way had been made and stays counted as made.
#[test]
fn the_oldest_record_gives_way() {
    let mut e = empty();
    call(&mut e.app, "effect.define", json!({"name": "slow", "particles": [{"count": 4, "life": 10.0}]}));
    // 512 records, the first 64 at full strength, the others at half (64 bursts are taken
    // between two frames; a frame lets the next 64 in).
    for i in 0..512 {
        call(&mut e.app, "effect.emit", json!({"effect": "slow", "pos": [i as f32, 0.0], "strength": if i < 64 { 1.0 } else { 0.5 }}));
        if i % 64 == 63 {
            frame(&mut e);
        }
    }
    let app = &mut e.app;
    assert_eq!((particles::live(app).len(), u(&stats(app)["particles"]["records_dropped"])), (512, 0));
    // A weak one more: the oldest goes, strong as it is.
    call(app, "effect.emit", json!({"effect": "slow", "pos": [-1.0, 0.0], "strength": 0.1}));
    let live = particles::live(app);
    assert_eq!((live.len(), live[0].pos, live[511].pos, live[511].made), (512, [1.0, 0.0], [-1.0, 0.0], 1));
    assert!(live.iter().all(|r| !r.streamed));
    let st = stats(app);
    assert_eq!((u(&recent(app).last().unwrap()["particles"]), u(&st["particles"]["records_dropped"])), (1, 1), "{st}");
    assert_eq!(u(&st["particles"]["made"]), 64 * 4 + 448 * 2 + 1, "what gave way had been made");
    assert_eq!(
        (u(&st["particles"]["records"]), u(&st["particles"]["stream_records"]), u(&st["particles"]["max_records"])),
        (512, 0, 512),
        "{st}"
    );
    // A restore empties the pool: the particles belong to the world that was.
    let image = app.snapshot().unwrap();
    app.restore(&image).unwrap();
    assert_eq!((particles::live(app).len(), u(&stats(app)["particles"]["records"])), (0, 0));
}

/// The bursts of streams do not take the records of other bursts, nor the other way round:
/// a hit is seen among twenty arcs that fill the pool, and a flood of emitted bursts leaves
/// the arcs theirs.
#[test]
fn streams_and_bursts_do_not_take_each_others_records() {
    let mut e = empty();
    let app = &mut e.app;
    for i in 0..20 {
        streamer(app, "arc", [0.02 * i as f32, 0.0], json!({"effect": "arc", "on": true, "rate": 60.0}));
    }
    call(app, "effect.define", json!({"name": "slow", "particles": [{"count": 4, "life": 10.0}]}));
    step(app, 120);
    // A hit, weaker than every arc, far from them.
    call(app, "effect.emit", json!({"effect": "impact_metal", "pos": [5.0, 5.0], "strength": 0.5, "dir": [0.0, 1.0]}));
    assert_eq!(u(&recent(app).last().unwrap()["particles"]), 4, "the hit makes its sparks whatever the streams do");
    let near = |app: &App, ticks: f64| {
        particles::sprites_at(app, &at(ticks)).iter().filter(|sp| (sp.pos[0] - 5.0).abs() < 0.2 && (sp.pos[1] - 5.0).abs() < 0.2).count()
    };
    // 6 ticks and 120 more bursts of the arcs later its sparks are still drawn.
    step(app, 6);
    assert_eq!(near(app, 124.0), 4);
    assert_eq!(particles::live(app).iter().filter(|r| r.pos == [5.0, 5.0] && !r.streamed).count(), 1);
    // The arcs fill their half: each keeps its newest records (512 / 20 of the 79 it would).
    let st = stats(app);
    let p = &st["particles"];
    assert_eq!((u(&p["records"]), u(&p["stream_records"]), u(&p["max_records"])), (513, 512, 512), "{p}");
    assert_eq!(u(&p["records_dropped"]), 20 * 126 - 512, "{p}");
    let live = particles::live(app);
    assert!(live.iter().filter(|r| r.streamed).all(|r| r.born > 126 - 26), "the oldest gave way: {:?}", live.iter().map(|r| r.born).min());
    // A flood of bursts takes nothing from the streams.
    for i in 0..640 {
        call(&mut e.app, "effect.emit", json!({"effect": "slow", "pos": [i as f32, 9.0]}));
        if i % 64 == 63 {
            frame(&mut e);
        }
    }
    let app = &mut e.app;
    let p = stats(app)["particles"].clone();
    assert_eq!((u(&p["records"]), u(&p["stream_records"])), (1024, 512), "{p}");
    assert_eq!(particles::live(app).iter().filter(|r| r.streamed).count(), 512);
}

/// The tick's cap of 64 bursts is shared, and the bursts of streams give way first: a hit
/// under a hundred streams at full strength is a burst like any other (heard, seen), and what
/// the cap drops are emissions of streams, counted.
#[test]
fn streams_give_way_to_a_hit_in_the_ticks_cap() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 120);
    for i in 0..100 {
        streamer(app, "arc", [-0.2 + 0.004 * i as f32, 0.2], json!({"effect": "arc", "on": true, "rate": 60.0}));
    }
    step(app, 10);
    let before = stats(app);
    assert_eq!(
        u(&before["total"]["dropped"]),
        136 + 9 * 36,
        "a hundred starts and a hundred emissions, then a hundred emissions a tick: 64 are kept: {before}"
    );
    assert_eq!(
        u(&before["effects"]["arc"]["streamed"]),
        9 * 64,
        "in the first tick the 64 are starts: an emission gives way to anything else"
    );
    let from = u(&call(app, "effect.recent", json!({"limit": 1}))["next"]);
    let marble = spawn(app, "marble", [0.0, 0.03], 1);
    call(app, "entity.set", json!({"entity": marble, "components": {"physics.Velocity": {"linvel": [0.0, -0.6], "angvel": 0.0}}}));
    step(app, 6);
    let hits = call(app, "effect.recent", json!({"limit": 256, "after": from}))["bursts"].as_array().unwrap().clone();
    let got: Vec<(&str, bool)> = hits.iter().map(|b| (s(&b["effect"]), f(&b["strength"]) < 1.0)).collect();
    assert_eq!(
        got,
        [("impact_wood", true), ("impact_glass", true)],
        "the two bursts of the hit, weaker than every stream, are kept: {hits:?}"
    );
    let st = stats(app);
    assert_eq!((u(&st["effects"]["impact_glass"]["dropped"]), u(&st["effects"]["impact_wood"]["dropped"])), (0, 0), "{st}");
    assert_eq!(u(&st["total"]["dropped"]) - u(&before["total"]["dropped"]), 6 * 36 + 2, "the hit took two places from the streams");
    assert_eq!(u(&st["effects"]["arc"]["dropped"]), u(&st["total"]["dropped"]));
    // Every stream counts what it emitted, kept or not.
    assert_eq!(u(&st["streams"]["emissions"]), 100 * 16);
    assert_eq!(u(&st["effects"]["arc"]["streamed"]), 15 * 64 - 2, "what was kept of them: 64 a tick, less the first tick and the hit");
}

/// A fast-forward without frames does no work per particle and leaves only the records that
/// are alive: 10 000 ticks of two arcs at 60 a second and a stream of glass shatters at 6 a
/// second (one in every tenth tick).
#[test]
fn a_fast_forward_leaves_only_the_live_records() {
    let run = |particles: bool| {
        let mut table = shipped_table();
        if !particles {
            for (_, def) in table["effects"].as_object_mut().unwrap().iter_mut() {
                def.as_object_mut().unwrap().remove("particles");
            }
        }
        let root = core_with(if particles { "ff_with" } else { "ff_without" }, Some(table.to_string()));
        let mut e = engine_from(&[root], Some("none"));
        let app = &mut e.app;
        streamer(app, "a", [0.0, 0.0], json!({"effect": "arc", "on": true, "rate": 60.0}));
        streamer(app, "b", [0.1, 0.0], json!({"effect": "arc", "on": true, "rate": 60.0}));
        streamer(app, "c", [0.2, 0.0], json!({"effect": "destroy_glass", "on": true, "rate": 6.0}));
        let start = gv_core::perf::now();
        step(app, 10_000);
        let seconds = gv_core::perf::now() - start;
        (stats(app), seconds, app.state_hash_hex())
    };
    let (with, t_with, hash_with) = run(true);
    let (without, t_without, hash_without) = run(false);
    assert_eq!(hash_with, hash_without, "the particles of the table are not state");
    let p = &with["particles"];
    // An arc's record lives its smoke's 1.3 s (78 ticks and one), a shatter's 0.9 s (54 and one).
    let alive = u(&p["records"]);
    assert!(alive == 2 * 79 + 5 || alive == 2 * 79 + 6, "only what is alive is left (5 or 6 shatters in 55 ticks, by the phase): {p}");
    assert_eq!((u(&p["frames"]), u(&p["drawn"]), u(&p["records_dropped"])), (0, 0, 0), "no frame, no particle: {p}");
    assert_eq!(u(&p["records_made"]), 2 * 10_000 + 1000);
    // An emission of an arc is its smoke and two sparks: what the stream holds, the glow, is
    // not in it.
    assert_eq!(u(&p["made"]), 2 * 10_000 * 3 + 1000 * 41, "{p}");
    assert_eq!((u(&without["particles"]["made"]), u(&without["particles"]["records"])), (0, 0));
    assert_eq!(with["streams"], without["streams"]);
    let (us_with, us_without) = (t_with * 1.0e6 / 10_000.0, t_without * 1.0e6 / 10_000.0);
    eprintln!(
        "FAST-FORWARD 10 000 ticks, 2 arcs at 60/s and a shatter 6 times a second: {us_with:.2} µs a tick with particle recipes, {us_without:.2} µs without"
    );
    // A record is a few dozen bytes kept and let go: bounded per burst, not per particle. The
    // margin is wide (a test profile, a machine that does other things); what was measured
    // is in docs/systems/effect.md, "Cost".
    assert!(us_with < us_without * 3.0 + 50.0, "{us_with} µs against {us_without} µs");
}

/// The flight of a particle is the solution of dv/dt = g - k v: compared with a numeric
/// integration (RK4 at 0.1 ms) for drags from none to hard, with and against gravity, up to
/// 10 s. The tolerance is 2e-5 of the distance (and 2 µm): f32 results of an f64 form.
#[test]
fn the_closed_form_is_the_solution_of_the_flight() {
    let integrate = |v0: [f64; 2], g: [f64; 2], k: f64, t: f64| {
        let n = (t / 1.0e-4).ceil() as usize;
        let h = if n == 0 { 0.0 } else { t / n as f64 };
        let (mut p, mut v) = ([0.0f64; 2], v0);
        let acc = |v: [f64; 2]| [g[0] - k * v[0], g[1] - k * v[1]];
        for _ in 0..n {
            let k1 = acc(v);
            let v2 = [v[0] + 0.5 * h * k1[0], v[1] + 0.5 * h * k1[1]];
            let k2 = acc(v2);
            let v3 = [v[0] + 0.5 * h * k2[0], v[1] + 0.5 * h * k2[1]];
            let k3 = acc(v3);
            let v4 = [v[0] + h * k3[0], v[1] + h * k3[1]];
            let k4 = acc(v4);
            for i in 0..2 {
                p[i] += h * (v[i] + h / 6.0 * (k1[i] + k2[i] + k3[i]));
                v[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
            }
        }
        (p, v)
    };
    let mut worst = (0.0f64, 0.0f64);
    for k in [0.0f32, 1.0e-6, 1.0e-3, 0.02, 1.5, 3.0, 6.0, 20.0, 100.0] {
        for g in [[0.0f32, -0.981], [0.0, 0.245], [0.0, 0.0], [3.0, -9.81]] {
            for v0 in [[0.38f32, 0.2], [0.0, 0.0], [-100.0, 100.0], [0.03, -0.5]] {
                for t in [0.0f32, 1.0 / 60.0, 0.1, 0.5, 1.3, 10.0] {
                    let fl = particles::flight(k, g, t);
                    let p = [v0[0] * fl.reach + fl.fall[0], v0[1] * fl.reach + fl.fall[1]];
                    let v = [v0[0] * fl.keep + fl.gain[0], v0[1] * fl.keep + fl.gain[1]];
                    let (pn, vn) = integrate([v0[0].into(), v0[1].into()], [g[0].into(), g[1].into()], k.into(), t.into());
                    for i in 0..2 {
                        let (dp, dv) = ((f64::from(p[i]) - pn[i]).abs(), (f64::from(v[i]) - vn[i]).abs());
                        let (scale_p, scale_v) = (pn[i].abs().max(0.1), vn[i].abs().max(1.0));
                        worst = (worst.0.max(dp / scale_p), worst.1.max(dv / scale_v));
                        assert!(
                            dp <= 2.0e-5 * scale_p && dv <= 2.0e-5 * scale_v,
                            "k {k} g {g:?} v0 {v0:?} t {t}: {p:?} {v:?} against {pn:?} {vn:?}"
                        );
                    }
                }
            }
        }
    }
    eprintln!("CLOSED FORM worst error against RK4: {:.2e} of the distance, {:.2e} of the speed", worst.0, worst.1);
    // No drag is the parabola, exactly; and hardly any drag is next to it (the series).
    let fl = particles::flight(0.0, [0.0, -0.981], 0.5);
    assert_eq!((fl.reach, fl.fall[1], fl.keep, fl.gain[1]), (0.5, -0.981 * 0.125, 1.0, -0.981 * 0.5));
    let near = particles::flight(1.0e-6, [0.0, -0.981], 0.5);
    assert!((near.reach - fl.reach).abs() < 1e-6 && (near.fall[1] - fl.fall[1]).abs() < 1e-6);
}

/// The sprites of a burst are its particles in closed form: each where the integration of its
/// own start puts it, its size and colour between the recipe's two ends, invisible at the end
/// of its life; drawn from the picture's clock alone.
#[test]
fn the_sprites_are_the_closed_form_of_the_record_and_its_age() {
    let mut e = empty();
    let app = &mut e.app;
    let recipes = json!([
        {"count": 40, "life": 1.0, "speed": 0.4, "spread": 1.5, "gravity": 1.0, "drag": 3.0, "size": [0.004, 0.001], "color": [[2.0, 1.0, 0.5, 1.0], [1.0, 0.0, 0.0, 0.5]], "blend": "add", "shape": "puff"},
        {"count": 30, "life": 2.0, "speed": 0.1, "spread": TAU, "gravity": -0.25, "drag": 0.0, "size": [0.01, 0.03], "color": [[0.5, 0.5, 0.5, 0.2], [0.5, 0.5, 0.5, 0.2]], "shape": "dot"},
    ]);
    call(app, "effect.define", json!({"name": "probe", "particles": recipes}));
    let dir = [0.6f32, 0.8];
    call(app, "effect.emit", json!({"effect": "probe", "pos": [0.25, 0.1], "layer": 2, "strength": 1.0, "dir": dir}));
    let live = particles::live(app);
    let rec = &live[0];
    assert_eq!((rec.born, rec.made), (0, 70));
    assert!((rec.dir[0] - dir[0]).abs() < 1e-6 && (rec.dir[1] - dir[1]).abs() < 1e-6, "{rec:?}");
    let defs: Vec<ParticleDef> = recipes.as_array().unwrap().iter().map(|r| recipe(r.clone())).collect();
    let mut worst = 0.0f64;
    for ticks in [0.0f64, 0.37, 1.0, 7.5, 30.0, 59.0, 90.0, 119.9] {
        let age = (ticks * DT) as f32;
        let sprites = particles::sprites_at(app, &at(ticks));
        let mut next = 0;
        for (ri, p) in defs.iter().enumerate() {
            for i in 0..p.count {
                let l = particles::launch(p, ri, rec.seed, i, rec.dir);
                // What a particle starts with: within the spread, the speed, the life, the size.
                let speed = (l.v0[0] * l.v0[0] + l.v0[1] * l.v0[1]).sqrt();
                assert!(speed <= p.speed * 1.0001 && speed >= p.speed * 0.4999, "{l:?}");
                assert!(l.life <= p.life && l.life >= p.life * 0.5999 && l.size <= 1.0 && l.size >= 0.7499, "{l:?}");
                let off = (l.v0[0] * dir[0] + l.v0[1] * dir[1]) / speed;
                assert!(off >= (p.spread * 0.5).cos() - 1e-4, "within the spread: {l:?}");
                if age >= l.life {
                    continue;
                }
                let sp = sprites[next];
                next += 1;
                // Where: the numeric flight of this start under g × gravity and the drag.
                let (g, k) = (f64::from(-G * p.gravity), f64::from(p.drag));
                let n = (f64::from(age) / 1.0e-4).ceil() as usize;
                let h = if n == 0 { 0.0 } else { f64::from(age) / n as f64 };
                let (mut pos, mut v) = ([0.25f64, 0.1], [f64::from(l.v0[0]), f64::from(l.v0[1])]);
                for _ in 0..n {
                    // midpoint
                    let a = [-k * v[0], g - k * v[1]];
                    let vm = [v[0] + 0.5 * h * a[0], v[1] + 0.5 * h * a[1]];
                    let am = [-k * vm[0], g - k * vm[1]];
                    pos = [pos[0] + h * vm[0], pos[1] + h * vm[1]];
                    v = [v[0] + h * am[0], v[1] + h * am[1]];
                }
                let err = (f64::from(sp.pos[0]) - pos[0]).abs().max((f64::from(sp.pos[1]) - pos[1]).abs());
                worst = worst.max(err);
                assert!(err < 2.0e-5, "recipe {ri} particle {i} at {ticks} ticks: {:?} against {pos:?}", sp.pos);
                // What: between the two ends by its own life, and fading out over its last fifth.
                let t = age / l.life;
                let size = (p.size[0] + (p.size[1] - p.size[0]) * t) * l.size;
                assert!((sp.half_width - 0.5 * size).abs() < 1e-7 && sp.half_length == sp.half_width && sp.axis.is_none(), "{sp:?}");
                let alpha = (p.color[0][3] + (p.color[1][3] - p.color[0][3]) * t) * ((1.0 - t) / 0.2).min(1.0);
                assert!(
                    (sp.color[3] - alpha).abs() < 1e-6
                        && (sp.color[0] - (p.color[0][0] + (p.color[1][0] - p.color[0][0]) * t)).abs() < 1e-6,
                    "{sp:?}"
                );
                assert_eq!(sp.shape, if ri == 0 { SpriteShape::Puff } else { SpriteShape::Dot });
                assert_eq!(sp.pos[2], gravivarg::build::layer_z(2) + particles::Z_OFFSET);
            }
        }
        assert_eq!(next, sprites.len(), "at {ticks} ticks");
    }
    eprintln!("SPRITES worst distance from the numeric flight: {worst:.2e} m");
    // Just before a particle's end it is next to invisible: none pops.
    for (ri, p) in defs.iter().enumerate() {
        let l = particles::launch(p, ri, rec.seed, 0, rec.dir);
        let ticks = f64::from(l.life) / DT - 0.01;
        let sprites = particles::sprites_at(app, &at(ticks));
        let faintest = sprites.iter().map(|sp| sp.color[3]).fold(1.0f32, f32::min);
        assert!(faintest < 0.002, "recipe {ri}: {faintest}");
    }
    assert!(particles::sprites_at(app, &at(121.0)).is_empty());
}

/// The clock is the picture's. A burst of a tick is not drawn before the picture reaches the
/// end of that tick (the spark appears in the frame in which the interpolated part is at the
/// surface); a paused world is a frozen one; the same tick and alpha give the same sprites,
/// bit for bit, in two runs.
#[test]
fn the_picture_clock_freezes_and_repeats() {
    let run = || {
        let mut e = engine(None);
        gv_render::set_renderer_active(&mut e.app, "test");
        step(&mut e.app, 120);
        let app = &mut e.app;
        let before = u(&call(app, "effect.recent", json!({"limit": 1}))["next"]);
        streamer(app, "welder", [0.1, 0.05], json!({"effect": "arc", "on": true, "rate": 60.0, "dir": [0.3, 1.0]}));
        let marble = spawn(app, "marble", [0.0, 0.03], 1);
        call(app, "entity.set", json!({"entity": marble, "components": {"physics.Velocity": {"linvel": [0.0, -1.6], "angvel": 0.0}}}));
        // Until the marble has hit the bench.
        let mut hit = None;
        for _ in 0..20 {
            step(app, 1);
            let new = call(app, "effect.recent", json!({"limit": 256, "after": before}))["bursts"].as_array().unwrap().clone();
            if let Some(b) = new.into_iter().find(|b| b["effect"] == "impact_wood") {
                hit = Some(b);
                break;
            }
        }
        (e, hit.expect("the marble hits the bench"))
    };
    let (mut e, hit) = run();
    let tick = u(&hit["tick"]);
    assert_eq!(e.app.world.tick, tick + 1);
    assert!(u(&hit["particles"]) >= 2 && f(&hit["strength"]) > 0.5, "a hard hit: {hit}");
    let impact = |sprites: &[Sprite]| sprites.iter().filter(|sp| (sp.pos[0]).abs() < 0.03 && sp.pos[1] < 0.03).count();
    // The hit was found in tick `tick`: the world is at its end when the picture's time is
    // tick + 1. A frame that still interpolates towards it shows the marble above the bench,
    // and no spark yet.
    let app = &mut e.app;
    assert_eq!(impact(&particles::sprites_at(app, &at(tick as f64 + 0.5))), 0, "the marble has not arrived in the picture");
    assert_eq!(impact(&particles::sprites_at(app, &at(tick as f64 + 0.999))), 0);
    let there = particles::sprites_at(app, &at(tick as f64 + 1.0));
    assert!(impact(&there) >= 2, "at the end of the tick it has: {}", impact(&there));
    // Paused: the engine's frames draw the world as its last tick left it, again and again.
    assert!(e.app.control.paused);
    let clock = particles::clock(&e.app);
    assert_eq!((clock.time, clock.dt, clock.gravity[0]), ((tick + 1) as f64, DT as f32, 0.0), "the world's tick and its step");
    assert!((clock.gravity[1] + G).abs() < 1e-6, "and its gravity: {clock:?}");
    frame(&mut e);
    let first = bits(&particles::sprites(&e.app));
    let drawn = u(&stats(&mut e.app)["particles"]["drawn"]);
    assert!(drawn as usize == first.len() && drawn > 10, "{drawn}");
    for _ in 0..5 {
        frame(&mut e);
        assert_eq!(bits(&particles::sprites(&e.app)), first, "a paused frame moved a particle");
    }
    assert_eq!(u(&stats(&mut e.app)["particles"]["drawn"]), drawn);
    // Another run: the same sprites at the same tick and alpha.
    let (other, _) = run();
    for alpha in [1.0, 0.25, 0.731] {
        let clock = at(tick as f64 + alpha);
        assert_eq!(bits(&particles::sprites_at(&e.app, &clock)), bits(&particles::sprites_at(&other.app, &clock)), "alpha {alpha}");
    }
    // And time moves them.
    step(&mut e.app, 1);
    assert_ne!(bits(&particles::sprites(&e.app)), first);
}

/// The surface: the particles of a recipe with `surface: slide` start on the open side of the
/// plane through the burst's place across its direction and never show beyond it, whatever
/// pulls them back; without it (or without a direction) they go where their flight takes them.
#[test]
fn particles_of_a_hit_stay_on_their_side_of_the_surface() {
    let one = |surface: &str, shape: &str| json!({"count": 200, "life": 2.0, "speed": 0.3, "spread": TAU, "gravity": 3.0, "drag": 1.0, "size": [0.002, 0.002], "shape": shape, "stretch": 5.0, "surface": surface});
    let (pos, tilt) = ([0.2f32, 0.1], [0.6f32, 0.8]);
    // Tilted (what flies off is pulled back onto it), a ceiling (everything is pulled away
    // from it), and the same without a surface or without a direction.
    for (effect, dir) in [("held", tilt), ("held", [0.0, -1.0]), ("free", tilt), ("held", [0.0, 0.0])] {
        let mut e2 = empty();
        let app = &mut e2.app;
        call(app, "effect.define", json!({"name": "held", "particles": [one("slide", "spark"), one("slide", "dot")]}));
        call(app, "effect.define", json!({"name": "free", "particles": [one("none", "spark")]}));
        call(app, "effect.emit", json!({"effect": effect, "pos": pos, "dir": dir}));
        let (mut lowest, mut beyond, mut on_it, mut seen) = (f32::MAX, 0, 0, 0);
        let normal = if dir == [0.0, 0.0] { [0.0, 1.0] } else { dir };
        for ticks in [0.0, 0.5, 1.0, 3.0, 10.0, 30.0, 60.0, 100.0] {
            for sp in particles::sprites_at(app, &at(ticks)) {
                seen += 1;
                // The two ends of the sprite, measured across the surface.
                let centre = (sp.pos[0] - pos[0]) * normal[0] + (sp.pos[1] - pos[1]) * normal[1];
                let along = sp.axis.map_or(0.0, |a| (a[0] * normal[0] + a[1] * normal[1]).abs());
                let low = centre - along * (sp.half_length - sp.half_width);
                lowest = lowest.min(low);
                beyond += usize::from(low < -1.0e-6);
                on_it += usize::from(low.abs() <= 1.0e-6 && ticks >= 30.0);
            }
        }
        assert!(seen > 1000, "{effect}: {seen}");
        if effect == "held" && dir != [0.0, 0.0] {
            assert_eq!(beyond, 0, "{dir:?}: none shows beyond the surface: the lowest is at {lowest}");
            assert_eq!(on_it > 50, dir == tilt, "{dir:?}: what is pulled back lies on it and slides: {on_it}");
        } else {
            assert!(beyond > 200 && lowest < -0.05, "{effect} {dir:?}: nothing holds them: {beyond} beyond, the lowest at {lowest}");
        }
    }
}

/// The hit of a marble on the bench throws its particles up, out of the bench, for both
/// bursts: the marble's glints and the bench's dust.
#[test]
fn a_hit_on_the_bench_throws_its_particles_up() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 120);
    let before = u(&call(app, "effect.recent", json!({"limit": 1}))["next"]);
    let marble = spawn(app, "marble", [0.0, 0.03], 1);
    call(app, "entity.set", json!({"entity": marble, "components": {"physics.Velocity": {"linvel": [0.0, -1.6], "angvel": 0.0}}}));
    step(app, 6);
    let hits: Vec<Value> = call(app, "effect.recent", json!({"limit": 256, "after": before}))["bursts"].as_array().unwrap().clone();
    assert!(hits.iter().all(|b| b["source"] == "impact"), "{hits:?}");
    assert_eq!(hits.len(), 2, "{hits:?}");
    for b in &hits {
        assert!(f(&b["dir"][1]) > 0.99 && u(&b["particles"]) >= 2, "{b}");
    }
    let live = particles::live(app);
    assert_eq!(live.len(), 2);
    let top = f(&hits[0]["pos"][1]);
    for ticks in [0.0f64, 2.0, 6.0, 12.0, 25.0] {
        let sprites = particles::sprites_at(app, &at(live[0].born as f64 + ticks));
        assert!(!sprites.is_empty() || ticks > 12.0);
        for sp in sprites {
            assert!(sp.pos[1] >= top - 1.0e-5, "{ticks} ticks after the hit a particle is in the bench: {sp:?} (its top is at {top})");
        }
    }
}

// ------------------------------------------------------------------------------------ the API

/// `effect.streams` lists every stream as it is: effect, on, strength, emissions, the level of
/// its drive and why it has none; `effect.list` and `effect.info` show the loop and `from`.
#[test]
fn an_agent_switches_a_stream_and_reads_what_it_does() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 120);
    // A stream is switched like any component: set, patch.
    let gear = spawn(app, "gear_12", [0.0, 0.1], 1);
    let drive = json!({"component": "physics.Velocity", "pointer": "/angvel", "scale": 0.1, "pitch": [0.5, 2.0], "volume": [0.25, 1.0]});
    call(app, "entity.set", json!({"entity": gear, "components": {"effect.Stream": {"effect": "motor_hum", "drive": drive}}}));
    let row = stream_of(app, gear);
    assert_eq!(
        (s(&row["effect"]), &row["known"], &row["on"], &row["strength"], &row["pitch"], &row["rate"], &row["emissions"]),
        ("motor_hum", &json!(true), &json!(false), &json!(1.0), &json!(1.0), &json!(0.0), &json!(0)),
        "{row}"
    );
    assert_eq!(
        (s(&row["loop"]["state"]), s(&row["loop"]["would"]), s(&row["loop"]["sound"])),
        ("off", "off", "synth:hum?freq=100&gain=0.5&harmonics=0.6&seed=1"),
        "{row}"
    );
    call(app, "entity.patch", json!({"entity": gear, "component": "effect.Stream", "pointer": "/on", "value": true}));
    // The drive follows the gear: at rest level 0, at 5 rad/s half way, beyond 10 rad/s 1.
    for (angvel, level, pitch, volume) in
        [(0.0f32, 0.0f32, 0.5f32, 0.024f32), (5.0, 0.5, 1.25, 0.06), (-5.0, 0.5, 1.25, 0.06), (40.0, 1.0, 2.0, 0.096)]
    {
        call(app, "entity.set", json!({"entity": gear, "components": {"physics.Velocity": {"linvel": [0.0, 0.0], "angvel": angvel}}}));
        let row = stream_of(app, gear);
        assert!((f(&row["drive"]["level"]) - level).abs() < 1e-6 && row["drive"].get("fault").is_none(), "{row}");
        assert!(
            (f(&row["loop"]["pitch"]) - pitch).abs() < 1e-6 && (f(&row["loop"]["volume"]) - volume).abs() < 1e-6,
            "at {angvel} rad/s: {row}"
        );
        // Paused: no loop is held, and the row says that it would be.
        assert_eq!((s(&row["loop"]["state"]), s(&row["loop"]["would"])), ("paused", "held"), "{row}");
    }
    // A drive that finds no number reads as 0 and says why.
    for (component, pointer, why) in [
        ("no.Such", "/x", "no component is called 'no.Such'"),
        ("render.Camera", "/zoom", "the entity has no render.Camera"),
        ("physics.Velocity", "/nowhere", "nothing is at '/nowhere' in physics.Velocity"),
        ("physics.Velocity", "/linvel", "'/linvel' in physics.Velocity is not a number"),
        ("physics.Velocity", "", "'' in physics.Velocity is not a number"),
    ] {
        call(
            app,
            "entity.patch",
            json!({"entity": gear, "component": "effect.Stream", "pointer": "/drive", "value": {"component": component, "pointer": pointer, "pitch": [0.5, 2.0]}}),
        );
        let row = stream_of(app, gear);
        assert_eq!((f(&row["drive"]["level"]), s(&row["drive"]["fault"]), f(&row["loop"]["pitch"])), (0.0, why, 0.5), "{row}");
    }
    // The list: every stream by entity, how many are on, what is held.
    let welder = streamer(app, "welder", [0.1, 0.05], json!({"effect": "arc", "on": true, "rate": 60.0, "strength": 0.0}));
    let far = streamer(app, "far", [100.0, 0.05], json!({"effect": "arc", "on": true}));
    let unknown = streamer(app, "unknown", [0.0, 0.05], json!({"effect": "nobody_has_it", "on": true}));
    let all = streams(app);
    // These four and the workshop torch's arc, off (stage 7).
    let torch = app.world.find_by_name("torch")[0];
    assert_eq!(
        (u(&all["total"]), u(&all["on"]), u(&all["held"]), &all["paused"], s(&all["audio"]), u(&all["max_held"]), u(&all["max_driven"])),
        (5, 4, 0, &json!(true), "on", 16, 32),
        "{all}"
    );
    let rows = all["streams"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| ent(&r["entity"])).collect::<Vec<_>>(), {
        let mut v = vec![gear, welder, far, unknown, torch];
        v.sort();
        v
    });
    assert_eq!(s(&stream_of(app, welder)["loop"]["would"]), "silent", "a strength of 0");
    assert_eq!(s(&stream_of(app, far)["loop"]["would"]), "out_of_earshot");
    let row = stream_of(app, unknown);
    assert_eq!((&row["known"], row.get("loop")), (&json!(false), None), "{row}");
    assert_eq!(call(app, "effect.streams", json!({"limit": 2}))["streams"].as_array().unwrap().len(), 2);
    // What is asked wrongly is refused with a hint.
    for p in [json!({"entity": e.app.world.find_by_name("bench")[0]}), json!({"limit": 0}), json!({"limit": 5000}), json!({"extra": 1})] {
        let err = e.app.call("effect.streams", p.clone()).unwrap_err();
        assert!([codes::INVALID_PARAMS, codes::NOT_FOUND].contains(&err.code), "{p}: {err}");
        assert!(err.data.get("hint").is_some() || err.data.get("params_schema").is_some(), "{p}: {err}");
    }
    let app = &mut e.app;
    // The table: the loop and the threshold are shown.
    let info = call(app, "effect.info", json!({"name": "arc"}));
    assert_eq!(
        (s(&info["loop"]["ref"]), f(&info["loop"]["volume"]), f(&info["loop"]["fade_in"]), s(&info["loop"]["bus"])),
        ("synth:arc?crackle=0.4&freq=100&gain=0.7&hiss=0.6&seed=1", 0.16, 0.03, "sfx"),
        "{info}"
    );
    assert_eq!(f(&call(app, "effect.info", json!({"name": "impact_metal"}))["particles"][0]["from"]), 0.3);
    let list = call(app, "effect.list", json!({}));
    let row = list["effects"].as_array().unwrap().iter().find(|r| r["name"] == "motor_hum").unwrap();
    assert_eq!(
        (s(&row["loop"]), u(&row["particles"]), u(&row["variants"])),
        ("synth:hum?freq=100&gain=0.5&harmonics=0.6&seed=1", 0, 0),
        "{row}"
    );
    // A loop can be defined; one that is no sound is refused.
    call(app, "effect.define", json!({"name": "buzz", "loop": {"ref": "synth:hum?freq=50", "volume": 0.3}}));
    assert_eq!(
        s(&call(app, "effect.info", json!({"name": "buzz"}))["loop"]["ref"]),
        "synth:hum?freq=50&gain=0.5&harmonics=0.5&seed=1",
        "read back as its canonical key"
    );
    let err = app.call("effect.define", json!({"name": "buzz", "loop": {"ref": "synth:nope"}})).unwrap_err();
    assert!(err.code == codes::INVALID_PARAMS && err.to_string().contains("loop"), "{err}");
    // A burst ignores the loop of its effect.
    call(app, "effect.emit", json!({"effect": "buzz", "pos": [0.0, 0.1]}));
    frame(&mut e);
    assert_eq!(recent(&mut e.app).last().unwrap()["outcome"], "silent");
}

// ------------------------------------------------------------------------------------ hostile input

/// Every field of `effect.Stream`, fed numbers and types that are none of its own, by every
/// door: `entity.spawn`, `entity.set`, `entity.patch`. Each is either refused with a
/// structured error that has a hint or a schema and changes nothing, or taken, and then the
/// world steps on, the streams are listed and the snapshot is exact.
#[test]
fn hostile_streams_by_every_door() {
    let mut e = engine(None);
    step(&mut e.app, 60);
    let app = &mut e.app;
    let target = streamer(
        app,
        "target",
        [0.0, 0.1],
        json!({"effect": "arc", "on": true, "rate": 30.0, "drive": {"component": "core.Transform2D", "pointer": "/rot"}}),
    );
    let base = app.snapshot().unwrap();
    let long = "p".repeat(100_000);
    let values = vec![
        json!(-1.0),
        json!(0),
        json!(-0.0),
        json!(0.5),
        json!(1.0e-40),
        json!(61.0),
        json!(1.0e38),
        json!(3.5e38),
        json!(1.0e308),
        json!(-1.0e308),
        json!(u64::MAX),
        json!(i64::MIN),
        json!("1"),
        json!(""),
        json!("NaN"),
        json!("arc"),
        json!("/rot"),
        json!(true),
        json!([1.0]),
        json!([1.0, 2.0]),
        json!([1.0e38, -1.0e38]),
        json!([0.0, 0.0]),
        json!(["a", "b"]),
        json!([1.0, 2.0, 3.0]),
        json!({"x": 1}),
        json!({"component": "physics.Velocity", "pointer": "/angvel"}),
        json!({"component": "no.Such", "pointer": "/nothing/here/at/all"}),
        json!({"component": "physics.Velocity", "pointer": "angvel"}),
        json!({"component": "physics.Velocity", "pointer": format!("/{long}")}),
        json!({"component": long.clone(), "pointer": "/x"}),
        json!({"component": "physics.Velocity", "pointer": "/angvel", "scale": 1.0e38}),
        json!({"component": "physics.Velocity", "pointer": "/angvel", "pitch": [0.0, 1.0]}),
        json!({"component": "physics.Velocity", "pointer": "/angvel", "volume": [1.0, 5.0]}),
        json!({"component": "physics.Velocity", "pointer": "/angvel", "more": 1}),
        Value::Null,
        json!(long),
    ];
    let fields = ["effect", "on", "strength", "pitch", "rate", "offset", "dir", "drive", "unknown_field"];
    let (mut refused, mut taken) = (0, 0);
    let mut doors: Vec<(String, &str, Value)> = Vec::new();
    for v in &values {
        for field in fields {
            let mut st = json!({"effect": "arc", "on": true, "rate": 30.0});
            st[field] = v.clone();
            doors.push((
                format!("entity.set {field}"),
                "entity.set",
                json!({"entity": target, "components": {"effect.Stream": st.clone()}}),
            ));
            doors.push((
                format!("entity.patch {field}"),
                "entity.patch",
                json!({"entity": target, "component": "effect.Stream", "pointer": format!("/{field}"), "value": v.clone()}),
            ));
            doors.push((
                format!("entity.spawn {field}"),
                "entity.spawn",
                json!({"components": {"core.Transform2D": {"pos": [0.2, 0.2]}, "effect.Stream": st}}),
            ));
        }
        for field in ["component", "pointer", "scale", "pitch", "volume"] {
            doors.push((
                format!("entity.patch drive/{field}"),
                "entity.patch",
                json!({"entity": target, "component": "effect.Stream", "pointer": format!("/drive/{field}"), "value": v.clone()}),
            ));
        }
        doors.push(("entity.set whole".into(), "entity.set", json!({"entity": target, "components": {"effect.Stream": v.clone()}})));
        doors.push(("effect.streams entity".into(), "effect.streams", json!({"entity": v.clone()})));
        doors.push(("effect.streams limit".into(), "effect.streams", json!({"limit": v.clone()})));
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
                assert_eq!(app.state_hash_hex(), before, "{what} {}: refused, but the state changed", brief(&params));
            }
            Ok(_) => {
                taken += 1;
                step(app, 3);
                let rows = streams(app);
                for row in rows["streams"].as_array().unwrap() {
                    for key in ["strength", "pitch", "rate"] {
                        assert!(row[key].as_f64().is_some_and(f64::is_finite), "{what} {}: {row}", brief(&params));
                    }
                }
                let image = app.snapshot().unwrap();
                let hash = app.state_hash_hex();
                app.restore(&image).unwrap();
                assert_eq!(app.state_hash_hex(), hash, "{what} {}: the snapshot is not exact", brief(&params));
            }
        }
        assert_eq!(app.last_panic, None, "{what} {}", brief(&params));
    }
    eprintln!("HOSTILE streams: {refused} refused, {taken} taken");
    assert!(refused > 300 && taken > 60, "{refused} refused, {taken} taken");
    // A frame with what was taken last: the loops are held, nothing breaks.
    frame(&mut e);
    assert_eq!(e.app.last_panic, None);
}

/// A stream in a scene file and in a kind file: one that is right is loaded (and, being on
/// when the scene comes, is not seen to turn on); one with a field that is wrong makes the
/// scene load fail with a structured error and leaves the kind out with a reason, without a
/// panic, and nothing of it reaches the world.
#[test]
fn hostile_streams_in_scene_and_kind_files() {
    let root = tmp("files");
    let scene = |stream: Value| {
        json!({"entities": [{"name": "lamp", "components": {"core.Transform2D": {"pos": [0.0, 0.1]}, "effect.Stream": stream}}]})
            .to_string()
    };
    let marble: Value =
        serde_json::from_str(&std::fs::read_to_string(packages().join("core/prefabs/kinds/marble.prefab.json")).unwrap()).unwrap();
    let kind = |stream: Value| {
        let mut k = marble.clone();
        k["doc"] = json!("A marble that burns");
        k["components"]["effect.Stream"] = stream;
        k.to_string()
    };
    let long = "p".repeat(100_000);
    let bad: Vec<(&str, Value)> = vec![
        ("rate", json!({"effect": "arc", "rate": 1.0e38})),
        ("strength", json!({"effect": "arc", "strength": -1.0})),
        ("pitch", json!({"effect": "arc", "pitch": 0.0})),
        ("type", json!({"effect": 5})),
        ("missing", json!({"on": true})),
        ("unknown", json!({"effect": "arc", "colour": "red"})),
        ("offset", json!({"effect": "arc", "offset": [1.0e38, 0.0]})),
        ("pointer", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": long}})),
        ("component", json!({"effect": "arc", "drive": {"component": "", "pointer": "/x"}})),
        ("ends", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "/angvel", "volume": [0.0, 1.0e38]}})),
    ];
    let mut files: Vec<(String, String)> = vec![
        (
            "scenes/good.scene.json".into(),
            scene(json!({"effect": "arc", "on": true, "rate": 60.0, "drive": {"component": "no.Such", "pointer": "/x"}})),
        ),
        ("prefabs/kinds/burning.prefab.json".into(), kind(json!({"effect": "arc", "on": true, "rate": 30.0}))),
    ];
    for (name, stream) in &bad {
        files.push((format!("scenes/bad_{name}.scene.json"), scene(stream.clone())));
        files.push((format!("prefabs/kinds/bad_{name}.prefab.json"), kind(stream.clone())));
    }
    let files: Vec<(&str, String)> = files.iter().map(|(n, t)| (n.as_str(), t.clone())).collect();
    package(&root, "junk", &files);
    let mut e = engine_from(&[packages(), root], None);
    let app = &mut e.app;
    step(app, 30);
    // Kinds: the good one is in the catalog and spawns with its stream; the bad ones are left out.
    let catalog = call(app, "build.catalog", json!({}));
    let skipped: Vec<(String, String)> = catalog["skipped"]
        .as_array()
        .map(|a| a.iter().map(|x| (s(&x["file"]).to_string(), s(&x["reason"]).to_string())).collect())
        .unwrap_or_default();
    for (name, _) in &bad {
        let reason = skipped.iter().find(|(f, _)| f.ends_with(&format!("/bad_{name}.prefab.json"))).map(|(_, r)| r.as_str());
        assert!(reason.is_some_and(|r| r.contains("effect.Stream") && r.len() < 2000), "bad_{name}: {reason:?}");
        let err = app.call("build.spawn", json!({"kind": format!("bad_{name}"), "pos": [0.0, 0.2], "layer": 1})).unwrap_err();
        assert!(err.data.get("hint").is_some() || err.data.get("similar").is_some(), "{err}");
    }
    assert!(!skipped.iter().any(|(f, _)| f.ends_with("/burning.prefab.json")), "{skipped:?}");
    let burning = spawn(app, "burning", [0.1, 0.2], 1);
    assert_eq!(stream_of(app, burning)["rate"], 30.0);
    step(app, 10);
    assert_eq!(stream_of(app, burning)["emissions"], 5);
    // Scenes: a bad one fails as a whole and changes nothing.
    for (name, _) in &bad {
        let before = app.state_hash_hex();
        let err = app.call("scene.load", json!({"path": format!("junk:/scenes/bad_{name}.scene.json"), "clear": true})).unwrap_err();
        assert!(
            err.to_string().len() < 3000 && err.to_string().contains("effect.Stream"),
            "bad_{name}: {}",
            brief(&json!(err.to_string()))
        );
        assert!(err.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "bad_{name}: no hint: {}", brief(&err.data));
        assert_eq!(app.state_hash_hex(), before, "bad_{name}: a scene that failed changed the world");
        assert_eq!(app.last_panic, None);
    }
    // The good one: its stream is on when the world comes, so nobody saw it turn on.
    let started = u(&stats(app)["streams"]["started"]);
    call(app, "scene.load", json!({"path": "junk:/scenes/good.scene.json", "clear": true}));
    step(app, 5);
    let st = stats(app);
    assert_eq!((u(&st["streams"]["started"]), u(&st["streams"]["streams"]), u(&st["streams"]["on"])), (started, 1, 1), "{st}");
    let lamp = app.world.find_by_name("lamp")[0];
    assert_eq!(stream_of(app, lamp)["emissions"], 5);
    assert!(recent(app).iter().all(|b| b["source"] != "stream_start"));
    frame(&mut e);
    assert_eq!(e.app.last_panic, None);
}

/// The new fields of the table, hostile: a table file with one of them is left out whole, with
/// one warning that names the file and the field; `effect.define` refuses the same with a hint.
#[test]
fn hostile_table_fields_leave_the_file_out() {
    let long = "s".repeat(100_000);
    let particles = |p: Value| json!({"particles": [p]});
    let looped = |l: Value| json!({"loop": l});
    let bad: Vec<(&str, Value)> = vec![
        ("from_neg", particles(json!({"from": -0.1}))),
        ("from_big", particles(json!({"from": 1.5}))),
        ("from_huge", particles(json!({"from": 1.0e38}))),
        ("from_type", particles(json!({"from": "0.5"}))),
        ("surface", particles(json!({"surface": "bounce"}))),
        ("surface_type", particles(json!({"surface": 1}))),
        ("loop_type", looped(json!("synth:arc"))),
        ("loop_none", looped(json!({}))),
        ("loop_two", looped(json!({"ref": ["synth:arc", "synth:hum"]}))),
        ("loop_kind", looped(json!({"ref": "synth:nope"}))),
        ("loop_long", looped(json!({"ref": long}))),
        ("loop_volume", looped(json!({"ref": "synth:arc", "volume": 1.0e38}))),
        ("loop_pitch", looped(json!({"ref": "synth:arc", "pitch": 0.0}))),
        ("loop_fade", looped(json!({"ref": "synth:arc", "fade_in": -1.0}))),
        ("loop_fade_out", looped(json!({"ref": "synth:arc", "fade_out": 11.0}))),
        ("loop_bus", looped(json!({"ref": "synth:arc", "bus": "loud"}))),
        ("loop_more", looped(json!({"ref": "synth:arc", "gain": 1.0}))),
    ];
    let mut roots = vec![packages()];
    let root = tmp("tables");
    for (name, def) in &bad {
        package(&root, &format!("bad_{name}"), &[("tables/effects.json", json!({"effects": {format!("fx_{name}"): def}}).to_string())]);
    }
    package(&root, "fine", &[("tables/effects.json", json!({"effects": {"fx_fine": {"particles": [{"from": 0.5, "surface": "slide"}], "loop": {"ref": "synth:hum?freq=50", "fade_out": 10.0}}}}).to_string())]);
    roots.push(root);
    let mut e = engine_from(&roots, Some("none"));
    let app = &mut e.app;
    let list = call(app, "effect.list", json!({}));
    let names: Vec<&str> = list["effects"].as_array().unwrap().iter().map(|r| s(&r["name"])).collect();
    assert!(
        names.contains(&"fx_fine") && names.contains(&"arc") && !names.iter().any(|n| n.starts_with("fx_") && *n != "fx_fine"),
        "{names:?}"
    );
    let skipped = list["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), bad.len(), "{skipped:?}");
    for (name, def) in &bad {
        let file = format!("bad_{name}:/tables/effects.json");
        let reason =
            skipped.iter().find(|x| x["file"] == file.as_str()).map(|x| s(&x["reason"])).unwrap_or_else(|| panic!("{file} is not listed"));
        assert!(!reason.is_empty() && reason.len() < 1000, "{name}: {}", brief(&json!(reason)));
        // The same through effect.define: refused, with a hint or the schema.
        let mut p = def.clone();
        p["name"] = json!("probe");
        let err = app.call("effect.define", p).unwrap_err();
        assert_eq!(err.code, codes::INVALID_PARAMS, "{name}: {err}");
        assert!(err.data.get("hint").is_some() || err.data.get("params_schema").is_some(), "{name}: {}", brief(&err.data));
    }
    let info = call(app, "effect.info", json!({"name": "fx_fine"}));
    assert_eq!(
        (s(&info["loop"]["ref"]), f(&info["loop"]["fade_out"]), s(&info["particles"][0]["surface"])),
        ("synth:hum?freq=50&gain=0.5&harmonics=0.5&seed=1", 10.0, "slide"),
        "{info}"
    );
    assert_eq!(app.last_panic, None);
}
