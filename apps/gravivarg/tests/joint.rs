//! Stage 4 of ADR 0009, part A: one vocabulary of connectors and one maker (`joint.make`),
//! driven through the API only on a paused nogpu engine (docs/systems/joint.md). Runs natively
//! and as wasm under node (`cargo wtest -p gravivarg`). The connectivity rules and the layer
//! changes are in tests/joint_sets.rs.
use gravivarg::build::{FastenerKind, MAX_CONNECTORS, RAIL_PAST, SPRING_DRAWN};
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};

const DT: f64 = 1.0 / 60.0;
/// The workshop's gravity (scale 10), m/s².
const G: f32 = 0.981;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game executable, with an empty world.
fn engine() -> Engine {
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", "--scene=none", &format!("--packages={}", packages())]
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
    let path = format!("{}/core/scenes/workshop.scene.json", packages());
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap();
    call(&mut e.app, "physics.settings", scene["resources"]["physics.Settings"].clone());
    e
}

/// Empty world without gravity: parts stay where they are put.
fn space() -> Engine {
    let mut e = engine();
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Empty world with the workshop's gravity and nothing to stand on.
fn falling() -> Engine {
    let mut e = engine();
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, -G]}));
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

/// The call is refused with `code` and a hint, and leaves the state as it was (its hash).
fn refused(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    let before = app.state_hash_hex();
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should be refused"));
    assert_eq!(e.code, code, "{m} {p}: {e:?}");
    assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint in {e:?}");
    assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refusal changed the state");
    e
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort();
    v
}

fn tf(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose"))
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    tf(app, e).pos
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

/// How long a spring is drawn: its band, modelled [`SPRING_DRAWN`] long, scaled along itself.
fn band(app: &App, spring: Entity) -> f32 {
    app.world.get::<gv_render::Visual>(spring).unwrap().scale[0] * SPRING_DRAWN
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn make(app: &mut App, p: Value) -> Entity {
    let r = call(app, "joint.make", p.clone());
    assert_eq!(r["made"], p["kind"], "{r}");
    assert!(r["note"].as_str().is_some_and(|n| n.starts_with(p["kind"].as_str().unwrap())), "{r}");
    ent(&r["connector"])
}

fn info(app: &mut App, e: Entity) -> Value {
    call(app, "joint.info", json!({"joint": e}))
}

fn mass(app: &mut App, e: Entity) -> f32 {
    f(&call(app, "physics.body", json!({"entity": e}))["mass"])
}

fn fasteners(app: &mut App) -> Vec<Value> {
    call(app, "build.state", json!({}))["fasteners"].as_array().unwrap().clone()
}

fn connectors(app: &mut App) -> u64 {
    call(app, "joint.list", json!({}))["count"].as_u64().unwrap()
}

fn warnings(app: &mut App, cursor: u64) -> Vec<String> {
    let r = call(app, "log.tail", json!({"level": "warn", "after": cursor, "target": "build", "limit": 1000}));
    r["records"].as_array().unwrap().iter().map(|r| r["msg"].as_str().unwrap_or("").to_string()).collect()
}

fn log_cursor(app: &mut App) -> u64 {
    call(app, "log.tail", json!({"limit": 1}))["cursor"].as_u64().unwrap_or(0)
}

/// Every number in `v` is finite (JSON has no other, but null where a number belongs is one
/// that was not).
fn no_nulls_in(v: &Value, keys: &[&str]) {
    for k in keys {
        assert!(!v[*k].is_null(), "{k} is null in {v}");
    }
}

// ------------------------------------------------------------------------------------ the vocabulary

/// The saved order of the fastener kinds: a snapshot stores the position, so new kinds go at
/// the end and none is ever moved (the layout fingerprint of `build.Fastener` follows this
/// text: it changed once, in stage 4, from `enum{screw,weld,link}`).
#[test]
fn the_fastener_kinds_keep_their_saved_order() {
    let names: Vec<&str> = FastenerKind::ALL.iter().map(|k| k.name()).collect();
    assert_eq!(names, ["screw", "weld", "link", "bolt", "slide", "spring", "dock"]);
    for (i, k) in FastenerKind::ALL.iter().enumerate() {
        assert_eq!(*k as usize, i, "{} is saved as {i}", k.name());
        assert_eq!(json!(k), json!(k.name()));
    }
    let trace = gv_core::registry::layout_trace::<gravivarg::build::Fastener>();
    assert!(trace.complete);
    assert_eq!(trace.text, "struct{kind};@0;|@0=enum{screw,weld,link,bolt,slide,spring,dock}#0:#1:#2:#3:#4:#5:#6:");
    assert_eq!(gv_core::snapshot::hash_hex(gv_core::registry::type_fingerprint::<gravivarg::build::Fastener>()), FASTENER_FINGERPRINT);
}

/// The layout fingerprint of `build.Fastener` since stage 4 (seven kinds). Before: three kinds,
/// `c7b5a6615bb5e7b0`. Every golden state hash of a world that holds a fastener changed with
/// it, and by nothing else: tests/joint_sets.rs puts the old fingerprint back into the saved
/// bytes and gets the old hashes.
const FASTENER_FINGERPRINT: &str = "ef3a2f83423facdc";

// ------------------------------------------------------------------------------------ making

/// A weld, a screw and a bolt: fixed joints, each by its own rule, listed everywhere under
/// their kind. One code path with `build.fix`: what `build.fix` refuses (a second fixing at the
/// spot) `joint.make` refuses too, with the same words.
#[test]
fn a_weld_a_screw_and_a_bolt_are_fixed_joints() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    let weld = make(app, json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.1]}));
    let (back, front) = (spawn(app, "rod_7", [0.0, 0.2], 0), spawn(app, "rod_7", [0.0, 0.2], 1));
    // Either order: the head sits on the one in front, the joint's first body is the one behind.
    let screw = make(app, json!({"kind": "screw", "a": front, "b": back, "at": [-0.02, 0.2]}));
    let bolt = make(app, json!({"kind": "bolt", "a": back, "b": front, "at": [0.02, 0.2]}));
    for (j, kind, a, b) in [(weld, "weld", x, y), (screw, "screw", back, front), (bolt, "bolt", back, front)] {
        let i = info(app, j);
        assert_eq!((&i["kind"], &i["physics"], &i["connector"], &i["joint"]), (&json!(kind), &json!("fixed"), &json!(j), &json!(j)), "{i}");
        assert_eq!((ent(&i["a"]), ent(&i["b"])), (a, b), "{i}");
        assert_eq!(app.world.get::<gravivarg::build::Fastener>(j).map(|f| f.kind.name()), Some(kind));
        assert_eq!(app.world.get::<gv_core::Name>(j).map(|n| n.0.clone()).as_deref(), Some(kind));
    }
    let listed: Vec<(Entity, String)> =
        fasteners(app).iter().map(|f| (ent(&f["entity"]), f["kind"].as_str().unwrap().to_string())).collect();
    assert_eq!(listed, [(weld, "weld".to_string()), (screw, "screw".to_string()), (bolt, "bolt".to_string())]);
    assert_eq!(connectors(app), 3);
    // A bolt is drawn with six sides, a screw round.
    let mesh = |app: &App, j: Entity| app.world.get::<gv_render::Visual>(j).unwrap().mesh.clone();
    assert!(mesh(app, bolt).contains("seg=6") && mesh(app, screw).contains("seg=24"), "{} / {}", mesh(app, bolt), mesh(app, screw));
    // They hold: shake one of each pair, the other follows.
    call(app, "physics.set_velocity", json!({"entity": x, "linvel": [0.1, 0.05], "angvel": 1.0}));
    call(app, "physics.set_velocity", json!({"entity": back, "linvel": [-0.1, 0.0], "angvel": -1.0}));
    let d = |app: &App, a: Entity, b: Entity| gravivarg::build::dist(pos(app, a), pos(app, b));
    let before = (d(app, x, y), d(app, back, front));
    step(app, 60);
    assert!((d(app, x, y) - before.0).abs() < 1e-4 && (d(app, back, front) - before.1).abs() < 1e-4);
    assert!(gravivarg::build::dist(pos(app, x), [0.1, 0.1]) > 0.05, "it moved");
    // The marks follow: the screw's head is where it holds the rod behind.
    let head = pos(app, screw);
    assert_eq!(f(&info(app, screw)["pos"][0]), head[0]);
    // One code path with build.fix: a second fixing at the spot is refused by both.
    let again = refused(app, "joint.make", json!({"kind": "bolt", "a": front, "b": back, "at": head}), codes::BAD_STATE);
    assert!(again.message.contains("are already fixed together here") && again.data["fastener"] == json!(screw), "{again:?}");
    let fix = refused(app, "build.fix", json!({"at": head, "part": front}), codes::BAD_STATE);
    assert_eq!(fix.message.replace("build.fix", "joint.make"), again.message);
    // build.fix makes the same weld joint.make makes (kind, joint, mark), by pointing.
    let (p, q) = (spawn(app, "block", [0.3, 0.1], 1), spawn(app, "block", [0.33, 0.1], 1));
    let fixed = call(app, "build.fix", json!({"at": [0.312, 0.1]}));
    assert_eq!(fixed["made"], "weld");
    let by_fix = ent(&fixed["joint"]);
    let look = |app: &App, j: Entity| {
        let v = app.world.get::<gv_render::Visual>(j).unwrap();
        (v.mesh.clone(), v.material.clone())
    };
    assert_eq!(look(app, by_fix), look(app, weld));
    assert_eq!(info(app, by_fix)["kind"], "weld");
    let _ = (p, q);
}

