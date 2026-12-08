//! Keeping small, fast parts out of each other: soft CCD, physics substeps, contact stiffness,
//! solid asset colliders and the `physics.overlaps` query (docs/systems/physics.md, "Small and
//! fast parts"). Driven through the API like the other tests; runs natively and as wasm.
mod common;
use common::*;
use gv_core::{App, Entity, Value, json};

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

/// The deepest overlap in the world, metres.
fn deepest(app: &mut App) -> f32 {
    f(&call(app, "physics.overlaps", json!({"min_depth": 0.0}))["deepest"])
}

/// Centimetre-scale world: a fixed floor (top at y = 0) on every depth layer.
fn bench(settings: Value) -> App {
    let mut app = app();
    call(&mut app, "physics.settings", settings);
    spawn(
        &mut app,
        "floor",
        json!({"core.Transform2D": {"pos": [0.0, -0.01]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}}}),
    );
    app
}

/// A dynamic 60 × 10 mm slab centred at height `y`.
fn slab(app: &mut App, name: &str, y: f32, body: Value, more: Value) -> Entity {
    let mut c = json!({
        "core.Transform2D": {"pos": [0.0, y]},
        "physics.RigidBody": body,
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.03, 0.005]}}},
    });
    for (k, v) in more.as_object().into_iter().flatten() {
        c[k] = v.clone();
    }
    spawn(app, name, c)
}

const CM: f32 = 0.05;

/// The reported bug in its smallest form: a slab dropped from 25 cm moves 36 mm in the tick it
/// lands, more than three times the thickness of the slab below. Without soft CCD it ends up
/// inside it; with soft CCD it lands on it.
#[test]
fn soft_ccd_stops_a_fast_body_at_a_moving_one() {
    let drop = |soft: f32| {
        let mut app = bench(json!({"length_unit": CM, "num_solver_iterations": 8}));
        let a = slab(&mut app, "a", 0.005, json!({"soft_ccd": soft}), json!({}));
        let b = slab(&mut app, "b", 0.25, json!({"soft_ccd": soft}), json!({}));
        let mut worst = 0.0f32;
        for _ in 0..40 {
            run(&mut app, 1);
            worst = worst.max(deepest(&mut app));
        }
        (worst, pos(&app, b)[1] - pos(&app, a)[1])
    };
    let (worst, _) = drop(0.0);
    assert!(worst > 0.005, "without soft CCD the slab sinks into the other one (the case this test is about): {worst}");
    let (worst, above) = drop(0.1);
    assert!(worst < 0.0015, "with soft CCD the slab never sinks in: {worst}");
    assert!(above > 0.009, "and it rests on top: {above}");
}

/// Soft CCD goes through the ordinary contact filters: a body on another depth layer, and one
/// joined with `contacts_enabled: false`, are not in the way. (Bullet CCD stops at the joined
/// body: docs/agent-friction.md #20.)
#[test]
fn soft_ccd_passes_what_the_body_does_not_touch() {
    // Another depth layer.
    let mut app = bench(json!({"length_unit": CM, "num_solver_iterations": 8}));
    let a = slab(&mut app, "a", 0.005, json!({"soft_ccd": 0.1}), json!({"physics.DepthLayer": {"index": 0}}));
    let b = slab(&mut app, "b", 0.25, json!({"soft_ccd": 0.1}), json!({"physics.DepthLayer": {"index": 1}}));
    run(&mut app, 60);
    assert!(pos(&app, b)[1] < 0.007 && pos(&app, a)[1] < 0.007, "both lie on the floor: {:?} {:?}", pos(&app, a), pos(&app, b));

    // A rail between the two, contacts off: the slab slides down through the other one.
    let mut app = bench(json!({"length_unit": CM, "num_solver_iterations": 8}));
    let a = slab(&mut app, "a", 0.005, json!({"soft_ccd": 0.1}), json!({}));
    let b = slab(&mut app, "b", 0.25, json!({"soft_ccd": 0.1}), json!({}));
    let rail = json!({"physics.Joint": {"a": a, "b": b, "contacts_enabled": false, "kind": {"prismatic": {"axis": [0.0, 1.0]}}}});
    spawn(&mut app, "rail", rail);
    run(&mut app, 60);
    assert!(pos(&app, b)[1] < 0.007, "the joined slab came down through the other one: {:?}", pos(&app, b));
    assert_eq!(call(&mut app, "physics.overlaps", json!({}))["count"], json!(0), "and joined bodies are not reported as stuck");
}

