//! The bounds of what the effect plugin shows and plays (docs/systems/effect.md), with the
//! unlit sprites of gv_render and the held loops of gv_audio under it: presentation is never
//! state (one session watched in eight ways, over three effects tables), snapshots at awkward
//! moments, a new world, floods (records, sprites, voices, keys and the heap stay within
//! their bounds and leave nothing), hostile input (refused with a hint, and no number that is
//! none reaches a frame) and the cost of a drive.
//!
//! ```text
//! cargo test -p gravivarg --test effect_bounds
//! cargo wtest -p gravivarg --test effect_bounds
//! ```
use gravivarg::effect::{Stream, particles};
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_render::{Sprite, SpriteBlend, SpriteShape};
use std::path::{Path, PathBuf};

mod oracle;

const DT: f64 = 1.0 / 60.0;
/// The length of a tick as the world has it (an f32): a frame of exactly this runs one tick.
const TICK: f64 = (1.0f32 / 60.0) as f64;

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_effect_bounds").join(target).join(name);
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

/// A copy of the shipped packages whose effects table is `table`.
fn core_with(name: &str, table: String) -> PathBuf {
    let root = tmp(name);
    copy_dir(&packages(), &root);
    write(&root.join("core/tables/effects.json"), &table);
    root
}

fn shipped_table() -> Value {
    serde_json::from_str(&std::fs::read_to_string(packages().join("core/tables/effects.json")).unwrap()).unwrap()
}

/// The shipped table with the particle recipes of every effect replaced by eight of the
/// largest the table allows (every other row with no drag: those fly a kilometre).
fn largest_table() -> String {
    let mut t = shipped_table();
    let row = |drag: f32| {
        json!({"count": 256, "from": 0.0, "life": 10.0, "speed": 100.0, "spread": std::f32::consts::TAU, "gravity": 10.0, "drag": drag,
               "size": [1.0, 1.0], "color": [[16.0, 16.0, 16.0, 1.0], [16.0, 16.0, 16.0, 1.0]], "blend": "add", "shape": "spark", "stretch": 100.0})
    };
    let rows: Vec<Value> = (0..8).map(|i| row(if i % 2 == 0 { 0.0 } else { 100.0 })).collect();
    for (_, def) in t["effects"].as_object_mut().unwrap().iter_mut() {
        def["particles"] = json!(rows);
    }
    t.to_string()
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

fn empty() -> Engine {
    engine_from(&[packages()], Some("none"))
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

/// Frames of the running game: one tick each.
fn run(e: &mut Engine, frames: u64) {
    for _ in 0..frames {
        assert_eq!(e.frame(TICK), Step::Continue);
    }
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a count: {v}"))
}

fn stats(app: &mut App) -> Value {
    call(app, "effect.stats", json!({}))
}

fn recent(app: &mut App) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256}))["bursts"].as_array().unwrap().clone()
}

fn audio(app: &mut App) -> Value {
    call(app, "audio.status", json!({}))
}

/// Mix `seconds` of what the mixer holds (the voices move on, as with a device).
fn mix(app: &mut App, seconds: f64) -> Value {
    call(app, "audio.render_offline", json!({"seconds": seconds}))
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

/// A thing that only has a place, a depth layer and a stream.
fn streamer(app: &mut App, name: &str, at: [f32; 2], stream: Value) -> Entity {
    let c = json!({"core.Transform2D": {"pos": at, "rot": 0.0}, "physics.DepthLayer": {"index": 1}, "effect.Stream": stream});
    ent(&call(app, "entity.spawn", json!({"name": name, "components": c}))["entity"])
}

fn script_state(app: &mut App, e: Entity) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"]["script.Script"].clone()
}

/// Counts what each thread holds on the heap (what it allocated less what it freed), so a test
/// can say what its own session grew by while the other tests of this binary run beside it.
/// (The resident size of the process cannot say that: it is everybody's.) What one thread
/// allocates and another frees is counted against the one that frees it: natively the bytes
/// of a file are read by a worker of gv_assets and freed by the engine, and the oldest lines
/// of the process's log ring are freed by whoever logs the next one. A test that loads files
/// or logs in its window is counted less than it holds by that much.
struct Counting;