/// A hinge is a part on a pin: `joint.make` makes what `build.axle` makes, and a lock joint
/// answers as its pin's hinge.
#[test]
fn a_hinge_is_a_part_on_a_pin() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.2, 0.1], 0);
    let wheel = spawn(app, "wheel", [0.2, 0.1], 1);
    let other = spawn(app, "block", [0.0, 0.3], 0);
    // What it turns on is what is right behind it: naming another body is refused.
    let no = refused(app, "joint.make", json!({"kind": "hinge", "a": wheel, "b": other, "at": [0.2, 0.1]}), codes::BAD_STATE);
    assert!(no.message.contains(&format!("puts {wheel} on {rod}, not on {other}")), "{no:?}");
    let r = call(app, "joint.make", json!({"kind": "hinge", "a": wheel, "b": rod, "at": [0.2, 0.1], "motor": true, "speed": 2.0}));
    assert_eq!((r["made"].clone(), r["bodies"].clone()), (json!("hinge"), json!([wheel, rod])), "{r}");
    let pin = ent(&r["connector"]);
    let st = call(app, "build.state", json!({}));
    let a = &st["anchors"][0];
    assert_eq!((ent(&a["entity"]), ent(&a["host"]), ent(&a["lock"]["part"])), (pin, rod, wheel), "{st}");
    assert_eq!(a["motor"]["speed"], 2.0);
    let lock = ent(&a["lock"]["joint"]);
    for asked in [pin, lock] {
        let i = info(app, asked);
        assert_eq!((&i["kind"], &i["connector"], &i["joint"]), (&json!("hinge"), &json!(pin), &json!(lock)), "{i}");
        assert_eq!((ent(&i["a"]), ent(&i["b"]), &i["layers"]), (rod, wheel, &json!([0, 1])), "{i}");
    }
    // On the board when nothing is behind; an empty pin is a hinge with no joint and no load.
    let lone = spawn(app, "wheel", [-0.2, 0.1], 0);
    let r = call(app, "joint.make", json!({"kind": "hinge", "a": lone, "at": [-0.2, 0.1]}));
    assert_eq!(r["bodies"], json!([lone]), "{r}");
    let board_pin = ent(&r["connector"]);
    let i = info(app, board_pin);
    assert_eq!((&i["a"], ent(&i["b"]), &i["physics"]), (&Value::Null, lone, &json!("revolute")), "{i}");
    call(app, "build.delete", json!({"entity": lone}));
    let i = info(app, board_pin);
    assert_eq!(
        (&i["kind"], &i["joint"], &i["b"], &i["load"]["solved"]),
        (&json!("hinge"), &Value::Null, &Value::Null, &json!(false)),
        "{i}"
    );
    // The wheel turns as its motor says.
    step(app, 90);
    let w =
        f(&call(app, "physics.body", json!({"entity": wheel}))["angvel"]) - f(&call(app, "physics.body", json!({"entity": rod}))["angvel"]);
    assert!((w - 2.0).abs() < 0.2, "the wheel turns at {w} rad/s against the rod");
}

/// A slide lets a body move along its axis within its travel and holds it every other way; its
/// rail is drawn along the travel.
#[test]
fn a_slide_holds_a_body_to_its_travel() {
    let mut e = falling();
    let app = &mut e.app;
    let block = spawn(app, "block", [0.1, 0.2], 1);
    let slide = make(app, json!({"kind": "slide", "a": block, "at": [0.1, 0.2], "axis": [3.0, 0.0], "travel": [-0.02, 0.03]}));
    let i = info(app, slide);
    assert_eq!((&i["kind"], &i["physics"], ent(&i["b"])), (&json!("slide"), &json!("prismatic"), block), "{i}");
    // The board end is a point made for it: a body nobody addresses.
    let point = ent(&i["a"]);
    assert!(app.world.has::<gravivarg::build::BoardPoint>(point));
    assert_eq!(i["layers"], json!([null, 1]));
    // The rail: a bar along x over the travel, a little past its ends, in the middle of it.
    let rail = tf(app, slide);
    let drawn = app.world.get::<gv_render::Visual>(slide).unwrap().scale[0];
    assert!((drawn - (0.05 + RAIL_PAST)).abs() < 1e-6, "the rail is {drawn} m long");
    assert!((rail.pos[0] - 0.105).abs() < 1e-6 && (rail.pos[1] - 0.2).abs() < 1e-6 && rail.rot.abs() < 1e-6, "{rail:?}");
    // Gravity does not take it down (the axis is level); pushed, it goes to the end and no further.
    call(app, "physics.set_velocity", json!({"entity": block, "linvel": [0.3, 0.0]}));
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for _ in 0..90 {
        step(app, 1);
        let t = tf(app, block);
        (lo, hi) = (lo.min(t.pos[0]), hi.max(t.pos[0]));
        assert!((t.pos[1] - 0.2).abs() < 5e-4 && t.rot.abs() < 5e-3, "held off its axis: {t:?}");
    }
    assert!(hi > 0.1 + 0.029 && hi < 0.1 + 0.031, "it went to the end of its travel: {hi}");
    call(app, "physics.set_velocity", json!({"entity": block, "linvel": [-0.3, 0.0]}));
    for _ in 0..90 {
        step(app, 1);
        lo = lo.min(pos(app, block)[0]);
    }
    assert!(lo < 0.1 - 0.019 && lo > 0.1 - 0.021, "and to the other end: {lo}");
    // The rail stays on the board.
    assert_eq!(tf(app, slide), rail);
    // Deleting the slide takes its point of the board along, and the block falls.
    let gone: Vec<Entity> = call(app, "build.delete", json!({"entity": slide}))["deleted"].as_array().unwrap().iter().map(ent).collect();
    assert!(gone.contains(&slide) && gone.contains(&point), "{gone:?}");
    assert!(!app.world.is_alive(point) && app.world.store::<gravivarg::build::BoardPoint>().is_empty());
    step(app, 30);
    assert!(pos(app, block)[1] < 0.19, "nothing holds it: {:?}", pos(app, block));
}

