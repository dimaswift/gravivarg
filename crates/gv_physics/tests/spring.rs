//! The `spring` joint (`physics.Joint` kind `spring`; docs/systems/physics.md, "Joints").
//!
//! Every expected number is worked out by hand: a weight m on a spring of stiffness k hangs
//! m·g/k below the rest length and loads the spring with m·g; it swings with the period
//! 2π·√(m/k); on a damper c it sinks at m·g/c. Tolerances: 2 % on a length or a speed, 1 % on
//! a force and on the period. The scenes run with the workshop's solver settings (centimetre
//! parts, 8 substeps of one solver iteration) and with gv's defaults (metre parts, one step of
//! four iterations). Runs natively and as wasm (`cargo wtest -p gv_physics`).
mod common;
use common::*;
use gv_core::{App, Entity, Value, codes, json};
use gv_physics::{Joint, JointKind, JointLoad, PhysicsState, Velocity};

/// Gravity of a new physics world, m/s² (downwards).
const G: f32 = 9.81;
/// Density of every weight, kg/m².
const DENSITY: f32 = 800.0;
/// Where the fixed body stands (away from the world origin on purpose).
const WALL: [f32; 2] = [3.0, 2.0];

/// Solver settings and the size of the parts that go with them.
struct Rig {
    name: &'static str,
    settings: Value,
    /// Size of a part, m.
    s: f32,
}

/// The workshop's `physics.Settings` (packages/core/scenes/workshop.scene.json).
fn workshop() -> Rig {
    let settings = json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4,
                          "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0});
    Rig { name: "workshop", settings, s: 0.03 }
}

/// gv's defaults (rapier's): one physics step per tick, 4 solver iterations of one sweep.
fn defaults() -> Rig {
    Rig { name: "defaults", settings: json!({}), s: 1.0 }
}

fn rigs() -> [Rig; 2] {
    [workshop(), defaults()]
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

/// An app with the rig's settings and the fixed body ("wall") at [`WALL`].
fn world(rig: &Rig) -> (App, Entity) {
    let mut app = app();
    call(&mut app, "physics.settings", rig.settings.clone());
    assert_eq!(app.world.resource::<PhysicsState>().gravity(), [0.0, -G]);
    let wall = spawn(&mut app, "wall", json!({"core.Transform2D": {"pos": WALL}, "physics.RigidBody": {"kind": "fixed"}}));
    (app, wall)
}

/// A point given relative to the wall.
fn at(x: f32, y: f32) -> [f32; 2] {
    [WALL[0] + x, WALL[1] + y]
}

/// A dynamic square weight of side `rig.s / 2` centred at `pos`, and its mass. It touches
/// nothing (mask 0) and never sleeps.
fn weight(app: &mut App, rig: &Rig, name: &str, pos: [f32; 2]) -> (Entity, f32) {
    let half = 0.25 * rig.s;
    let e = spawn(
        app,
        name,
        json!({"core.Transform2D": {"pos": pos}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [half, half]}}, "density": DENSITY, "mask": 0}}),
    );
    (e, DENSITY * 4.0 * half * half)
}

fn joint(app: &mut App, name: &str, a: Entity, b: Entity, kind: Value) -> Entity {
    spawn(app, name, json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}))
}

fn load(app: &App, joint: Entity) -> JointLoad {
    app.world.resource::<PhysicsState>().joint_load(joint).unwrap_or_else(|| panic!("joint {joint} has no load"))
}

fn velocity(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Velocity>(e).expect("physics.Velocity").linvel
}

/// The spring of a rig's tests: relaxed at the length `rig.s`, and so stiff that the weight
/// `m` stretches it by a fifth of that. `zeta`: its damping as a share of the critical one.
fn spring_numbers(rig: &Rig, m: f32, zeta: f32) -> (f32, f32, f32, f32) {
    let rest = rig.s;
    let stretch = 0.2 * rig.s;
    let k = m * G / stretch;
    (rest, stretch, k, zeta * 2.0 * (k * m).sqrt())
}

// ------------------------------------------------------------------------------------ statics