thread_local! {
    static HELD: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

fn count(bytes: isize) {
    let _ = HELD.try_with(|h| h.set(h.get() + bytes));
}

// SAFETY: every call goes to the system allocator unchanged; the count is beside it.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc(l) };
        if !p.is_null() {
            count(l.size() as isize);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc_zeroed(l) };
        if !p.is_null() {
            count(l.size() as isize);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(p, l) };
        count(-(l.size() as isize));
    }

    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, size: usize) -> *mut u8 {
        let q = unsafe { std::alloc::System.realloc(p, l, size) };
        if !q.is_null() {
            count(size as isize - l.size() as isize);
        }
        q
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// What this thread holds on the heap, MiB.
fn held_mib() -> f64 {
    HELD.with(|h| h.get()) as f64 / (1024.0 * 1024.0)
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Every bit of a sprite list, in its order.
fn sprite_digest(sprites: &[Sprite]) -> u64 {
    let mut bytes = Vec::new();
    for s in sprites {
        let a = s.axis.unwrap_or([0.0, 0.0]);
        for v in s.pos.iter().chain([s.half_length, s.half_width, a[0], a[1]].iter()).chain(s.color.iter()) {
            bytes.extend(v.to_bits().to_le_bytes());
        }
        bytes.extend(format!("{:?}{:?}{}{}", s.shape, s.blend, s.layer, s.axis.is_some()).bytes());
    }
    fnv(&bytes)
}

fn all_finite(sprites: &[gv_render::SpriteInstance]) -> bool {
    sprites.iter().all(|s| {
        s.pos.iter().chain(s.color.iter()).chain(s.axis.iter()).chain([s.half_length, s.half_width, s.shape].iter()).all(|v| v.is_finite())
    })
}

/// How many sprites the streams of the world hold now: for every `effect.Stream` that is on,
/// the held recipes of its effect.
fn held_by_streams(app: &mut App) -> usize {
    let rows = call(app, "world.query", json!({"with": ["effect.Stream"], "include": ["effect.Stream"], "limit": 100_000}));
    let mut held = 0;
    for row in rows["entities"].as_array().unwrap() {
        let stream = &row["components"]["effect.Stream"];
        if stream["on"] != true {
            continue;
        }
        if let Ok(info) = app.call("effect.info", json!({"name": stream["effect"]})) {
            held += info["particles"].as_array().map_or(0, |all| all.iter().filter(|p| p["held"] == true).count());
        }
    }
    held
}

/// (how many sprites the last extracted frame holds, whether all their numbers are finite)
fn frame_sprites(e: &Engine) -> (usize, bool) {
    e.app.world.runtime::<gv_render::RenderFrame>().map_or((0, true), |f| (f.sprites.len(), all_finite(&f.sprites)))
}

// ------------------------------------------------------------------------------------ thinning

/// More particles alive than a frame draws (4 096): a flood is thinned to the budget, not to
/// nothing. The rows with the most particles give way first and a row keeps at least what
/// its share rounds down to, so rows of one particle each (the smoke of the shipped `arc`,
/// the flash of `destroy_glass`) are still there. Here both halves of the pool are full of
/// such rows: 8 192 particles are alive and the frame draws 4 096 of them. (A share that was
/// an integer division for every row drew none of them.)
#[test]
fn a_flood_of_small_rows_still_draws_the_budget() {
    let mut e = empty();
    let one = json!({"count": 1, "life": 10.0, "speed": 0.1, "gravity": 0.0});
    call(&mut e.app, "effect.define", json!({"name": "ones", "particles": [one, one, one, one, one, one, one, one]}));
    // The half of the direct bursts: 512 records of 8 rows of one particle.
    for i in 0..512 {
        call(&mut e.app, "effect.emit", json!({"effect": "ones", "pos": [0.001 * i as f32, 0.1]}));
        if i % 64 == 63 {
            // a frame decides the 64 that wait (no more than 64 direct bursts wait at a time)
            frame(&mut e);
        }
    }
    let alive: u32 = particles::live(&e.app).iter().map(|l| l.made).sum();
    let drawn = particles::sprites(&e.app).len();
    assert_eq!((alive, drawn), (4096, 4096), "at the budget everything is drawn");
    // The streams' half: 16 streams at 60 a second for 32 ticks.
    for i in 0..16 {
        streamer(&mut e.app, "s", [0.01 * i as f32, 0.3], json!({"effect": "ones", "on": true, "rate": 60.0}));
    }
    step(&mut e.app, 33);
    let live = particles::live(&e.app);
    let alive: u32 = live.iter().map(|l| l.made).sum();
    let drawn = particles::sprites(&e.app).len();
    assert_eq!((live.len(), alive), (1024, 8192), "both halves of the pool are full of live particles");
    assert!(
        drawn >= 4096 * 9 / 10,
        "{alive} particles are alive and the frame draws {drawn} of its 4096: a flood is thinned to the budget, not to nothing"
    );
}

/// The same with the shipped table alone: eight welders' arcs burn, each with its glow and
/// its smoke, and a heap of glass breaks next to them. With more than 4 096 particles alive
/// every arc still has its glow (what a stream holds comes out of the budget first) and its
/// smoke, and the frame draws its budget less the particles whose own life is over: a row
/// draws the same ones of its particles as long as they live, so nothing pops in when
/// another dies (here 4 017 of 4 096, with 3 240 left out).
#[test]
fn the_glow_of_the_arcs_survives_a_flood() {
    let mut e = empty();
    gv_render::set_renderer_active(&mut e.app, "test");
    for i in 0..8 {
        streamer(&mut e.app, "arc", [0.02 * i as f32, 0.0], json!({"effect": "arc", "on": true, "rate": 60.0}));
    }
    step(&mut e.app, 100);
    // (all the sprites, the additive puffs of the glows, the grey puffs of the arcs' smoke)
    let glows = |e: &Engine| {
        let s = particles::sprites(&e.app);
        let puffs = |blend: SpriteBlend| s.iter().filter(move |s| s.blend == blend && s.shape == SpriteShape::Puff && s.pos[1] < 0.09);
        (s.len(), puffs(SpriteBlend::Add).count(), puffs(SpriteBlend::Alpha).filter(|s| s.color[2] < 0.9).count())
    };
    let (before, glow_before, smoke_before) = glows(&e);
    assert!(
        glow_before == 16 && smoke_before >= 8 && before < 4096,
        "eight arcs alone: {before} sprites, {glow_before} additive puffs, {smoke_before} of smoke"
    );
    for i in 0..160 {
        call(&mut e.app, "effect.emit", json!({"effect": "destroy_glass", "pos": [0.001 * i as f32, 0.1]}));
        if i % 64 == 63 {
            frame(&mut e);
        }
    }
    step(&mut e.app, 1);
    let made: u32 = particles::live(&e.app).iter().map(|l| l.made).sum();
    let (drawn, glow, smoke) = glows(&e);
    eprintln!(
        "FLOOD {made} made by the live records, {drawn} drawn, additive puffs {glow_before} -> {glow}, puffs of smoke {smoke_before} -> {smoke}"
    );
    assert_eq!(glow, glow_before, "with the glass in the air every arc has its glow ({drawn} sprites drawn)");
    assert!(smoke >= 8, "and smoke: {smoke} puffs ({smoke_before} before)");
    frame(&mut e);
    let p = stats(&mut e.app)["particles"].clone();
    assert_eq!((u(&p["drawn"]), u(&p["held"])), (drawn as u64, 24), "what the frame drew, what the streams hold in it: {p}");
    assert!((4096 * 9 / 10..=4096).contains(&drawn), "the frame draws {drawn} of its 4096 with more than that alive");
    assert!(u(&p["thinned"]) > 2000, "and many more than that are alive: {p}");
}

// ------------------------------------------------------------------------ render.draw in a tick

/// A script that draws `vars.n` sprites in every tick for the next frame only, as a marker of
/// its own would; with `vars.keep` it keeps what the call said (the whole reply, or the error).
const DRAWER: &str = r#"
function on_tick(self, dt)
	local v = self.vars
	local list = {}
	for i = 1, v.n do
		list[i] = { pos = { 0.001 * i, 0.1, 0.01 }, half_length = 0.002, shape = "puff", blend = "add", color = { 1, 0.5, 0.1, 1 } }
	end
	if v.keep then
		local r, err = gv.try_call("render.draw", { sprites = list, seconds = 0 })
		v.reply = r or tostring(err)
	else
		gv.call("render.draw", { sprites = list, seconds = 0 })
	end
	v.ticks = (v.ticks or 0) + 1
end
"#;

/// The world after 200 ticks of a script that draws: (state hash, the script's state).
fn drawn_for_200_ticks(root: &Path, vars: Value, frames: bool) -> (String, Value) {
    let mut e = engine_from(&[packages(), root.to_path_buf()], Some("none"));
    let c = json!({"script.Script": {"src": "rev:/scripts/drawer.lua", "vars": vars}});
    let a = ent(&call(&mut e.app, "entity.spawn", json!({"name": "drawer", "components": c}))["entity"]);
    if frames {
        for _ in 0..200 {
            step(&mut e.app, 1);
            frame(&mut e);
        }
    } else {
        step(&mut e.app, 200);
    }
    let sc = script_state(&mut e.app, a);
    (e.app.state_hash_hex(), sc)
}

/// `render.draw` is what a script draws its own sprites with (scriptable, "output the
/// simulation never reads back", docs/systems/scripting.md), and `seconds: 0` means the next
/// frame only. Drawn inside a tick, such items are shown until the next tick and the call is
/// never refused for what is live, so the script runs the same with a frame after every tick
/// and with none (`sim.step {ticks: 200}`, a fast-forward, a replay, a slow display). (The
/// items expired only when a frame was extracted: without frames they piled up, the call
/// failed at 16 384 sprites and the script was switched off with the error in its component.)
#[test]
fn a_script_that_draws_sprites_lives_with_and_without_frames() {
    let root = tmp("drawer");
    package(&root, "rev", &[("scripts/drawer.lua", DRAWER.into())]);
    let vars = json!({"n": 100, "keep": false});
    let (with_frames, a) = drawn_for_200_ticks(&root, vars.clone(), true);
    let (without, b) = drawn_for_200_ticks(&root, vars, false);
    assert_eq!((a["enabled"].clone(), a["vars"]["ticks"].clone()), (json!(true), json!(200)), "{a}");
    assert_eq!(
        (b["enabled"].clone(), b["vars"]["ticks"].clone(), b["error"].clone()),
        (json!(true), json!(200), json!(null)),
        "200 ticks in one sim.step: the script that draws 100 sprites a tick for one frame each"
    );
    assert_eq!(with_frames, without, "the state after 200 ticks, with a frame after each and without");
}

/// The reply of `render.draw` to a script says nothing about frames: inside a tick it has
/// what the call drew and the limits, and no totals of what is live (those are 1 when a frame
/// ran since the last tick and the number of ticks since the last frame otherwise; a script
/// that keeps a reply, as it may keep any, would have another state with frames than without).
#[test]
fn the_reply_of_render_draw_to_a_script_is_the_same_with_and_without_frames() {
    let root = tmp("drawer_reply");
    package(&root, "rev", &[("scripts/drawer.lua", DRAWER.into())]);
    let vars = json!({"n": 1, "keep": true});
    let (with_frames, a) = drawn_for_200_ticks(&root, vars.clone(), true);
    let (without, b) = drawn_for_200_ticks(&root, vars, false);
    let told = json!({
        "lines": 0, "texts": 0, "sprites": 1,
        "max_lines": gv_render::settings::MAX_DEBUG_LINES,
        "max_texts": gv_render::settings::MAX_DEBUG_TEXTS,
        "max_sprites": gv_render::sprite::MAX_DEBUG_SPRITES,
    });
    assert_eq!(a["vars"]["reply"], told, "what the call told the script in tick 200: {a}");
    assert_eq!(b["vars"]["reply"], told, "and without frames: {b}");
    assert_eq!(with_frames, without);
}

// ------------------------------------------------------------------------------------ the session

/// In every tick: the calls of `vars.calls` whose `at` is this tick ({at, m, p}) through
/// `gv.try_call` (whether each went through is kept, which is state); with `vars.spark`, a
/// sprite of its own and a burst in every third tick (the replies are not kept); at tick
/// `vars.hostile`, sprites and bursts with numbers JSON cannot carry and a megabyte of text.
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
	if v.spark and t % 3 == 0 then
		gv.try_call("render.draw", { sprites = { { pos = { 0.1, 0.1, 0.02 }, half_length = 0.004, shape = "spark", blend = "add", axis = { 0, 1 }, color = { 4, 2, 0.5, 1 } } }, seconds = 0 })
		gv.try_call("effect.emit", { effect = "impact_metal", pos = { 0.05, 0.12 }, strength = 0.9, dir = { 0, 1 } })
	end
	if v.hostile == t then
		local nan, inf = 0/0, math.huge
		local out = {}
		local function say(r, err)
			table.insert(out, err and (tostring(err.code) .. ": " .. string.sub(err.message, 1, 100)) or "ok")
		end
		for i, sp in ipairs({
			{ pos = { nan, 0, 0 }, half_length = 0.01 },
			{ pos = { 0, inf, 0 }, half_length = 0.01 },
			{ pos = { 0, 0, 0 }, half_length = nan },
			{ pos = { 0, 0, 0 }, half_length = inf },
			{ pos = { 0, 0, 0 }, half_length = 0.01, half_width = -1 },
			{ pos = { 0, 0, 0 }, half_length = 0.01, axis = { nan, 1 } },
			{ pos = { 0, 0, 0 }, half_length = 0.01, color = { 1, 1, nan, 1 } },
			{ pos = { 0, 0, 0 }, half_length = 0.01, color = { 1, 1, 1, inf } },
			{ pos = { 0, 0, 0 }, half_length = 0.01, layer = nan },
			{ pos = { 0, 0, 0 }, half_length = 0.01, layer = 1e9 },
			{ pos = { 0, 0, 0 }, half_length = 0.01, shape = string.rep("s", 1000000) },
			{ pos = { 1e38, 0, 0 }, half_length = 0.01 },
			{ pos = { 0, 0, 0 }, half_length = 1e38 },
			{ pos = { 0, 0, 0 }, half_length = -0.01 },
		}) do
			say(gv.try_call("render.draw", { sprites = { sp }, seconds = 0 }))
		end
		for i, p in ipairs({
			{ effect = "arc", pos = { nan, 0 } },
			{ effect = "arc", pos = { 0, 0 }, strength = inf },
			{ effect = "arc", pos = { 0, 0 }, dir = { nan, inf } },
			{ effect = "arc", pos = { 0, 0 }, pitch = 0 },
			{ effect = "arc", pos = { 0, 0 }, layer = 1e30 },
			{ effect = string.rep("e", 1000000), pos = { 0, 0 } },
		}) do
			say(gv.try_call("effect.emit", p))
		end
		say(gv.try_call("effect.define", { name = "mine", particles = { { count = 1 } } }))
		say(gv.try_call("effect.stats", {}))
		v.out = out
	end
end
"#;

/// How a session is watched.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Watch {
    /// A frame after every tick.
    Frames,
    /// No frame at all.
    NoFrames,
    /// Three frames after every tick.
    Thrice,
    /// A frame after every seventh tick.
    Seventh,
    /// A frame after every tick, with a renderer: the particles are computed and fed.
    Drawn,
    /// A frame after every tick, without an audio runtime.
    Deaf,
    /// The simulation runs: every frame runs one tick, as in the game, and holds the loops.
    Running,
    /// The simulation runs with three frames to a tick, with a renderer.
    RunningThirds,
}

/// What a session left.
struct Told {
    /// The state hash after every leg.
    hashes: Vec<String>,
    /// The state of the script.
    kept: Value,
    stats: Value,
    /// `effect.recent`, every field (what a frame decided about each burst's sound too).
    recent: u64,
    /// `effect.recent`, what the ticks emitted: all but what a frame decided.
    emitted: u64,
    /// `effect.streams`: entity, effect, on, emissions.
    streams: Vec<(String, String, bool, u64)>,
    /// The sprites of the particles at the end.
    sprites: (usize, u64),
    /// Whatever reached the frame's sprite list was a finite number.
    finite: bool,
    /// The sprite list of the last extracted frame, sorted as it is drawn: how many, every bit.
    frame: (usize, u64),
    /// `effect.stats` and the rows of `effect.streams`, every field.
    told: u64,
}

/// One scripted session in the workshop: streams switched from Luau inside ticks and through
/// the API between ticks (on, off, rate, strength, a whole new component), a stream on a part
/// that falls and is destroyed, a stream whose entity is deleted (from Luau and through the
/// API), a driven loop whose component is removed, a stream of an effect nobody has, bursts
/// from Luau and through the API, an effect defined and defined again while its stream runs,
/// sprites drawn from Luau and through the API, drops, a snapshot loaded in the middle.
fn session(roots: &[PathBuf], watch: Watch) -> Told {
    let mut e = engine_from(roots, None);
    match watch {
        Watch::Drawn => gv_render::set_renderer_active(&mut e.app, "test"),
        Watch::Deaf => drop(e.app.world.take_runtime::<gv_audio::AudioRuntime>()),
        Watch::Running => drop(call(&mut e.app, "sim.resume", json!({}))),
        Watch::RunningThirds => {
            gv_render::set_renderer_active(&mut e.app, "test");
            call(&mut e.app, "sim.resume", json!({}));
        }
        _ => {}
    }
    let mut hashes = Vec::new();
    let mut finite = true;
    let mut go = |e: &mut Engine, ticks: u64, hashes: &mut Vec<String>| {
        let end = e.app.world.tick + ticks;
        match watch {
            Watch::Running => {
                for _ in 0..ticks {
                    assert_eq!(e.frame(TICK), Step::Continue);
                    finite &= frame_sprites(e).1;
                }
            }
            Watch::RunningThirds => {
                let mut frames = 0;
                while e.app.world.tick < end {
                    assert_eq!(e.frame(TICK / 3.0), Step::Continue);
                    finite &= frame_sprites(e).1;
                    frames += 1;
                }
                assert!(frames + 3 >= 3 * ticks && frames <= 3 * ticks + 3, "{frames} frames for {ticks} ticks");
            }
            _ => {
                for _ in 0..ticks {
                    step(&mut e.app, 1);
                    let n = match watch {
                        Watch::NoFrames => 0,
                        Watch::Seventh if !e.app.world.tick.is_multiple_of(7) => 0,
                        Watch::Thrice => 3,
                        _ => 1,
                    };
                    for _ in 0..n {
                        frame(e);
                        finite &= frame_sprites(e).1;
                    }
                }
            }
        }
        assert_eq!(e.app.world.tick, end);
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
    let nobody = streamer(app, "nobody", [0.0, 0.2], json!({"effect": "no_such_effect", "on": true, "rate": 7.5}));
    streamer(app, "broken", [0.0, 0.25], json!({"effect": "motor_hum", "on": true, "drive": {"component": "no.Such", "pointer": "/x"}}));
    // A hum driven by a component that is taken away later.
    let driven = streamer(
        app,
        "driven",
        [0.05, 0.25],
        json!({"effect": "motor_hum", "on": true, "rate": 15.0, "drive": {"component": "physics.DepthLayer", "pointer": "/index"}}),
    );
    let doomed = streamer(app, "doomed", [0.15, 0.25], json!({"effect": "arc", "on": true, "rate": 60.0}));
    for i in 0..10 {
        spawn(app, "marble", [-0.2 + 0.035 * i as f32, 0.08 + 0.004 * i as f32], 2);
    }
    let patch = |pointer: &str, value: Value| json!({"entity": welder, "component": "effect.Stream", "pointer": pointer, "value": value});
    let c = json!({"script.Script": {"src": "rev:/scripts/actor.lua", "vars": {"spark": true, "hostile": 72, "calls": [
        {"at": 70, "m": "entity.patch", "p": patch("/on", json!(true))},
        {"at": 85, "m": "entity.patch", "p": patch("/rate", json!(7.5))},
        {"at": 90, "m": "entity.set", "p": {"entity": welder, "components": {"effect.Stream": {"effect": "arc", "rate": 60.0}}}},
        {"at": 95, "m": "entity.patch", "p": patch("/on", json!(true))},
        {"at": 96, "m": "effect.streams", "p": {}},
        {"at": 97, "m": "entity.patch", "p": patch("/rate", json!(61.0))},
        {"at": 99, "m": "effect.emit", "p": {"effect": "destroy_wood", "pos": [0.0, 0.1], "strength": 1.0}},
        {"at": 100, "m": "entity.despawn", "p": {"entity": doomed}},
    ]}}});
    let a = ent(&call(app, "entity.spawn", json!({"name": "actor", "components": c}))["entity"]);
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
    let weld = |count: u32| json!({"name": "weld2", "loop": {"ref": "synth:arc?freq=90", "volume": 0.4}, "particles": [{"count": count, "life": 0.5, "shape": "spark", "blend": "add", "stretch": 0.02}]});
    call(app, "effect.define", weld(3));
    streamer(app, "defined", [0.2, 0.1], json!({"effect": "weld2", "on": true, "rate": 30.0}));
    let sprites: Vec<Value> = (0..50)
        .map(|i| json!({"pos": [0.01 * f64::from(i), 0.2, 0.0], "half_length": 0.003, "shape": "dot", "color": [1.0, 0.2, 0.2, 0.8]}))
        .collect();
    call(app, "render.draw", json!({"sprites": sprites, "seconds": 0.0}));
    call(app, "render.draw", json!({"sprites": [{"pos": [0.0, 0.3, 0.0], "half_length": 0.01, "blend": "add"}], "seconds": 3600.0}));
    call(app, "snapshot.save", json!({"slot": "mid"}));
    go(&mut e, 25, &mut hashes);
    // A part whose stream is on is destroyed; so is the gear that hums; a thing with a stream
    // is deleted; the component a drive reads is removed.
    call(&mut e.app, "body.destroy", json!({"entity": marble}));
    call(&mut e.app, "body.destroy", json!({"entity": gear}));
    call(&mut e.app, "entity.despawn", json!({"entity": nobody}));
    call(&mut e.app, "entity.remove", json!({"entity": driven, "components": ["physics.DepthLayer"]}));
    go(&mut e, 30, &mut hashes);
    call(&mut e.app, "entity.patch", patch("/on", json!(false)));
    call(&mut e.app, "effect.define", weld(7));
    go(&mut e, 20, &mut hashes);
    let kept = script_state(&mut e.app, a);
    let mut listed = recent(&mut e.app);
    let mid = adds_up(&mut e.app);
    // Back to the middle, and on.
    call(&mut e.app, "snapshot.load", json!({"slot": "mid"}));
    hashes.push(e.app.state_hash_hex());
    go(&mut e, 60, &mut hashes);
    let st = stats(&mut e.app);
    listed.extend(recent(&mut e.app));
    assert_eq!(mid.0, mid.1, "every burst went one way: {}", st["total"]);
    let end = adds_up(&mut e.app);
    assert_eq!(end.0, end.1, "every burst went one way: {}", st["total"]);
    let rows = call(&mut e.app, "effect.streams", json!({}))["streams"].as_array().unwrap().clone();
    let streams = rows
        .iter()
        .map(|r| (r["entity"].to_string(), r["effect"].as_str().unwrap().to_string(), r["on"].as_bool().unwrap(), u(&r["emissions"])))
        .collect();
    let drawn = particles::sprites(&e.app);
    let frame = e.app.world.runtime::<gv_render::RenderFrame>().map_or((0, 0), |f| {
        let mut bytes = Vec::new();
        for s in &f.sprites {
            for v in s.pos.iter().chain(s.color.iter()).chain(s.axis.iter()).chain([s.half_length, s.half_width, s.shape].iter()) {
                bytes.extend(v.to_bits().to_le_bytes());
            }
        }
        (f.sprites.len(), fnv(&bytes))
    });
    let told = fnv(format!("{st}{}", json!(rows)).as_bytes());
    assert_eq!(e.app.last_panic, None);
    let emitted: Vec<Value> = listed
        .iter()
        .map(|b| {
            let mut b = b.clone();
            for decided in ["outcome", "sound", "volume", "played_pitch", "gain", "voice"] {
                b.as_object_mut().unwrap().remove(decided);
            }
            b
        })
        .collect();
    assert!(
        listed.len() > 100 && emitted[0].get("particles").is_some() && emitted[0].get("outcome").is_none(),
        "{} listed: {}",
        listed.len(),
        listed[0]
    );
    Told {
        hashes,
        kept,
        stats: st,
        recent: fnv(json!(listed).to_string().as_bytes()),
        emitted: fnv(json!(emitted).to_string().as_bytes()),
        streams,
        sprites: (drawn.len(), sprite_digest(&drawn)),
        finite,
        frame,
        told,
    }
}

/// What the ticks of a session counted: (emitted, streamed, particles, records made, records
/// dropped, emissions of streams, streams seen to turn on).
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

/// Pinned, the same natively and in wasm: the state after each leg of the session. Stage 4 of
/// ADR 0009 changed it by the layout fingerprint of `build.Fastener` alone (with the old one
/// put back, the session gave c00502af4241509d, b9dfc8bf152f75ba, ... 580bdcfe6f932529 until
/// stage 7); stage 7 changed it on purpose, from af401f8391ad8556, 8d253107cc033bc9, ...
/// f723f96104e66dd6: the session runs in the start scene, which got a tool shelf with the kit
/// on it (the torch, the screwdriver and what they use up) and the packages' `tool.Kit`.
/// Stage 7's review changed it on purpose, from 804e05b5e343617e, 5eaa8f7515846a65, ...
/// 0fdc273b03447938: the kit's table (in every world's `tool.Kit`) gave the torch's load a
/// point (its jaw) and the screwdriver's verbs an effect; no motion changed.
const GOLDEN_STATE: [&str; 7] = [
    "a9e1676d9de04054",
    "64013c6a06dd48c3",
    "9b0c2d9ccf232328",
    "446f9cef05944be4",
    "2d19c447054d56ac",
    "64245d6002c9f55e",
    "af1169d2dd8b03be",
];
/// Pinned, the same natively and in wasm: [`counted`], the digests of `effect.recent` (what
/// was emitted; every field), the number of sprites the particles are at the end and the
/// digest of every bit of them. Stage 7 changed them with the start scene (the kit settles in
/// 34 bursts, not 38): they were [512, 374, 1515, 402, 0, 374, 9], 7_656_771_612_523_353_635,
/// 10_004_814_943_500_249_773, 224 and 7_397_013_418_448_083_325.
const GOLDEN_COUNTED: ([u64; 7], u64, u64, usize, u64) =
    ([508, 374, 1515, 402, 0, 374, 9], 2_384_840_773_806_822_749, 1_055_965_866_473_477_345, 226, 17_090_975_688_991_272_636);
/// Pinned, the same natively and in wasm: the digest of `effect.stats` and `effect.streams`
/// (every field) after the session with a frame per tick; the sprite list of its last frame
/// with a renderer, sorted as it is drawn (how many, the digest of every bit). The first was
/// 14_983_889_240_736_229_022 before stage 6 C added `glow` to a stream's `drive` in
/// `effect.streams` (a new field of the reply) and `lamp_glow` to the table; the state, what
/// was counted and the sprites are as they were. Stage 7 changed all three with the start
/// scene (the torch's stream is a row of `effect.streams`): they were
/// 13_109_884_920_511_990_356, 225 and 14_198_807_454_458_639_861.
const GOLDEN_TOLD: (u64, usize, u64) = (16_860_444_086_387_802_830, 227, 7_494_957_214_736_606_168);

/// Presentation is never state, and what is counted is counted the same: the state after
/// every leg of the session, what its script kept and what the ticks counted are the same
/// with a frame per tick, with none, with three per tick, with one every seventh tick, with a
/// renderer, without audio, with the simulation running at one and at three frames a tick;
/// the state is the same over an effects table that is empty and over one whose every
/// particle recipe is the largest allowed. Nothing that is not a finite number reaches the
/// frame's sprite list in any of them.
#[test]
fn golden_the_session_is_the_same_however_it_is_watched() {
    let root = tmp("session");
    package(&root, "rev", &[("scripts/actor.lua", ACTOR.into())]);
    let shipped = vec![packages(), root.clone()];
    let base = session(&shipped, Watch::Frames);
    eprintln!("SESSION state {:?}", base.hashes);
    eprintln!("SESSION counted {:?} emitted {} recent {} sprites {:?}", counted(&base.stats), base.emitted, base.recent, base.sprites);
    eprintln!("SESSION streams {:?} told {}", base.streams, base.told);
    eprintln!("SESSION kept {}", base.kept);
    eprintln!("SESSION stats {}", base.stats);
    assert_eq!((base.kept["enabled"].clone(), base.kept["error"].clone()), (json!(true), json!(null)), "{}", base.kept);
    let out = base.kept["vars"]["out"].as_array().unwrap();
    assert_eq!(out.len(), 22);
    assert!(out.iter().all(|m| m.as_str().unwrap() != "ok"), "every hostile call of the script is refused: {out:#?}");
    assert_eq!(base.kept["vars"]["log"], json!([true, true, true, true, false, false, true, true]), "{}", base.kept);
    let mut wrong = Vec::new();
    let mut running = None;
    let mut drawn_frame = (0, 0);
    for watch in [Watch::NoFrames, Watch::Thrice, Watch::Seventh, Watch::Drawn, Watch::Deaf, Watch::Running, Watch::RunningThirds] {
        let other = session(&shipped, watch);
        if other.hashes != base.hashes || other.kept != base.kept {
            wrong.push(format!("{watch:?}: state {:?}", other.hashes));
        }
        if counted(&other.stats) != counted(&base.stats) || other.emitted != base.emitted || other.streams != base.streams {
            wrong.push(format!("{watch:?}: counted {:?} emitted {} streams {:?}", counted(&other.stats), other.emitted, other.streams));
        }
        // The picture at the end: the same list while the world stands at its tick; with the
        // simulation running the picture's clock is a part of a tick further, the same at one
        // and at three frames a tick.
        let picture =
            if matches!(watch, Watch::Running | Watch::RunningThirds) { *running.get_or_insert(other.sprites) } else { base.sprites };
        if other.sprites != picture {
            wrong.push(format!("{watch:?}: sprites {:?}, not {picture:?}", other.sprites));
        }
        // What the frames decided about the sounds is the same wherever a frame followed every tick.
        if matches!(watch, Watch::Thrice | Watch::Drawn) && other.recent != base.recent {
            wrong.push(format!("{watch:?}: recent {}", other.recent));
        }
        assert!(other.finite, "{watch:?}: a number that is none reached the frame's sprites");
        if watch == Watch::Drawn {
            drawn_frame = other.frame;
        }
        if matches!(watch, Watch::Drawn | Watch::RunningThirds) {
            let p = &other.stats["particles"];
            assert!(u(&p["frames"]) > 100 && u(&p["drawn"]) > 0, "{watch:?}: the particles were drawn: {p}");
        }
        if matches!(watch, Watch::Running | Watch::RunningThirds) {
            assert!(u(&other.stats["streams"]["drive_faults"]) > 100, "{watch:?}: the loops were driven: {}", other.stats["streams"]);
        }
    }
    let empty = core_with("session_empty", r#"{"effects": {}}"#.to_string());
    let largest = core_with("session_largest", largest_table());
    for (name, core) in [("empty", &empty), ("largest", &largest)] {
        for watch in [Watch::Frames, Watch::NoFrames, Watch::Drawn, Watch::RunningThirds] {
            let other = session(&[core.clone(), root.clone()], watch);
            if other.hashes != base.hashes || other.kept != base.kept {
                wrong.push(format!("{name} table, {watch:?}: state {:?}", other.hashes));
            }
            assert!(other.finite, "{name} table, {watch:?}: a number that is none reached the frame's sprites");
            assert_eq!(other.stats["streams"]["emissions"], base.stats["streams"]["emissions"], "a stream emits whatever the table says");
            eprintln!("SESSION {name} {watch:?}: particles {} sprites {:?}", other.stats["particles"], other.sprites.0);
        }
    }
    assert!(wrong.is_empty(), "the session depends on who watches: {wrong:#?}\nbase {:?}", base.hashes);
    eprintln!("SESSION told {} frame {drawn_frame:?}", base.told);
    assert_eq!(base.hashes, GOLDEN_STATE, "the state after each leg");
    assert_eq!((counted(&base.stats), base.emitted, base.recent, base.sprites.0, base.sprites.1), GOLDEN_COUNTED);
    assert_eq!((base.told, drawn_frame.0, drawn_frame.1), GOLDEN_TOLD);
}

/// The sprites of a tick are the same list, bit for bit, in two runs of one session.
#[test]
fn two_runs_draw_the_same_sprites() {
    let root = tmp("twice");
    package(&root, "rev", &[("scripts/actor.lua", ACTOR.into())]);
    let roots = vec![packages(), root];
    let (a, b) = (session(&roots, Watch::Drawn), session(&roots, Watch::Drawn));
    assert!(a.sprites.0 > 20 && a.frame.0 > 20, "{:?} {:?}", a.sprites, a.frame);
    assert_eq!((a.sprites, a.frame, a.recent, a.told, a.hashes), (b.sprites, b.frame, b.recent, b.told, b.hashes));
}

// ------------------------------------------------------------------------------------ idle

/// The image of the world as JSON without what every tick moves (the tick and its time).
fn image_without_time(app: &App) -> (Value, Vec<String>) {
    let mut v = app.world.to_json(false).unwrap();
    let mut gone = Vec::new();
    if let Some(o) = v.as_object_mut() {
        for k in ["tick", "time"] {
            if o.remove(k).is_some() {
                gone.push(k.to_string());
            }
        }
        if let Some(r) = o.get_mut("resources").and_then(Value::as_object_mut)
            && r.remove("core.Time").is_some()
        {
            gone.push("core.Time".to_string());
        }
    }
    (v, gone)
}

/// A running stream writes nothing: twenty streams on (arcs at 60 a second, driven hums) in
/// a world where nothing else moves, 600 ticks of the running game with a renderer and the
/// mixer. The version of the streams' store is where it was, the image of the world at the
/// end is the image at the start but for the tick, its time and the two resources that count
/// ticks of their own (input, physics), and those are what they are in the same world with
/// every stream off.
#[test]
fn twenty_idle_streams_write_nothing_in_600_ticks() {
    let world = |on: bool| {
        let mut e = empty();
        gv_render::set_renderer_active(&mut e.app, "test");
        for i in 0..20 {
            let at = [0.02 * i as f32, 0.1];
            let s = match i % 4 {
                0 => json!({"effect": "arc", "on": on, "rate": 60.0}),
                1 => {
                    json!({"effect": "motor_hum", "on": on, "drive": {"component": "core.Transform2D", "pointer": "/pos/0", "scale": 2.0}})
                }
                2 => json!({"effect": "arc", "on": on, "rate": 7.5, "strength": 0.4, "offset": [0.0, 0.01], "dir": [1.0, 0.0]}),
                _ => json!({"effect": "motor_hum", "on": on, "rate": 59.9, "drive": {"component": "no.Such", "pointer": "/x"}}),
            };
            streamer(&mut e.app, "idle", at, s);
        }
        call(&mut e.app, "sim.resume", json!({}));
        e
    };
    let differ = |a: &Value, b: &Value| {
        let mut d = Vec::new();
        for part in ["alloc", "components", "format", "resources"] {
            match (a[part].as_object(), b[part].as_object()) {
                (Some(x), Some(y)) => d.extend(x.keys().chain(y.keys()).filter(|k| x.get(*k) != y.get(*k)).map(|k| format!("{part}/{k}"))),
                _ if a[part] != b[part] => d.push(part.to_string()),
                _ => {}
            }
        }
        d.sort();
        d.dedup();
        d
    };
    let mut e = world(true);
    let (before, gone) = image_without_time(&e.app);
    assert_eq!(gone, ["tick", "core.Time"], "what the image keeps of the tick");
    let version = e.app.world.store_version::<Stream>();
    let hash = e.app.state_hash_hex();
    run(&mut e, 600);
    assert_eq!(e.app.world.tick, 600);
    let st = stats(&mut e.app);
    assert_eq!(u(&st["streams"]["emissions"]), 5 * 600 + 5 * 75 + 5 * 599, "{st}");
    assert!(u(&st["particles"]["drawn"]) > 0 && u(&audio(&mut e.app)["held"]["voices"]) > 0, "it was seen and heard: {st}");
    assert_eq!(e.app.world.store_version::<Stream>(), version, "600 ticks of running streams wrote no stream");
    let (after, _) = image_without_time(&e.app);
    assert_ne!(e.app.state_hash_hex(), hash, "the tick counts");
    assert_eq!(differ(&before, &after), ["resources/input.State", "resources/physics.World"], "what 600 idle ticks changed");
    // The same world with every stream off, after the same 600 ticks.
    let mut off = world(false);
    run(&mut off, 600);
    assert_eq!(u(&stats(&mut off.app)["streams"]["emissions"]), 0);
    let (off_after, _) = image_without_time(&off.app);
    assert_eq!(differ(&after, &off_after), ["components/effect.Stream"], "the world with its streams on against the one with them off");
    assert_eq!(after["resources"], off_after["resources"]);
}

// ------------------------------------------------------------------------------------ snapshots

/// Snapshot exactness at awkward moments: the image taken there restores to itself, the ticks
/// after it give the same state before and after the restore, as binary and as JSON, and the
/// restore leaves no particle of the world before: all a frame draws right after it is what
/// the streams that are on hold (the glow of an arc, which is there like its loop is heard).
#[test]
fn snapshots_at_awkward_moments_restore_exactly() {
    let moments = [
        "turned on, no tick yet",
        "the tick it turned on",
        "records alive",
        "its part destroyed",
        "its entity deleted",
        "its drive's component removed",
        "its effect defined again",
    ];
    for (m, moment) in moments.iter().enumerate() {
        let mut e = engine_from(&[packages()], None);
        gv_render::set_renderer_active(&mut e.app, "test");
        step(&mut e.app, 40);
        let app = &mut e.app;
        let welder = streamer(app, "welder", [0.1, 0.05], json!({"effect": "arc", "rate": 60.0}));
        let marble = spawn(app, "marble", [0.0, 0.2], 1);
        call(app, "entity.set", json!({"entity": marble, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 30.0}}}));
        let hum = streamer(
            app,
            "hum",
            [0.0, 0.3],
            json!({"effect": "motor_hum", "on": true, "rate": 15.0, "drive": {"component": "physics.DepthLayer", "pointer": "/index"}}),
        );
        step(app, 5);
        frame(&mut e);
        let app = &mut e.app;
        call(app, "entity.patch", json!({"entity": welder, "component": "effect.Stream", "pointer": "/on", "value": true}));
        match m {
            0 => {}
            1 => step(app, 1),
            2 => step(app, 50),
            3 => {
                step(app, 20);
                call(app, "body.destroy", json!({"entity": marble}));
            }
            4 => {
                step(app, 20);
                call(app, "entity.despawn", json!({"entity": welder}));
                call(app, "entity.despawn", json!({"entity": marble}));
            }
            5 => {
                step(app, 20);
                call(app, "entity.remove", json!({"entity": hum, "components": ["physics.DepthLayer"]}));
            }
            _ => {
                step(app, 20);
                call(app, "effect.define", json!({"name": "arc", "particles": [{"count": 200, "life": 5.0}]}));
            }
        }
        frame(&mut e);
        let app = &mut e.app;
        let (image, as_json, hash) = (app.snapshot().unwrap(), app.world.to_json(false).unwrap(), app.state_hash_hex());
        let mut later = Vec::new();
        for _ in 0..4 {
            for _ in 0..10 {
                step(&mut e.app, 1);
                frame(&mut e);
            }
            later.push(e.app.state_hash_hex());
        }
        for way in ["binary", "json"] {
            let app = &mut e.app;
            if way == "binary" {
                app.restore(&image).unwrap();
            } else {
                app.world.restore_json(&as_json).unwrap_or_else(|err| panic!("{moment}: the JSON image is refused: {err}"));
                // what a restore runs (the pool forgets) comes with a snapshot loaded through the API
                call(app, "snapshot.save", json!({"slot": "back"}));
                call(app, "snapshot.load", json!({"slot": "back"}));
            }
            assert_eq!(app.state_hash_hex(), hash, "{moment}, {way}");
            assert_eq!(app.snapshot().unwrap(), image, "{moment}, {way}: the image of the restored world is the image");
            let st = stats(app);
            assert_eq!(u(&st["particles"]["records"]), 0, "{moment}, {way}: the particles of the world before are gone: {st}");
            assert!(particles::live(app).is_empty());
            assert_eq!(particles::sprites(app).len(), held_by_streams(app), "{moment}, {way}: only what the streams hold is drawn");
            let started = u(&st["streams"]["started"]);
            let mut again = Vec::new();
            for _ in 0..4 {
                for _ in 0..10 {
                    step(&mut e.app, 1);
                    frame(&mut e);
                }
                again.push(e.app.state_hash_hex());
            }
            assert_eq!(again, later, "{moment}, {way}: the same 40 ticks after the restore");
            let st = stats(&mut e.app);
            assert_eq!(
                u(&st["streams"]["started"]),
                started,
                "{moment}, {way}: what is on in a restored world is not seen to turn on: {st}"
            );
            assert_eq!(e.app.last_panic, None);
        }
    }
}

/// An image from before the stage is an image without a column of streams, and such an image
/// is what this build writes for a world without streams (the stage changed nothing in
/// gv_core, and the hashes of tests/data/kinds_v1_hashes.json, recorded before it, still
/// hold in tests/kinds.rs): it is read. An image whose stream holds numbers the component
/// refuses is refused whole, as binary and as JSON, and the world stays what it was.
#[test]
fn images_without_streams_are_read_and_images_with_bad_streams_refused() {
    // A world without streams: parts and no tool (the workshop has had one since stage 7, the
    // torch, whose arc is a stream).
    let mut e = empty();
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    for (i, kind) in ["gear_20", "rod_7", "wheel", "marble"].iter().enumerate() {
        call(&mut e.app, "build.spawn", json!({"kind": kind, "pos": [-0.15 + 0.1 * i as f32, 0.1], "layer": 1}));
    }
    step(&mut e.app, 30);
    let old = e.app.snapshot().unwrap();
    let name = b"effect.Stream";
    assert!(!old.windows(name.len()).any(|w| w == name), "a world without streams has no column of them");
    let old_json = e.app.world.to_json(false).unwrap();
    assert!(!old_json.to_string().contains("effect.Stream"));
    let old_hash = e.app.state_hash_hex();
    // Marked numbers, to find them in the image.
    let (strength, rate, pitch) = (0.123_456_79_f32, 33.123_456_f32, 1.234_567_9_f32);
    let app = &mut e.app;
    streamer(app, "marked", [0.1, 0.05], json!({"effect": "arc", "on": true, "rate": rate, "strength": strength, "pitch": pitch}));
    step(app, 10);
    let (image, hash) = (app.snapshot().unwrap(), app.state_hash_hex());
    assert!(image.windows(name.len()).any(|w| w == name));
    let mut tried = 0;
    for (what, marked) in [("strength", strength), ("rate", rate), ("pitch", pitch)] {
        let at =
            image.windows(4).position(|w| w == marked.to_le_bytes()).unwrap_or_else(|| panic!("{what} is not in the image as four bytes"));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 1.0e38] {
            let mut forged = image.clone();
            forged[at..at + 4].copy_from_slice(&bad.to_le_bytes());
            match app.restore(&forged) {
                Err(err) => assert!(!err.to_string().is_empty()),
                Ok(()) => panic!("an image whose stream has {what} = {bad} was read"),
            }
            assert_eq!(app.state_hash_hex(), hash, "{what} = {bad}: a refused image changed the world");
            tried += 1;
        }
    }
    assert_eq!(tried, 15);
    // The same as JSON.
    let good = app.world.to_json(false).unwrap();
    let text = good.to_string();
    for (what, from, to) in [
        ("rate", "\"rate\":33.".to_string(), "\"rate\":1e38,\"was\":33.".to_string()),
        ("strength", "\"strength\":0.".to_string(), "\"strength\":-0.".to_string()),
        ("effect", "\"effect\":\"arc\"".to_string(), format!("\"effect\":\"{}\"", "a".repeat(1_000_000))),
        ("unknown", "\"effect\":\"arc\"".to_string(), "\"effect\":\"arc\",\"colour\":\"red\"".to_string()),
    ] {
        assert!(text.contains(&from), "{what}: {from} is not in the JSON image");
        let forged: Value = serde_json::from_str(&text.replacen(&from, &to, 1)).unwrap();
        let err = app.world.restore_json(&forged).err().unwrap_or_else(|| panic!("a JSON image whose stream has a bad {what} was read"));
        eprintln!(
            "IMAGE json {what}: refused in {} bytes: {}",
            err.to_string().len(),
            err.to_string().chars().take(160).collect::<String>()
        );
        assert_eq!(app.state_hash_hex(), hash, "{what}: a refused image changed the world");
    }
    // And the images from before: read, to the same world, with nothing left of this one.
    app.restore(&old).unwrap();
    assert_eq!(app.state_hash_hex(), old_hash);
    app.restore(&image).unwrap();
    app.world.restore_json(&old_json).unwrap();
    assert_eq!(app.state_hash_hex(), old_hash);
    assert_eq!(app.world.store::<Stream>().len(), 0);
    assert_eq!(app.last_panic, None);
}

