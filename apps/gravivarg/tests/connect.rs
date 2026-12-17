//! Building by pointing (`build.axle`, `build.fix`, `build.rope`, `build.cable`) and the
//! workshop's scale (`build.workshop`), driven through the API only, on a paused nogpu engine
//! with the repo packages (docs/systems/workshop.md). Runs natively and as wasm under node
//! (`cargo wtest -p gravivarg`): the golden hash must match on both.
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

mod oracle;

const DT: f64 = 1.0 / 60.0;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game, loaded. `scene`: None = the workshop.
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
    e
}

fn shop_physics() -> Value {
    json!({
        "length_unit": 0.05,
        "substeps": 8,
        "num_solver_iterations": 1,
        "num_internal_pgs_iterations": 4,
        "num_internal_stabilization_iterations": 8,
        "contact_frequency": 400.0,
    })
}

/// Empty world without gravity: parts stay where they are put.
fn space() -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Empty world with a floor on every layer (top at y = 0), at `scale`.
fn floor(scale: f32) -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(&mut e.app, "entity.spawn", json!({"name": "floor", "components": c}));
    call(&mut e.app, "build.workshop", json!({"scale": scale}));
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

/// The call must be refused with `code`, with a hint.
fn fails(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should fail"));
    assert_eq!(e.code, code, "{m} {p}: {e}");
    assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{m}: no hint: {e}");
    e
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn tf(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose"))
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    tf(app, e).pos
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32, rot: f32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "rot": rot}))["entity"])
}

fn state(app: &mut App) -> Value {
    call(app, "build.state", json!({}))
}

/// Solid pairs inside each other deeper than 0.3 mm.
fn stuck(app: &mut App) -> u64 {
    call(app, "physics.overlaps", json!({"min_depth": 0.0003}))["count"].as_u64().unwrap()
}

// ------------------------------------------------------------------------------------ scale

/// Ticks a marble dropped from 10 cm takes to land.
fn fall_ticks(app: &mut App) -> u32 {
    let m = spawn(app, "marble", [0.0, 0.1], 0, 0.0);
    for t in 1..400 {
        step(app, 1);
        if pos(app, m)[1] < 0.0085 + 0.0005 {
            call(app, "build.delete", json!({"entity": m}));
            return t;
        }
    }
    panic!("the marble never landed");
}

#[test]
fn the_scale_makes_parts_fall_as_slowly_as_parts_that_big() {
    // The workshop runs at 10: gravity 0.981 m/s².
    let mut e = engine(None);
    let w = call(&mut e.app, "build.workshop", json!({}));
    assert_eq!(w["scale"], json!(10.0));
    // Before the first tick too: the gravity the steps will run with, not the physics
    // world's default the scene's scale has not replaced yet (stage 8, the agent session over
    // the use cases read "scale 10, gravity 9.81" at tick 0).
    assert_eq!(e.app.world.tick, 0);
    assert!((f(&w["gravity"][1]) + 0.981).abs() < 1e-4, "at tick 0: {w}");
    step(&mut e.app, 1);
    let w = call(&mut e.app, "build.workshop", json!({}));
    assert!((f(&w["gravity"][1]) + 0.981).abs() < 1e-4, "{w}");
    assert_eq!(state(&mut e.app)["scale"], json!(10.0));

    // An empty world leaves gravity alone until a scale is set.
    let mut e = engine(Some("none"));
    let w = call(&mut e.app, "build.workshop", json!({}));
    assert!(w["scale"].is_null() && (f(&w["gravity"][1]) + 9.81).abs() < 1e-4, "{w}");
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, -3.0]}));
    step(&mut e.app, 2);
    assert!((f(&call(&mut e.app, "build.workshop", json!({}))["gravity"][1]) + 3.0).abs() < 1e-6);

    // A fall from 10 cm: √10 times as long at 10 as at 1 (8.6 and 27 ticks by the formula).
    let mut e = floor(1.0);
    let real = fall_ticks(&mut e.app);
    call(&mut e.app, "build.workshop", json!({"scale": 10.0}));
    let big = fall_ticks(&mut e.app);
    let ratio = big as f32 / real as f32;
    assert!((8..=10).contains(&real) && (2.7..=3.5).contains(&ratio), "{real} and {big} ticks");
    // The scale is simulation state: a snapshot keeps it, and gravity with it.
    let snap = call(&mut e.app, "snapshot.save", json!({"slot": "s"}));
    assert!(snap.is_object());
    call(&mut e.app, "build.workshop", json!({"scale": 1.0}));
    call(&mut e.app, "snapshot.load", json!({"slot": "s"}));
    let w = call(&mut e.app, "build.workshop", json!({}));
    assert!(w["scale"] == json!(10.0) && (f(&w["gravity"][1]) + 0.981).abs() < 1e-4, "{w}");

    // Out of range: refused, as the API and as a resource.
    for bad in [json!(0.5), json!(101.0), json!(-1.0)] {
        fails(&mut e.app, "build.workshop", json!({"scale": bad}), gv_core::codes::INVALID_PARAMS);
    }
    let r = e.app.call("world.set_resource", json!({"name": "build.Workshop", "value": {"scale": 0.0}}));
    assert!(r.is_err(), "{r:?}");
}