/// A sprung slide: the spring is a position motor whose gains are forces. The body rests where
/// the spring's force balances its weight: `rest − m·g / stiffness` along an upright axis.
#[test]
fn a_sprung_slide_rests_where_its_spring_says() {
    for (gravity, name) in [(0.0, "weightless"), (G, "under its weight")] {
        let mut e = engine();
        let app = &mut e.app;
        call(app, "physics.set_gravity", json!({"gravity": [0.0, -gravity]}));
        let block = spawn(app, "block", [0.0, 0.1], 1);
        let m = mass(app, block);
        let (k, rest) = (3.0, 0.01);
        let p = json!({"kind": "slide", "a": block, "at": [0.0, 0.1], "axis": [0.0, 1.0], "travel": [-0.03, 0.03],
            "spring": {"stiffness": k, "damping": 0.1, "rest": rest}});
        let slide = make(app, p);
        step(app, 400);
        let y = pos(app, block)[1] - 0.1;
        let want = rest - m * gravity / k;
        assert!((y - want).abs() < 0.0004, "{name}: it rests {y} m up the slide, the spring says {want} (m = {m} kg)");
        // The inspector's numbers are the ones asked for.
        call(app, "editor.select", json!({"entity": slide}));
        let sel = call(app, "editor.state", json!({}))["selected"].clone();
        assert_eq!((&sel["what"], &sel["kind"]), (&json!("slide"), &json!("slide")), "{sel}");
        assert_eq!(sel["sprung"], json!({"stiffness": 3.0, "damping": f64::from(0.1f32), "rest": f64::from(0.01f32)}), "{sel}");
        assert_eq!(sel["travel"], json!([f64::from(-0.03f32), f64::from(0.03f32)]), "{sel}");
    }
}

/// A spring: a weight hangs `m·g / stiffness` below the rest length, the joint reports the
/// weight as its load, and its band runs from end to end.
#[test]
fn a_spring_carries_a_weight_as_its_stiffness_says() {
    let mut e = falling();
    let app = &mut e.app;
    let block = spawn(app, "block", [0.0, 0.1], 1);
    let m = mass(app, block);
    let k = 2.0;
    let spring = make(app, json!({"kind": "spring", "a": block, "at": [0.0, 0.1], "at_b": [0.0, 0.2], "stiffness": k, "damping": 0.05}));
    let i = info(app, spring);
    assert_eq!((&i["kind"], &i["physics"], ent(&i["a"])), (&json!("spring"), &json!("spring"), block), "{i}");
    assert!((band(app, spring) - 0.1).abs() < 1e-6, "the band is as long as the spring");
    let mut load = 0.0;
    for t in 0..360 {
        step(app, 1);
        if t >= 300 {
            // Its load while the block still moves a little (a body at rest sleeps, and the
            // joint keeps its last value).
            load = f(&info(app, spring)["load"]["magnitude"]);
        }
    }
    let hangs = 0.1 - pos(app, block)[1];
    let want = m * G / k;
    assert!((hangs - want).abs() < 0.03 * want, "it hangs {hangs} m below its rest length, m·g/k = {want} (m = {m} kg)");
    assert!((load - m * G).abs() < 0.03 * m * G, "the spring carries {load} N, the weight is {} N", m * G);
    let line = tf(app, spring);
    let len = band(app, spring);
    assert!((len - (0.1 + hangs)).abs() < 1e-4 && (line.pos[1] - (0.2 - len / 2.0)).abs() < 1e-4, "the band follows: {len} at {line:?}");
    assert!((line.rot.abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-3, "{line:?}");
    // Between two bodies: they pull on each other, and still touch each other.
    let (p, q) = (spawn(app, "block", [0.3, 0.3], 1), spawn(app, "block", [0.36, 0.3], 1));
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let pull = make(
        app,
        json!({"kind": "spring", "a": p, "b": q, "at": [0.3, 0.3], "at_b": [0.36, 0.3], "rest_length": 0.0, "stiffness": 5.0, "damping": 0.3}),
    );
    step(app, 300);
    let gap = pos(app, q)[0] - pos(app, p)[0];
    assert!((gap - 0.024).abs() < 0.001, "pulled together until they touch (two half blocks apart): {gap}");
    assert_eq!(info(app, pull)["layers"], json!([1, 1]));
}

/// A rope by `joint.make` is the rope `build.rope` ties; its load is its tension: the weight of
/// what hangs on it.
#[test]
fn a_rope_carries_its_load_as_tension() {
    let mut e = falling();
    let app = &mut e.app;
    let weight = spawn(app, "weight", [0.0, 0.1], 1);
    let m = mass(app, weight);
    let r = call(app, "joint.make", json!({"kind": "rope", "a": weight, "at": [0.0, 0.106], "at_b": [0.0, 0.2]}));
    assert_eq!((r["made"].clone(), r["bodies"].clone()), (json!("rope"), json!([weight])), "{r}");
    let rope = ent(&r["connector"]);
    assert!(app.world.has::<gravivarg::connect::Cable>(rope));
    let mut tension: f32 = 0.0;
    for t in 0..240 {
        step(app, 1);
        if t >= 200 {
            tension = tension.max(f(&info(app, rope)["load"]["magnitude"]));
        }
    }
    assert!((tension - m * G).abs() < 0.03 * m * G, "the rope carries {tension} N, the weight is {} N", m * G);
    let i = info(app, rope);
    assert_eq!((&i["kind"], &i["physics"], &i["connector"]), (&json!("rope"), &json!("rope"), &json!(rope)), "{i}");
    // A stretch of its drawing answers as the rope.
    let stretch = app.world.get::<gravivarg::connect::Cable>(rope).unwrap().segments[0];
    assert_eq!(info(app, stretch)["connector"], json!(rope));
    let listed = call(app, "joint.list", json!({"entity": weight}));
    // A rope runs from `at` on `a` to its other end: here a point of the board.
    assert_eq!(
        listed["connectors"],
        json!([{"connector": rope, "kind": "rope", "a": weight, "b": null, "pos": [0.0, f64::from(0.106f32)]}]),
        "{listed}"
    );
}

/// `joint.list`: every connector of the world, or those on one body; `joint.info` of a hand's
/// grip says "grip", of a joint nothing here made "raw", of anything else why not.
#[test]
fn connectors_are_listed_and_read() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y, z) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1), spawn(app, "block", [0.3, 0.1], 1));
    let weld = make(app, json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.1]}));
    let spring = make(app, json!({"kind": "spring", "a": y, "b": z, "at": [0.13, 0.1], "at_b": [0.3, 0.1], "stiffness": 1.0}));
    let slide = make(app, json!({"kind": "slide", "a": z, "at": [0.3, 0.1], "axis": [0, 1], "travel": [0.0, 0.01]}));
    let kinds = |v: &Value| -> Vec<(Entity, String)> {
        v["connectors"].as_array().unwrap().iter().map(|c| (ent(&c["connector"]), c["kind"].as_str().unwrap().to_string())).collect()
    };
    let all = call(app, "joint.list", json!({}));
    assert_eq!(kinds(&all), [(weld, "weld".into()), (spring, "spring".into()), (slide, "slide".into())]);
    assert_eq!((all["count"].as_u64(), all["max"].as_u64()), (Some(3), Some(MAX_CONNECTORS as u64)));
    assert_eq!(kinds(&call(app, "joint.list", json!({"entity": y}))), [(weld, "weld".into()), (spring, "spring".into())]);
    assert_eq!(kinds(&call(app, "joint.list", json!({"entity": z}))), [(spring, "spring".into()), (slide, "slide".into())]);
    // A rope's own links are not connectors anyone addresses.
    let rope = spawn(app, "rope", [0.0, 0.3], 2);
    assert_eq!(call(app, "joint.list", json!({"entity": rope}))["connectors"], json!([]));
    assert_eq!(connectors(app), 3);
    let link = app.world.store::<gravivarg::build::Fastener>().iter().find(|(_, f)| f.kind == FastenerKind::Link).map(|(e, _)| e).unwrap();
    assert_eq!(info(app, link)["kind"], "link");
    // A joint nothing here made, and something that is no joint.
    let raw = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"physics.Joint": {"a": x, "b": z, "kind": {"rope": {"length": 0.5}}}}}),
    )["entity"]);
    let i = info(app, raw);
    assert_eq!((&i["kind"], &i["physics"], &i["connector"]), (&json!("raw"), &json!("rope"), &json!(raw)), "{i}");
    refused(app, "joint.info", json!({"joint": x}), codes::BAD_STATE);
    call(app, "entity.despawn", json!({"entity": raw}));
    refused(app, "joint.info", json!({"joint": raw}), codes::NOT_FOUND);
    refused(app, "joint.list", json!({"entity": raw}), codes::NOT_FOUND);
    refused(app, "joint.connected", json!({"entity": raw, "rule": "tied"}), codes::NOT_FOUND);
    refused(app, "joint.connected", json!({"entity": x, "rule": "glued"}), codes::INVALID_PARAMS);
}