// ------------------------------------------------------------------------------------ a new world

/// Restore, scene load with clear, project new and open: no particle and no memory of the old
/// world, its loop fades and is gone, and what is on in the new world is seen and heard
/// without a start sound.
#[test]
fn a_new_world_has_nothing_of_the_old_one() {
    let root = tmp("replaced");
    let scene = json!({"entities": [
        {"name": "lamp", "components": {"core.Transform2D": {"pos": [0.0, 0.1]}, "effect.Stream": {"effect": "weld", "on": true, "rate": 60.0}}}
    ]})
    .to_string();
    package(&root, "rev", &[("scenes/lamp.scene.json", scene)]);
    let build = || {
        let mut e = engine_from(&[packages(), root.clone()], None);
        gv_render::set_renderer_active(&mut e.app, "test");
        step(&mut e.app, 30);
        // An effect with a start sound, so that a second start would be heard and counted.
        let hit = call(&mut e.app, "effect.info", json!({"name": "impact_metal"}))["sound"]["ref"][0].clone();
        call(
            &mut e.app,
            "effect.define",
            json!({"name": "weld", "sound": {"ref": hit, "volume": 0.5}, "loop": {"ref": "synth:arc", "volume": 0.5}, "particles": [{"count": 2, "life": 0.4}]}),
        );
        streamer(&mut e.app, "welder", [0.1, 0.05], json!({"effect": "weld", "on": true, "rate": 60.0}));
        call(&mut e.app, "sim.resume", json!({}));
        run(&mut e, 40);
        call(&mut e.app, "effect.emit", json!({"effect": "destroy_glass", "pos": [0.0, 0.1]}));
        run(&mut e, 1);
        let st = stats(&mut e.app);
        assert_eq!(u(&st["streams"]["started"]), 1);
        assert!(u(&st["particles"]["records"]) > 20 && !particles::sprites(&e.app).is_empty());
        assert_eq!(audio(&mut e.app)["held"]["voices"], 1);
        e
    };
    // What must hold right after the world was replaced, and after the new one ran a while.
    let check = |e: &mut Engine, what: &str, on: u64| {
        let st = stats(&mut e.app);
        assert_eq!(u(&st["particles"]["records"]), 0, "{what}: particles of the old world: {st}");
        assert!(particles::sprites(&e.app).is_empty() && recent(&mut e.app).is_empty(), "{what}");
        call(&mut e.app, "sim.resume", json!({}));
        for _ in 0..90 {
            run(e, 1);
            mix(&mut e.app, 1.0 / 60.0);
        }
        let st = stats(&mut e.app);
        assert_eq!(u(&st["streams"]["started"]), 1, "{what}: a stream that is on when its world comes was seen to turn on: {st}");
        assert!(recent(&mut e.app).iter().all(|b| b["source"] != "stream_start"), "{what}: a start sound in the new world");
        let held = audio(&mut e.app)["held"].clone();
        assert_eq!(
            (u(&held["keys"]), u(&held["voices"]), u(&held["fading"])),
            (on, on, 0),
            "{what}: what is held 1.5 s into the new world: {held}"
        );
        assert_eq!(u(&st["streams"]["on"]), on, "{what}: {st}");
        if on > 0 {
            assert!(u(&st["particles"]["records"]) > 10, "{what}: the stream of the new world is seen: {st}");
        }
        assert_eq!(e.app.last_panic, None);
    };
    let mut e = build();
    call(&mut e.app, "scene.load", json!({"path": "rev:/scenes/lamp.scene.json", "clear": true}));
    check(&mut e, "scene.load {clear}", 1);
    let mut e = build();
    call(&mut e.app, "project.save", json!({"name": "p1"}));
    run(&mut e, 5);
    call(&mut e.app, "project.new", json!({}));
    check(&mut e, "project.new", 0);
    call(&mut e.app, "project.open", json!({"name": "p1"}));
    check(&mut e, "project.open", 1);
    let mut e = build();
    let image = e.app.snapshot().unwrap();
    run(&mut e, 30);
    e.app.restore(&image).unwrap();
    check(&mut e, "restore", 1);
    // A world without anything: silence, to the sample.
    let mut e = build();
    call(&mut e.app, "scene.load", json!({"path": "rev:/scenes/lamp.scene.json", "clear": true}));
    let lamp = e.app.world.find_by_name("lamp")[0];
    call(&mut e.app, "entity.despawn", json!({"entity": lamp}));
    check(&mut e, "the lamp deleted", 0);
    let r = mix(&mut e.app, 0.5);
    assert_eq!(r["peak"].as_f64(), Some(0.0), "silence after everything is gone: {r}");
}