// ------------------------------------------------------------------------------------ axles

#[test]
fn an_axle_through_a_wheel_on_a_rod_turns_it_and_a_motor_drives_it() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_11", [0.0, 0.1], 1, 0.0);
    let wheel = spawn(app, "wheel", [0.05, 0.1], 2, 0.0);
    // Pointing anywhere on the wheel: the axle goes through its hub, into the rod behind.
    let r = call(app, "build.axle", json!({"at": [0.058, 0.105], "motor": true, "speed": 2.0}));
    assert_eq!((r["made"].as_str(), ent(&r["part"]), ent(&r["host"]), r["layer"].as_i64()), (Some("motor"), wheel, rod, Some(2)), "{r}");
    assert!(dist([f(&r["pos"][0]), f(&r["pos"][1])], [0.05, 0.1]) < 1e-5, "{r}");
    let pin = ent(&r["pin"]);
    step(app, 60);
    let a = state(app)["anchors"].as_array().unwrap().iter().find(|a| ent(&a["entity"]) == pin).cloned().unwrap();
    let lock = ent(&a["lock"]["joint"]);
    let j = call(app, "physics.joint", json!({"joint": lock}));
    assert!((f(&j["velocity"]) - 2.0).abs() < 0.05, "it turns at 2 rad/s on the rod: {j}");
    assert!(
        dist(
            pos(app, wheel),
            call(app, "physics.joint", json!({"joint": lock}))["anchors_world"][0].as_array().map(|p| [f(&p[0]), f(&p[1])]).unwrap()
        ) < 1e-3
    );
    // build.motor takes the wheel for its pin.
    let m = call(app, "build.motor", json!({"anchor": wheel, "speed": -1.0}));
    assert_eq!(ent(&m["entity"]), pin);
    // The axle tool on it again takes the drive away (a free axle), the motor tool gives it back.
    let r = call(app, "build.axle", json!({"at": [0.05, 0.1]}));
    assert_eq!((r["made"].as_str(), ent(&r["pin"])), (Some("axle"), pin));
    assert!(state(app)["anchors"].as_array().unwrap().iter().any(|a| ent(&a["entity"]) == pin && a["motor"].is_null()));
    fails(app, "build.motor", json!({"anchor": wheel}), gv_core::codes::BAD_STATE);
    let r = call(app, "build.axle", json!({"at": [0.05, 0.1], "motor": true}));
    assert_eq!(ent(&r["pin"]), pin);
    let a = state(app)["anchors"].as_array().unwrap().iter().find(|a| ent(&a["entity"]) == pin).cloned().unwrap();
    assert_eq!(a["motor"]["on"], json!(true), "{a}");
    assert_eq!(state(app)["anchors"].as_array().unwrap().len(), 1, "one pin all along");
    // A wheel that turns on the rod cannot be screwed to it as well: the screw would stop it.
    let err = fails(app, "build.fix", json!({"at": [0.05, 0.1]}), gv_core::codes::BAD_STATE);
    assert!(err.message.contains("turn on each other") && err.data["pin"] == json!(pin), "{err}");
}

#[test]
fn an_axle_goes_through_a_rod_hole_and_on_the_board_when_nothing_is_behind() {
    let mut e = floor(10.0);
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [-0.1, 0.1], 0, 0.0);
    let r = call(app, "build.axle", json!({"at": [-0.11, 0.105]}));
    assert!(r["host"].is_null(), "on the board: {r}");
    let rod = spawn(app, "rod_7", [0.1, 0.1], 0, 0.0);
    // A rod turns about its hole nearest the point.
    let r = call(app, "build.axle", json!({"at": [0.0715, 0.101]}));
    assert!(dist([f(&r["pos"][0]), f(&r["pos"][1])], [0.07, 0.1]) < 1e-5, "the end hole: {r}");
    let mut lowest: f32 = 1.0;
    for _ in 0..24 {
        step(app, 10);
        assert!(dist(pos(app, gear), [-0.1, 0.1]) < 1e-3, "held by its axle");
        // The rod swings about its end hole: its middle stays 3 cm from it.
        let p = pos(app, rod);
        assert!((dist(p, [0.07, 0.1]) - 0.03).abs() < 1e-3, "{p:?}");
        lowest = lowest.min(p[1]);
    }
    assert!(lowest < 0.075, "it swung down: {lowest}");
}

