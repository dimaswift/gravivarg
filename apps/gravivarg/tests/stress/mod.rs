//! What the stress tests share (tests/joint_stress.rs, tests/joint_stress_rules.rs): a paused
//! nogpu engine with the workshop's solver settings or with the defaults, a rod welded to a
//! post, and an ear for `joint_broke`.
#![allow(dead_code)]
use gv_core::{App, Entity, Signal, Stage, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::PhysicsState;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const DT: f64 = 1.0 / 60.0;
/// From the middle of a `rod_11` to its end, m: it is 111 mm long.
pub const HALF: f32 = 0.0555;
/// The same for a `rod_5` (51 mm).
pub const HALF_5: f32 = 0.0255;

pub fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// The solver settings a scene runs with, and the gravity that goes with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rig {
    /// The workshop's: 8 substeps of one solver iteration, centimetre parts, gravity 0.981.
    Workshop,
    /// gv's defaults (rapier's): one step of four iterations, gravity 9.81.
    Defaults,
}

pub const RIGS: [Rig; 2] = [Rig::Workshop, Rig::Defaults];

impl Rig {
    pub fn g(self) -> f32 {
        match self {
            Rig::Workshop => 0.981,
            Rig::Defaults => 9.81,
        }
    }
}

/// An empty folder for a test's packages (one per test and per target).
pub fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_stress").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// `<root>/<id>/`: a package that depends on core, with `files` (paths relative to it).
pub fn package(root: &Path, id: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    let write = |path: PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    };
    write(dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(dir.join(rel), text);
    }
}

/// Paused nogpu engine set up like the game executable, with an empty world, the rig's solver
/// settings and gravity, and the packages of `extra` over the game's.
pub fn engine_over(rig: Rig, extra: &[&Path]) -> Engine {
    let mut roots = vec![packages().display().to_string()];
    roots.extend(extra.iter().map(|r| r.display().to_string()));
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", "--scene=none", &format!("--packages={}", roots.join(","))]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2 && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    apply_rig(&mut e.app, rig);
    e
}

/// The rig's solver settings and gravity (again, after a scene was loaded).
pub fn apply_rig(app: &mut App, rig: Rig) {
    if rig == Rig::Workshop {
        let path = packages().join("core/scenes/workshop.scene.json");
        let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        call(app, "physics.settings", scene["resources"]["physics.Settings"].clone());
    } else {
        call(app, "physics.settings", serde_json::to_value(gv_physics::Settings::default()).unwrap());
    }
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -rig.g()]}));
}

pub fn engine(rig: Rig) -> Engine {
    engine_over(rig, &[])
}

pub fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {p}: {e}"))
}

/// The call is refused with `code` and a hint, and leaves the state as it was (its hash).
pub fn refused(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    let before = app.state_hash_hex();
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should be refused"));
    assert_eq!(e.code, code, "{m} {p}: {e:?}");
    assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint in {e:?}");
    assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refusal changed the state");
    e
}

pub fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

pub fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

pub fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

pub fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a count: {v}"))
}

pub fn tf(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose"))
}

pub fn pos(app: &App, e: Entity) -> [f32; 2] {
    tf(app, e).pos
}

pub fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

pub fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

pub fn spawn_turned(app: &mut App, kind: &str, at: [f32; 2], layer: i32, rot: f32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "rot": rot}))["entity"])
}

pub fn make(app: &mut App, p: Value) -> Entity {
    let r = call(app, "joint.make", p.clone());
    assert_eq!(r["made"], p["kind"], "{r}");
    ent(&r["connector"])
}

pub fn info(app: &mut App, e: Entity) -> Value {
    call(app, "joint.info", json!({"joint": e}))
}

pub fn mass(app: &mut App, e: Entity) -> f32 {
    f(&call(app, "physics.body", json!({"entity": e}))["mass"])
}

/// Linear speed of a body, m/s, and its spin, rad/s.
pub fn speed(app: &mut App, e: Entity) -> (f32, f32) {
    let b = call(app, "physics.body", json!({"entity": e}));
    let v = &b["linvel"];
    ((f(&v[0]).powi(2) + f(&v[1]).powi(2)).sqrt(), f(&b["angvel"]).abs())
}

/// The component of `e` named `name`, as JSON (null: it has none).
pub fn component(app: &mut App, e: Entity, name: &str) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"].get(name).cloned().unwrap_or(Value::Null)
}

pub fn alive(app: &App, e: Entity) -> bool {
    app.world.is_alive(e)
}

/// The joint's load now: (size of the force, size of the torque, solved in the last tick).
pub fn load(app: &App, j: Entity) -> (f32, f32, bool) {
    let l = app.world.resource::<PhysicsState>().joint_load(j).unwrap_or_else(|| panic!("joint {j} has no load"));
    ((l.force[0] * l.force[0] + l.force[1] * l.force[1]).sqrt(), l.torque.abs(), l.solved)
}