// ------------------------------------------------------------------------------------ the editor

/// The editor knows every kind: a click's selection says what it is, the inspector's rows say
/// how a part is held and to what, and `editor.delete` removes a connector with what went
/// with it.
#[test]
fn the_editor_selects_describes_and_deletes_every_kind() {
    let mut e = space();
    let app = &mut e.app;
    call(app, "editor.pause", json!({}));
    let (back, front) = (spawn(app, "rod_7", [0.0, 0.2], 0), spawn(app, "rod_7", [0.0, 0.2], 1));
    let beside = spawn(app, "block", [0.047, 0.2], 1);
    let bolt = make(app, json!({"kind": "bolt", "a": back, "b": front, "at": [0.02, 0.2]}));
    let screw = make(app, json!({"kind": "screw", "a": back, "b": front, "at": [-0.02, 0.2]}));
    let weld = make(app, json!({"kind": "weld", "a": front, "b": beside, "at": [0.035, 0.2]}));
    let spring = make(app, json!({"kind": "spring", "a": front, "at": [0.0, 0.2], "at_b": [0.0, 0.3], "stiffness": 4.0, "damping": 0.25}));
    let slide = make(app, json!({"kind": "slide", "a": beside, "at": [0.047, 0.2], "axis": [0, 1], "travel": [-0.01, 0.02]}));
    let select = |app: &mut App, e: Entity| {
        call(app, "editor.select", json!({"entity": e}));
        call(app, "editor.state", json!({}))["selected"].clone()
    };
    for (j, kind, bodies) in [
        (bolt, "bolt", Some([back, front])),
        (screw, "screw", Some([back, front])),
        (weld, "weld", Some([front, beside])),
        (spring, "spring", None),
        (slide, "slide", None),
    ] {
        let sel = select(app, j);
        assert_eq!((&sel["what"], &sel["kind"], &sel["name"]), (&json!(kind), &json!(kind), &json!(kind)), "{sel}");
        if let Some(b) = bodies {
            assert_eq!(sel["bodies"], json!(b), "{sel}");
        }
    }
    let sel = select(app, spring);
    assert_eq!((&sel["stiffness"], &sel["damping"]), (&json!(4.0), &json!(0.25)), "{sel}");
    assert!((f(&sel["rest_length"]) - 0.1).abs() < 1e-6, "the distance at making: {sel}");
    assert_eq!(select(app, slide)["sprung"], Value::Null, "a slide without a spring");
    // A part's rows: how it is held, and to what.
    let rows = |app: &mut App, e: Entity| -> Vec<(Entity, String)> {
        let sel = select(app, e);
        let row = |r: &Value| (ent(&r["entity"]), format!("{} to {}", r["how"].as_str().unwrap(), r["to"].as_str().unwrap()));
        sel["fixed"].as_array().unwrap().iter().map(row).collect()
    };
    assert_eq!(
        rows(app, front),
        [
            (bolt, format!("Bolted to {back}")),
            (screw, format!("Screwed to {back}")),
            (weld, format!("Welded to {beside}")),
            (spring, "On a spring to the board".to_string())
        ]
    );
    assert_eq!(rows(app, beside), [(weld, format!("Welded to {front}")), (slide, "On a slide to the board".to_string())]);
    // The shipped inspector shows those words.
    call(app, "editor.select", json!({"entity": beside}));
    let tree = call(app, "ui.tree", json!({})).to_string();
    assert!(tree.contains("On a slide to the board") && tree.contains(&format!("Welded to rod_7 {front}")), "the inspector's rows");
    // What it holds to, by its kind (the bench, a body without a kind, by its name).
    let kinds: Vec<Value> = select(app, beside)["fixed"].as_array().unwrap().iter().map(|r| r["to_kind"].clone()).collect();
    assert_eq!(kinds, [json!("rod_7"), Value::Null], "a weld to a rod_7; a slide to the board");
    // A fastener stands where its bodies stand: it is not moved by itself.
    let err = refused(app, "editor.move", json!({"entity": spring, "by": [0.01, 0.0]}), codes::BAD_STATE);
    assert!(err.message.contains("goes where its bodies go") || err.message.contains("not a body"), "{err:?}");
    // (The editor's undo history looks at the world between frames: it has seen all this.)
    for _ in 0..8 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    let app = &mut e.app;
    // Deleting: the connector, and the point of the board that was made for it.
    for j in [bolt, slide, spring] {
        let gone = call(app, "editor.delete", json!({"entity": j}))["deleted"].as_array().unwrap().len();
        assert_eq!(gone, if j == bolt { 1 } else { 2 }, "{j}");
    }
    assert_eq!(connectors(app), 2);
    assert!(app.world.store::<gravivarg::build::BoardPoint>().is_empty());
    // The rows that are left stand as they stood (a delete moves the last fastener of the
    // store into the place of the deleted one: the rows are by entity, not by the store).
    assert_eq!(rows(app, front), [(screw, format!("Screwed to {back}")), (weld, format!("Welded to {beside}"))]);
    let listed: Vec<Entity> =
        call(app, "joint.list", json!({}))["connectors"].as_array().unwrap().iter().map(|c| ent(&c["connector"])).collect();
    assert_eq!(listed, [screw, weld], "joint.list too");
    // Undo (the three deletes came between two frames: one step) brings them back, kind and
    // all, with their points of the board.
    call(app, "editor.undo", json!({}));
    assert_eq!(connectors(app), 5);
    assert_eq!(
        (info(app, spring)["kind"].clone(), info(app, bolt)["kind"].clone(), info(app, slide)["kind"].clone()),
        (json!("spring"), json!("bolt"), json!("slide"))
    );
    assert_eq!(app.world.store::<gravivarg::build::BoardPoint>().len(), 2);
    assert_eq!(rows(app, front).len(), 4);
}