#[test]
fn an_axle_is_refused_with_the_reason() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_11", [0.0, 0.1], 0, 0.0);
    spawn(app, "wheel", [0.05, 0.1], 2, 0.0);
    // Two layers apart: an axle sticks one layer out of what it is on.
    let err = fails(app, "build.axle", json!({"at": [0.05, 0.1]}), gv_core::codes::BAD_STATE);
    assert_eq!((ent(&err.data["behind"]), err.data["behind_layer"].as_i64()), (rod, Some(0)), "{err}");
    fails(app, "build.axle", json!({"at": [0.3, 0.3]}), gv_core::codes::BAD_STATE);
    // A tool item and a tool are not parts to put on an axle (the item was a screw until stage
    // 7, when the screw became a consumable: a part).
    for kind in ["anchor", "torch"] {
        let tool = spawn(app, kind, [0.2, 0.2], 0, 0.0);
        let err = fails(app, "build.axle", json!({"at": [0.2, 0.2], "part": tool}), gv_core::codes::BAD_STATE);
        assert!(err.message.contains("is not a part"), "{kind}: {err}");
        call(app, "build.delete", json!({"entity": tool}));
    }
    fails(app, "build.axle", json!({"at": [0.0, 0.1], "speed": 2.0}), gv_core::codes::INVALID_PARAMS);
    fails(app, "build.axle", json!({"at": [f32::NAN, 0.1]}), gv_core::codes::INVALID_PARAMS);
    // Nothing was made by a refusal.
    assert!(state(app)["anchors"].as_array().unwrap().is_empty());
}

// ------------------------------------------------------------------------------------ fixing

#[test]
fn fix_screws_through_layers_and_welds_what_touches() {
    let mut e = space();
    let app = &mut e.app;
    let a = spawn(app, "rod_7", [0.0, 0.1], 0, 0.0);
    let b = spawn(app, "rod_7", [0.0, 0.1], 3, std::f32::consts::FRAC_PI_2);
    let r = call(app, "build.fix", json!({"at": [0.0, 0.1]}));
    assert_eq!(r["made"], json!("screw"), "{r}");
    assert_eq!(r["bodies"], json!([b, a]), "the topmost part, fixed to the one behind (three layers back)");
    fails(app, "build.fix", json!({"at": [0.0, 0.1]}), gv_core::codes::BAD_STATE);
    // Where the upper rod is over nothing and touches nothing: refused.
    fails(app, "build.fix", json!({"at": [0.0, 0.125]}), gv_core::codes::BAD_STATE);
    // Pointed just off the edge of the rod behind (as a click on a part drawn on another layer
    // can be): the screw goes in where it holds both.
    let c = spawn(app, "rod_7", [0.2, 0.1], 0, 0.0);
    let d = spawn(app, "rod_7", [0.2, 0.1], 2, std::f32::consts::FRAC_PI_2);
    let r = call(app, "build.fix", json!({"at": [0.2, 0.1075]}));
    assert_eq!(r["bodies"], json!([d, c]), "{r}");
    let y = f(&r["pos"][1]);
    assert!(y < 0.105 && y > 0.1, "inside both rods: {r}");
    // Blocks 6 mm apart on one layer: welded to the nearest within 12 mm.
    let x = spawn(app, "block", [0.1, 0.1], 1, 0.0);
    let y = spawn(app, "block", [0.13, 0.1], 1, 0.0);
    let r = call(app, "build.fix", json!({"at": [0.112, 0.1]}));
    assert_eq!(r["made"], json!("weld"), "{r}");
    let bodies: Vec<Entity> = r["bodies"].as_array().unwrap().iter().map(ent).collect();
    assert!(bodies.contains(&x) && bodies.contains(&y), "{r}");
    // Nothing to fix it to.
    spawn(app, "block", [-0.1, 0.1], 1, 0.0);
    fails(app, "build.fix", json!({"at": [-0.1, 0.1]}), gv_core::codes::BAD_STATE);
    // Fixed things move as one: shake one, the other follows.
    call(app, "physics.set_velocity", json!({"entity": a, "linvel": [0.1, 0.0]}));
    let before = dist(pos(app, a), pos(app, b));
    step(app, 30);
    assert!((dist(pos(app, a), pos(app, b)) - before).abs() < 1e-4);
}