#[test]
fn substeps_run_that_many_physics_steps_per_tick() {
    let mut app = bench(json!({"substeps": 4}));
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, 10.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.1}}}}),
    );
    run(&mut app, 30);
    assert_eq!(call(&mut app, "physics.stats", json!({}))["steps"], json!(120), "4 rapier steps per tick");
    // Half a second of free fall: g t² / 2 = 1.226 m, whatever the number of substeps.
    let fell = 10.0 - pos(&app, ball)[1];
    assert!((fell - 1.226).abs() < 0.06, "fell {fell} m in 0.5 s");
    let stats = call(&mut app, "physics.stats", json!({}));
    assert_eq!(stats["settings_pending"], json!(false), "{stats}");
    assert_eq!(stats["integration"]["applied"]["substeps"], json!(4), "{stats}");
}

/// A kinematic-position body is moved by writing its pose once per tick. With substeps it must
/// cover the way in equal shares: jumping there in the first substep would hit what it pushes
/// at `substeps` times its speed.
#[test]
fn a_kinematic_body_moves_evenly_through_the_substeps() {
    let pushed = |substeps: u32| {
        let mut app = app();
        call(&mut app, "physics.settings", json!({"substeps": substeps}));
        call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
        let pusher = spawn(
            &mut app,
            "pusher",
            json!({"core.Transform2D": {"pos": [0.0, 0.0]}, "physics.RigidBody": {"kind": "kinematic_position"},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.1, 0.5]}}}}),
        );
        let ball = spawn(
            &mut app,
            "ball",
            json!({"core.Transform2D": {"pos": [0.3, 0.0]}, "physics.RigidBody": {}, "physics.Velocity": {},
                   "physics.Collider": {"shape": {"circle": {"radius": 0.1}}, "friction": 0.0}}),
        );
        let mut fastest = 0.0f32;
        for i in 1..=30 {
            // 0.6 m/s: 1 cm per tick.
            call(&mut app, "entity.set", json!({"entity": pusher, "components": {"core.Transform2D": {"pos": [0.01 * i as f32, 0.0]}}}));
            run(&mut app, 1);
            fastest = fastest.max(f(&call(&mut app, "physics.body", json!({"entity": ball}))["linvel"][0]));
        }
        (fastest, pos(&app, ball)[0])
    };
    let (v1, x1) = pushed(1);
    let (v4, x4) = pushed(4);
    assert!(v1 > 0.5 && v1 < 0.75, "one step per tick: the ball is pushed at the pusher's 0.6 m/s: {v1}");
    assert!(v4 > 0.5 && v4 < 0.75, "four substeps: still 0.6 m/s, not four times that: {v4}");
    assert!((x1 - x4).abs() < 0.02, "and the ball ends in the same place: {x1} vs {x4}");
}

/// A ball that crosses a thin sensor within one tick: every substep's events arrive, in order.
/// (The gate is a kinematic body: a fixed one is swept by rapier's CCD, which reports the
/// crossing by itself.)
#[test]
fn signals_of_every_substep_are_delivered() {
    let crossing = |substeps: u32| {
        let mut app = app();
        call(&mut app, "physics.settings", json!({"substeps": substeps}));
        call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
        let gate = spawn(
            &mut app,
            "gate",
            json!({"core.Transform2D": {"pos": [0.0, 0.0]}, "physics.RigidBody": {"kind": "kinematic_velocity"},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.02, 1.0]}}, "sensor": true}}),
        );
        // 9.6 m/s: 16 cm per tick, 4 cm per substep. The steps of one tick look at the ball at
        // x = -6, -2, +2 and +6 cm: outside the gate, in it twice, outside again.
        spawn(
            &mut app,
            "ball",
            json!({"core.Transform2D": {"pos": [-0.06, 0.0]}, "physics.RigidBody": {}, "physics.Velocity": {"linvel": [9.6, 0.0]},
                   "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}}),
        );
        run(&mut app, 1);
        let log = signals(&app);
        (log.count(gate, "sensor_enter"), log.count(gate, "sensor_exit"))
    };
    assert_eq!(crossing(1), (0, 0), "one step per tick never sees the ball in the gate");
    assert_eq!(crossing(4), (1, 1), "with substeps it enters and leaves within the tick, and both signals arrive");
}