/// The body of `e` is asleep.
pub fn sleeping(app: &App, e: Entity) -> bool {
    let st = app.world.resource::<PhysicsState>();
    st.body_handle(e).and_then(|h| st.world.bodies.get(h)).is_some_and(|b| b.is_sleeping())
}

/// A fixed block 20 × 20 mm on every layer whose right face is at `x`, centred at height `y`.
pub fn post(app: &mut App, x: f32, y: f32) -> Entity {
    post_at(app, [x - 0.01, y])
}

/// A fixed block 20 × 20 mm on every layer, its middle at `at`.
pub fn post_at(app: &mut App, at: [f32; 2]) -> Entity {
    let c = json!({
        "core.Transform2D": {"pos": at},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.01]}}, "friction": 0.8},
    });
    ent(&call(app, "entity.spawn", json!({"name": "post", "components": c}))["entity"])
}

pub fn keep_awake(app: &mut App, e: Entity) {
    call(app, "entity.patch", json!({"entity": e, "component": "physics.RigidBody", "pointer": "/can_sleep", "value": false}));
}

/// The `joint.Stress` of a connector (None: it has none).
pub fn stress_of(app: &App, connector: Entity) -> Option<gravivarg::joint::Stress> {
    app.world.get_cloned::<gravivarg::joint::Stress>(connector)
}

/// What a `rod_5` weighs, kg (its kind file).
pub const ROD_5_KG: f32 = 0.0096382545;

/// The kind file of the base game as JSON.
pub fn kind_file(kind: &str) -> Value {
    let path = packages().join(format!("core/prefabs/kinds/{kind}.prefab.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

/// The base game's `tables/tools.json` with the join verb of `tool` that makes `kind` making it
/// with `stress`, in one tick of work: a package's table with that row replaces the base
/// game's tool of that name (docs/systems/tool.md).
pub fn stressed_tool_table(tool: &str, kind: &str, stress: Value) -> String {
    let path = packages().join("core/tables/tools.json");
    let table: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut row = table["tools"][tool].clone();
    let join = row["verbs"]
        .as_array_mut()
        .unwrap_or_else(|| panic!("no tool {tool} in {path:?}"))
        .iter_mut()
        .filter_map(|v| v.get_mut("join"))
        .find(|j| j["makes"]["kind"] == kind)
        .unwrap_or_else(|| panic!("{tool} has no join that makes a {kind}"));
    join["makes"] = json!({"kind": kind, "stress": stress});
    join["ticks"] = json!(1);
    json!({"doc": "A test's tool whose joins state their limits", "tools": {tool: row}}).to_string()
}

/// A fixed floor on every layer: its top at `y`, from `x0` to `x1`.
pub fn floor(app: &mut App, x0: f32, x1: f32, y: f32) -> Entity {
    let c = json!({
        "core.Transform2D": {"pos": [(x0 + x1) * 0.5, y - 0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [(x1 - x0) * 0.5, 0.01]}}, "friction": 0.8},
    });
    ent(&call(app, "entity.spawn", json!({"name": "floor", "components": c}))["entity"])
}

/// A beam held by one end: a `rod_11` (m, L = 111 mm) along +x from [0, `y`], welded there to
/// a post that stands half a millimetre off its end.
pub struct Beam {
    pub post: Entity,
    pub rod: Entity,
    pub weld: Entity,
    /// Its weight m·g, N.
    pub force: f32,
    /// m·g·L/2, N·m: the weight at half the beam's length.
    pub torque: f32,
}

/// The weld point of a [`beam`] at height `y`.
pub fn seam(y: f32) -> [f32; 2] {
    [0.0, y]
}

/// The post and the rod of a [`Beam`], not yet welded.
pub fn beam_parts(app: &mut App, y: f32, layer: i32) -> (Entity, Entity) {
    let p = post(app, -0.0005, y);
    let rod = spawn(app, "rod_11", [HALF, y], layer);
    (p, rod)
}

/// A [`Beam`] at height `y`, welded with `limits` merged into `joint.make` (`strength`,
/// `stress`; `{}`: no Stress).
pub fn beam(app: &mut App, rig: Rig, y: f32, limits: Value) -> Beam {
    let (post, rod) = beam_parts(app, y, 1);
    let mut p = json!({"kind": "weld", "a": post, "b": rod, "at": seam(y)});
    for (k, v) in limits.as_object().expect("limits: an object") {
        p[k] = v.clone();
    }
    let weld = make(app, p);
    let m = mass(app, rod);
    Beam { post, rod, weld, force: m * rig.g(), torque: m * rig.g() * HALF }
}

/// A [`beam`] whose post the rod passes through (its collider meets nothing): a bend turns
/// the rod all the way round, nothing in its way.
pub fn free_beam(app: &mut App, rig: Rig, y: f32, limits: Value) -> Beam {
    let b = beam(app, rig, y, limits);
    call(app, "entity.patch", json!({"entity": b.post, "component": "physics.Collider", "pointer": "/mask", "value": 0}));
    b
}

/// Every `joint_broke` a tick sent, with the tick: (tick, entity it went to, data). Ticks
/// are counted as `sim.step` counts them: the first tick is 1 (`world.tick` once it ran).
pub type Heard = Rc<RefCell<Vec<(u64, Entity, Value)>>>;

/// Listen for `joint_broke`: a system at the start of PostTick copies the tick's signals
/// (before the scripts get them and the tick ends).
pub fn ear(app: &mut App) -> Heard {
    let heard: Heard = Rc::new(RefCell::new(Vec::new()));
    let into = heard.clone();
    app.add_system(Stage::PostTick, "test.ear", 1, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<Signal>().iter().filter(|s| s.name == "joint_broke") {
            into.borrow_mut().push((tick, s.entity, s.data.clone()));
        }
    });
    heard
}

/// The breaks of `effect.recent`: (tick, effect, strength, entity); ticks counted as [`ear`]
/// counts them.
pub fn break_effects(app: &mut App) -> Vec<(u64, String, f32, Value)> {
    let r = call(app, "effect.recent", json!({"limit": 256}));
    r["bursts"]
        .as_array()
        .unwrap_or_else(|| panic!("effect.recent: {r}"))
        .iter()
        .filter(|b| b["source"] == "break")
        .map(|b| (u(&b["tick"]) + 1, b["effect"].as_str().unwrap().to_string(), f(&b["strength"]), b["entity"].clone()))
        .collect()
}

/// `got` is within `tol` (a fraction) of `want`.
#[track_caller]
pub fn near(what: &str, got: f32, want: f32, tol: f32) {
    assert!((got - want).abs() <= tol * want.abs(), "{what}: {got}, expected {want} within {:.1} %", tol * 100.0);
}

/// A chain hanging from a fixed post at height `top`: `n` bodies one under the other, each
/// welded to the one above it (the first to the post), half a millimetre apart. Blocks
/// (24 mm, 6 g), but for `heavy`, which is a `weight` (16 mm high, 40 g). The welds carry no
/// Stress.
pub struct Chain {
    /// The welds, the top one first: weld `i` holds body `i` and all below it.
    pub welds: Vec<Entity>,
    pub bodies: Vec<Entity>,
    /// The mass that hangs on each weld, kg.
    pub below: Vec<f32>,
}

pub fn chain(app: &mut App, n: usize, heavy: Option<usize>, top: f32) -> Chain {
    let c = json!({
        "core.Transform2D": {"pos": [0.0, top + 0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.02, 0.01]}}, "friction": 0.8},
    });
    let mut above = ent(&call(app, "entity.spawn", json!({"name": "post", "components": c}))["entity"]);
    let (mut welds, mut bodies, mut masses) = (Vec::new(), Vec::new(), Vec::new());
    let mut y = top;
    for i in 0..n {
        let (kind, height) = if heavy == Some(i) { ("weight", 0.016) } else { ("block", 0.024) };
        let seam = y - 0.00025;
        let body = spawn(app, kind, [0.0, y - 0.0005 - height * 0.5], 1);
        welds.push(make(app, json!({"kind": "weld", "a": above, "b": body, "at": [0.0, seam]})));
        masses.push(mass(app, body));
        bodies.push(body);
        above = body;
        y -= 0.0005 + height;
    }
    let mut below = vec![0.0; n];
    let mut sum = 0.0;
    for i in (0..n).rev() {
        sum += masses[i];
        below[i] = sum;
    }
    Chain { welds, bodies, below }
}