/// A block or a weight may be spawned resting on what it touches (the room it needs is its box,
/// not a circle around it); one inside something is refused with the room it needs.
#[test]
fn a_box_part_spawns_resting_on_what_it_touches() {
    let mut e = floor(10.0);
    let app = &mut e.app;
    spawn(app, "block", [0.0, 0.012], 3, 0.0);
    spawn(app, "block", [0.024, 0.012], 3, 0.0); // beside it, touching
    spawn(app, "weight", [0.06, 0.008], 3, 0.0);
    spawn(app, "weight", [0.1, 0.01], 3, std::f32::consts::FRAC_PI_2); // on its end
    let err = fails(app, "build.spawn", json!({"kind": "block", "pos": [-0.05, 0.0115], "layer": 3}), gv_core::codes::BAD_STATE);
    let hint = err.data["hint"].as_str().unwrap();
    assert!(hint.contains("24.0 x 24.0 mm box"), "{hint}");
    fails(app, "build.spawn", json!({"kind": "weight", "pos": [0.02, 0.012], "layer": 3}), gv_core::codes::BAD_STATE);
    let blocks = call(app, "build.catalog", json!({}))["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == "block").cloned();
    let half = blocks.unwrap()["box"].clone();
    assert!((f(&half[0]) - 0.012).abs() < 1e-6 && (f(&half[1]) - 0.012).abs() < 1e-6, "{half}");
    step(app, 30);
    assert_eq!(stuck(app), 0);
}

// ------------------------------------------------------------------------------------ ropes

/// A drum on a motor axle on the board, a rope from it over a point of the board to a weight.
fn winch(app: &mut App) -> (Entity, Entity, Entity, Entity) {
    let drum = spawn(app, "drum", [-0.1, 0.15], 0, 0.0);
    let pin = ent(&call(app, "build.axle", json!({"at": [-0.1, 0.15], "motor": true, "speed": 0.0}))["pin"]);
    let load = spawn(app, "weight", [0.0, 0.1], 1, 0.0);
    let r = call(app, "build.rope", json!({"from": [-0.1, 0.15], "via": [[0.0, 0.2]], "to": [0.0, 0.106]}));
    assert!((f(&r["drum"]) - 0.009).abs() < 1e-6, "{r}");
    assert!((f(&r["length"]) - (dist([-0.1, 0.15], [0.0, 0.2]) + 0.094)).abs() < 1e-4, "taut: {r}");
    (drum, pin, load, ent(&r["cable"]))
}

fn hang(app: &mut App, cable: Entity) -> f32 {
    f(&call(app, "build.cable", json!({"cable": cable}))["hang"])
}

#[test]
fn a_drum_on_a_motor_winds_a_rope_in_and_lets_it_out() {
    let mut e = floor(10.0);
    let app = &mut e.app;
    let (_, pin, load, cable) = winch(app);
    step(app, 60);
    let y0 = pos(app, load)[1];
    assert!((y0 - 0.1).abs() < 1e-3, "it hangs where it was tied: {y0}");
    assert!((hang(app, cable) - 0.094).abs() < 1e-4);
    // Counter-clockwise at 2 rad/s for a second winds 2 × 9 mm = 18 mm.
    call(app, "build.motor", json!({"anchor": pin, "speed": 2.0}));
    step(app, 60);
    call(app, "build.motor", json!({"anchor": pin, "speed": 0.0}));
    step(app, 60);
    let up = pos(app, load)[1] - y0;
    assert!((up - 0.018).abs() < 1.5e-3, "lifted {up}");
    assert!((hang(app, cable) - (0.094 - 0.018)).abs() < 1e-3);
    // Clockwise lets it out again.
    call(app, "build.motor", json!({"anchor": pin, "speed": -2.0}));
    step(app, 60);
    call(app, "build.motor", json!({"anchor": pin, "speed": 0.0}));
    step(app, 90);
    assert!((pos(app, load)[1] - y0).abs() < 1.5e-3, "back down: {:?}", pos(app, load));
    // Wound all the way, it stops 5 mm under the point it runs over; the drum turns on.
    call(app, "build.motor", json!({"anchor": pin, "speed": 6.0}));
    step(app, 240);
    assert!((hang(app, cable) - 0.005).abs() < 1e-5, "{}", hang(app, cable));
    let top = pos(app, load)[1] + 0.008;
    assert!(top > 0.19 && top < 0.2, "{top}");
    // By hand: build.cable.
    call(app, "build.motor", json!({"anchor": pin, "on": false}));
    let c = call(app, "build.cable", json!({"cable": cable, "by": 0.05}));
    assert!((f(&c["hang"]) - 0.055).abs() < 1e-4, "{c}");
    let c = call(app, "build.cable", json!({"cable": cable, "length": 5.0}));
    assert!((f(&c["length"]) - 1.0).abs() < 1e-6, "at most 1 m: {c}");
    fails(app, "build.cable", json!({"cable": cable, "length": 0.1, "by": 0.1}), gv_core::codes::INVALID_PARAMS);
    fails(app, "build.cable", json!({"cable": load}), gv_core::codes::BAD_STATE);
    assert_eq!(stuck(app), 0);
}

#[test]
fn a_rope_goes_with_what_it_is_tied_to_and_is_refused_where_it_holds_nothing() {
    let mut e = floor(10.0);
    let app = &mut e.app;
    let (drum, _, load, cable) = winch(app);
    let st = state(app);
    let c = &st["cables"][0];
    assert_eq!((ent(&c["entity"]), c["ties"].as_array().unwrap().len()), (cable, 3), "{st}");
    let board = ent(&c["ties"][1]["body"]);
    assert_eq!(c["ties"][1]["board"], json!(true));
    let segs = app.world.get_cloned::<gravivarg::connect::Cable>(cable).unwrap().segments;
    assert_eq!(segs.len(), 2);
    // Deleting a stretch of its drawing deletes the rope; so does deleting what it is tied to.
    let gone = call(app, "build.delete", json!({"entity": segs[1]}));
    assert!(gone["deleted"].as_array().unwrap().len() == 4, "{gone}");
    assert!(!app.world.is_alive(board) && !app.world.is_alive(cable));
    let r = call(app, "build.rope", json!({"from": {"at": [-0.1, 0.15], "body": drum}, "to": [0.0, 0.106]}));
    let cable = ent(&r["cable"]);
    let gone = call(app, "build.delete", json!({"entity": load}));
    assert_eq!(gone["deleted"], json!([load, cable]), "the reply says the rope went too");
    step(app, 1);
    assert!(!app.world.is_alive(cable), "the rope went with the load");
    assert!(state(app)["cables"].as_array().unwrap().is_empty());
    // Ropes that hold nothing, end on what they start from, or are too long.
    fails(app, "build.rope", json!({"from": [-0.3, 0.2], "to": [0.3, 0.2]}), gv_core::codes::BAD_STATE);
    fails(app, "build.rope", json!({"from": [-0.1, 0.15], "to": [-0.1, 0.152]}), gv_core::codes::BAD_STATE);
    fails(app, "build.rope", json!({"from": [-0.1, 0.15], "to": [0.9, 0.9]}), gv_core::codes::BAD_STATE);
    fails(app, "build.rope", json!({"from": [-0.1, 0.15], "to": [0.0, 0.2], "slack": -1.0}), gv_core::codes::INVALID_PARAMS);
    assert!(state(app)["cables"].as_array().unwrap().is_empty(), "nothing made by a refusal");
}

#[test]
fn a_rope_swings_a_load_without_stretching_and_a_snapshot_keeps_it() {
    let mut e = floor(1.0);
    let app = &mut e.app;
    let load = spawn(app, "weight", [0.1, 0.15], 1, 0.0);
    // Tied to the board 10 cm to the left of it: it swings down and across.
    let r = call(app, "build.rope", json!({"from": [0.0, 0.158], "to": [0.1, 0.158]}));
    let cable = ent(&r["cable"]);
    let mut longest: f32 = 0.0;
    for _ in 0..40 {
        step(app, 3);
        longest = longest.max(f(&call(app, "physics.joint", json!({"joint": cable}))["position"]));
    }
    assert!(longest < 0.1 + 0.002, "never longer than its rope: {longest}");
    assert!(pos(app, load)[1] < 0.1, "it swung down: {:?}", pos(app, load));
    // A snapshot keeps the rope and the swing.
    call(app, "snapshot.save", json!({"slot": "a"}));
    step(app, 30);
    let (h1, p1) = (app.state_hash_hex(), pos(app, load));
    call(app, "snapshot.load", json!({"slot": "a"}));
    step(app, 30);
    assert_eq!((app.state_hash_hex(), pos(app, load)), (h1, p1));
    assert!(app.world.has::<gravivarg::connect::Cable>(cable));
}

// ------------------------------------------------------------------------------------ a crane

/// A crane on wheels at scale 10, built by pointing: a chassis on two motor wheels, a tower and
/// a boom screwed on, a counterweight, a drum on a motor at the tower, a rope from the drum over
/// the boom's tip to a 40 g weight on the floor. Returns (chassis, drive pins, drum pin, load).
fn build_crane(app: &mut App) -> (Entity, [Entity; 2], Entity, Entity) {
    let chassis = spawn(app, "rod_11", [0.0, 0.021], 1, 0.0);
    let back = spawn(app, "wheel", [-0.05, 0.021], 2, 0.0);
    let front = spawn(app, "wheel", [0.05, 0.021], 2, 0.0);
    let p1 = ent(&call(app, "build.axle", json!({"at": [-0.05, 0.021], "part": back, "motor": true, "speed": 0.0}))["pin"]);
    let p2 = ent(&call(app, "build.axle", json!({"at": [0.05, 0.021], "part": front, "motor": true, "speed": 0.0}))["pin"]);
    let tower = spawn(app, "rod_11", [0.0, 0.071], 0, std::f32::consts::FRAC_PI_2);
    assert_eq!(call(app, "build.fix", json!({"at": [0.0, 0.021]}))["made"], json!("screw"));
    let counter = spawn(app, "weight", [-0.02, 0.021], 0, 0.0);
    assert_eq!(call(app, "build.fix", json!({"at": [-0.02, 0.021]}))["bodies"], json!([chassis, counter]));
    let boom = spawn(app, "rod_11", [0.04, 0.121], 1, 0.0);
    assert_eq!(call(app, "build.fix", json!({"at": [0.0, 0.121]}))["bodies"], json!([boom, tower]));
    spawn(app, "drum", [0.0, 0.081], 1, 0.0);
    let drum_pin = ent(&call(app, "build.axle", json!({"at": [0.0, 0.081], "motor": true, "speed": 0.0}))["pin"]);
    let load = spawn(app, "weight", [0.09, 0.014], 3, 0.0);
    let r = call(app, "build.rope", json!({"from": [0.0, 0.081], "via": [[0.09, 0.121]], "to": [0.09, 0.02], "slack": 0.01}));
    assert!(r["drum"].is_number(), "{r}");
    (chassis, [p1, p2], drum_pin, load)
}

fn run_crane(app: &mut App) -> (String, f32, f32) {
    let (chassis, drive, hoist, load) = build_crane(app);
    step(app, 60);
    assert_eq!(stuck(app), 0, "{}", call(app, "physics.overlaps", json!({"min_depth": 0.0003})));
    let (c0, l0) = (pos(app, chassis), pos(app, load));
    assert!(l0[1] < 0.01, "the load rests on the floor: {l0:?}");
    // Hoist: the load comes off the floor.
    call(app, "build.motor", json!({"anchor": hoist, "speed": 3.0}));
    step(app, 90);
    call(app, "build.motor", json!({"anchor": hoist, "speed": 0.0}));
    let lifted = pos(app, load)[1] - l0[1];
    // Drive to the right with the load hanging.
    for p in drive {
        call(app, "build.motor", json!({"anchor": p, "speed": -4.0}));
    }
    step(app, 90);
    for p in drive {
        call(app, "build.motor", json!({"anchor": p, "speed": 0.0}));
    }
    step(app, 60);
    let moved = pos(app, chassis)[0] - c0[0];
    assert!(pos(app, chassis)[1] < 0.03, "it stays on its wheels: {:?}", pos(app, chassis));
    assert!((tf(app, chassis).rot).abs() < 0.2, "it does not tip over: {}", tf(app, chassis).rot);
    assert!(pos(app, load)[0] > l0[0] + 0.5 * moved, "the load came along: {:?}", pos(app, load));
    // Lower it again.
    call(app, "build.motor", json!({"anchor": hoist, "speed": -3.0}));
    step(app, 120);
    assert_eq!(stuck(app), 0, "{}", call(app, "physics.overlaps", json!({"min_depth": 0.0003})));
    (app.state_hash_hex(), lifted, moved)
}

/// A parked motor (on, speed 0) holds its part where it was parked: the parked wheels do not
/// turn while the crane hoists (one solver iteration still lets it slide a little), a parked drum
/// holds the load up, and the crane then comes to rest (a still rope does not keep it awake).
#[test]
fn a_parked_motor_holds_its_part_still_under_a_load() {
    let mut e = floor(10.0);
    let app = &mut e.app;
    let (chassis, drive, hoist, load) = build_crane(app);
    step(app, 60);
    let c0 = pos(app, chassis);
    let part_on = |app: &App, pin: Entity| app.world.get::<gravivarg::build::Anchor>(pin).unwrap().lock.unwrap().part;
    let (wheel, drum) = (part_on(app, drive[0]), part_on(app, hoist));
    let w0 = tf(app, wheel).rot;
    call(app, "build.motor", json!({"anchor": hoist, "speed": 3.0}));
    step(app, 110);
    call(app, "build.motor", json!({"anchor": hoist, "speed": 0.0}));
    let (crept, turned) = ((pos(app, chassis)[0] - c0[0]).abs(), (tf(app, wheel).rot - w0).abs());
    assert!(turned < 0.005 && crept < 0.002, "the parked wheels turned {turned} rad, it slid {crept} m");
    assert!(pos(app, load)[1] > 0.04, "hoisted: {:?}", pos(app, load));
    step(app, 120);
    let (c1, d1, l1) = (pos(app, chassis)[0], tf(app, drum).rot, pos(app, load)[1]);
    step(app, 300);
    assert!((tf(app, drum).rot - d1).abs() < 0.002, "the parked drum let the load down {} rad", tf(app, drum).rot - d1);
    assert!((pos(app, load)[1] - l1).abs() < 5e-4, "the load stays up: {l1} -> {}", pos(app, load)[1]);
    assert!((pos(app, chassis)[0] - c1).abs() < 5e-5, "at rest it stays put: {c1} -> {}", pos(app, chassis)[0]);
    assert_eq!(call(app, "physics.body", json!({"entity": chassis}))["sleeping"], json!(true), "it sleeps");
    // Parked again after driving, a motor holds where it stopped, not where it was first parked.
    for p in drive {
        call(app, "build.motor", json!({"anchor": p, "speed": 2.0}));
    }
    step(app, 30);
    for p in drive {
        call(app, "build.motor", json!({"anchor": p, "speed": 0.0}));
    }
    step(app, 60);
    let (c2, w2) = (pos(app, chassis)[0], tf(app, wheel).rot);
    assert!((c2 - c1).abs() > 0.01, "it drove: {c1} -> {c2}");
    step(app, 120);
    let (slid, turned) = ((pos(app, chassis)[0] - c2).abs(), (tf(app, wheel).rot - w2).abs());
    assert!(turned < 0.002 && slid < 0.002, "the swinging load turned the parked wheels {turned} rad, slid it {slid} m");
    assert_eq!(stuck(app), 0);
}

/// The lock of `pin`'s part: how far the part is turned on the pin's body (rad, in [-pi, pi]),
/// and the angle the lock holds it at when its motor is parked (a fixed joint; else None).
fn lock_state(app: &App, pin: Entity) -> (f32, Option<f32>) {
    let joint = app.world.get::<gravivarg::build::Anchor>(pin).unwrap().lock.unwrap().joint;
    let j = app.world.get_cloned::<gv_physics::Joint>(joint).unwrap();
    let turn = (tf(app, j.b).rot - tf(app, j.a).rot + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    let hold = match j.kind {
        gv_physics::JointKind::Fixed { angle, .. } => Some(angle),
        _ => None,
    };
    (turn, hold)
}

/// Reading a parked motor (`build.motor {anchor}`), parking it again or changing its torque
/// limit leaves its hold where it was parked: an agent that reads its parked wheels every tick
/// sees the same world as one that leaves them alone (#56). Each call used to take the angle the
/// part was at as the new hold, so the little the solver lets a held part slip in a tick added
/// up: the wheels crept round under the hanging load, the same whatever `max_torque` was.
#[test]
fn reading_or_reparking_a_parked_motor_keeps_its_hold() {
    let part_on = |app: &App, pin: Entity| app.world.get::<gravivarg::build::Anchor>(pin).unwrap().lock.unwrap().part;
    let hold = |app: &App, pin: Entity| lock_state(app, pin).1.expect("a parked motor locks its part");
    // The crane hoists, parks its drum, then stands 300 ticks; `touch` runs before every tick.
    let run = |touch: &dyn Fn(&mut App, [Entity; 2])| {
        let mut e = floor(10.0);
        let app = &mut e.app;
        let (chassis, drive, hoist, _) = build_crane(app);
        step(app, 60);
        call(app, "build.motor", json!({"anchor": hoist, "speed": 3.0}));
        step(app, 90);
        call(app, "build.motor", json!({"anchor": hoist, "speed": 0.0}));
        let wheel = part_on(app, drive[0]);
        let (c0, w0) = (pos(app, chassis)[0], tf(app, wheel).rot);
        for _ in 0..300 {
            touch(app, drive);
            step(app, 1);
        }
        (app.state_hash_hex(), (tf(app, wheel).rot - w0).abs(), (pos(app, chassis)[0] - c0).abs())
    };
    let (alone, turned, slid) = run(&|_, _| {});
    assert!(turned < 0.002 && slid < 0.001, "left alone the parked wheels turned {turned} rad, it slid {slid} m");
    let read = run(&|app, drive| {
        for p in drive {
            call(app, "build.motor", json!({"anchor": p}));
        }
    });
    assert_eq!(read, (alone.clone(), turned, slid), "reading the motors every tick changed the run");
    let reparked = run(&|app, drive| {
        for p in drive {
            call(app, "build.motor", json!({"anchor": p, "on": true, "speed": 0.0}));
        }
    });
    assert_eq!(reparked, (alone, turned, slid), "parking the parked motors again every tick changed the run");
    // A new torque limit keeps the hold too (it applies once the motor runs), while the hoisting crane has pulled
    // the wheel a little off it.
    let mut e = floor(10.0);
    let app = &mut e.app;
    let (_, drive, hoist, _) = build_crane(app);
    let angle = |app: &App, pin: Entity| lock_state(app, pin).0;
    step(app, 60);
    let h0 = hold(app, drive[0]);
    call(app, "build.motor", json!({"anchor": hoist, "speed": 3.0}));
    step(app, 60);
    let off = angle(app, drive[0]) - h0;
    assert!(off.abs() > 1e-5, "the load pulls the wheel off its hold a little: {off}");
    let m = call(app, "build.motor", json!({"anchor": drive[0], "max_torque": 0.5}));
    assert_eq!(f(&m["motor"]["max_torque"]), 0.5);
    assert_eq!(hold(app, drive[0]), h0, "a new torque limit moved the hold");
    // Parked from free (or from running), a motor holds the angle the part is at then.
    call(app, "build.motor", json!({"anchor": drive[0], "on": false}));
    step(app, 20);
    call(app, "build.motor", json!({"anchor": drive[0], "on": true}));
    let (h1, now) = (hold(app, drive[0]), angle(app, drive[0]));
    assert!((h1 - now).abs() < 1e-5, "parked from free it holds where it is: hold {h1}, at {now}");
}

/// Speed of body `e`, m/s.
fn speed(app: &mut App, e: Entity) -> f32 {
    let v = &call(app, "physics.body", json!({"entity": e}))["linvel"];
    (f(&v[0]).powi(2) + f(&v[1]).powi(2)).sqrt()
}

/// The crane of #56's code-mode retest: a short boom over the front wheel, the load on 3 cm of
/// rope. Returns (chassis, load, [rear, front, drum] pins, every body of the crane).
fn build_short_crane(app: &mut App) -> (Entity, Entity, [Entity; 3], Vec<Entity>) {
    let (x, y) = (-0.15, 0.021);
    let chassis = spawn(app, "rod_11", [x, y], 1, 0.0);
    let rear = spawn(app, "wheel", [x - 0.05, y], 2, 0.0);
    let tower = spawn(app, "rod_7", [x, y + 0.03], 0, std::f32::consts::FRAC_PI_2);
    let front = spawn(app, "wheel", [x + 0.05, y], 2, 0.0);
    let drum = spawn(app, "drum", [x - 0.01, y], 2, 0.0);
    let counter = spawn(app, "weight", [x - 0.04, y], 0, 0.0);
    let boom = spawn(app, "rod_11", [x + 0.04, y + 0.06], 1, 0.0);
    for (at, part) in [([x, y], chassis), ([x - 0.04, y], chassis), ([x, y + 0.06], boom)] {
        assert_eq!(call(app, "build.fix", json!({"at": at, "part": part}))["made"], json!("screw"));
    }
    let pins = [rear, front, drum].map(|part| {
        let at = pos(app, part);
        ent(&call(app, "build.axle", json!({"at": at, "part": part, "motor": true}))["pin"])
    });
    let load = spawn(app, "weight", [x + 0.09, 0.008], 3, 0.0);
    call(app, "build.rope", json!({"from": [x - 0.01, y], "via": [[x + 0.09, y + 0.06]], "to": [x + 0.09, 0.014], "slack": 0.005}));
    (chassis, load, pins, vec![chassis, tower, boom, rear, front, drum, counter, load])
}

/// Parked on its wheels with its load hanging, a crane stays where it is (#56). Parked motors
/// were springs towards their hold, and under this load the wheels sat 0.02 rad off it: rapier
/// solves friction only in the pass after the bodies move, where the springs asked the wheels
/// to roll back (0.2 rad/s), so the crane rolled in that pass while its wheels stayed put. It
/// slid 18.7 mm in 300 ticks, whatever `max_torque` was, and never slept. A parked motor now
/// locks its part (a fixed joint at the hold).
#[test]
fn a_crane_parked_with_its_load_hanging_stays_put() {
    let mut e = floor(10.0);
    let app = &mut e.app;
    let (chassis, load, [rear, front, drum], bodies) = build_short_crane(app);
    let mut settled = false;
    for t in 0..240 {
        step(app, 1);
        if t > 5 && bodies.iter().all(|b| speed(app, *b) < 1e-3) {
            settled = true;
            break;
        }
    }
    assert!(settled, "the crane settles on its wheels");
    let y0 = pos(app, load)[1];
    call(app, "build.motor", json!({"anchor": drum, "speed": 3.0}));
    for _ in 0..400 {
        step(app, 1);
        if pos(app, load)[1] >= y0 + 0.035 {
            break;
        }
    }
    assert!(pos(app, load)[1] >= y0 + 0.035, "hoisted: {:?}", pos(app, load));
    call(app, "build.motor", json!({"anchor": drum, "speed": 0.0}));
    step(app, 6);
    let x0 = pos(app, chassis)[0];
    for _ in 0..5 {
        step(app, 60);
        for pin in [rear, front] {
            let (at, hold) = lock_state(app, pin);
            let hold = hold.expect("a parked wheel is locked");
            assert!((at - hold).abs() < 1e-3, "the parked wheel stays at its hold: {at} (hold {hold})");
            let wheel = app.world.get::<gravivarg::build::Anchor>(pin).unwrap().lock.unwrap().part;
            let spin = f(&call(app, "physics.body", json!({"entity": wheel}))["angvel"]);
            assert!(spin.abs() < 0.01, "nor rolls: {spin} rad/s");
        }
    }
    let slid = pos(app, chassis)[0] - x0;
    assert!(slid.abs() < 1e-4, "the crane stays put: it slid {} mm", slid * 1000.0);
}

/// The crane after its run (native and wasm must agree). Stage 4 of ADR 0009 changed it, and
/// only by the layout fingerprint of `build.Fastener` (its kinds went from three to seven; the
/// crane is held together by screws): with the old fingerprint put back into the saved bytes
/// the world has the hash it had before the stage (`oracle::hash_before_stage_4`).
const GOLDEN_CRANE_HASH: &str = "227c7f0f567139a4";
const CRANE_BEFORE_STAGE_4: &str = "63c58f1af2ad5ba9";

#[test]
fn golden_a_crane_on_wheels_lifts_a_load_and_drives_off_with_it() {
    let mut e = floor(10.0);
    let (hash, lifted, moved) = run_crane(&mut e.app);
    assert!(lifted > 0.02, "lifted {lifted}");
    assert!(moved > 0.04, "drove {moved}");
    let mut again = floor(10.0);
    assert_eq!(run_crane(&mut again.app).0, hash, "two runs agree");
    assert_eq!(hash, GOLDEN_CRANE_HASH, "crane hash changed (native vs wasm drift, or a sim change)");
    assert_eq!(oracle::hash_before_stage_4(&e.app), CRANE_BEFORE_STAGE_4, "only the fingerprint of build.Fastener changed");
    // Screws, axles, a rope over a pulley to a load, a winch: `fastened` is what `group_of`
    // was and `tied` what `rigid_set` was, for every entity of the crane.
    let seen = oracle::agrees(&e.app, "the crane");
    assert!(seen.fastened >= 2 && seen.tied >= 8 && seen.largest >= 8, "{seen:?}");
}