/// Contacts are springs: a heavy slab on a light one sinks in by its weight over the spring's
/// stiffness, whatever the size of the parts. At rapier's 30 Hz that is millimetres; a stiffer
/// spring (which needs the shorter steps) holds it.
#[test]
fn contact_frequency_sets_how_deep_a_load_sinks() {
    let sag = |settings: Value| {
        let mut app = bench(settings);
        let light = json!({"shape": {"cuboid": {"half_extents": [0.03, 0.005]}}});
        let heavy = json!({"shape": {"cuboid": {"half_extents": [0.03, 0.005]}}, "density": 30.0});
        spawn(
            &mut app,
            "light",
            json!({"core.Transform2D": {"pos": [0.0, 0.0052]}, "physics.RigidBody": {"soft_ccd": 0.05}, "physics.Collider": light}),
        );
        spawn(
            &mut app,
            "heavy",
            json!({"core.Transform2D": {"pos": [0.0, 0.0156]}, "physics.RigidBody": {"soft_ccd": 0.05}, "physics.Collider": heavy}),
        );
        run(&mut app, 180);
        deepest(&mut app)
    };
    let soft = sag(json!({"length_unit": CM, "num_solver_iterations": 8}));
    assert!(soft > 0.001, "30 Hz contacts: a 30:1 load sinks in by millimetres: {soft}");
    let stiff = sag(json!({"length_unit": CM, "num_solver_iterations": 4, "substeps": 4, "contact_frequency": 240.0}));
    assert!(stiff < 0.0003, "240 Hz contacts at 4 substeps hold it: {stiff}");
}