/// A weight m hanging at rest on a spring of stiffness k: the spring is m·g/k longer than its
/// rest length and pulls the weight up with m·g (the load of the joint, on its second body;
/// the opposite with the wall as the second body). The spring holds the weight by the middle
/// of its top edge, so there is no torque about the anchor.
#[test]
fn a_hanging_weight_stretches_the_spring_by_m_g_over_k() {
    for rig in rigs() {
        for weight_is_b in [true, false] {
            let (mut app, wall) = world(&rig);
            let half = 0.25 * rig.s;
            let (w, m) = weight(&mut app, &rig, "weight", at(0.0, -rig.s - half));
            let (rest, stretch, k, c) = spring_numbers(&rig, m, 1.0);
            let top = [0.0, half];
            let kind = if weight_is_b {
                json!({"spring": {"anchor_b": top, "rest_length": rest, "stiffness": k, "damping": c}})
            } else {
                json!({"spring": {"anchor_a": top, "rest_length": rest, "stiffness": k, "damping": c}})
            };
            let j = if weight_is_b { joint(&mut app, "spring", wall, w, kind) } else { joint(&mut app, "spring", w, wall, kind) };
            run(&mut app, 600);
            let what = format!("{} (weight is {})", rig.name, if weight_is_b { "b" } else { "a" });
            let v = velocity(&app, w);
            assert!(v[0].abs() <= 1e-3 * rig.s && v[1].abs() <= 1e-3 * rig.s, "{what}: at rest: {v:?}");
            let length = WALL[1] - (pos(&app, w)[1] + half);
            assert!(
                (length - rest - stretch).abs() <= 0.02 * stretch,
                "{what}: stretched by {} m, expected m·g/k = {stretch} within 2 %",
                length - rest
            );
            let got = load(&app, j);
            let up = if weight_is_b { m * G } else { -m * G };
            assert!(got.solved, "{what}: {got:?}");
            assert!(
                got.force[0].abs() <= 0.01 * m * G && (got.force[1] - up).abs() <= 0.01 * m * G,
                "{what}: load {got:?}, expected [0, {up}] within 1 %"
            );
            assert!(got.torque.abs() <= 0.02 * m * G * rig.s, "{what}: torque {} N·m, expected none", got.torque);
            // The read-out: the distance between the anchors and its rate.
            let info = call(&mut app, "physics.joint", json!({"joint": j}));
            let position = info["position"].as_f64().expect("position") as f32;
            assert!((position - length).abs() <= 1e-4 * rig.s, "{what}: position {position}, the spring is {length} m long");
            assert!(info["velocity"].as_f64().expect("velocity").abs() <= 1e-3 * rig.s as f64, "{what}: {info}");
        }
    }
}

/// A slider on a spring (a suspension): the weight sits on a vertical rail above the wall
/// anchor and rests on the spring, which is m·g/k shorter than its rest length and pushes the
/// weight up with m·g.
#[test]
fn a_weight_resting_on_a_spring_compresses_it_by_m_g_over_k() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (w, m) = weight(&mut app, &rig, "weight", at(0.0, rig.s));
        let (rest, squeeze, k, c) = spring_numbers(&rig, m, 1.0);
        joint(&mut app, "rail", wall, w, json!({"prismatic": {"axis": [0.0, 1.0]}}));
        let j = joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": rest, "stiffness": k, "damping": c}}));
        run(&mut app, 600);
        let v = velocity(&app, w);
        assert!(v[0].abs() <= 1e-3 * rig.s && v[1].abs() <= 1e-3 * rig.s, "{}: at rest: {v:?}", rig.name);
        let length = pos(&app, w)[1] - WALL[1];
        assert!(
            (rest - length - squeeze).abs() <= 0.02 * squeeze,
            "{}: squeezed by {} m, expected m·g/k = {squeeze} within 2 %",
            rig.name,
            rest - length
        );
        let got = load(&app, j);
        assert!(got.solved, "{}: {got:?}", rig.name);
        assert!(
            got.force[0].abs() <= 0.01 * m * G && (got.force[1] - m * G).abs() <= 0.01 * m * G,
            "{}: load {got:?}, expected [0, {}] within 1 %",
            rig.name,
            m * G
        );
    }
}

// ------------------------------------------------------------------------------------ dynamics

/// Without damping the weight swings up and down about its rest position with the period
/// 2π·√(m/k), whatever the amplitude. (The implicit integration damps the swing a little; the
/// period is taken over its first five turns.)
#[test]
fn a_weight_swings_on_a_spring_with_the_period_of_m_and_k() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (w, m) = weight(&mut app, &rig, "weight", at(0.0, -rig.s));
        let (rest, stretch, k, _) = spring_numbers(&rig, m, 0.0);
        joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": rest, "stiffness": k}}));
        let middle = WALL[1] - rest - stretch;
        let dt = 1.0 / 60.0;
        // The times at which it passes the middle on the way down.
        let (mut passes, mut above) = (Vec::new(), pos(&app, w)[1] - middle);
        for tick in 0..600 {
            run(&mut app, 1);
            let y = pos(&app, w)[1] - middle;
            if above > 0.0 && y <= 0.0 {
                passes.push((tick as f32 + above / (above - y)) * dt);
            }
            above = y;
            if passes.len() == 6 {
                break;
            }
        }
        assert_eq!(passes.len(), 6, "{}: it swings: {passes:?}", rig.name);
        let period = (passes[5] - passes[0]) / 5.0;
        let expected = 2.0 * std::f32::consts::PI * (m / k).sqrt();
        assert!(
            (period - expected).abs() <= 0.01 * expected,
            "{}: period {period} s, expected 2π·√(m/k) = {expected} within 1 %",
            rig.name
        );
    }
}