/// In stasis a part moves with what is tied to it, and a slide's or a spring's point of the
/// board goes along (as a pin of the board does): the rail is where the part is, turned as the
/// part was turned, and it still holds when the simulation runs.
#[test]
fn a_part_moves_in_stasis_with_its_slide_and_its_spring() {
    let mut e = space();
    let app = &mut e.app;
    call(app, "editor.pause", json!({}));
    let block = spawn(app, "block", [0.1, 0.1], 1);
    let slide = make(app, json!({"kind": "slide", "a": block, "at": [0.1, 0.1], "axis": [1, 0], "travel": [-0.02, 0.02]}));
    let hung = spawn(app, "block", [-0.2, 0.1], 1);
    let spring = make(app, json!({"kind": "spring", "a": hung, "at": [-0.2, 0.1], "at_b": [-0.2, 0.2], "stiffness": 2.0, "damping": 0.1}));
    let point = |app: &mut App, j: Entity, end: &str| ent(&info(app, j)[end]);
    let (rail_end, spring_end) = (point(app, slide, "a"), point(app, spring, "b"));
    // A quarter turn and a move: the rail now runs along y at the new place.
    let quarter = std::f32::consts::FRAC_PI_2;
    let r = call(app, "editor.move", json!({"entity": block, "to": [0.3, 0.2], "rot": quarter}));
    assert_eq!(ents(&r["moved"]), sorted(vec![block, rail_end]), "{r}");
    let rail = tf(app, slide);
    assert!(gravivarg::build::dist(rail.pos, [0.3, 0.2]) < 1e-5 && (rail.rot - quarter).abs() < 1e-5, "the rail went along: {rail:?}");
    assert!(gravivarg::build::dist(pos(app, rail_end), [0.3, 0.2]) < 1e-6);
    // The spring's end on the board goes with its block: the spring keeps its length.
    let r = call(app, "editor.move", json!({"entity": hung, "by": [0.0, -0.3]}));
    assert_eq!(ents(&r["moved"]), sorted(vec![hung, spring_end]), "{r}");
    assert!(gravivarg::build::dist(pos(app, spring_end), [-0.2, -0.1]) < 1e-6 && (band(app, spring) - 0.1).abs() < 1e-6);
    // Running: pushed along x the block is held (the rail runs along y now); along y it goes to
    // the end of its travel and no further.
    call(app, "editor.start", json!({}));
    call(app, "physics.set_velocity", json!({"entity": block, "linvel": [0.3, 0.3]}));
    let (mut far_x, mut top): (f32, f32) = (0.0, f32::MIN);
    for _ in 0..90 {
        step(app, 1);
        let at = pos(app, block);
        (far_x, top) = (far_x.max((at[0] - 0.3).abs()), top.max(at[1]));
    }
    assert!(far_x < 5e-4, "held across the rail: {far_x}");
    assert!(top > 0.2 + 0.019 && top < 0.2 + 0.021, "to the end of its travel along the turned rail: {top}");
    // The hung block has no weight here: it stays a spring's length under its point.
    assert!(gravivarg::build::dist(pos(app, hung), [-0.2, -0.2]) < 1e-3, "{:?}", pos(app, hung));
}

// ------------------------------------------------------------------------------------ refusals

/// `dock` and `link` are kinds of the vocabulary that nothing makes by hand.
#[test]
fn a_dock_and_a_link_are_not_made_by_hand() {
    let mut e = space();
    let app = &mut e.app;
    let x = spawn(app, "block", [0.1, 0.1], 1);
    let dock = refused(app, "joint.make", json!({"kind": "dock", "a": x, "at": [0.1, 0.1]}), codes::BAD_STATE);
    assert!(dock.data["hint"].as_str().unwrap().starts_with("sockets make docks"), "{dock:?}");
    let link = refused(app, "joint.make", json!({"kind": "link", "a": x, "at": [0.1, 0.1]}), codes::BAD_STATE);
    assert!(link.data["hint"].as_str().unwrap().contains("build.spawn"), "{link:?}");
    refused(app, "joint.make", json!({"kind": "glue", "a": x, "at": [0.1, 0.1]}), codes::INVALID_PARAMS);
}

/// A parameter of another kind is refused with what the kind takes, never ignored; so is a
/// field nobody knows, and a kind's own parameter that is missing.
#[test]
fn a_parameter_of_another_kind_is_refused() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    let base = |kind: &str| json!({"kind": kind, "a": x, "b": y, "at": [0.115, 0.1]});
    let with = |kind: &str, key: &str, v: Value| {
        let mut p = base(kind);
        p[key] = v;
        p
    };
    for (kind, key, v, of) in [
        ("weld", "axis", json!([1, 0]), "a slide"),
        ("weld", "stiffness", json!(3.0), "a spring"),
        ("screw", "travel", json!([0.0, 0.1]), "a slide"),
        ("bolt", "slack", json!(0.01), "a rope"),
        ("hinge", "at_b", json!([0.0, 0.0]), "a spring or a rope"),
        ("slide", "stiffness", json!(3.0), "a spring"),
        ("slide", "motor", json!(true), "a hinge"),
        ("spring", "spring", json!({"stiffness": 1.0, "damping": 0.0}), "a slide"),
        ("spring", "via", json!([[0.0, 0.2]]), "a rope"),
        ("rope", "rest_length", json!(0.1), "a spring"),
        ("rope", "speed", json!(1.0), "a hinge"),
    ] {
        let err = refused(app, "joint.make", with(kind, key, v), codes::INVALID_PARAMS);
        assert!(err.message.contains(&format!("`{key}` is a parameter of {of}, not of a {kind}")), "{err:?}");
        assert!(err.data["hint"].as_str().unwrap().contains(&format!("\"kind\": \"{kind}\"")), "the hint shows a {kind}: {err:?}");
    }
    // (`strength` was the unknown field here until stage 4 gave it a meaning.)
    refused(app, "joint.make", with("weld", "toughness", json!(5.0)), codes::INVALID_PARAMS);
    for (kind, needs) in [("weld", "`b`"), ("screw", "`b`"), ("slide", "`axis`"), ("spring", "`at_b`"), ("rope", "`at_b`")] {
        let mut p = json!({"kind": kind, "a": x, "at": [0.1, 0.1]});
        if kind == "spring" || kind == "rope" {
            p["stiffness"] = Value::Null;
        }
        let err = refused(app, "joint.make", p, codes::INVALID_PARAMS);
        assert!(err.message.contains(needs), "{kind}: {err:?}");
    }
    let err = refused(app, "joint.make", json!({"kind": "slide", "a": x, "at": [0.1, 0.1], "axis": [1, 0]}), codes::INVALID_PARAMS);
    assert!(err.message.contains("`travel`"), "{err:?}");
    let err = refused(app, "joint.make", json!({"kind": "spring", "a": x, "at": [0.1, 0.1], "at_b": [0.1, 0.2]}), codes::INVALID_PARAMS);
    assert!(err.message.contains("`stiffness`"), "{err:?}");
    assert_eq!(connectors(app), 0);
}