// ------------------------------------------------------------------------------------ bounds

/// In the tick `vars.at` switches every stream of the world on, in the tick `vars.off` off;
/// from the tick `vars.flood` on, for 1 000 ticks, emits 64 bursts of `big` in every tick.
const SWITCH: &str = r#"
function on_tick(self, dt)
	local v = self.vars
	local t = gv.tick()
	if t == v.at or t == v.off then
		local n = 0
		for _, e in ipairs(gv.query("effect.Stream")) do
			gv.patch(e, "effect.Stream", "/on", t == v.at)
			n += 1
		end
		v.n = n
	end
	if v.flood and t >= v.flood and t < v.flood + 1000 then
		for i = 1, 64 do
			gv.call("effect.emit", { effect = "big", pos = { 0.001 * i, 0.1 }, strength = 1 })
		end
		v.flooded = (v.flooded or 0) + 64
	end
end
"#;

/// The counters of `effect.stats`: (bursts emitted, the sum of the ways a burst can go and
/// of those a frame has not decided yet).
fn adds_up(app: &mut App) -> (u64, u64) {
    let t = stats(app)["total"].clone();
    let waiting = u(&call(app, "effect.recent", json!({"limit": 1}))["waiting"]);
    let ways = [
        "played",
        "silent",
        "dropped",
        "merged",
        "capped",
        "inaudible",
        "no_audio",
        "too_old",
        "unknown",
        "failed",
        "loading",
        "settling",
        "streamed",
    ];
    (u(&t["emitted"]), waiting + ways.iter().map(|w| u(&t[*w])).sum::<u64>())
}