/// A weight let go on an undamped spring at the spring's rest length, with the given solver
/// settings: (ticks from one top of the swing to the next, share of the amplitude left at the
/// first top after the start).
fn swing(settings: Value) -> (usize, f32) {
    let rig = Rig { name: "swing", settings, s: 1.0 };
    let (mut app, wall) = world(&rig);
    let (w, m) = weight(&mut app, &rig, "weight", at(0.0, -rig.s));
    let (rest, stretch, k, _) = spring_numbers(&rig, m, 0.0);
    joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": rest, "stiffness": k}}));
    let middle = WALL[1] - rest - stretch;
    let mut ys = vec![pos(&app, w)[1]];
    for _ in 0..200 {
        run(&mut app, 1);
        ys.push(pos(&app, w)[1]);
    }
    let tops: Vec<usize> = (1..ys.len() - 1).filter(|i| ys[*i] >= ys[i - 1] && ys[*i] > ys[i + 1]).collect();
    assert!(tops.len() >= 2, "it swings: {tops:?}");
    (tops[1] - tops[0], (ys[tops[0]] - middle) / stretch)
}

/// The integration damps a swing by itself, by the solver passes a turn has: `substeps` ×
/// `num_solver_iterations` passes a tick, each an implicit step of the spring that keeps
/// 1/√(1 + (ω·h)²) of the amplitude, so a turn of N passes keeps about exp(−2π²/N). A weight
/// that stretches its spring by 0.2 m swings in 2π·√(0.2/g) = 0.897 s = 53.8 ticks: with the
/// defaults (4 iterations) that is 215 passes and 91 % kept, with one iteration 54 passes and
/// 69 %. Four substeps of one iteration are 215 passes again and keep what the defaults keep:
/// it is the passes that count, not the physics steps.
#[test]
fn a_spring_swing_is_damped_by_the_solver_passes_a_turn_has() {
    let kept = |passes: f32| (-2.0 * std::f32::consts::PI.powi(2) / passes).exp();
    let (ticks_a, a) = swing(json!({})); // 1 step of 4 iterations a tick
    let (ticks_b, b) = swing(json!({"num_solver_iterations": 1})); // 1 step of 1 iteration
    let (ticks_c, c) = swing(json!({"substeps": 4, "num_solver_iterations": 1})); // 4 steps of 1 iteration
    for ticks in [ticks_a, ticks_b, ticks_c] {
        assert!((53..=55).contains(&ticks), "the period is 53.8 ticks with every setting: {ticks_a}, {ticks_b}, {ticks_c}");
    }
    assert!((a - kept(4.0 * 53.8)).abs() < 0.01, "defaults: {a} kept of the amplitude, expected {}", kept(4.0 * 53.8));
    assert!((b - kept(53.8)).abs() < 0.01, "one iteration: {b} kept, expected {}", kept(53.8));
    assert!((c - a).abs() < 0.01, "4 substeps of 1 iteration keep {c}, 1 step of 4 iterations {a}: the same number of passes");
    assert!(b < a - 0.15, "the same physics steps a turn, a quarter of the passes: {b} kept against {a}");
}

/// With `stiffness` 0 the joint is a damper: the weight sinks at the speed where the damper's
/// force c·v carries it, v = m·g/c, and the joint's load is then the weight.
#[test]
fn a_spring_without_stiffness_is_a_damper() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (w, m) = weight(&mut app, &rig, "weight", at(0.0, -rig.s));
        let sink = rig.s;
        let c = m * G / sink;
        let j = joint(&mut app, "damper", wall, w, json!({"spring": {"rest_length": 0.0, "stiffness": 0.0, "damping": c}}));
        run(&mut app, 120);
        let v = velocity(&app, w);
        assert!(
            v[0].abs() <= 1e-3 * sink && (v[1] + sink).abs() <= 0.02 * sink,
            "{}: it sinks at {v:?} m/s, expected m·g/c = {sink} within 2 %",
            rig.name
        );
        let got = load(&app, j);
        assert!(
            got.force[0].abs() <= 0.01 * m * G && (got.force[1] - m * G).abs() <= 0.01 * m * G,
            "{}: load {got:?}, expected [0, {}] within 1 %",
            rig.name,
            m * G
        );
        let info = call(&mut app, "physics.joint", json!({"joint": j}));
        let rate = info["velocity"].as_f64().expect("velocity") as f32;
        assert!((rate - sink).abs() <= 0.02 * sink, "{}: the anchors part at {rate} m/s", rig.name);
    }
}