/// A cooked collider keeps its holes unless `solid`: then nothing can be inside the washer,
/// both for a convex outline (one polygon) and a concave one (parts plus a plug per hole).
#[test]
fn a_solid_asset_collider_has_no_holes() {
    let d = dirs8();
    let ring = |r: f32, notch: bool| -> Vec<[f32; 2]> {
        (0..8).map(|k| if notch && k == 6 { [d[k][0] * r * 0.9, d[k][1] * r * 0.9] } else { [d[k][0] * r, d[k][1] * r] }).collect()
    };
    let hole: Vec<[f32; 2]> = ring(0.03, false).into_iter().rev().collect();
    // A ball put in the middle of the washer: (overlap depth right away, distance from the
    // centre two seconds later).
    let inside = |solid: bool, notch: bool| {
        let mut app = app();
        let washer = gv_assets::Collider2D {
            convex_parts: ring_parts(0.03, 0.05),
            outlines: vec![ring(0.05, notch), hole.clone()],
            ..Default::default()
        };
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_collider("test:/washer.gvcol", washer).unwrap();
        spawn(&mut app, "washer", json!({"physics.Collider": {"shape": {"asset": {"path": "test:/washer.gvcol", "solid": solid}}}}));
        let ball = spawn(
            &mut app,
            "ball",
            json!({"core.Transform2D": {"pos": [0.0, 0.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}}),
        );
        call(&mut app, "physics.settings", json!({"length_unit": CM}));
        let depth = deepest(&mut app);
        run(&mut app, 120);
        (depth, dist(pos(&app, ball), [0.0, 0.0]))
    };
    let (depth, d) = inside(false, false);
    assert!(depth == 0.0 && d < 0.03, "the cooked washer has a hole: the ball lies in it: {depth} {d}");
    let (depth, d) = inside(true, false);
    assert!(depth > 0.009 && d > 0.055, "solid, convex outline (one polygon): the ball is inside material and is pushed out: {depth} {d}");
    let (depth, d) = inside(true, true);
    assert!(depth > 0.009 && d > 0.055, "solid, concave outline (parts plus a plug): the same: {depth} {d}");
}

#[test]
fn overlaps_reports_what_is_stuck_in_what() {
    let mut app = app();
    let boxed = |app: &mut App, name: &str, x: f32, more: Value| {
        let mut c = json!({"core.Transform2D": {"pos": [x, 0.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}});
        for (k, v) in more.as_object().into_iter().flatten() {
            c[k] = v.clone();
        }
        spawn(app, name, c)
    };
    // a and b overlap by 0.25 m; c touches nothing; d is inside a on another depth layer; e is a
    // sensor inside a; g is joined to a with contacts off.
    let a = boxed(&mut app, "a", 0.0, json!({"physics.DepthLayer": {"index": 0}}));
    let b = boxed(&mut app, "b", 0.75, json!({"physics.DepthLayer": {"index": 0}}));
    boxed(&mut app, "c", 5.0, json!({}));
    boxed(&mut app, "d", 0.1, json!({"physics.DepthLayer": {"index": 1}}));
    let e = boxed(&mut app, "e", -0.1, json!({}));
    call(
        &mut app,
        "entity.set",
        json!({"entity": e, "components": {"physics.Collider": {"shape": {"circle": {"radius": 0.2}}, "sensor": true}}}),
    );
    let g = boxed(&mut app, "g", -0.6, json!({"physics.DepthLayer": {"index": 0}}));
    spawn(
        &mut app,
        "weld",
        json!({"physics.Joint": {"a": a, "b": g, "contacts_enabled": false, "kind": {"fixed": {"anchor_a": [-0.6, 0.0]}}}}),
    );

    // No step yet: `physics.settings` brings the bodies into the physics world (between ticks a
    // read never syncs), and the query measures the shapes where they are.
    call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    call(&mut app, "physics.settings", json!({}));
    let r = call(&mut app, "physics.overlaps", json!({}));
    assert_eq!(r["count"], json!(1), "{r}");
    assert_eq!((ent(&r["overlaps"][0]["a"]), ent(&r["overlaps"][0]["b"])), (a, b), "{r}");
    assert!((f(&r["overlaps"][0]["depth"]) - 0.25).abs() < 1e-4 && (f(&r["deepest"]) - 0.25).abs() < 1e-4, "{r}");
    assert!(f(&r["min_depth"]) > 0.0 && r["min_depth"] == r["tolerance"], "the default threshold is the solver's tolerance: {r}");

    // Of one entity: it comes first.
    let r = call(&mut app, "physics.overlaps", json!({"entity": b}));
    assert_eq!((ent(&r["overlaps"][0]["a"]), ent(&r["overlaps"][0]["b"])), (b, a), "{r}");
    assert_eq!(call(&mut app, "physics.overlaps", json!({"entity": g}))["count"], json!(0));
    assert_eq!(call(&mut app, "physics.overlaps", json!({"min_depth": 0.3}))["count"], json!(0), "nothing is that deep");

    // Bad input is refused with a hint, never a panic.
    let err = app.call("physics.overlaps", json!({"limit": 0})).unwrap_err();
    assert!(err.to_string().contains("limit"), "{err}");
    assert!(app.call("physics.overlaps", json!({"min_depth": -1.0})).is_err());
    assert!(app.call("physics.overlaps", json!({"entity": "999v0"})).is_err());

    // Left alone, the solver pushes the two apart again.
    run(&mut app, 240);
    assert_eq!(call(&mut app, "physics.overlaps", json!({}))["count"], json!(0));
}

#[test]
fn new_settings_and_body_fields_are_validated() {
    let mut app = app();
    for bad in [json!({"substeps": 0}), json!({"substeps": 9}), json!({"contact_frequency": 0.0}), json!({"contact_frequency": 5000.0})] {
        let err = app.call("physics.settings", bad.clone()).unwrap_err();
        assert!(err.data.get("hint").is_some(), "{bad}: {err}");
    }
    assert!(app.call("world.set_resource", json!({"name": "physics.Settings", "value": {"substeps": 99}})).is_err());
    let body = |soft: Value| json!({"name": "x", "components": {"physics.RigidBody": {"soft_ccd": soft}}});
    assert!(app.call("entity.spawn", body(json!(-0.1))).is_err(), "a negative prediction distance is refused");
    assert!(app.call("entity.spawn", body(json!(0.05))).is_ok());
    // What was set is what is applied.
    let s = call(&mut app, "physics.settings", json!({"substeps": 3, "contact_frequency": 120.0}));
    assert_eq!((s["settings"]["substeps"].clone(), s["settings"]["contact_frequency"].clone()), (json!(3), json!(120.0)), "{s}");
    let s = call(&mut app, "physics.settings", json!({"reset": true}));
    assert_eq!((s["settings"]["substeps"].clone(), s["settings"]["contact_frequency"].clone()), (json!(1), json!(30.0)), "{s}");
}

/// Substeps, soft CCD and stiff contacts are plain state: a snapshot taken mid-run continues to
/// the same hash, and a soft_ccd change on a live body is applied.
#[test]
fn a_snapshot_continues_the_same_with_substeps() {
    let mut app = bench(json!({"length_unit": CM, "num_solver_iterations": 4, "substeps": 4, "contact_frequency": 240.0}));
    for i in 0..6 {
        slab(&mut app, &format!("s{i}"), 0.02 + 0.03 * i as f32, json!({"soft_ccd": 0.08}), json!({}));
    }
    run(&mut app, 10);
    let snap = app.snapshot().expect("snapshot");
    run(&mut app, 60);
    let straight = app.state_hash();
    app.restore(&snap).expect("restore");
    run(&mut app, 60);
    assert_eq!(app.state_hash(), straight, "continuation after restore diverged");
    assert!(deepest(&mut app) < 0.0005, "and the stack rests without overlaps: {}", deepest(&mut app));
}

/// `PhysicsState::cap_linear_speed`, a game's top speed (the workshop's `build.top_speed`):
/// a dynamic body faster than the cap is slowed to it, keeping its direction and its spin;
/// slower, fixed and unknown bodies are left alone. Run between `physics.sync` and
/// `physics.step`, it also caps a velocity written as a component this tick.
#[test]
fn a_top_speed_slows_only_what_is_faster() {
    use gv_physics::PhysicsState;
    let mut app = app();
    call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let ball = |x: f32, body: Value| json!({"core.Transform2D": {"pos": [x, 0.0]}, "physics.RigidBody": body, "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}});
    let fast = spawn(&mut app, "fast", ball(0.0, json!({})));
    let slow = spawn(&mut app, "slow", ball(1.0, json!({})));
    let wall = spawn(&mut app, "wall", ball(2.0, json!({"kind": "fixed"})));
    let ghost = spawn(&mut app, "ghost", json!({}));
    run(&mut app, 1);
    call(&mut app, "physics.set_velocity", json!({"entity": fast, "linvel": [30.0, -40.0], "angvel": 3.0}));
    call(&mut app, "physics.set_velocity", json!({"entity": slow, "linvel": [3.0, 4.0]}));
    {
        let mut st = app.world.resource_mut::<PhysicsState>();
        assert!(st.cap_linear_speed(fast, 10.0));
        assert!(!st.cap_linear_speed(fast, 10.0), "already at the cap");
        assert!(!st.cap_linear_speed(slow, 10.0));
        assert!(!st.cap_linear_speed(wall, 10.0));
        assert!(!st.cap_linear_speed(ghost, 10.0), "no body");
    }
    let body = |app: &mut App, e: Entity| call(app, "physics.body", json!({"entity": e}));
    let b = body(&mut app, fast);
    let v = [f(&b["linvel"][0]), f(&b["linvel"][1])];
    assert!(dist(v, [6.0, -8.0]) < 1e-5 && (f(&b["angvel"]) - 3.0).abs() < 1e-6, "{b}");
    assert_eq!(body(&mut app, slow)["linvel"], json!([3.0, 4.0]));
    // As a system at Tick 495: a velocity component written before the tick is capped before
    // the body moves.
    app.add_system(gv_core::Stage::Tick, "test.top_speed", 495, move |app: &mut App| {
        app.world.resource_mut::<PhysicsState>().cap_linear_speed(slow, 2.0);
    });
    call(&mut app, "entity.set", json!({"entity": slow, "components": {"physics.Velocity": {"linvel": [0.0, 50.0], "angvel": 0.0}}}));
    let y0 = pos(&app, slow)[1];
    run(&mut app, 1);
    let moved = pos(&app, slow)[1] - y0;
    assert!((moved - 2.0 / 60.0).abs() < 1e-4, "moved {moved} m in the tick: at 2 m/s, not 50");
}