/// The physical rules, each refused with what to do: a weld joins bodies on one layer where
/// they touch; a screw or a bolt bodies on adjacent layers at a point inside both; a slide or a
/// spring bodies on the same or adjacent layers; a hinge goes on what is behind.
#[test]
fn the_rules_of_each_kind_are_refused_with_what_to_do() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    let far = spawn(app, "block", [0.3, 0.1], 1);
    let above = spawn(app, "block", [0.1, 0.1], 2);
    let high = spawn(app, "block", [0.1, 0.1], 3);
    let bench = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "bench", "components": {
            "core.Transform2D": {"pos": [0.1, 0.05]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.2, 0.038]}}},
        }}),
    )["entity"]);
    // A tool item and a tool (the item was a screw until stage 7, when the screw became a
    // consumable: a part like any other).
    let (item, tool) = (spawn(app, "anchor", [0.4, 0.4], 2), spawn(app, "torch", [0.4, 0.3], 2));
    // A hand appears on the tick after its player's first input; what was put there as data
    // is in the physics state after a tick.
    call(app, "hand.move", json!({"player": 1, "to": [0.5, 0.5]}));
    step(app, 1);
    let hand = ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["entity"]);
    let no = |app: &mut App, p: Value, word: &str| {
        let err = refused(app, "joint.make", p.clone(), codes::BAD_STATE);
        assert!(err.message.contains(word), "{p}: {err:?} should say `{word}`");
    };
    // A weld: one layer, within reach of both.
    no(app, json!({"kind": "weld", "a": x, "b": above, "at": [0.1, 0.1]}), "a weld joins bodies on one layer");
    no(app, json!({"kind": "weld", "a": x, "b": far, "at": [0.115, 0.1]}), "is not within 12 mm");
    no(app, json!({"kind": "weld", "a": x, "b": x, "at": [0.1, 0.1]}), "cannot be joined to itself");
    no(app, json!({"kind": "weld", "a": bench, "b": bench, "at": [0.1, 0.05]}), "cannot be joined to itself");
    // A screw, a bolt: adjacent layers, the point inside both.
    for kind in ["screw", "bolt"] {
        no(app, json!({"kind": kind, "a": x, "b": y, "at": [0.115, 0.1]}), "on adjacent layers");
        no(app, json!({"kind": kind, "a": x, "b": high, "at": [0.1, 0.1]}), "on adjacent layers");
        no(app, json!({"kind": kind, "a": x, "b": above, "at": [0.12, 0.1]}), "is not on `a`");
        no(app, json!({"kind": kind, "a": above, "b": bench, "at": [0.1, 0.08]}), "is on every layer");
    }
    // A slide, a spring: the same layer or the next one; the points on the bodies; one that moves.
    no(
        app,
        json!({"kind": "slide", "a": x, "b": high, "at": [0.1, 0.1], "axis": [1, 0], "travel": [0.0, 0.01]}),
        "same layer or on adjacent ones",
    );
    no(
        app,
        json!({"kind": "spring", "a": x, "b": high, "at": [0.1, 0.1], "at_b": [0.1, 0.1], "stiffness": 1.0}),
        "same layer or on adjacent ones",
    );
    no(app, json!({"kind": "slide", "a": x, "at": [0.2, 0.2], "axis": [1, 0], "travel": [0.0, 0.01]}), "is not on `a`");
    no(app, json!({"kind": "spring", "a": x, "b": y, "at": [0.1, 0.1], "at_b": [0.2, 0.2], "stiffness": 1.0}), "is not on `b`");
    no(app, json!({"kind": "spring", "a": bench, "at": [0.1, 0.05], "at_b": [0.1, 0.3], "stiffness": 1.0}), "cannot move");
    no(
        app,
        json!({"kind": "slide", "a": x, "b": x, "at": [0.1, 0.1], "axis": [1, 0], "travel": [0.0, 0.01]}),
        "cannot be joined to itself",
    );
    // What is no body a connector can join: a hand, a tool item, a tool, a pin, a fastener.
    let weld = make(app, json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.1]}));
    let pin = ent(&call(app, "joint.make", json!({"kind": "hinge", "a": far, "at": [0.3, 0.1]}))["connector"]);
    for odd in [hand, item, tool, weld, pin] {
        no(app, json!({"kind": "weld", "a": x, "b": odd, "at": [0.1, 0.1]}), "is not a body a connector can join");
        no(
            app,
            json!({"kind": "spring", "a": odd, "at": [0.1, 0.1], "at_b": [0.1, 0.2], "stiffness": 1.0}),
            "is not a body a connector can join",
        );
    }
    // Welded bodies do not turn on each other, and the other way round.
    no(app, json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.1]}), "already fixed together here");
    // A part held to what is behind it cannot turn on it: the refusal names the connector by
    // its kind (a bolt is not "a screw or weld"), and gives it.
    let (under, over) = (spawn(app, "rod_7", [-0.2, 0.3], 0), spawn(app, "rod_7", [-0.2, 0.3], 1));
    for (kind, p) in [
        ("bolt", json!({"kind": "bolt", "a": under, "b": over, "at": [-0.22, 0.3]})),
        ("slide", json!({"kind": "slide", "a": over, "b": under, "at": [-0.2, 0.3], "axis": [1, 0], "travel": [-0.01, 0.01]})),
    ] {
        let held = make(app, p);
        let err = refused(app, "joint.make", json!({"kind": "hinge", "a": over, "at": [-0.2, 0.3]}), codes::BAD_STATE);
        assert!(err.message.contains(&format!("({kind} {held})")) && err.message.contains("could not turn"), "{kind}: {err:?}");
        assert_eq!(err.data["fastener"], json!(held));
        call(app, "build.delete", json!({"entity": held}));
    }
    // Something that is gone.
    call(app, "build.delete", json!({"entity": high}));
    refused(app, "joint.make", json!({"kind": "weld", "a": high, "b": x, "at": [0.1, 0.1]}), codes::NOT_FOUND);
    refused(app, "joint.make", json!({"kind": "weld", "a": x, "b": high, "at": [0.1, 0.1]}), codes::NOT_FOUND);
    refused(app, "joint.make", json!({"kind": "hinge", "a": far, "b": high, "at": [0.3, 0.1]}), codes::NOT_FOUND);
    refused(app, "joint.make", json!({"kind": "rope", "a": high, "at": [0.1, 0.1], "at_b": [0.1, 0.3]}), codes::NOT_FOUND);
    // A weld to a body on every layer (the bench) is one: `build.fix` makes the same.
    let on_bench = spawn(app, "block", [0.0, 0.1], 4);
    let w = make(app, json!({"kind": "weld", "a": on_bench, "b": bench, "at": [0.0, 0.088]}));
    assert_eq!(info(app, w)["layers"], json!([4, null]));
}

// ------------------------------------------------------------------------------------ hostile input

/// Numbers that are none, zero-length axes, travels the wrong way round, a spring of 1e30 N/m:
/// refused with the range, and nothing is stored.
#[test]
fn numbers_out_of_range_are_refused_with_the_range() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    // 1e39 does not fit an f32: it arrives as infinity.
    let inf = json!(1e39);
    let slide = |axis: Value, travel: Value| json!({"kind": "slide", "a": x, "at": [0.1, 0.1], "axis": axis, "travel": travel});
    let sprung = |spring: Value| {
        let mut p = slide(json!([1, 0]), json!([-0.01, 0.01]));
        p["spring"] = spring;
        p
    };
    let spring = |k: Value, d: Value, rest: Value| json!({"kind": "spring", "a": x, "b": y, "at": [0.1, 0.1], "at_b": [0.13, 0.1], "stiffness": k, "damping": d, "rest_length": rest});
    let bad: Vec<(Value, &str)> = vec![
        (json!({"kind": "weld", "a": x, "b": y, "at": [inf, 0.1]}), "must be finite and inside the workshop"),
        (json!({"kind": "weld", "a": x, "b": y, "at": [0.1, 11.0]}), "must be finite and inside the workshop"),
        (json!({"kind": "hinge", "a": x, "at": [0.1, -inf.as_f64().unwrap()]}), "must be finite and inside the workshop"),
        (slide(json!([0, 0]), json!([0.0, 0.01])), "axis [0.0, 0.0] must be a direction"),
        (slide(json!([1e-9, 0]), json!([0.0, 0.01])), "must be a direction"),
        (slide(json!([inf, 0]), json!([0.0, 0.01])), "must be a direction"),
        (slide(json!([1, 0]), json!([0.02, -0.02])), "travel [0.02, -0.02] must be [lo, hi]"),
        (slide(json!([1, 0]), json!([0.01, 0.02])), "lo <= 0 <= hi"),
        (slide(json!([1, 0]), json!([0.0, 0.0])), "or more from end to end"),
        (slide(json!([1, 0]), json!([-5.0, 0.01])), "within -1..=1"),
        (slide(json!([1, 0]), json!([0.0, inf])), "must be [lo, hi]"),
        (sprung(json!({"stiffness": 1e30, "damping": 0.1})), "stiffness within (0, 1000000]"),
        (sprung(json!({"stiffness": 0.0, "damping": 0.1})), "stiffness within (0, 1000000]"),
        (sprung(json!({"stiffness": 5.0, "damping": -1.0})), "damping within 0..=10000"),
        (sprung(json!({"stiffness": 5.0, "damping": inf})), "damping within 0..=10000"),
        (sprung(json!({"stiffness": 5.0, "damping": 0.1, "rest": 0.5})), "rest within the travel"),
        (spring(json!(1e30), json!(0.0), json!(0.03)), "must be within 0..=1000000 N/m"),
        (spring(inf.clone(), json!(0.0), json!(0.03)), "stiffness inf must be within 0..=1000000"),
        (spring(json!(1.0e7), json!(0.0), json!(0.03)), "must be within 0..=1000000"),
        (spring(json!(-1.0), json!(0.0), json!(0.03)), "must be within 0..=1000000"),
        (spring(json!(0.0), json!(0.0), json!(0.03)), "one of them more than 0"),
        (spring(json!(1.0), json!(1e30), json!(0.03)), "within 0..=10000 N·s/m"),
        (spring(json!(1.0), inf.clone(), json!(0.03)), "damping inf within 0..=10000"),
        (spring(json!(1.0), json!(0.0), json!(-0.1)), "rest_length -0.1 must be within 0..=1"),
        (spring(json!(1.0), json!(0.0), json!(inf)), "rest_length inf must be within 0..=1"),
        (
            json!({"kind": "spring", "a": x, "at": [0.1, 0.1], "at_b": [0.1, inf], "stiffness": 1.0}),
            "must be finite and inside the workshop",
        ),
        (json!({"kind": "spring", "a": x, "at": [0.1, 0.1], "at_b": [9.0, 9.0], "stiffness": 1.0}), "at most 1 m"),
        (json!({"kind": "rope", "a": x, "at": [0.1, 0.1], "at_b": [0.1, 0.3], "slack": inf}), "slack"),
        (json!({"kind": "hinge", "a": x, "at": [0.1, 0.1], "motor": true, "speed": 1e9}), "speed must be within"),
    ];
    for (p, word) in bad {
        let err = app.call("joint.make", p.clone()).expect_err(&format!("{p} should be refused"));
        assert!(err.message.contains(word), "{p}: {err:?} should say `{word}`");
        refused(app, "joint.make", p, err.code);
    }
    assert_eq!(connectors(app), 0);
    assert!(app.world.store::<gravivarg::build::BoardPoint>().is_empty(), "no point of the board was left behind");
    // The largest numbers that are taken stay finite when they run.
    let stiff = make(
        app,
        json!({"kind": "spring", "a": x, "b": y, "at": [0.1, 0.1], "at_b": [0.13, 0.1], "stiffness": 1.0e6, "damping": 1.0e4, "rest_length": 0.05}),
    );
    let hard = make(app, sprung(json!({"stiffness": 1.0e6, "damping": 1.0e4, "rest": 0.01})));
    step(app, 120);
    for e in [x, y] {
        let t = tf(app, e);
        assert!(t.pos[0].is_finite() && t.pos[1].is_finite() && t.rot.is_finite() && gravivarg::build::inside(t.pos), "{e}: {t:?}");
    }
    for j in [stiff, hard] {
        no_nulls_in(&info(app, j)["load"], &["magnitude", "torque"]);
    }
}