/// A spring with neither stiffness nor damping (also with both under the smallest gain)
/// applies nothing: its weight falls exactly like one without a joint. (rapier would lock the
/// distance of such a joint.)
#[test]
fn a_spring_without_stiffness_and_damping_applies_nothing() {
    for rig in rigs() {
        for (k, c) in [(0.0f32, 0.0f32), (0.9e-6, 0.9e-6)] {
            let (mut app, wall) = world(&rig);
            let (w, _) = weight(&mut app, &rig, "weight", at(0.3 * rig.s, -rig.s));
            let (free, _) = weight(&mut app, &rig, "free", at(0.3 * rig.s, -rig.s));
            let j = joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": rig.s, "stiffness": k, "damping": c}}));
            for tick in 1..=120 {
                run(&mut app, 1);
                assert_eq!(pos(&app, w), pos(&app, free), "{}: stiffness {k}, damping {c}: tick {tick}", rig.name);
                assert_eq!(velocity(&app, w), velocity(&app, free), "{}: stiffness {k}, damping {c}: tick {tick}", rig.name);
            }
            let fallen = WALL[1] - rig.s - pos(&app, w)[1];
            assert!(fallen > 15.0, "{}: it fell {fallen} m in 2 s", rig.name);
            let got = load(&app, j);
            assert_eq!(got.force, [0.0, 0.0], "{}: {got:?}", rig.name);
            let info = call(&mut app, "physics.joint", json!({"joint": j}));
            assert_eq!(info["active"], json!(true), "{}: {info}", rig.name);
        }
    }
}

/// A spring switched off (its stiffness and damping written to zero) has no solver row any
/// more, so nothing measures it: from the edit on it reads no load, `solved: false`, while its
/// weight falls. With a gain back it is measured again.
#[test]
fn a_spring_switched_off_reads_no_load() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (w, m) = weight(&mut app, &rig, "weight", at(0.0, -1.2 * rig.s));
        let (rest, _, k, c) = spring_numbers(&rig, m, 1.0);
        let j = joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": rest, "stiffness": k, "damping": c}}));
        run(&mut app, 240);
        let hanging = load(&app, j);
        assert!(hanging.solved && (hanging.force[1] - m * G).abs() <= 0.01 * m * G, "{}: hanging: {hanging:?}, weight {}", rig.name, m * G);
        let patch = |app: &mut App, field: &str, value: f32| {
            let pointer = format!("/kind/spring/{field}");
            call(app, "entity.patch", json!({"entity": j, "component": "physics.Joint", "pointer": pointer, "value": value}));
        };
        patch(&mut app, "stiffness", 0.0);
        patch(&mut app, "damping", 0.0);
        let y = pos(&app, w)[1];
        for tick in 1..=30 {
            run(&mut app, 1);
            assert_eq!(load(&app, j), JointLoad::default(), "{}: tick {tick} after the spring was switched off", rig.name);
        }
        assert!(pos(&app, w)[1] < y - rig.s, "{}: the weight falls: {y} -> {}", rig.name, pos(&app, w)[1]);
        let info = call(&mut app, "physics.joint", json!({"joint": j}));
        assert_eq!(info["load"], json!({"force": [0.0, 0.0], "torque": 0.0, "solved": false}), "{}: {info}", rig.name);
        assert_eq!(info["active"], json!(true), "{}: {info}", rig.name);
        // Stretched by the fall, and stiff again: it pulls the weight up.
        patch(&mut app, "stiffness", k);
        run(&mut app, 1);
        let pulling = load(&app, j);
        assert!(pulling.solved && pulling.force[1] > m * G, "{}: switched on again: {pulling:?}", rig.name);
    }
}