/// A script switches 5 000 streams on in one tick: records, sprites, voices stay within their
/// bounds, the counters add up, and after it switches them off again nothing is left: no
/// record, no voice, no key, silence.
#[test]
fn five_thousand_streams_switched_on_by_a_script_stay_bounded() {
    let root = tmp("switch");
    package(&root, "rev", &[("scripts/switch.lua", SWITCH.into())]);
    let mut e = engine_from(&[packages(), root], Some("none"));
    gv_render::set_renderer_active(&mut e.app, "test");
    for i in 0..5000 {
        let effect = if i % 2 == 0 { "arc" } else { "motor_hum" };
        streamer(&mut e.app, "s", [0.001 * (i % 100) as f32, 0.001 * (i / 100) as f32], json!({"effect": effect, "rate": 60.0}));
    }
    let c = json!({"script.Script": {"src": "rev:/scripts/switch.lua", "vars": {"at": 5, "off": 125}}});
    let a = ent(&call(&mut e.app, "entity.spawn", json!({"name": "switch", "components": c}))["entity"]);
    call(&mut e.app, "sim.resume", json!({}));
    let mut most = (0, 0, 0, 0);
    for _ in 0..125 {
        run(&mut e, 1);
        mix(&mut e.app, 1.0 / 60.0);
        let (st, au) = (stats(&mut e.app), audio(&mut e.app));
        let (sprites, finite) = frame_sprites(&e);
        assert!(finite);
        most = (
            most.0.max(u(&st["particles"]["records"])),
            most.1.max(sprites as u64),
            most.2.max(u(&au["held"]["voices"]) + u(&au["held"]["fading"])),
            most.3.max(u(&au["held"]["keys"])),
        );
    }
    let sc = script_state(&mut e.app, a);
    assert_eq!((sc["enabled"].clone(), sc["vars"]["n"].clone()), (json!(true), json!(5000)), "{sc}");
    let st = stats(&mut e.app);
    eprintln!("5000 most (records, sprites, voices, keys) {most:?}; {} {}", st["total"], st["streams"]);
    assert_eq!((u(&st["streams"]["on"]), u(&st["streams"]["started"])), (5000, 5000), "{st}");
    assert_eq!(u(&st["streams"]["emissions"]), 5000 * 120, "{st}");
    assert!(most.0 <= 1024 && most.1 <= 4096 && most.2 <= 16 + 16 && most.3 <= 32, "(records, sprites, voices, keys) at most {most:?}");
    let (emitted, ways) = adds_up(&mut e.app);
    assert_eq!(emitted, ways, "every burst went one way: {}", st["total"]);
    // Off again (the script, in tick 125), and the fades and the lives run out.
    for _ in 0..300 {
        run(&mut e, 1);
        mix(&mut e.app, 1.0 / 60.0);
    }
    let (st, au) = (stats(&mut e.app), audio(&mut e.app));
    assert_eq!(u(&st["streams"]["on"]), 0, "{st}");
    assert_eq!(u(&st["particles"]["records"]), 0, "records after everything is off: {st}");
    assert_eq!((u(&au["held"]["keys"]), u(&au["held"]["voices"]), u(&au["held"]["fading"])), (0, 0, 0), "{}", au["held"]);
    assert_eq!(u(&au["voices"]), 0, "voices after everything is off: {au}");
    assert_eq!(mix(&mut e.app, 0.25)["peak"].as_f64(), Some(0.0));
    assert_eq!(frame_sprites(&e).0, 0);
    assert_eq!(e.app.last_panic, None);
}

/// A script emits 64 bursts of 256 particles that live 10 s in every tick for 1 000 ticks,
/// with streams on: records and sprites stay within their bounds in every frame, the heap of
/// the session does not grow, the counters add up, and when the lives run out nothing is left.
/// (The heap is what this test's own thread holds, counted by the allocator of this file. The
/// resident size of the process, which this test asked at first, also grows with what the
/// tests beside it do: by 56 MiB in a run of the whole file.)
#[test]
fn a_thousand_ticks_of_64_bursts_of_256_stay_bounded() {
    let root = tmp("flood");
    package(&root, "rev", &[("scripts/switch.lua", SWITCH.into())]);
    let mut e = engine_from(&[packages(), root], Some("none"));
    gv_render::set_renderer_active(&mut e.app, "test");
    call(&mut e.app, "effect.define", json!({"name": "big", "particles": [{"count": 256, "life": 10.0, "speed": 1.0}]}));
    for i in 0..20 {
        streamer(&mut e.app, "s", [0.01 * i as f32, 0.3], json!({"effect": "big", "on": true, "rate": 60.0}));
    }
    let c = json!({"script.Script": {"src": "rev:/scripts/switch.lua", "vars": {"at": -1, "off": 1000, "flood": 0}}});
    let a = ent(&call(&mut e.app, "entity.spawn", json!({"name": "flood", "components": c}))["entity"]);
    let mut most = (0, 0, 0);
    let mut heap = (0.0, 0.0);
    for i in 0..1000 {
        if i == 100 {
            heap.0 = held_mib();
        }
        step(&mut e.app, 1);
        if i % 3 != 2 {
            frame(&mut e);
            let (sprites, finite) = frame_sprites(&e);
            assert!(finite);
            most.1 = most.1.max(sprites);
        }
        if i % 50 == 0 {
            let st = stats(&mut e.app);
            most.0 = most.0.max(u(&st["particles"]["records"]));
            most.2 = most.2.max(recent(&mut e.app).len());
        }
    }
    let sc = script_state(&mut e.app, a);
    assert_eq!((sc["enabled"].clone(), sc["vars"]["flooded"].clone()), (json!(true), json!(64_000)), "{sc}");
    let st = stats(&mut e.app);
    heap.1 = held_mib();
    eprintln!(
        "FLOOD most (records, sprites, recent) {most:?}; total {} particles {}; the session holds {:.2} MiB after 100 ticks, {:.2} after 1000",
        st["total"], st["particles"], heap.0, heap.1
    );
    assert!(heap.1 - heap.0 < 4.0, "900 ticks of the flood grew what the session holds by {:.2} MiB", heap.1 - heap.0);
    // (the streams give way to the 64 bursts of the tick: their half of the pool stays empty)
    assert!(most.0 >= 512 && most.0 <= 1024 && most.1 == 4096 && most.2 <= 256, "(records, sprites, recent) at most {most:?}");
    let (emitted, ways) = adds_up(&mut e.app);
    assert_eq!(emitted, 64_000 + 20 * 1000 + 20, "{}", st["total"]);
    assert_eq!(emitted, ways, "every burst went one way: {}", st["total"]);
    let p = &st["particles"];
    assert_eq!(u(&p["records_made"]) - u(&p["records_dropped"]), u(&p["records"]), "{p}");
    assert!(u(&p["thinned"]) > 0, "{p}");
    // The streams go off in tick 1000; ten seconds later nothing is left.
    for _ in 0..62 {
        step(&mut e.app, 10);
        frame(&mut e);
    }
    let st = stats(&mut e.app);
    assert_eq!((u(&st["particles"]["records"]), u(&st["streams"]["on"])), (0, 0), "{st}");
    assert_eq!(frame_sprites(&e).0, 0);
    assert_eq!(e.app.last_panic, None);
}

/// 10 000 ticks fast-forwarded (no frame) in the workshop with streams on and marbles that
/// keep hitting: what the pool holds stays within its bounds the whole way, and the first
/// frame after it draws no more than a frame may.
#[test]
fn ten_thousand_ticks_without_a_frame_stay_bounded() {
    let mut e = engine_from(&[packages()], None);
    gv_render::set_renderer_active(&mut e.app, "test");
    step(&mut e.app, 30);
    let app = &mut e.app;
    for i in 0..6 {
        streamer(
            app,
            "s",
            [0.03 * i as f32, 0.3],
            json!({"effect": if i % 2 == 0 { "arc" } else { "motor_hum" }, "on": true, "rate": 60.0}),
        );
    }
    let marbles: Vec<Entity> = (0..8).map(|i| spawn(app, "marble", [-0.15 + 0.04 * i as f32, 0.1], 1)).collect();
    let mut most = (0, 0);
    let mut heap = (0.0, 0.0);
    let t0 = std::time::Instant::now();
    for round in 0..100 {
        if round == 10 {
            heap.0 = held_mib();
        }
        for (i, m) in marbles.iter().enumerate() {
            // thrown up again, to come down on the bench
            call(app, "physics.set_velocity", json!({"entity": m, "linvel": [0.05 * ((i + round) % 5) as f32 - 0.1, 1.2]}));
        }
        step(app, 100);
        let st = stats(app);
        most = (most.0.max(u(&st["particles"]["records"])), most.1.max(recent(app).len()));
    }
    let st = stats(app);
    heap.1 = held_mib();
    eprintln!(
        "FAST {:.1} us a tick; most (records, recent) {most:?}; total {} particles {}; the session holds {:.2} MiB after 1 000 ticks, {:.2} after 10 000",
        t0.elapsed().as_secs_f64() * 1e6 / 10_000.0,
        st["total"],
        st["particles"],
        heap.0,
        heap.1
    );
    assert!(heap.1 - heap.0 < 4.0, "9 000 ticks without a frame grew what the session holds by {:.2} MiB", heap.1 - heap.0);
    assert_eq!(app.world.tick, 10_030);
    let t = &st["total"];
    assert!(u(&t["emitted"]) - u(&t["streamed"]) > 200, "the marbles hit: {t}");
    assert_eq!(u(&st["streams"]["emissions"]), 6 * 10_000, "{st}");
    assert!(most.0 <= 1024 && most.1 <= 256, "{most:?}");
    let (emitted, ways) = adds_up(app);
    assert_eq!(emitted, ways, "every burst went one way: {t}");
    assert_eq!(u(&st["particles"]["frames"]), 0);
    frame(&mut e);
    let (sprites, finite) = frame_sprites(&e);
    assert!(sprites <= 4096 && finite, "{sprites}");
    assert_eq!(e.app.last_panic, None);
}