/// Connectors made by hand that are not what they say: a fastener without a joint, a joint from
/// a body to itself, a "weld" on a revolute joint, a "slide" on a fixed one. Each is read
/// without a panic and removed at the next tick with one warning; a connector whose body is
/// gone goes without one (that is how a body is deleted).
#[test]
fn a_fastener_that_is_not_what_it_says_is_removed_with_one_warning() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    let cursor = log_cursor(app);
    let raw = |app: &mut App, kind: &str, joint: Option<Value>| -> Entity {
        let mut c = json!({"build.Fastener": {"kind": kind}});
        if let Some(j) = joint {
            c["physics.Joint"] = j;
        }
        ent(&call(app, "entity.spawn", json!({"name": "odd", "components": c}))["entity"])
    };
    let odd = [
        (raw(app, "weld", None), "a weld without a physics.Joint"),
        (raw(app, "spring", Some(json!({"a": x, "b": x, "kind": {"spring": {"rest_length": 0.1, "stiffness": 1.0}}}))), "to itself"),
        (raw(app, "weld", Some(json!({"a": x, "b": y, "kind": {"revolute": {}}}))), "a weld on a revolute joint (a weld is a fixed joint)"),
        (
            raw(app, "slide", Some(json!({"a": x, "b": y, "kind": {"fixed": {}}}))),
            "a slide on a fixed joint (a slide is a prismatic joint)",
        ),
        (raw(app, "link", Some(json!({"a": x, "b": y, "kind": {"fixed": {}}}))), "a link on a fixed joint"),
        (raw(app, "spring", Some(json!({"a": x, "b": y, "kind": {"rope": {"length": 0.2}}}))), "a spring on a rope joint"),
    ];
    // Read before the tick that tidies: no panic, and no set through them that is wrong.
    for (j, _) in &odd {
        let i = info(app, *j);
        assert!(i["kind"].is_string() && i["load"]["solved"] == false, "{i}");
        call(app, "joint.connected", json!({"entity": j, "rule": "tied"}));
        call(app, "joint.list", json!({"entity": j}));
    }
    call(app, "joint.list", json!({}));
    call(app, "build.state", json!({}));
    // A dock is reserved, not wrong: a fixed joint marked as one stays, and the rules know it.
    let dock = raw(app, "dock", Some(json!({"a": x, "b": y, "kind": {"fixed": {"anchor_a": [0.015, 0.0], "anchor_b": [-0.015, 0.0]}}})));
    step(app, 1);
    let warned = warnings(app, cursor);
    for (j, why) in &odd {
        assert!(!app.world.is_alive(*j), "{why}: still there");
        let mine: Vec<&String> = warned.iter().filter(|w| w.contains(&format!("build.Fastener {j}:"))).collect();
        assert_eq!(mine.len(), 1, "{why}: one warning, got {warned:?}");
        assert!(mine[0].contains(why), "{} should say `{why}`", mine[0]);
    }
    assert_eq!(warned.len(), odd.len(), "{warned:?}");
    assert!(app.world.is_alive(dock));
    assert_eq!((info(app, dock)["kind"].clone(), connectors(app)), (json!("dock"), 1));
    let set = |app: &mut App, rule: &str| call(app, "joint.connected", json!({"entity": x, "rule": rule}))["bodies"].clone();
    assert_eq!((set(app, "fastened"), set(app, "carried"), set(app, "tied")), (json!([x, y]), json!([x, y]), json!([x, y])));
    assert_eq!(set(app, "bound"), json!([x]), "a dock is not part of a machine");
    // A connector whose body is gone: read without a panic, gone at the next tick, no warning.
    let z = spawn(app, "block", [0.4, 0.1], 1);
    let spring = make(app, json!({"kind": "spring", "a": z, "b": y, "at": [0.4, 0.1], "at_b": [0.13, 0.1], "stiffness": 1.0}));
    let slide = make(app, json!({"kind": "slide", "a": z, "at": [0.4, 0.1], "axis": [1, 0], "travel": [0.0, 0.01]}));
    let cursor = log_cursor(app);
    call(app, "entity.despawn", json!({"entity": z}));
    for j in [spring, slide] {
        let i = info(app, j);
        assert_eq!(i["layers"][if j == spring { 0 } else { 1 }], Value::Null, "{i}");
    }
    assert_eq!(set(app, "tied"), json!([x, y]), "a body that is gone is in no set");
    step(app, 1);
    assert!(!app.world.is_alive(spring) && !app.world.is_alive(slide));
    assert!(app.world.store::<gravivarg::build::BoardPoint>().is_empty(), "the slide's point of the board went with it");
    assert_eq!(warnings(app, cursor), Vec::<String>::new());
    step(app, 30);
    assert!(app.state_hash_hex().len() == 16);
}