/// A spring between two free bodies pulls both: with no gravity two equal weights at rest,
/// farther apart than the rest length, come together about their common centre, which stays
/// where it is, and settle at the rest length.
#[test]
fn a_spring_between_two_bodies_pulls_both() {
    for rig in rigs() {
        let (mut app, _) = world(&rig);
        call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
        let s = rig.s;
        let (a, m) = weight(&mut app, &rig, "left", at(-s, 0.0));
        let (b, _) = weight(&mut app, &rig, "right", at(s, 0.0));
        let (rest, _, k, c) = spring_numbers(&rig, 0.5 * m, 1.0);
        let j = joint(&mut app, "spring", a, b, json!({"spring": {"rest_length": rest, "stiffness": k, "damping": c}}));
        run(&mut app, 1);
        // Stretched by its own rest length: it pulls `b` towards `a`, with no more than
        // k × rest (the stretch only gets smaller, and the damper works against the motion).
        let first = load(&app, j);
        assert!(
            first.force[0] < 0.0 && first.force[0] > -1.01 * k * rest && first.force[1] == 0.0,
            "{}: first load {first:?}, k·x = {}",
            rig.name,
            k * rest
        );
        run(&mut app, 600);
        let (pa, pb) = (pos(&app, a), pos(&app, b));
        assert!((pb[0] - pa[0] - rest).abs() <= 0.02 * rest, "{}: they are {} m apart, the rest length is {rest}", rig.name, pb[0] - pa[0]);
        assert!((pa[0] + pb[0] - 2.0 * WALL[0]).abs() <= 1e-3 * s, "{}: the common centre stayed: {pa:?} {pb:?}", rig.name);
        assert!(pa[1] == WALL[1] && pb[1] == WALL[1], "{}: on their line: {pa:?} {pb:?}", rig.name);
        let rest_load = load(&app, j);
        assert!(rest_load.force[0].abs() <= 0.01 * k * rest, "{}: relaxed: {rest_load:?}", rig.name);
    }
}

// ------------------------------------------------------------------------------------ edits

/// Editing the spring's fields applies in place (the rapier joint is kept): a stiffer spring
/// lifts the hanging weight to its new m·g/k, a longer rest length lowers it by the difference.
#[test]
fn spring_edits_apply_in_place() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (w, m) = weight(&mut app, &rig, "weight", at(0.0, -rig.s));
        let (rest, stretch, k, c) = spring_numbers(&rig, m, 1.0);
        let j = joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": rest, "stiffness": k, "damping": c}}));
        run(&mut app, 400);
        let handle = app.world.resource::<PhysicsState>().joint_handle(j).expect("joint");
        let length = |app: &App| WALL[1] - pos(app, w)[1];
        assert!((length(&app) - rest - stretch).abs() <= 0.02 * stretch, "{}: {}", rig.name, length(&app));

        call(
            &mut app,
            "entity.patch",
            json!({"entity": j, "component": "physics.Joint", "pointer": "/kind/spring/stiffness", "value": 2.0 * k}),
        );
        run(&mut app, 400);
        assert_eq!(app.world.resource::<PhysicsState>().joint_handle(j), Some(handle), "{}: the joint was kept", rig.name);
        assert!((length(&app) - rest - 0.5 * stretch).abs() <= 0.02 * stretch, "{}: twice as stiff: {} m long", rig.name, length(&app));

        call(
            &mut app,
            "entity.patch",
            json!({"entity": j, "component": "physics.Joint", "pointer": "/kind/spring/rest_length", "value": 1.5 * rest}),
        );
        run(&mut app, 400);
        assert_eq!(app.world.resource::<PhysicsState>().joint_handle(j), Some(handle), "{}: the joint was kept", rig.name);
        assert!(
            (length(&app) - 1.5 * rest - 0.5 * stretch).abs() <= 0.02 * stretch,
            "{}: longer rest length: {} m long",
            rig.name,
            length(&app)
        );
        let got = load(&app, j);
        assert!((got.force[1] - m * G).abs() <= 0.01 * m * G, "{}: it still carries the weight: {got:?}", rig.name);
    }
}

// ------------------------------------------------------------------------------------ API