/// 1 000 keys of held loops, held in every frame: 16 voices at most, every key known; let
/// go, everything fades and nothing is left.
#[test]
fn a_thousand_held_keys_stay_bounded_and_leave_nothing() {
    let mut e = empty();
    call(&mut e.app, "sim.resume", json!({}));
    let mut most = (0, 0, 0);
    for f in 0..120u64 {
        for k in 0..1000u64 {
            let sound = if k % 2 == 0 { "synth:arc" } else { "synth:hum?freq=60" };
            let mut h = gv_audio::Hold::at(sound, [0.01 * (k % 40) as f32, 0.02 * (k / 40) as f32]);
            h.volume = 0.2 + 0.0007 * ((k * 7 + f) % 1000) as f32;
            gv_audio::hold(&e.app, 0x5245_5600_0000 + k, h);
        }
        run(&mut e, 1);
        mix(&mut e.app, 1.0 / 60.0);
        let au = audio(&mut e.app);
        most = (most.0.max(u(&au["held"]["voices"])), most.1.max(u(&au["held"]["keys"])), most.2.max(u(&au["voices"])));
    }
    // Holds with numbers that are none, and at the edges: nothing of them is mixed that is not finite.
    for f in 0..30u64 {
        for (k, (pos, volume, pitch, fade)) in [
            ([f32::NAN, 0.0], 1.0, 1.0, 0.1),
            ([0.0, f32::INFINITY], 1.0, 1.0, 0.1),
            ([0.0, 0.0], f32::NAN, 1.0, 0.1),
            ([0.0, 0.0], f32::INFINITY, 1.0, 0.1),
            ([0.0, 0.0], 1.0, f32::NAN, 0.1),
            ([0.0, 0.0], 1.0, f32::NEG_INFINITY, 0.1),
            ([0.0, 0.0], 1.0, 1.0, f32::NAN),
            ([0.0, 0.0], 1.0e38, 1.0e38, 1.0e38),
            ([1.0e38, -1.0e38], 1.0, 0.0, -1.0),
            ([0.0, 0.0], -1.0, -1.0, 0.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut h = gv_audio::Hold::at(if (k as u64 + f).is_multiple_of(2) { "synth:arc" } else { "synth:nope?x=1" }, pos);
            (h.volume, h.pitch, h.fade_in, h.fade_out) = (volume, pitch, fade, fade);
            gv_audio::hold(&e.app, 0x4241_4400 + k as u64, h);
        }
        run(&mut e, 1);
        let m = mix(&mut e.app, 1.0 / 60.0);
        assert!(
            m["peak"].as_f64().is_some_and(f64::is_finite) && m["rms"].as_f64().is_some_and(f64::is_finite),
            "what is mixed of hostile holds: {m}"
        );
    }
    let au = audio(&mut e.app);
    eprintln!("HELD most (held voices, keys, voices) {most:?}; {}; stats {}", au["held"], au["stats"]);
    assert!(most.0 == 16 && most.1 == 1000 && most.2 <= 64, "(held voices, keys, voices) at most {most:?}");
    // Let go: the longest fade a hold may ask for is 10 s (the hostile ones asked for 1e38).
    let mut gone_after = None;
    for f in 0..720 {
        run(&mut e, 1);
        mix(&mut e.app, 1.0 / 60.0);
        let au = audio(&mut e.app);
        assert!(u(&au["held"]["voices"]) + u(&au["held"]["fading"]) <= 32 && u(&au["voices"]) <= 64, "{}", au["held"]);
        if gone_after.is_none() && u(&au["voices"]) == 0 {
            gone_after = Some(f);
        }
    }
    eprintln!("HELD every voice gone {gone_after:?} frames after the last hold");
    let au = audio(&mut e.app);
    assert_eq!((u(&au["held"]["keys"]), u(&au["held"]["voices"]), u(&au["held"]["fading"]), u(&au["voices"])), (0, 0, 0, 0), "{au}");
    assert_eq!(mix(&mut e.app, 0.25)["peak"].as_f64(), Some(0.0));
    assert_eq!(e.app.last_panic, None);
}

/// The table read again 1 000 times and an effect defined again 1 000 times while streams of
/// it run and are heard: the table stays the table, one voice stays one voice, the records
/// stay within their bound, and nothing is seen to turn on again. What the session holds on
/// the heap does not grow: natively the count falls by the bytes of the file that a worker
/// read and the engine freed, 900 times 13 KiB (so a leak smaller than that a reload would
/// not show here; the bound was 32 MiB of the whole process's resident size before).
#[test]
fn the_table_reloaded_a_thousand_times_stays_what_it_is() {
    let mut e = empty();
    gv_render::set_renderer_active(&mut e.app, "test");
    let weld =
        |n: u32| json!({"name": "weld", "loop": {"ref": "synth:arc", "volume": 0.5}, "particles": [{"count": 1 + n % 5, "life": 0.3}]});
    call(&mut e.app, "effect.define", weld(0));
    streamer(&mut e.app, "a", [0.0, 0.1], json!({"effect": "weld", "on": true, "rate": 60.0}));
    streamer(&mut e.app, "b", [0.1, 0.1], json!({"effect": "arc", "on": true, "rate": 60.0}));
    call(&mut e.app, "sim.resume", json!({}));
    run(&mut e, 30);
    let effects = call(&mut e.app, "effect.list", json!({}))["effects"].as_array().unwrap().len();
    let mut most = (0, 0);
    let mut heap = (0.0, 0.0);
    for i in 0..1000 {
        if i == 100 {
            heap.0 = held_mib();
        }
        call(&mut e.app, "assets.reload", json!({"path": "core:/tables/effects.json"}));
        call(&mut e.app, "effect.define", weld(i));
        run(&mut e, 1);
        mix(&mut e.app, 1.0 / 60.0);
        if i % 20 == 0 {
            let (st, au) = (stats(&mut e.app), audio(&mut e.app));
            most = (most.0.max(u(&st["particles"]["records"])), most.1.max(u(&au["held"]["voices"]) + u(&au["held"]["fading"])));
        }
    }
    let (st, au) = (stats(&mut e.app), audio(&mut e.app));
    heap.1 = held_mib();
    eprintln!(
        "RELOAD most (records, voices) {most:?}; held {}; particles {}; sounds {}; the session holds {:.2} MiB after 100 reloads, {:.2} after 1000",
        au["held"], st["particles"], au["sounds"], heap.0, heap.1
    );
    assert!(heap.1 - heap.0 < 4.0, "900 reloads of the table grew what the session holds by {:.2} MiB", heap.1 - heap.0);
    assert_eq!(call(&mut e.app, "effect.list", json!({}))["effects"].as_array().unwrap().len(), effects);
    assert_eq!(u(&st["streams"]["started"]), 2, "{st}");
    assert_eq!(u(&st["streams"]["emissions"]), 2 * 1030, "{st}");
    assert!(most.0 <= 200 && most.1 <= 4, "(records, voices) at most {most:?}");
    assert_eq!((u(&au["held"]["keys"]), u(&au["held"]["voices"])), (2, 2), "{}", au["held"]);
    assert_eq!(e.app.last_panic, None);
}

// ------------------------------------------------------------------------------------ hostile

/// What an error must be: structured, with a hint (or the schema, or names that are close).
fn refused(app: &mut App, m: &str, p: Value, what: &str) -> String {
    match app.call(m, p) {
        Ok(v) => panic!("{m} took {what}: {}", v.to_string().chars().take(200).collect::<String>()),
        Err(err) => {
            let d = &err.data;
            assert!(
                d.get("hint").is_some() || d.get("params_schema").is_some() || d.get("similar").is_some(),
                "{m}, {what}: no hint: {err}"
            );
            err.message.clone()
        }
    }
}

/// Sprites through `render.draw`, hostile: refused with a hint, nothing of a refused call is
/// drawn, and the frame's sprite list holds finite numbers only.
#[test]
fn hostile_sprites_are_refused_and_never_reach_the_frame() {
    let mut e = empty();
    gv_render::set_renderer_active(&mut e.app, "test");
    let long = "s".repeat(1_000_000);
    let ok = json!({"pos": [0.0, 0.0, 0.0], "half_length": 0.01});
    let with = |k: &str, v: Value| {
        let mut s = ok.clone();
        s[k] = v;
        json!({"sprites": [s]})
    };
    let cases: Vec<(&str, Value)> = vec![
        ("shape megabyte", with("shape", json!(long))),
        ("blend megabyte", with("blend", json!(long))),
        ("megabyte field", with(&long, json!(1))),
        ("pos 1e38", with("pos", json!([1e38, 0, 0]))),
        ("pos 1e39", with("pos", json!([1e39, 0, 0]))),
        ("pos -1e39", with("pos", json!([0, -1e39, 0]))),
        ("pos two", with("pos", json!([0, 0]))),
        ("pos null", with("pos", json!([0, null, 0]))),
        ("pos text", with("pos", json!("here"))),
        ("half 1e39", with("half_length", json!(1e39))),
        ("half -1", with("half_length", json!(-1))),
        ("half null", with("half_length", json!(null))),
        ("width 1e39", with("half_width", json!(1e39))),
        ("width -0.1", with("half_width", json!(-0.1))),
        ("axis zero", with("axis", json!([0, 0]))),
        ("axis 1e39", with("axis", json!([1e39, 0]))),
        ("axis 100k", with("axis", json!(vec![1.0; 100_000]))),
        ("color 17", with("color", json!([17, 0, 0, 1]))),
        ("color -1", with("color", json!([-1, 0, 0, 1]))),
        ("alpha 2", with("color", json!([1, 1, 1, 2]))),
        ("color 1e39", with("color", json!([1e39, 0, 0, 1]))),
        ("color three", with("color", json!([1, 1, 1]))),
        ("layer 32", with("layer", json!(32))),
        ("layer -1", with("layer", json!(-1))),
        ("layer 1e9", with("layer", json!(1e9))),
        ("shape 3", with("shape", json!(3))),
        ("sprites text", json!({"sprites": long})),
        ("sprites object", json!({"sprites": {"0": ok.clone()}})),
        ("100001 sprites", json!({"sprites": vec![ok.clone(); 100_001]})),
        ("100000 sprites", json!({"sprites": vec![ok.clone(); 100_000]})),
        ("16385 sprites", json!({"sprites": vec![ok.clone(); 16_385]})),
        ("seconds 1e38", json!({"sprites": [ok.clone()], "seconds": 1e38})),
        ("seconds -1", json!({"sprites": [ok.clone()], "seconds": -1})),
        ("the last of many", json!({"sprites": [ok.clone(), ok.clone(), {"pos": [0, 0, 0], "half_length": 1e39}]})),
    ];
    let mut big = Vec::new();
    for (name, p) in cases {
        let message = refused(&mut e.app, "render.draw", p, name);
        if message.len() > 4096 {
            big.push((name, message.len()));
        }
    }
    // The same megabyte in a field the stage did not add (the lines of render.draw).
    let old = e.app.call("render.draw", json!({"lines": [{"a": [0, 0, 0], "b": [1, 0, 0], long.clone(): 1}]})).unwrap_err();
    eprintln!("HOSTILE sprites: messages over 4 KiB: {big:?}; a megabyte in a line of before the stage: {} bytes", old.message.len());
    frame(&mut e);
    assert_eq!(frame_sprites(&e).0, 0, "something of a refused call is drawn");
    // The edges that are allowed are drawn, and are finite in the frame.
    let edges = json!({"sprites": [
        {"pos": [1e6, -1e6, 1e6], "half_length": 1000.0, "half_width": 1000.0, "color": [16, 16, 16, 1], "layer": 31},
        {"pos": [0, 0, 0], "half_length": 0.0, "half_width": 0.0, "color": [0, 0, 0, 0]},
        {"pos": [0, 0, 0], "half_length": 1e-30, "axis": [1e-30, 0], "shape": "spark", "blend": "add"},
        {"pos": [0, 0, 0], "half_length": 0.01, "axis": [1e6, -1e6], "shape": "puff"},
        {"pos": [0, 0, 0], "half_length": 0.01, "axis": [1e-39, 0]},
        {"pos": [0, 0, 0], "half_length": 0.01, "axis": [3e38, 3e38]},
    ], "seconds": 0});
    let r = e.app.call("render.draw", edges);
    eprintln!("HOSTILE sprites: the edges {r:?}");
    frame(&mut e);
    let f = e.app.world.runtime::<gv_render::RenderFrame>().unwrap();
    eprintln!(
        "HOSTILE sprites: {} of the edges in the frame: {:?}",
        f.sprites.len(),
        f.sprites.iter().map(|s| (s.axis, s.half_length)).collect::<Vec<_>>()
    );
    assert!(all_finite(&f.sprites), "a number that is none in the frame's sprites");
    assert!(
        f.sprites.iter().all(|s| s.axis == [0.0, 0.0] || (s.axis[0].hypot(s.axis[1]) - 1.0).abs() < 1e-3),
        "an axis in the frame is a unit vector or none"
    );
    drop(f);
    // The frame's own bound: 16 384 sprites of render.draw that stay and 4 096 particles.
    call(&mut e.app, "render.draw", json!({"sprites": vec![ok.clone(); 16_384], "seconds": 3600.0}));
    call(&mut e.app, "effect.define", json!({"name": "big", "particles": [{"count": 256, "life": 10.0}]}));
    for _ in 0..20 {
        call(&mut e.app, "effect.emit", json!({"effect": "big", "pos": [0.0, 0.1]}));
    }
    for _ in 0..3 {
        step(&mut e.app, 1);
        frame(&mut e);
        let (n, finite) = frame_sprites(&e);
        assert!(n == 16_384 && finite, "{n} sprites in a frame");
    }
    let rs = call(&mut e.app, "render.stats", json!({}))["stats"]["sprites"].clone();
    eprintln!("HOSTILE sprites: 16 384 drawn and 4 096 particles: {rs}");
    let fed: u64 = rs["feeders"].as_array().unwrap().iter().map(|f| u(&f["fed"])).sum();
    assert!(fed > 16_384 + 4000, "{rs}");
    assert_eq!(
        u(&rs["drawn"]) + u(&rs["dropped"]) + u(&rs["hidden"]),
        fed,
        "every sprite fed is drawn, hidden or counted as dropped: {rs}"
    );
    assert_eq!(e.app.last_panic, None);
}

/// `effect.Stream` through every door, `effect.define`, `effect.emit`: numbers a float cannot
/// hold, megabytes, 100 000 elements: refused with a hint, nothing changes; the edges that
/// are allowed give finite sprites and a finite mix within full scale.
#[test]
fn hostile_streams_and_definitions_are_refused() {
    let mut e = empty();
    gv_render::set_renderer_active(&mut e.app, "test");
    let app = &mut e.app;
    let long = "x".repeat(1_000_000);
    let target = streamer(app, "t", [0.0, 0.1], json!({"effect": "arc", "on": true, "rate": 60.0}));
    let before = app.state_hash_hex();
    let streams: Vec<(&str, Value)> = vec![
        ("rate 1e39", json!({"effect": "arc", "rate": 1e39})),
        ("rate -1e39", json!({"effect": "arc", "rate": -1e39})),
        ("rate 60.001", json!({"effect": "arc", "rate": 60.001})),
        ("strength 1e39", json!({"effect": "arc", "strength": 1e39})),
        ("pitch 1e39", json!({"effect": "arc", "pitch": 1e39})),
        ("pitch 0", json!({"effect": "arc", "pitch": 0})),
        ("offset 1e39", json!({"effect": "arc", "offset": [1e39, 0]})),
        ("offset 100k", json!({"effect": "arc", "offset": vec![0.0; 100_000]})),
        ("dir 1e39", json!({"effect": "arc", "dir": [0, -1e39]})),
        ("effect megabyte", json!({"effect": long})),
        ("effect empty", json!({"effect": ""})),
        ("effect null", json!({"effect": null})),
        ("on text", json!({"effect": "arc", "on": "yes"})),
        ("megabyte field", json!({"effect": "arc", long.clone(): 1})),
        ("drive scale 1e39", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "/angvel", "scale": 1e39}})),
        (
            "drive pitch 1e39",
            json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "/angvel", "pitch": [1e39, 1]}}),
        ),
        ("drive volume -1", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "/angvel", "volume": [-1, 1]}})),
        ("drive component megabyte", json!({"effect": "arc", "drive": {"component": long, "pointer": "/x"}})),
        ("drive pointer megabyte", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": format!("/{long}")}})),
        ("drive pointer no slash", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "angvel"}})),
        ("drive text", json!({"effect": "arc", "drive": "physics.Velocity/angvel"})),
    ];
    let mut big = Vec::new();
    for (name, s) in &streams {
        let m = [
            refused(app, "entity.spawn", json!({"components": {"core.Transform2D": {"pos": [0, 0]}, "effect.Stream": s}}), name),
            refused(app, "entity.set", json!({"entity": target, "components": {"effect.Stream": s}}), name),
            refused(app, "entity.patch", json!({"entity": target, "component": "effect.Stream", "pointer": "", "value": s}), name),
        ];
        big.extend(m.iter().filter(|m| m.len() > 4096).map(|m| (*name, m.len())));
        assert_eq!(app.state_hash_hex(), before, "{name}: a refused stream changed the world");
    }
    for (pointer, value) in [
        ("/rate", json!(1e39)),
        ("/strength", json!(-0.0001)),
        ("/effect", json!(long)),
        ("/offset/0", json!(1e39)),
        ("/drive", json!({"component": "a", "pointer": "b"})),
        ("/nope", json!(1)),
    ] {
        let m = refused(
            app,
            "entity.patch",
            json!({"entity": target, "component": "effect.Stream", "pointer": pointer, "value": value}),
            pointer,
        );
        big.extend((m.len() > 4096).then_some((pointer, m.len())));
        assert_eq!(app.state_hash_hex(), before, "{pointer}: a refused patch changed the world");
    }
    eprintln!("HOSTILE streams: messages over 4 KiB: {big:?}");
    // effect.define and effect.emit.
    let list = call(app, "effect.list", json!({}));
    let p = |k: &str, v: Value| {
        let mut row = json!({});
        row[k] = v;
        json!({"name": "probe", "particles": [row]})
    };
    let defs: Vec<(&str, Value)> = vec![
        ("count 0", p("count", json!(0))),
        ("count 257", p("count", json!(257))),
        ("count 1e39", p("count", json!(1e39))),
        ("count -1", p("count", json!(-1))),
        ("life 0", p("life", json!(0))),
        ("life 1e39", p("life", json!(1e39))),
        ("speed -1", p("speed", json!(-1))),
        ("speed 1e39", p("speed", json!(1e39))),
        ("spread 7", p("spread", json!(7))),
        ("gravity 1e39", p("gravity", json!(1e39))),
        ("drag -1", p("drag", json!(-1))),
        ("size 2", p("size", json!([2, 0]))),
        ("size 1e39", p("size", json!([0.1, 1e39]))),
        ("size 100k", p("size", json!(vec![0.1; 100_000]))),
        ("color 17", p("color", json!([[17, 0, 0, 1], [0, 0, 0, 0]]))),
        ("color 1e39", p("color", json!([[1, 1, 1, 1], [1, 1, 1e39, 0]]))),
        ("stretch 101", p("stretch", json!(101))),
        ("stretch 1e39", p("stretch", json!(1e39))),
        ("from 1e39", p("from", json!(1e39))),
        ("from -1", p("from", json!(-1))),
        ("shape megabyte", p("shape", json!(long))),
        ("blend megabyte", p("blend", json!(long))),
        ("surface megabyte", p("surface", json!(long))),
        ("megabyte field", p(&long, json!(1))),
        ("9 recipes", json!({"name": "probe", "particles": vec![json!({}); 9]})),
        ("100k recipes", json!({"name": "probe", "particles": vec![json!({}); 100_000]})),
        ("name megabyte", json!({"name": long})),
        ("name upper", json!({"name": "Probe"})),
        ("doc megabyte", json!({"name": "probe", "doc": long})),
        ("loop megabyte", json!({"name": "probe", "loop": {"ref": format!("synth:arc?freq={long}")}})),
        ("loop freq nan", json!({"name": "probe", "loop": {"ref": "synth:arc?freq=nan"}})),
        ("loop freq inf", json!({"name": "probe", "loop": {"ref": "synth:hum?freq=inf"}})),
        ("loop freq 1e39", json!({"name": "probe", "loop": {"ref": "synth:hum?freq=1e39"}})),
        ("loop volume 1e39", json!({"name": "probe", "loop": {"ref": "synth:arc", "volume": 1e39}})),
        ("loop pitch 1e39", json!({"name": "probe", "loop": {"ref": "synth:arc", "pitch": 1e39}})),
        ("loop fade_in 1e39", json!({"name": "probe", "loop": {"ref": "synth:arc", "fade_in": 1e39}})),
        ("loop fade_out -1", json!({"name": "probe", "loop": {"ref": "synth:arc", "fade_out": -1}})),
        ("loop refs 100k", json!({"name": "probe", "loop": {"ref": vec!["synth:arc"; 100_000]}})),
    ];
    let mut big = Vec::new();
    for (name, def) in defs {
        let m = refused(app, "effect.define", def, name);
        big.extend((m.len() > 4096).then_some((name, m.len())));
    }
    eprintln!("HOSTILE define: messages over 4 KiB: {big:?}");
    assert_eq!(call(app, "effect.list", json!({})), list, "a refused definition changed the table");
    for (name, p) in [
        ("pos 1e39", json!({"effect": "arc", "pos": [1e39, 0]})),
        ("pos 1e7", json!({"effect": "arc", "pos": [1e7, 0]})),
        ("strength 1e39", json!({"effect": "arc", "pos": [0, 0], "strength": 1e39})),
        ("strength -1", json!({"effect": "arc", "pos": [0, 0], "strength": -1})),
        ("dir 1e39", json!({"effect": "arc", "pos": [0, 0], "dir": [1e39, 0]})),
        ("pitch 9", json!({"effect": "arc", "pos": [0, 0], "pitch": 9})),
        ("layer 1e39", json!({"effect": "arc", "pos": [0, 0], "layer": 1e39})),
        ("effect megabyte", json!({"effect": long, "pos": [0, 0]})),
        ("pos 100k", json!({"effect": "arc", "pos": vec![0.0; 100_000]})),
    ] {
        refused(app, "effect.emit", p, name);
    }
    assert_eq!(app.state_hash_hex(), before);
    // The edges that are allowed, at once: seen and finite.
    call(
        app,
        "effect.define",
        json!({"name": "edge", "loop": {"ref": "synth:hum?freq=400&harmonics=1&gain=1", "volume": 1.0, "pitch": 8.0, "fade_in": 0.0, "fade_out": 0.0},
        "particles": [{"count": 256, "life": 10.0, "speed": 100.0, "spread": 0.0, "gravity": -10.0, "drag": 0.0, "size": [1.0, 1.0], "color": [[16, 16, 16, 1], [0, 0, 0, 0]], "stretch": 100.0, "shape": "spark", "blend": "add"},
                      {"count": 256, "life": 0.01, "speed": 0.0, "size": [0.0, 0.0], "stretch": 100.0, "drag": 100.0}]}),
    );
    streamer(
        app,
        "edge",
        [1.0e6, -1.0e6],
        json!({"effect": "edge", "on": true, "rate": 60.0, "strength": 1.0, "pitch": 8.0, "offset": [100.0, -100.0], "dir": [1.0e6, 1.0e6],
        "drive": {"component": "core.Transform2D", "pointer": "/pos/0", "scale": 1.0e9, "pitch": [0.05, 8.0], "volume": [0.0, 1.0]}}),
    );
    call(
        app,
        "effect.emit",
        json!({"effect": "edge", "pos": [-1.0e6, 1.0e6], "strength": 1.0, "dir": [-1.0e6, 1.0e-30], "pitch": 8.0, "layer": -2147483648i64}),
    );
    call(app, "effect.emit", json!({"effect": "edge", "pos": [0.0, 0.0], "strength": 1.0, "dir": [0.0, 1.0]}));
    call(app, "sim.resume", json!({}));
    let mut seen = 0;
    for _ in 0..120 {
        run(&mut e, 1);
        let (sprites, finite) = frame_sprites(&e);
        assert!(finite, "a number that is none in the frame's sprites");
        seen = seen.max(sprites);
        let r = mix(&mut e.app, 1.0 / 60.0);
        assert!(r["peak"].as_f64().is_some_and(|p| p.is_finite() && p <= 1.0), "what is mixed is finite and within full scale: {r}");
    }
    let rs = call(&mut e.app, "render.stats", json!({}))["stats"]["sprites"].clone();
    eprintln!("HOSTILE edge: {seen} sprites at most in a frame; render.stats {rs}; held {}", audio(&mut e.app)["held"]);
    assert!(seen > 0, "the edges that are allowed are seen");
    assert_eq!(e.app.last_panic, None);
}