/// The connector limit counts every kind, and the 1 025th is refused whatever makes it.
#[test]
fn the_1025th_connector_is_refused() {
    let mut e = space();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    let wheel = spawn(app, "wheel", [0.3, 0.3], 2);
    // Springs and slides side by side on one block: nothing says two cannot share a spot.
    for i in 0..MAX_CONNECTORS {
        let p = if i % 2 == 0 {
            json!({"kind": "spring", "a": x, "at": [0.1, 0.1], "at_b": [0.1, 0.2], "stiffness": 0.001})
        } else {
            json!({"kind": "slide", "a": y, "at": [0.13, 0.1], "axis": [0, 1], "travel": [-0.01, 0.01]})
        };
        call(app, "joint.make", p);
    }
    assert_eq!(connectors(app), MAX_CONNECTORS as u64);
    assert_eq!(app.world.store::<gravivarg::build::BoardPoint>().len(), MAX_CONNECTORS);
    for p in [
        json!({"kind": "spring", "a": x, "at": [0.1, 0.1], "at_b": [0.1, 0.2], "stiffness": 1.0}),
        json!({"kind": "slide", "a": x, "at": [0.1, 0.1], "axis": [0, 1], "travel": [-0.01, 0.01]}),
        json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.1]}),
        json!({"kind": "hinge", "a": wheel, "at": [0.3, 0.3]}),
        json!({"kind": "rope", "a": x, "at": [0.1, 0.1], "at_b": [0.1, 0.3]}),
    ] {
        let err = refused(app, "joint.make", p, codes::BAD_STATE);
        assert!(err.message.contains(&format!("full of connectors ({MAX_CONNECTORS} of {MAX_CONNECTORS})")), "{err:?}");
    }
    refused(app, "build.fix", json!({"at": [0.112, 0.1]}), codes::BAD_STATE);
    // A tool item is refused in the same words: the workshop is full of springs and slides,
    // not of "pins, screws and welds", and the hint says where connectors are listed.
    // (A welder item until stage 7; the items left are the anchor and the motor.)
    let welder = spawn(app, "anchor", [0.115, 0.118], 2);
    let err = refused(app, "build.use", json!({"item": welder}), codes::BAD_STATE);
    assert!(err.message.contains(&format!("full of connectors ({MAX_CONNECTORS} of {MAX_CONNECTORS})")), "{err:?}");
    let hint = err.hint_text().unwrap_or_default();
    assert!(!err.message.contains("screws and welds") && !hint.contains("screws or welds"), "{err:?}");
    assert!(hint.contains("joint.list"), "{err:?}");
    call(app, "build.delete", json!({"entity": welder}));
    // It runs, and deleting the two blocks takes every connector and every point along.
    step(app, 5);
    call(app, "build.delete", json!({"entity": x}));
    call(app, "build.delete", json!({"entity": y}));
    assert_eq!(connectors(app), 0);
    assert!(app.world.store::<gravivarg::build::BoardPoint>().is_empty());
    make(app, json!({"kind": "hinge", "a": wheel, "at": [0.3, 0.3]}));
}

// ------------------------------------------------------------------------------------ between ticks

/// ADR 0009 principle 5 for `joint.make` (the one new method that changes the world): made
/// between two ticks, every kind is state and nothing else. The world goes on the same way
/// from a snapshot taken right after the call as it did without one, and from a slot.
#[test]
fn a_connector_made_between_ticks_is_state_and_nothing_else() {
    /// Builds what a kind needs in an empty world and gives the `joint.make` params for it.
    type Setup = Box<dyn Fn(&mut App) -> Value>;
    let setups: Vec<(&str, Setup)> = vec![
        (
            "weld",
            Box::new(|app| {
                let (x, y) = (spawn(app, "block", [0.1, 0.3], 1), spawn(app, "block", [0.13, 0.3], 1));
                json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.3]})
            }),
        ),
        (
            "screw",
            Box::new(|app| {
                let (x, y) = (spawn(app, "rod_7", [0.1, 0.3], 1), spawn(app, "rod_7", [0.1, 0.3], 2));
                json!({"kind": "screw", "a": y, "b": x, "at": [0.12, 0.3]})
            }),
        ),
        (
            "bolt",
            Box::new(|app| {
                let (x, y) = (spawn(app, "rod_7", [0.1, 0.3], 1), spawn(app, "rod_7", [0.1, 0.3], 2));
                json!({"kind": "bolt", "a": x, "b": y, "at": [0.08, 0.3]})
            }),
        ),
        (
            "hinge",
            Box::new(|app| {
                let (x, y) = (spawn(app, "rod_7", [0.1, 0.3], 1), spawn(app, "wheel", [0.1, 0.3], 2));
                let _ = x;
                json!({"kind": "hinge", "a": y, "at": [0.1, 0.3], "motor": true, "speed": 3.0})
            }),
        ),
        (
            "slide",
            Box::new(|app| {
                let x = spawn(app, "block", [0.1, 0.3], 1);
                json!({"kind": "slide", "a": x, "at": [0.1, 0.3], "axis": [1, -1], "travel": [-0.05, 0.05], "spring": {"stiffness": 2.0, "damping": 0.02, "rest": 0.02}})
            }),
        ),
        (
            "spring",
            Box::new(|app| {
                let (x, y) = (spawn(app, "block", [0.1, 0.3], 1), spawn(app, "weight", [0.2, 0.3], 2));
                json!({"kind": "spring", "a": x, "b": y, "at": [0.1, 0.3], "at_b": [0.2, 0.3], "stiffness": 1.5, "damping": 0.01, "rest_length": 0.04})
            }),
        ),
        (
            "rope",
            Box::new(|app| {
                let x = spawn(app, "weight", [0.1, 0.3], 1);
                json!({"kind": "rope", "a": x, "at": [0.1, 0.306], "at_b": [0.15, 0.4], "slack": 0.02})
            }),
        ),
    ];
    for (kind, setup) in setups {
        let mut e = falling();
        let app = &mut e.app;
        let p = setup(app);
        step(app, 7);
        let before = app.state_hash_hex();
        call(app, "joint.make", p);
        assert_ne!(app.state_hash_hex(), before, "{kind}: the call is in the state");
        let image = app.snapshot().unwrap();
        call(app, "snapshot.save", json!({"slot": "made"}));
        let made = app.state_hash_hex();
        step(app, 45);
        let straight = app.state_hash_hex();
        assert_ne!(straight, made);
        app.restore(&image).unwrap();
        assert_eq!(app.state_hash_hex(), made, "{kind}: the snapshot holds all of it");
        step(app, 45);
        assert_eq!(app.state_hash_hex(), straight, "{kind}: after a restore the world goes on the same way");
        call(app, "snapshot.load", json!({"slot": "made"}));
        step(app, 45);
        assert_eq!(app.state_hash_hex(), straight, "{kind}: and from a slot");
        // The same in a fresh engine: nothing of it lived outside the image.
        let mut fresh = falling();
        fresh.app.restore(&image).unwrap();
        step(&mut fresh.app, 45);
        assert_eq!(fresh.app.state_hash_hex(), straight, "{kind}: and in another engine");
    }
}

/// The reading methods leave the state as it is.
#[test]
fn reading_connectors_changes_nothing() {
    let mut e = falling();
    let app = &mut e.app;
    let (x, y) = (spawn(app, "block", [0.1, 0.1], 1), spawn(app, "block", [0.13, 0.1], 1));
    let weld = make(app, json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.1]}));
    make(app, json!({"kind": "spring", "a": x, "at": [0.1, 0.1], "at_b": [0.1, 0.2], "stiffness": 3.0, "damping": 0.01}));
    step(app, 10);
    let before = app.state_hash_hex();
    info(app, weld);
    call(app, "joint.list", json!({}));
    call(app, "joint.list", json!({"entity": x}));
    for rule in ["fastened", "carried", "bound", "tied"] {
        call(app, "joint.connected", json!({"entity": x, "rule": rule}));
    }
    assert_eq!(app.state_hash_hex(), before);
    for m in ["joint.info", "joint.list", "joint.connected"] {
        assert_eq!(call(app, "rpc.discover", json!({"method": m}))["methods"][0]["mutates"], false, "{m}");
    }
    let make = call(app, "rpc.discover", json!({"method": "joint.make"}))["methods"][0].clone();
    let fix = call(app, "rpc.discover", json!({"method": "build.fix"}))["methods"][0].clone();
    for flag in ["mutates", "control_only", "host", "no_rollback", "scriptable"] {
        assert_eq!(make[flag], fix[flag], "joint.make is marked as build.fix is: {flag}");
    }
    assert_eq!(make["mutates"], true);
}