/// `physics.joint` shows a spring (its distance and rate; no limits, no motor), `entity.get`
/// gives the component back with its defaults, `physics.debug_shapes` lists it, and
/// `physics.joint_motor` refuses it and says how a spring is driven.
#[test]
fn the_api_knows_springs() {
    let rig = defaults();
    let (mut app, wall) = world(&rig);
    let (w, m) = weight(&mut app, &rig, "weight", at(0.6, -0.8));
    let j = joint(&mut app, "spring", wall, w, json!({"spring": {"rest_length": 0.75, "stiffness": 500.0}}));
    let before = call(&mut app, "physics.joint", json!({"joint": j}));
    assert_eq!(before["active"], json!(false), "not created before the first tick: {before}");
    run(&mut app, 1);

    let got = call(&mut app, "entity.get", json!({"entity": j}));
    let expected = json!({"anchor_a": [0.0, 0.0], "anchor_b": [0.0, 0.0], "rest_length": 0.75, "stiffness": 500.0, "damping": 0.0});
    assert_eq!(got["components"]["physics.Joint"]["kind"]["spring"], expected, "{got}");
    assert_eq!(app.world.get::<Joint>(j).expect("joint").kind_name(), "spring");
    assert!(app.world.get::<Joint>(j).expect("joint").motor().is_none());

    let info = call(&mut app, "physics.joint", json!({"joint": j}));
    assert_eq!(info["kind"], json!("spring"), "{info}");
    assert_eq!(info["active"], json!(true), "{info}");
    assert_eq!(
        (&info["limits"], &info["motor"], &info["impulse"], &info["error"]),
        (&json!(null), &json!(null), &json!(null), &json!(null)),
        "{info}"
    );
    let p = pos(&app, w);
    let d = dist(p, WALL);
    assert!((info["position"].as_f64().expect("position") as f32 - d).abs() < 1e-5, "{info}: the anchors are {d} m apart");
    assert!(info["velocity"].is_number(), "{info}");
    assert_eq!(info["anchors_world"], json!([WALL, p]), "{info}");
    // Stretched by 0.25 m at the start: it pulls the weight towards the wall with about k·x.
    let pull = load(&app, j);
    let size = (pull.force[0] * pull.force[0] + pull.force[1] * pull.force[1]).sqrt();
    assert!((size - 125.0).abs() < 0.1 * 125.0 && pull.force[0] < 0.0 && pull.force[1] > 0.0, "{pull:?}, k·x = 125 N, weight {} N", m * G);

    let shapes = call(&mut app, "physics.debug_shapes", json!({}));
    let listed = shapes["joints"].as_array().expect("joints").iter().find(|x| ent(&x["joint"]) == j).unwrap_or_else(|| panic!("{shapes}"));
    assert_eq!(listed["kind"], json!("spring"), "{listed}");

    for params in [json!({"joint": j, "target_vel": 1.0}), json!({"joint": j, "stiffness": 10.0}), json!({"joint": j, "remove": true})] {
        let e = app.call("physics.joint_motor", params.clone()).expect_err("a spring has no motor");
        assert_eq!(e.code, codes::UNSUPPORTED, "{params}: {e}");
        let hint = e.data.get("hint").and_then(Value::as_str).unwrap_or("");
        assert!(e.message.contains("spring joint") && hint.contains("rest_length") && hint.contains("entity.patch"), "{params}: {e}");
    }
    assert_eq!(
        call(&mut app, "entity.get", json!({"entity": j}))["components"]["physics.Joint"]["kind"]["spring"],
        expected,
        "the refused calls changed nothing"
    );
    // What the hint says works.
    call(&mut app, "entity.patch", json!({"entity": j, "component": "physics.Joint", "pointer": "/kind/spring/rest_length", "value": 0.5}));
    assert_eq!(
        app.world.get::<Joint>(j).expect("joint").kind,
        JointKind::Spring { anchor_a: [0.0; 2], anchor_b: [0.0; 2], rest_length: 0.5, stiffness: 500.0, damping: 0.0 }
    );
}