/// The parameters of the two new synths, hostile: refused with a hint; at their edges the
/// sound is finite and within full scale.
#[test]
fn hostile_synth_parameters_are_refused_and_the_edges_are_finite() {
    let mut e = empty();
    let app = &mut e.app;
    let long = "9".repeat(1_000_000);
    let (mut big, mut played) = (Vec::new(), Vec::new());
    for kind in ["arc", "hum"] {
        for q in [
            "freq=nan",
            "freq=NaN",
            "freq=inf",
            "freq=-inf",
            "freq=infinity",
            "freq=-1",
            "freq=0",
            "freq=1e38",
            "freq=1e39",
            "freq=401",
            "freq=",
            "freq",
            "freq=4e1x",
            "gain=nan",
            "gain=inf",
            "gain=-0.5",
            "gain=1e39",
            "gain=1e309",
            "seed=-1",
            "seed=1e30",
            "seed=nan",
            "seed=1.5",
            "nope=1",
            "freq=100&freq=nan",
            "hiss=nan",
            "hiss=1e39",
            "hiss=-1",
            "crackle=nan",
            "crackle=inf",
            "crackle=1e39",
            "harmonics=nan",
            "harmonics=-1",
            "harmonics=1e39",
        ] {
            let sound = format!("synth:{kind}?{q}");
            match app.call("audio.play", json!({"sound": sound})) {
                Ok(v) => {
                    let m = mix(app, 0.1);
                    assert!(m["peak"].as_f64().is_some_and(|p| p.is_finite() && p <= 1.0), "{sound}: {m}");
                    call(app, "audio.stop", json!({"voice": v["voice"]}));
                    mix(app, 0.2);
                    played.push(sound);
                }
                Err(err) => {
                    assert!(err.data.get("hint").is_some() || err.data.get("similar").is_some(), "{sound}: no hint: {err}");
                    big.extend((err.message.len() > 4096).then_some((sound, err.message.len())));
                }
            }
        }
        let sound = format!("synth:{kind}?freq={long}");
        let err = app.call("audio.play", json!({"sound": sound})).unwrap_err();
        big.extend((err.message.len() > 4096).then_some((format!("synth:{kind}?freq=<megabyte>"), err.message.len())));
    }
    eprintln!("HOSTILE synth: messages over 4 KiB: {big:?}; played: {played:?}");
    assert!(!played.iter().any(|s| ["nan", "NaN", "inf", "1e3", "=-", "nope", "x"].iter().any(|bad| s.contains(bad))), "{played:?}");
    assert_eq!(u(&audio(app)["voices"]), 0, "nothing of a refused sound plays");
    for sound in [
        "synth:arc?freq=40&hiss=0&crackle=0&gain=1",
        "synth:arc?freq=400&hiss=1&crackle=1&gain=1",
        "synth:arc?freq=400&hiss=1&crackle=1&gain=0",
        "synth:hum?freq=20&harmonics=0&gain=1",
        "synth:hum?freq=400&harmonics=1&gain=1",
        "synth:hum?freq=400&harmonics=1&gain=0&seed=1000000",
    ] {
        let mut worst = 0.0f64;
        for pitch in [0.05, 1.0, 8.0] {
            let v = app
                .call("audio.play", json!({"sound": sound, "volume": 1.0, "pitch": pitch, "loop": true}))
                .unwrap_or_else(|err| panic!("{sound}: {err}"));
            let m = mix(app, 0.5);
            let peak = m["peak"].as_f64().unwrap_or(f64::NAN);
            assert!(peak.is_finite() && m["rms"].as_f64().is_some_and(f64::is_finite), "{sound} at pitch {pitch}: {m}");
            worst = worst.max(peak);
            call(app, "audio.stop", json!({"voice": v["voice"]}));
            mix(app, 0.2);
        }
        eprintln!("HOSTILE synth: {sound}: peak {worst:.3}");
        assert!(worst <= 1.0, "{sound}: peak {worst}");
    }
    assert_eq!(app.last_panic, None);
}