/// The largest difference of a weld of `c` from its static load (what hangs on it), as a
/// fraction of it.
pub fn chain_off(app: &App, rig: Rig, c: &Chain) -> f32 {
    c.welds.iter().enumerate().map(|(i, w)| (load(app, *w).0 / (c.below[i] * rig.g()) - 1.0).abs()).fold(0.0f32, f32::max)
}

/// Bring a [`chain`] made in one go to rest: kept awake and damped until every link is within
/// half a percent of its static load for a second, then the damping is taken off again and it
/// hangs 30 ticks more.
pub fn settle(app: &mut App, rig: Rig, c: &Chain) {
    let damp = |app: &mut App, d: f32| {
        for b in &c.bodies {
            call(app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/linear_damping", "value": d}));
        }
    };
    damp(app, 5.0);
    for b in &c.bodies {
        keep_awake(app, *b);
    }
    let mut calm = 0;
    for _ in 0..2000 {
        step(app, 1);
        calm = if chain_off(app, rig, c) < 0.005 { calm + 1 } else { 0 };
        if calm == 60 {
            break;
        }
    }
    assert_eq!(calm, 60, "{rig:?}: the chain settles ({} off)", chain_off(app, rig, c));
    damp(app, 0.0);
    step(app, 30);
    assert!(chain_off(app, rig, c) < 0.005, "{rig:?}: at rest without damping: {}", chain_off(app, rig, c));
}