/// Bad spring values are refused when the component is written, with a structured error;
/// extreme but valid ones and values written from Rust past the checks never panic.
#[test]
fn hostile_spring_values_are_refused() {
    let rig = defaults();
    let (mut app, wall) = world(&rig);
    let (w, _) = weight(&mut app, &rig, "weight", at(0.0, -1.0));
    let good = json!({"rest_length": 1.0, "stiffness": 100.0, "damping": 1.0});
    let j = joint(&mut app, "spring", wall, w, json!({"spring": good}));
    run(&mut app, 2);
    let spring_with = |field: &str, v: Value| {
        let mut s = good.clone();
        s[field] = v;
        json!({"physics.Joint": {"a": wall, "b": w, "kind": {"spring": s}}})
    };
    // 1e39 is infinite as an f32; null is what a NaN becomes in JSON.
    for field in ["rest_length", "stiffness", "damping"] {
        for bad in [json!(-1.0), json!(-1e-9), json!(1e39), json!(-1e39), json!("soft"), json!([1.0]), json!(null), json!(f32::NAN)] {
            let what = format!("{field} {bad}");
            let e = app.call("entity.spawn", json!({"components": spring_with(field, bad.clone())})).expect_err(&what);
            assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
            let e = app.call("entity.set", json!({"entity": j, "components": spring_with(field, bad.clone())})).expect_err(&what);
            assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
            assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: no hint: {e}");
            let pointer = format!("/kind/spring/{field}");
            let e = app
                .call("entity.patch", json!({"entity": j, "component": "physics.Joint", "pointer": pointer, "value": bad}))
                .expect_err(&what);
            assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
            assert!(app.world.patch_json(j, "physics.Joint", &pointer, bad.clone()).is_err(), "{what}: World::patch_json");
            assert_eq!(
                app.world.get_json(j, "physics.Joint").expect("joint")["kind"]["spring"]["stiffness"],
                json!(100.0),
                "{what}: unchanged"
            );
        }
    }
    for bad in [json!([f32::NAN, 0.0]), json!([1e39, 0.0]), json!([0.0]), json!("top")] {
        let e = app.call("entity.spawn", json!({"components": spring_with("anchor_a", bad.clone())})).expect_err("anchor");
        assert_eq!(e.code, codes::INVALID_PARAMS, "anchor_a {bad}: {e}");
    }
    // The length and the stiffness have no default; unknown fields are refused.
    for kind in
        [json!({"stiffness": 1.0}), json!({"rest_length": 1.0}), json!({}), json!({"rest_length": 1.0, "stiffness": 1.0, "length": 2.0})]
    {
        let e = app
            .call("entity.spawn", json!({"components": {"physics.Joint": {"a": wall, "b": w, "kind": {"spring": kind}}}}))
            .expect_err("incomplete spring");
        assert_eq!(e.code, codes::INVALID_PARAMS, "{kind}: {e}");
    }
    // A binary snapshot or save with a bad value is refused too.
    for bad in [f32::NAN, f32::INFINITY, -1.0] {
        let spec = Joint {
            a: wall,
            b: w,
            kind: JointKind::Spring { anchor_a: [0.0; 2], anchor_b: [0.0; 2], rest_length: 1.0, stiffness: bad, damping: 0.0 },
            contacts_enabled: false,
        };
        let back = postcard::from_bytes::<Joint>(&postcard::to_allocvec(&spec).expect("encode"));
        assert!(back.is_err(), "a spring with stiffness {bad} decoded: {back:?}");
    }

    // Extreme but valid: the largest numbers an f32 holds, and a zero-length spring whose
    // anchors coincide. Nothing panics and the weight keeps a finite pose.
    let extreme = [
        json!({"rest_length": 1e38, "stiffness": 1e38, "damping": 1e38}),
        json!({"rest_length": 0.0, "stiffness": 3e38, "damping": 0.0}),
        json!({"rest_length": 3e38, "stiffness": 1e-30, "damping": 3e38}),
        json!({"rest_length": 0.0, "stiffness": 1e6, "damping": 0.0, "anchor_b": [0.0, 1.0]}),
    ];
    for spring in extreme {
        call(
            &mut app,
            "entity.set",
            json!({"entity": j, "components": {"physics.Joint": {"a": wall, "b": w, "kind": {"spring": spring}}}}),
        );
        run(&mut app, 60);
        let p = pos(&app, w);
        assert!(p[0].is_finite() && p[1].is_finite(), "{spring}: {p:?}");
        call(&mut app, "physics.joint", json!({"joint": j}));
        // Back to a sane place for the next one (also re-enables a body rapier switched off).
        call(
            &mut app,
            "entity.set",
            json!({"entity": w, "components": {"core.Transform2D": {"pos": at(0.0, -1.0)}, "physics.Velocity": {}}}),
        );
    }
    // Written from Rust past every check: the joint is not built and says why.
    for (rest_length, stiffness, damping) in [(f32::NAN, 1.0, 0.0), (1.0, f32::NAN, 0.0), (1.0, 1.0, f32::INFINITY), (-1.0, 1.0, 0.0)] {
        let kind = JointKind::Spring { anchor_a: [0.0; 2], anchor_b: [0.0; 2], rest_length, stiffness, damping };
        app.world.insert(j, Joint { a: wall, b: w, kind, contacts_enabled: false });
        run(&mut app, 5);
        let st = app.world.resource::<PhysicsState>();
        assert!(st.joint_handle(j).is_none(), "({rest_length}, {stiffness}, {damping}) built a joint");
        assert!(pos(&app, w).iter().all(|x| x.is_finite()));
    }
}

// ------------------------------------------------------------------------------------ determinism