/// Files, hostile: a table file with a field that is none (a megabyte where a word belongs,
/// a number no float holds, 100 000 elements, a megabyte that is no JSON) is left out whole
/// and listed once; a kind file with such a stream is left out of the catalog; a scene file
/// with one fails as a whole with a hint and changes nothing. The good ones beside them load.
#[test]
fn hostile_files_are_left_out_or_refused() {
    let long = "m".repeat(1_000_000);
    let root = tmp("files");
    let tables: Vec<(&str, String)> = vec![
        ("shape", json!({"effects": {"t_shape": {"particles": [{"shape": long}]}}}).to_string()),
        ("count", json!({"effects": {"t_count": {"particles": [{"count": 1e39}]}}}).to_string()),
        ("life", r#"{"effects": {"t_life": {"particles": [{"life": 1e999}]}}}"#.to_string()),
        ("color", json!({"effects": {"t_color": {"particles": [{"color": vec![0.5; 100_000]}]}}}).to_string()),
        ("from", json!({"effects": {"t_from": {"particles": [{"from": 1e39}]}}}).to_string()),
        ("rows", json!({"effects": {"t_rows": {"particles": vec![json!({}); 100_000]}}}).to_string()),
        ("loop", json!({"effects": {"t_loop": {"loop": {"ref": format!("synth:arc?freq={long}")}}}}).to_string()),
        ("loopnan", json!({"effects": {"t_loopnan": {"loop": {"ref": "synth:hum?freq=nan"}}}}).to_string()),
        ("name", json!({"effects": {long.clone(): {}}}).to_string()),
        ("field", json!({"effects": {"t_field": {long.clone(): 1}}}).to_string()),
        ("garbage", "{".repeat(1_000_000)),
        ("deep", format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000))),
    ];
    for (name, text) in &tables {
        package(&root, &format!("bad_{name}"), &[("tables/effects.json", text.clone())]);
    }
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
    let bad: Vec<(&str, Value)> = vec![
        ("rate", json!({"effect": "arc", "rate": 1e39})),
        ("effect", json!({"effect": long})),
        ("pointer", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": format!("/{long}")}})),
        ("offset", json!({"effect": "arc", "offset": vec![0.0; 100_000]})),
        ("field", json!({"effect": "arc", long.clone(): true})),
        ("scale", json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "/angvel", "scale": -1e39}})),
    ];
    let mut files: Vec<(String, String)> = vec![
        ("scenes/good.scene.json".into(), scene(json!({"effect": "arc", "on": true, "rate": 60.0}))),
        ("prefabs/kinds/burning.prefab.json".into(), kind(json!({"effect": "arc", "on": true, "rate": 30.0}))),
        (
            "tables/effects.json".into(),
            json!({"effects": {"t_fine": {"particles": [{"count": 3}], "loop": {"ref": "synth:hum?freq=50"}}}}).to_string(),
        ),
    ];
    for (name, stream) in &bad {
        files.push((format!("scenes/bad_{name}.scene.json"), scene(stream.clone())));
        files.push((format!("prefabs/kinds/bad_{name}.prefab.json"), kind(stream.clone())));
    }
    let files: Vec<(&str, String)> = files.iter().map(|(n, t)| (n.as_str(), t.clone())).collect();
    package(&root, "junk", &files);
    let mut e = engine_from(&[packages(), root], None);
    gv_render::set_renderer_active(&mut e.app, "test");
    let app = &mut e.app;
    step(app, 30);
    // The tables.
    let list = call(app, "effect.list", json!({}));
    let names: Vec<&str> = list["effects"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert!(
        names.contains(&"t_fine") && names.contains(&"arc") && !names.iter().any(|n| n.starts_with("t_") && *n != "t_fine"),
        "{} effects",
        names.len()
    );
    let skipped = list["skipped"].as_array().unwrap();
    let mut sizes = Vec::new();
    for (name, _) in &tables {
        let file = format!("bad_{name}:/tables/effects.json");
        let mine: Vec<&Value> = skipped.iter().filter(|x| x["file"] == file.as_str()).collect();
        assert_eq!(mine.len(), 1, "{file} is listed {} times", mine.len());
        let reason = mine[0]["reason"].as_str().unwrap();
        assert!(!reason.is_empty(), "{file}");
        sizes.push((*name, reason.len()));
    }
    assert_eq!(skipped.len(), tables.len());
    eprintln!("FILES tables: the reasons, bytes: {sizes:?}");
    // The kinds.
    let catalog = call(app, "build.catalog", json!({}));
    let left_out: Vec<(String, usize)> = catalog["skipped"]
        .as_array()
        .map(|a| a.iter().map(|x| (x["file"].as_str().unwrap().to_string(), x["reason"].as_str().unwrap().len())).collect())
        .unwrap_or_default();
    for (name, _) in &bad {
        assert_eq!(
            left_out.iter().filter(|(f, _)| f.ends_with(&format!("/bad_{name}.prefab.json"))).count(),
            1,
            "bad_{name}: {left_out:?}"
        );
        let err = app.call("build.spawn", json!({"kind": format!("bad_{name}"), "pos": [0.0, 0.2], "layer": 1})).unwrap_err();
        assert!(err.data.get("hint").is_some() || err.data.get("similar").is_some(), "{err}");
    }
    eprintln!("FILES kinds left out: {left_out:?}");
    let burning = spawn(app, "burning", [0.1, 0.2], 1);
    step(app, 10);
    assert_eq!(call(app, "effect.streams", json!({"entity": burning}))["streams"][0]["emissions"], 5);
    // The scenes.
    let mut sizes = Vec::new();
    for (name, _) in &bad {
        let before = app.state_hash_hex();
        let err = app.call("scene.load", json!({"path": format!("junk:/scenes/bad_{name}.scene.json"), "clear": true})).unwrap_err();
        assert!(err.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "bad_{name}: no hint");
        assert_eq!(app.state_hash_hex(), before, "bad_{name}: a scene that failed changed the world");
        sizes.push((*name, err.message.len()));
    }
    eprintln!("FILES scenes: the messages, bytes: {sizes:?}");
    call(app, "scene.load", json!({"path": "junk:/scenes/good.scene.json", "clear": true}));
    step(app, 5);
    frame(&mut e);
    assert!(frame_sprites(&e).0 > 0 && frame_sprites(&e).1);
    assert_eq!(e.app.last_panic, None);
}

// ------------------------------------------------------------------------------------ cost

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

/// The median of each system's time over `frames` frames of the running game, ms.
fn frame_cost(e: &mut Engine, systems: &[&str], frames: usize) -> Vec<f64> {
    let mut all: Vec<Vec<f64>> = vec![Vec::new(); systems.len()];
    for _ in 0..frames {
        assert_eq!(e.frame(TICK), Step::Continue);
        for (i, s) in systems.iter().enumerate() {
            all[i].push(e.app.perf.systems.get(*s).map_or(0.0, |p| p.last_ms));
        }
    }
    all.into_iter().map(median).collect()
}

/// The cost of a drive does not grow with what else its component holds: the level is one
/// number read at a JSON pointer inside the component (`World::get_json_at`), in every frame,
/// for each of up to 32 loops (and once for every row of `effect.streams`). A script that
/// keeps the level of its own loop in its `vars` next to a table of its own is the plain way
/// for a mod to drive a hum: here the same 32 loops, the same pointer `/vars/x`, with and
/// without a megabyte beside it in `vars`. (Read with `World::get_json`, which writes the
/// whole component out as JSON, the frame paid for the megabyte 32 times.)
#[test]
fn the_cost_of_a_drive_does_not_grow_with_what_else_the_component_holds() {
    let cost = |extra: usize| {
        let root = tmp(&format!("drive{extra}"));
        package(&root, "rev", &[("scripts/idle.lua", "function on_spawn(self) end\n".into())]);
        let mut e = engine_from(&[packages(), root], Some("none"));
        for i in 0..32 {
            let c = json!({
                "core.Transform2D": {"pos": [0.0, 0.01 * i as f32]},
                "script.Script": {"src": "rev:/scripts/idle.lua", "vars": {"x": 0.5, "table": "y".repeat(extra)}},
                "effect.Stream": {"effect": "motor_hum", "on": true, "drive": {"component": "script.Script", "pointer": "/vars/x"}},
            });
            call(&mut e.app, "entity.spawn", json!({"components": c}));
        }
        call(&mut e.app, "sim.resume", json!({}));
        run(&mut e, 30);
        let ms = (0..5).map(|_| frame_cost(&mut e, &["effect.loops"], 60)[0]).fold(f64::MAX, f64::min);
        let st = stats(&mut e.app);
        assert_eq!((u(&st["streams"]["drive_faults"]), u(&audio(&mut e.app)["held"]["keys"])), (0, 32), "{st}");
        let row = call(&mut e.app, "effect.streams", json!({"limit": 1}))["streams"][0]["drive"]["level"].as_f64();
        assert_eq!(row, Some(0.5));
        ms
    };
    let (small, large) = (cost(0), cost(1_000_000));
    eprintln!(
        "DRIVE effect.loops with 32 driven loops: {small:.4} ms a frame; with a megabyte beside the level in each component: {large:.4} ms"
    );
    assert!(
        large < small * 4.0 + 0.05,
        "32 drives cost {small:.4} ms a frame, and {large:.4} ms with a megabyte beside the number they read"
    );
}