/// Weights on springs: hanging, swinging sideways from an off-centre anchor, a damper, a chain
/// of two, and one that lands on a floor.
fn spring_scene(app: &mut App, rig: &Rig, wall: Entity) {
    let s = rig.s;
    let (a, m) = weight(app, rig, "hanging", at(0.0, -s));
    let (rest, _, k, c) = spring_numbers(rig, m, 0.1);
    joint(app, "s_hanging", wall, a, json!({"spring": {"rest_length": rest, "stiffness": k, "damping": c}}));
    let (b, _) = weight(app, rig, "swinging", at(2.0 * s, -0.5 * s));
    joint(
        app,
        "s_swinging",
        wall,
        b,
        json!({"spring": {"anchor_a": [s, 0.0], "anchor_b": [0.2 * s, 0.25 * s], "rest_length": 0.5 * rest, "stiffness": 2.0 * k}}),
    );
    let (d, _) = weight(app, rig, "sinking", at(-2.0 * s, -s));
    joint(
        app,
        "s_sinking",
        wall,
        d,
        json!({"spring": {"anchor_a": [-2.0 * s, 0.0], "rest_length": 0.0, "stiffness": 0.0, "damping": m * G / s}}),
    );
    let (e, _) = weight(app, rig, "upper", at(4.0 * s, -s));
    let (f, _) = weight(app, rig, "lower", at(4.5 * s, -2.0 * s));
    joint(
        app,
        "s_upper",
        wall,
        e,
        json!({"spring": {"anchor_a": [4.0 * s, 0.0], "rest_length": rest, "stiffness": 3.0 * k, "damping": c}}),
    );
    joint(app, "s_lower", e, f, json!({"spring": {"rest_length": rest, "stiffness": 3.0 * k, "damping": 0.5 * c}}));
    spawn(
        app,
        "floor",
        json!({"core.Transform2D": {"pos": at(7.0 * s, -3.0 * s)}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [2.0 * s, 0.25 * s]}}}}),
    );
    let lander = spawn(
        app,
        "lander",
        json!({"core.Transform2D": {"pos": at(7.0 * s, -s)}, "physics.RigidBody": {}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"circle": {"radius": 0.3 * s}}, "density": DENSITY, "impact_threshold": 2.0 * DENSITY * 0.2827 * s * s * G,
                                    "impact_signal": true, "restitution": 0.5}}),
    );
    joint(app, "s_lander", wall, lander, json!({"spring": {"anchor_a": [7.0 * s, 0.0], "rest_length": 3.0 * s, "stiffness": 0.2 * k}}));
}

/// Save, step == restore, step with springs at work (their solver state is part of the
/// snapshot), also into a fresh app.
#[test]
fn restore_then_step_equals_step_with_springs() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        spring_scene(&mut app, &rig, wall);
        for at_tick in [1u64, 20, 77] {
            run(&mut app, at_tick);
            let snap = app.snapshot().expect("snapshot");
            run(&mut app, 60);
            let (straight, bytes) = (app.state_hash(), app.snapshot().expect("snapshot"));
            app.restore(&snap).expect("restore");
            run(&mut app, 60);
            assert_eq!(app.state_hash(), straight, "{}: continuation after a save {at_tick} ticks in diverged", rig.name);
            assert_eq!(app.snapshot().expect("snapshot"), bytes, "{}: not byte-exact", rig.name);
            let mut fresh = common::app();
            fresh.restore(&snap).expect("restore into a fresh app");
            run(&mut fresh, 60);
            assert_eq!(fresh.state_hash(), straight, "{}: fresh app diverged", rig.name);
        }
    }
}

/// The spring scene after 300 ticks, natively and as wasm: one golden hash for both.
#[test]
fn golden_spring_hash_matches_across_platforms() {
    let rig = workshop();
    let (mut app, wall) = world(&rig);
    spring_scene(&mut app, &rig, wall);
    run(&mut app, 300);
    let h = app.state_hash_hex();
    let log = signals(&app);
    eprintln!(
        "golden spring hash = {h} (signals: {}, impacts: {})",
        log.count,
        log.by_entity.iter().filter(|(k, _)| k.ends_with(" impact")).count()
    );
    assert!(log.by_entity.keys().any(|k| k.ends_with(" impact")), "the lander hits the floor: {:?}", log.by_entity);
    assert_eq!(h, GOLDEN_SPRING, "state hash changed: determinism broken or physics changed (update GOLDEN_SPRING only if intended)");
}
const GOLDEN_SPRING: &str = "63dc6137bc62e391";
