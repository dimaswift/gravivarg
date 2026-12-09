//! Joint load: the wrench (force and torque) a joint applied to its second body in the last tick
//! (`PhysicsState::joint_load`, `physics.joint` → `load`; docs/systems/physics.md, "Joint load").
//!
//! Every expected number is worked out by hand: a weight, a weight times its lever arm, a
//! motor's torque limit, m·ω²·r. Tolerances: 1 % of the load on a force, 2 % on a torque. The
//! scenes run with the workshop's solver settings (centimetre parts, 8 substeps of one solver
//! iteration) and with gv's defaults (metre parts, one step of four iterations).
//! Runs natively and as wasm (`cargo wtest -p gv_physics`).
mod common;
use common::*;
use gv_core::{App, Entity, Time, Value, codes, json};
use gv_physics::{JointLoad, PhysicsState, Velocity};

/// Gravity of a new physics world, m/s² (downwards).
const G: f32 = 9.81;
/// Density of every bar, kg/m².
const DENSITY: f32 = 800.0;
/// Where the fixed body stands. Away from the world origin on purpose: rapier writes the rows
/// of a fixed body in world space, so a torque taken about the wrong point shows up large.
const WALL: [f32; 2] = [3.0, 2.0];

/// Solver settings and the size of the parts that go with them.
struct Rig {
    name: &'static str,
    settings: Value,
    /// Size of a part, m.
    s: f32,
    /// `substeps` × `num_solver_iterations` of the settings: that many solver passes per tick.
    passes: f32,
}

/// The workshop's `physics.Settings` (packages/core/scenes/workshop.scene.json).
fn workshop() -> Rig {
    let settings = json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4,
                          "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0});
    Rig { name: "workshop", settings, s: 0.03, passes: 8.0 }
}

/// gv's defaults (rapier's): one physics step per tick, 4 solver iterations of one sweep.
fn defaults() -> Rig {
    Rig { name: "defaults", settings: json!({}), s: 1.0, passes: 4.0 }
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

/// A dynamic `len` × `thick` bar centred at `pos`, and its mass. It touches nothing (mask 0).
fn bar(app: &mut App, name: &str, pos: [f32; 2], len: f32, thick: f32, body: Value) -> (Entity, f32) {
    let e = spawn(
        app,
        name,
        json!({"core.Transform2D": {"pos": pos}, "physics.RigidBody": body,
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [len / 2.0, thick / 2.0]}}, "density": DENSITY, "mask": 0}}),
    );
    (e, DENSITY * len * thick)
}

fn awake() -> Value {
    json!({"can_sleep": false})
}

fn joint(app: &mut App, name: &str, a: Entity, b: Entity, kind: Value) -> Entity {
    spawn(app, name, json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}))
}

fn load(app: &App, joint: Entity) -> JointLoad {
    app.world.resource::<PhysicsState>().joint_load(joint).unwrap_or_else(|| panic!("joint {joint} has no load"))
}

/// The mass rapier gave the body, against the one the test computes with.
#[track_caller]
fn check_mass(app: &App, e: Entity, m: f32) {
    let st = app.world.resource::<PhysicsState>();
    let got = st.world.bodies[st.body_handle(e).expect("body")].mass();
    assert!((got - m).abs() <= 1e-4 * m, "mass {got}, expected {m}");
}

/// The body of `e` is asleep (false before its first sync, when it has no body yet).
fn sleeping(app: &App, e: Entity) -> bool {
    let st = app.world.resource::<PhysicsState>();
    st.body_handle(e).and_then(|h| st.world.bodies.get(h)).is_some_and(|b| b.is_sleeping())
}

/// A load against statics. Each force component must be within 1 % of `f_scale` (the weight
/// that loads the joint) of `force`, the torque within 2 % of `t_scale` of `torque`. `t_scale`
/// is the moment that loads the joint or, where the torque should be zero, the moment that a
/// torque taken about the wrong point would report.
#[track_caller]
fn check(what: &str, got: JointLoad, force: [f32; 2], torque: f32, f_scale: f32, t_scale: f32) {
    assert!(got.solved, "{what}: not solved: {got:?}");
    for k in 0..2 {
        assert!(
            (got.force[k] - force[k]).abs() <= 0.01 * f_scale,
            "{what}: force {:?} N, expected {force:?} within 1 % of {f_scale}",
            got.force
        );
    }
    assert!((got.torque - torque).abs() <= 0.02 * t_scale, "{what}: torque {} N·m, expected {torque} within 2 % of {t_scale}", got.torque);
}

/// Weld the left end of a horizontal bar of length `len` to the wall at `(0, y)`. `bar_is_b`:
/// the bar is the joint's second body (false: the wall is).
fn weld_end(app: &mut App, name: &str, wall: Entity, bar: Entity, len: f32, y: f32, bar_is_b: bool) -> Entity {
    if bar_is_b {
        joint(app, name, wall, bar, json!({"fixed": {"anchor_a": [0.0, y], "anchor_b": [-len / 2.0, 0.0]}}))
    } else {
        joint(app, name, bar, wall, json!({"fixed": {"anchor_a": [-len / 2.0, 0.0], "anchor_b": [0.0, y]}}))
    }
}

// ------------------------------------------------------------------------------------ (a) weld

/// A beam of mass m and length L welded by its end to a fixed body, at rest: the weld pushes
/// the beam up with m·g and turns it with m·g·L/2 about the weld point (the beam's weight acts
/// L/2 away). With the wall as the second body the wrench is the opposite one. Exact from the
/// first tick on, with the workshop's settings, the defaults, and several substeps of several
/// warm-started iterations.
#[test]
fn a_weld_carries_the_weight_and_the_moment_of_a_beam() {
    let mixed = Rig {
        name: "3 substeps x 5 warm-started iterations",
        settings: json!({"substeps": 3, "num_solver_iterations": 5, "num_internal_pgs_iterations": 2, "warmstart_joints": true}),
        s: 1.0,
        passes: 15.0,
    };
    for rig in [workshop(), defaults(), mixed] {
        for beam_is_b in [true, false] {
            let (mut app, wall) = world(&rig);
            let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
            let (beam, m) = bar(&mut app, "beam", at(len / 2.0, 0.0), len, thick, awake());
            let weld = weld_end(&mut app, "weld", wall, beam, len, 0.0, beam_is_b);
            let sign = if beam_is_b { 1.0 } else { -1.0 };
            let (weight, moment) = (m * G, m * G * len / 2.0);
            for tick in 1..=120 {
                run(&mut app, 1);
                let what = format!("{}, beam is b: {beam_is_b}, tick {tick}", rig.name);
                check(&what, load(&app, weld), [0.0, sign * weight], sign * moment, weight, moment);
            }
            check_mass(&app, beam, m);
            // `physics.joint` shows the same numbers.
            let info = call(&mut app, "physics.joint", json!({"joint": weld}));
            let l = load(&app, weld);
            assert_eq!(info["load"], json!({"force": l.force, "torque": l.torque, "solved": true}), "{info}");
        }
    }
}

// ------------------------------------------------------------------------------------ (b) wide rows

/// `n` beams like the one of (a), each welded by its end to the same fixed body. Returns the
/// welds, a beam's mass and its length.
fn beams(rig: &Rig, n: usize) -> (App, Vec<Entity>, f32, f32) {
    let (mut app, wall) = world(rig);
    let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
    let mut welds = Vec::new();
    let mut mass = 0.0;
    for i in 0..n {
        let y = i as f32 * 3.0 * thick;
        let (beam, m) = bar(&mut app, &format!("beam{i}"), at(len / 2.0, y), len, thick, awake());
        welds.push(weld_end(&mut app, &format!("weld{i}"), wall, beam, len, y, true));
        mass = m;
    }
    (app, welds, mass, len)
}

/// rapier's own multiplier of a weld's angular row (`ImpulseJoint::impulses[2]`).
fn angular_multiplier(app: &App, weld: Entity) -> f32 {
    let st = app.world.resource::<PhysicsState>();
    st.world.impulse_joints.get(st.joint_handle(weld).expect("joint")).expect("rapier joint").impulses[2]
}

/// 70 beams welded to one fixed body, all awake: every weld reads what the single one of (a)
/// reads, although rapier now solves them four at a time with its wide rows.
///
/// How this test knows the wide rows ran. rapier sends a colour of joints to its wide builder
/// when the colour has at least `JOINT_BATCH * LAYOUT_REF_WORKERS / 2` = 64 joints that
/// `supports_simd_constraints` (third_party/rapier2d: staged_island_solver/joints.rs,
/// generic_joint.rs); joints that share no dynamic body share a colour. The two builders write
/// a weld's rows in another order and orthogonalize them in that order
/// (joint_velocity_constraint.rs): the scalar one writes the angle first, which turns the y
/// row into a force through the beam's centre of mass, and a beam at rest then needs no
/// angular row at all: its multiplier is 0. The wide one writes x and y first (forces at the
/// weld point), so its angular row holds the whole moment m·g·L/2. That multiplier is 0 with
/// 63 beams and the moment's impulse with 64 and with 70, while the load reads the same in
/// all three.
#[test]
fn b_seventy_welds_on_the_wide_rows_read_like_one() {
    for rig in rigs() {
        for n in [63, 64, 70] {
            let (mut app, welds, m, len) = beams(&rig, n);
            let (weight, moment) = (m * G, m * G * len / 2.0);
            for tick in 1..=60 {
                run(&mut app, 1);
                for (i, weld) in welds.iter().enumerate() {
                    let what = format!("{}, {n} beams, beam {i}, tick {tick}", rig.name);
                    check(&what, load(&app, *weld), [0.0, weight], moment, weight, moment);
                }
            }
            // The moment's impulse over one solver pass.
            let pass = app.world.resource::<Time>().dt / rig.passes;
            for (i, weld) in welds.iter().enumerate() {
                let k = angular_multiplier(&app, *weld).abs();
                if n < 64 {
                    assert!(k <= 0.01 * moment * pass, "{}, {n} beams, beam {i}: scalar rows expected, angular multiplier {k}", rig.name);
                } else {
                    assert!(
                        (k - moment * pass).abs() <= 0.02 * moment * pass,
                        "{}, {n} beams, beam {i}: wide rows expected, angular multiplier {k}, moment impulse {}",
                        rig.name,
                        moment * pass
                    );
                }
            }
        }
    }
}

/// What the scene of [`wide_scene`] holds for one index.
struct WideSet {
    /// Hinge with a saturated motor at the left end of a bar, and the plain hinge at its right end.
    motor: Entity,
    far: Entity,
    /// Hinge of a bar that rests on the hinge's upper limit.
    limit: Entity,
    /// Vertical slider whose weight rests on the slider's lower limit.
    slider: Entity,
}

/// 70 of each: a bar held by two hinges whose first one has a motor pushing it down at its
/// torque limit `tau`; a bar hanging on the limit of its hinge; a weight sitting on the limit
/// of a vertical slider. Returns the sets, the bar's mass and length, the weight's mass, `tau`.
fn wide_scene(rig: &Rig) -> (App, Vec<WideSet>, f32, f32, f32, f32) {
    let (mut app, wall) = world(rig);
    let s = rig.s;
    let (len, thick) = (4.0 * s, 0.2 * s);
    let tau = 0.3 * DENSITY * len * thick * G * len / 2.0;
    let mut sets = Vec::new();
    let (mut m_bar, mut m_weight) = (0.0, 0.0);
    for i in 0..70 {
        let y = i as f32 * s;
        let (b, m) = bar(&mut app, &format!("driven{i}"), at(len / 2.0, y), len, thick, awake());
        m_bar = m;
        let motor = json!({"target_vel": -2.0, "damping": 5000.0, "max_force": tau});
        let motor = joint(
            &mut app,
            &format!("motor{i}"),
            wall,
            b,
            json!({"revolute": {"anchor_a": [0.0, y], "anchor_b": [-len / 2.0, 0.0], "motor": motor}}),
        );
        let far = joint(&mut app, &format!("far{i}"), wall, b, json!({"revolute": {"anchor_a": [len, y], "anchor_b": [len / 2.0, 0.0]}}));
        let (b, _) = bar(&mut app, &format!("hung{i}"), at(-len / 2.0, y), len, thick, awake());
        let limit = joint(
            &mut app,
            &format!("limit{i}"),
            wall,
            b,
            json!({"revolute": {"anchor_a": [0.0, y], "anchor_b": [len / 2.0, 0.0], "limits": [-1.0, 0.0]}}),
        );
        let x = 10.0 * s + 2.0 * s * i as f32;
        let (b, m) = bar(&mut app, &format!("weight{i}"), at(x, 0.0), s, s, awake());
        m_weight = m;
        let slider = joint(
            &mut app,
            &format!("slider{i}"),
            wall,
            b,
            json!({"prismatic": {"axis": [0.0, 1.0], "anchor_a": [x + 0.5 * s, 0.0], "anchor_b": [0.5 * s, 0.0], "limits": [0.0, 1.0]}}),
        );
        sets.push(WideSet { motor, far, limit, slider });
    }
    (app, sets, m_bar, len, m_weight, tau)
}

/// Limit rows and motor rows on the wide path too (70 joints of each kind in one colour; that
/// rapier wrote these rows wide was checked once with a print in its wide write-back: the
/// locked x, y and angle, the limit of the hinge angle and of the slider axis, and the motor of
/// the hinge angle all came through it):
/// - a motor at its limit `tau` pushing a bar down that a second hinge at the far end holds:
///   the motor's hinge reads -tau and carries m·g/2 - tau/L, the far hinge m·g/2 + tau/L and
///   no torque (moments about either hinge);
/// - a bar hanging on the upper limit of its hinge, its centre L/2 left of the hinge: the limit
///   turns it clockwise with m·g·L/2 and the hinge carries m·g;
/// - a weight on the lower limit of a vertical slider, its centre s/2 left of the slider's
///   anchor: m·g up and m·g·s/2 clockwise.
#[test]
fn b_limits_and_motors_on_the_wide_rows() {
    for rig in rigs() {
        let (mut app, sets, m, len, mw, tau) = wide_scene(&rig);
        run(&mut app, 120);
        for tick in 121..=180 {
            run(&mut app, 1);
            for (i, set) in sets.iter().enumerate() {
                let what = |part: &str| format!("{}, {part} {i}, tick {tick}", rig.name);
                check(&what("motor hinge"), load(&app, set.motor), [0.0, m * G / 2.0 - tau / len], -tau, m * G, tau);
                check(&what("far hinge"), load(&app, set.far), [0.0, m * G / 2.0 + tau / len], 0.0, m * G, tau);
                check(&what("hinge on its limit"), load(&app, set.limit), [0.0, m * G], -m * G * len / 2.0, m * G, m * G * len / 2.0);
                check(
                    &what("slider on its limit"),
                    load(&app, set.slider),
                    [0.0, mw * G],
                    -mw * G * 0.5 * rig.s,
                    mw * G,
                    mw * G * 0.5 * rig.s,
                );
            }
        }
    }
}

/// The wide rows give the same state, loads included, natively and as wasm.
#[test]
fn golden_wide_joint_rows_hash_matches_across_platforms() {
    let (mut app, ..) = wide_scene(&workshop());
    run(&mut app, 120);
    let h = app.state_hash_hex();
    eprintln!("wide joint rows golden hash = {h}");
    assert_eq!(h, GOLDEN_WIDE, "state hash changed: determinism broken or the scene/physics changed (update GOLDEN_WIDE only if intended)");
}
const GOLDEN_WIDE: &str = "bc9844ff4245ba33";

// ------------------------------------------------------------------------------------ (c) two dynamic bodies

/// A cantilever of two beams: the second (m2, L2) welded to the tip of the first (m1, L1).
/// The weld between the two dynamic bodies carries what hangs on it, m2·g, and its moment
/// m2·g·L2/2; the root weld carries both weights and m1·g·L1/2 + m2·g·(L1 + L2/2).
#[test]
fn c_a_weld_between_two_dynamic_bodies_carries_what_hangs_on_it() {
    for rig in rigs() {
        for tip_is_b in [true, false] {
            let (mut app, wall) = world(&rig);
            let (l1, l2, thick) = (2.0 * rig.s, rig.s, 0.2 * rig.s);
            let (b1, m1) = bar(&mut app, "first", at(l1 / 2.0, 0.0), l1, thick, awake());
            let (b2, m2) = bar(&mut app, "second", at(l1 + l2 / 2.0, 0.0), l2, thick, awake());
            let root = weld_end(&mut app, "root", wall, b1, l1, 0.0, true);
            let mid = if tip_is_b {
                joint(&mut app, "mid", b1, b2, json!({"fixed": {"anchor_a": [l1 / 2.0, 0.0], "anchor_b": [-l2 / 2.0, 0.0]}}))
            } else {
                joint(&mut app, "mid", b2, b1, json!({"fixed": {"anchor_a": [-l2 / 2.0, 0.0], "anchor_b": [l1 / 2.0, 0.0]}}))
            };
            // The chain sags a little and settles (the first ticks read the forces that stop it).
            run(&mut app, 120);
            let sign = if tip_is_b { 1.0 } else { -1.0 };
            let (w2, t2) = (m2 * G, m2 * G * l2 / 2.0);
            let (w, t) = ((m1 + m2) * G, m1 * G * l1 / 2.0 + m2 * G * (l1 + l2 / 2.0));
            for tick in 121..=180 {
                run(&mut app, 1);
                let what = format!("{}, tip is b: {tip_is_b}, tick {tick}", rig.name);
                check(&format!("{what}, weld between the beams"), load(&app, mid), [0.0, sign * w2], sign * t2, w2, t2);
                check(&format!("{what}, root weld"), load(&app, root), [0.0, w], t, w, t);
            }
            check_mass(&app, b1, m1);
            check_mass(&app, b2, m2);
        }
    }
}

// ------------------------------------------------------------------------------------ (d) hinge, rope

/// A weight hanging at rest on a hinge: the hinge carries m·g and no torque about its pivot.
/// The support is the first or the second body, fixed or kinematic; its origin is 2 s beside
/// the pivot and far from the world origin, so a torque taken about the support's origin or
/// about the world's would read m·g·2s or more.
#[test]
fn d_a_hinge_carries_the_weight_and_no_torque() {
    for rig in rigs() {
        for kind in ["fixed", "kinematic_velocity"] {
            for weight_is_b in [true, false] {
                let s = rig.s;
                let mut app = app();
                call(&mut app, "physics.settings", rig.settings.clone());
                let support = spawn(&mut app, "support", json!({"core.Transform2D": {"pos": WALL}, "physics.RigidBody": {"kind": kind}}));
                let (w, m) = bar(&mut app, "weight", at(2.0 * s, -1.5 * s), s, s, awake());
                let hinge = if weight_is_b {
                    joint(&mut app, "hinge", support, w, json!({"revolute": {"anchor_a": [2.0 * s, 0.0], "anchor_b": [0.0, 1.5 * s]}}))
                } else {
                    joint(&mut app, "hinge", w, support, json!({"revolute": {"anchor_a": [0.0, 1.5 * s], "anchor_b": [2.0 * s, 0.0]}}))
                };
                let sign = if weight_is_b { 1.0 } else { -1.0 };
                for tick in 1..=120 {
                    run(&mut app, 1);
                    let what = format!("{}, {kind} support, weight is b: {weight_is_b}, tick {tick}", rig.name);
                    check(&what, load(&app, hinge), [0.0, sign * m * G], 0.0, m * G, m * G * 2.0 * s);
                }
                check_mass(&app, w, m);
            }
        }
    }
}

/// A horizontal bar on a hinge at its left end and a vertical rope at its right end: each
/// carries half the weight, and neither a torque about its own anchor on the bar (about the
/// bar's centre the hinge's force alone has the moment m·g·L/4).
#[test]
fn d_a_bar_on_a_hinge_and_a_rope_loads_each_with_half_its_weight() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let s = rig.s;
        let (len, thick) = (4.0 * s, 0.2 * s);
        let (b, m) = bar(&mut app, "bar", at(len / 2.0, 0.0), len, thick, awake());
        let hinge = joint(&mut app, "hinge", wall, b, json!({"revolute": {"anchor_b": [-len / 2.0, 0.0]}}));
        let rope = joint(
            &mut app,
            "rope",
            wall,
            b,
            json!({"rope": {"anchor_a": [len, 2.0 * s], "anchor_b": [len / 2.0, 0.0], "length": 2.0 * s}}),
        );
        run(&mut app, 120);
        for tick in 121..=180 {
            run(&mut app, 1);
            let what = format!("{}, tick {tick}", rig.name);
            check(&format!("{what}, hinge"), load(&app, hinge), [0.0, m * G / 2.0], 0.0, m * G, m * G * len / 4.0);
            check(&format!("{what}, rope"), load(&app, rope), [0.0, m * G / 2.0], 0.0, m * G, m * G * len / 4.0);
        }
    }
}

/// A weight hanging at rest on a rope: the tension is m·g. The rope pulls its second body
/// towards its first: up when the weight is `b`, down when the support is.
#[test]
fn d_a_rope_carries_the_weight_as_tension() {
    for rig in rigs() {
        for weight_is_b in [true, false] {
            let (mut app, wall) = world(&rig);
            let s = rig.s;
            let (w, m) = bar(&mut app, "weight", at(s, -3.0 * s), s, s, awake());
            let rope = if weight_is_b {
                joint(&mut app, "rope", wall, w, json!({"rope": {"anchor_a": [s, 0.0], "anchor_b": [0.0, 0.5 * s], "length": 2.5 * s}}))
            } else {
                joint(&mut app, "rope", w, wall, json!({"rope": {"anchor_a": [0.0, 0.5 * s], "anchor_b": [s, 0.0], "length": 2.5 * s}}))
            };
            let sign = if weight_is_b { 1.0 } else { -1.0 };
            for tick in 1..=120 {
                run(&mut app, 1);
                let what = format!("{}, weight is b: {weight_is_b}, tick {tick}", rig.name);
                let l = load(&app, rope);
                check(&what, l, [0.0, sign * m * G], 0.0, m * G, m * G * s);
                let tension = (l.force[0] * l.force[0] + l.force[1] * l.force[1]).sqrt();
                assert!((tension - m * G).abs() <= 0.01 * m * G, "{what}: tension {tension} N, weight {}", m * G);
            }
        }
    }
}

// ------------------------------------------------------------------------------------ (e) motor

/// A bar hinged at its left end, lying on a stop under its right end, and a motor in the hinge
/// that tries to lift it. Returns the app, the hinge, the bar, its mass and its length.
fn stalled(rig: &Rig, bar_is_b: bool, motor: impl Fn(f32, f32, f32) -> Value) -> (App, Entity, Entity, f32, f32) {
    let (mut app, wall) = world(rig);
    let s = rig.s;
    let (len, thick) = (4.0 * s, 0.2 * s);
    spawn(
        &mut app,
        "stop",
        json!({"core.Transform2D": {"pos": at(len - 0.25 * s, -0.35 * s)},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.25 * s, 0.25 * s]}}}}),
    );
    let m = DENSITY * len * thick;
    let b = spawn(
        &mut app,
        "bar",
        json!({"core.Transform2D": {"pos": at(len / 2.0, 0.0)}, "physics.RigidBody": awake(),
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [len / 2.0, thick / 2.0]}}, "density": DENSITY}}),
    );
    // Lifting the bar turns it counter-clockwise: `b` against `a` when the bar is `b`.
    let up = if bar_is_b { 1.0 } else { -1.0 };
    let motor = motor(m, len, up);
    let hinge = if bar_is_b {
        joint(&mut app, "hinge", wall, b, json!({"revolute": {"anchor_b": [-len / 2.0, 0.0], "motor": motor}}))
    } else {
        joint(&mut app, "hinge", b, wall, json!({"revolute": {"anchor_a": [-len / 2.0, 0.0], "motor": motor}}))
    };
    (app, hinge, b, m, len)
}

/// A motor stalled against a load it cannot move reads its torque limit. The limit is 0.3 of
/// the bar's moment m·g·L/2 about the hinge, so the bar stays on its stop; the motor's gain
/// asks for many times the limit (both motor models). The torque acts on the second body:
/// +limit on the bar it tries to lift, -limit on the wall when the wall is `b`.
#[test]
fn e_a_stalled_motor_reads_its_torque_limit() {
    for rig in rigs() {
        for model in ["acceleration", "force"] {
            for bar_is_b in [true, false] {
                let limit = |m: f32, len: f32| 0.3 * m * G * len / 2.0;
                let motor = |m: f32, len: f32, up: f32| {
                    // Speed error 2 rad/s. Force model: torque = damping × error = 10 × limit.
                    // Acceleration model: damping 5000/s × error × the bar's inertia m·L²/12,
                    // which is 1667·L/g ≥ 20 times the limit for these bars.
                    let damping = if model == "force" { 5.0 * limit(m, len) } else { 5000.0 };
                    json!({"target_vel": 2.0 * up, "damping": damping, "max_force": limit(m, len), "model": model})
                };
                let (mut app, hinge, b, m, len) = stalled(&rig, bar_is_b, motor);
                let tau = limit(m, len);
                let sign = if bar_is_b { 1.0 } else { -1.0 };
                run(&mut app, 60);
                for tick in 61..=120 {
                    run(&mut app, 1);
                    let l = load(&app, hinge);
                    let what = format!("{}, {model} motor, bar is b: {bar_is_b}, tick {tick}", rig.name);
                    assert!(l.solved, "{what}: {l:?}");
                    assert!((l.torque - sign * tau).abs() <= 0.02 * tau, "{what}: torque {} N·m, motor limit {tau}", l.torque);
                }
                assert!(tf(&app, b).rot.abs() < 1e-3, "the bar moved: {:?}", tf(&app, b));
                check_mass(&app, b, m);
            }
        }
    }
}

/// Below its limit a stalled motor reads the torque it does apply, not the limit: a
/// force-model velocity motor applies `damping` × speed error (here a quarter of the limit).
#[test]
fn e_a_stalled_motor_below_its_limit_reads_its_own_torque() {
    for rig in rigs() {
        let limit = |m: f32, len: f32| 0.3 * m * G * len / 2.0;
        let motor = |m: f32, len: f32, up: f32| json!({"target_vel": 2.0 * up, "damping": limit(m, len) / 8.0, "max_force": limit(m, len), "model": "force"});
        let (mut app, hinge, _, m, len) = stalled(&rig, true, motor);
        let tau = limit(m, len) / 4.0;
        run(&mut app, 60);
        for tick in 61..=120 {
            run(&mut app, 1);
            let l = load(&app, hinge);
            assert!(l.solved && (l.torque - tau).abs() <= 0.02 * tau, "{}, tick {tick}: torque {} N·m, expected {tau}", rig.name, l.torque);
        }
    }
}

// ------------------------------------------------------------------------------------ (f) slider

/// A weight held on a vertical slider by a position motor (a spring to the slider's zero):
/// the joint pushes it up with m·g along the axis. With the weight's centre `off` beside the
/// slider's anchor, the rows that keep it from turning add the moment m·g·off about the anchor.
/// Both motor models; with the wall as the second body the wrench is the opposite one. A
/// force-model spring of stiffness k gives way by m·g/k.
#[test]
fn f_a_position_motor_on_a_slider_holds_the_weight_along_the_axis() {
    for rig in rigs() {
        for model in ["force", "acceleration"] {
            for (off, weight_is_b) in [(0.0, true), (1.0, true), (0.0, false), (1.0, false)] {
                let (mut app, wall) = world(&rig);
                let s = rig.s;
                let (w, m) = bar(&mut app, "weight", at(off * s, 0.0), s, s, awake());
                // A spring that gives way by s/20 under the weight, critically damped. The
                // acceleration model takes the same gains per unit of mass.
                let per = if model == "force" { m } else { 1.0 };
                let k = per * G * 20.0 / s;
                let motor = json!({"target_pos": 0.0, "stiffness": k, "damping": 2.0 * (k * per).sqrt(), "model": model});
                let slider = if weight_is_b {
                    joint(
                        &mut app,
                        "slider",
                        wall,
                        w,
                        json!({"prismatic": {"axis": [0.0, 1.0], "anchor_b": [-off * s, 0.0], "motor": motor}}),
                    )
                } else {
                    joint(
                        &mut app,
                        "slider",
                        w,
                        wall,
                        json!({"prismatic": {"axis": [0.0, 1.0], "anchor_a": [-off * s, 0.0], "motor": motor}}),
                    )
                };
                run(&mut app, 600);
                let sign = if weight_is_b { 1.0 } else { -1.0 };
                // Where the torque should be zero, a torque about the weight's centre of a
                // force at the edge of the weight would read m·g·s/2.
                let t_scale = if off > 0.0 { m * G * off * s } else { m * G * 0.5 * s };
                for tick in 601..=660 {
                    run(&mut app, 1);
                    let what = format!("{}, {model} motor, off {off}, weight is b: {weight_is_b}, tick {tick}", rig.name);
                    check(&what, load(&app, slider), [0.0, sign * m * G], sign * m * G * off * s, m * G, t_scale);
                }
                if model == "force" && off == 0.0 {
                    let sag = WALL[1] - pos(&app, w)[1];
                    assert!(
                        (sag - s / 20.0).abs() <= 0.02 * s / 20.0,
                        "{}: the spring gave way by {sag} m, expected m·g/k = {}",
                        rig.name,
                        s / 20.0
                    );
                }
                check_mass(&app, w, m);
            }
        }
    }
}

// ------------------------------------------------------------------------------------ (g) sleep, snapshots

/// The beam of (a), allowed to sleep: while it is awake the weld reads the load and `solved`;
/// once it sleeps the solver skips the weld, and the load keeps its last value with
/// `solved = false`, for as long as it sleeps. Woken, it is solved again.
#[test]
fn g_a_sleeping_joint_keeps_its_last_load_marked_unsolved() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
        let (beam, m) = bar(&mut app, "beam", at(len / 2.0, 0.0), len, thick, json!({}));
        let weld = weld_end(&mut app, "weld", wall, beam, len, 0.0, true);
        let (weight, moment) = (m * G, m * G * len / 2.0);
        // The last load measured. The tick in which the beam falls asleep still counts as solved
        // when the solver worked on the weld in some of its substeps.
        let mut last = None;
        let mut ticks = 0;
        while !sleeping(&app, beam) {
            run(&mut app, 1);
            ticks += 1;
            let l = load(&app, weld);
            if l.solved {
                check(&format!("{}, awake, tick {ticks}", rig.name), l, [0.0, weight], moment, weight, moment);
                last = Some(l);
            }
            assert!(ticks < 600, "{}: the beam never fell asleep", rig.name);
        }
        let last = last.expect("the beam was awake for a tick");
        run(&mut app, 1);
        for _ in 0..120 {
            let l = load(&app, weld);
            assert_eq!(l, JointLoad { solved: false, ..last }, "{}: asleep at tick {}", rig.name, app.world.tick);
            run(&mut app, 1);
        }
        assert!(sleeping(&app, beam));
        let info = call(&mut app, "physics.joint", json!({"joint": weld}));
        assert_eq!(info["load"]["solved"], json!(false), "{info}");
        assert_eq!(info["load"]["force"], json!(last.force), "{info}");
        // A nudge wakes the beam: the weld is solved again.
        call(&mut app, "physics.apply_impulse", json!({"entity": beam, "impulse": [0.0, 1e-4 * weight]}));
        run(&mut app, 1);
        assert!(load(&app, weld).solved, "{}: {:?}", rig.name, load(&app, weld));
    }
}

/// A world in which everything sleeps is not read at all (the step looks only at the joints of
/// bodies that are awake): every weld keeps its last load, `solved: false`, tick after tick,
/// also in an app restored from a snapshot of it and with a joint added meanwhile. Waking one
/// beam solves its weld and no other. After every tick no joint has been solved without its
/// load being read (`PhysicsState::joint_loads_are_current`).
#[test]
fn g_a_world_asleep_keeps_its_loads_and_waking_one_beam_reads_one_weld() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
        let mut beams = Vec::new();
        for i in 0..6 {
            let y = i as f32 * rig.s;
            let (beam, m) = bar(&mut app, &format!("beam {i}"), at(len / 2.0, y), len, thick, json!({}));
            beams.push((beam, weld_end(&mut app, &format!("weld {i}"), wall, beam, len, y, i % 2 == 0), m));
        }
        let current = |app: &App| app.world.resource::<PhysicsState>().joint_loads_are_current();
        let mut ticks = 0;
        while !beams.iter().all(|b| sleeping(&app, b.0)) {
            run(&mut app, 1);
            ticks += 1;
            assert!(current(&app), "{}: tick {ticks}: a joint was solved and its load not read", rig.name);
            assert!(ticks < 600, "{}: the beams never fell asleep", rig.name);
        }
        // One whole tick asleep: each weld shows the weight it carried, not solved.
        run(&mut app, 1);
        let asleep: Vec<JointLoad> = beams.iter().map(|b| load(&app, b.1)).collect();
        for (i, (l, (_, _, m))) in asleep.iter().zip(&beams).enumerate() {
            // The beam is the second body of the even welds: they push it up, the odd ones pull
            // the wall down.
            let (weight, sign) = (m * G, if i % 2 == 0 { 1.0 } else { -1.0 });
            assert!(
                !l.solved && (l.force[1] - sign * weight).abs() <= 0.01 * weight,
                "{}: weld {i} asleep: {l:?}, weight {weight}",
                rig.name
            );
            assert!((l.torque - sign * weight * len / 2.0).abs() <= 0.02 * weight * len / 2.0, "{}: weld {i} asleep: {l:?}", rig.name);
        }
        for _ in 0..30 {
            run(&mut app, 1);
            let now: Vec<JointLoad> = beams.iter().map(|b| load(&app, b.1)).collect();
            assert_eq!(now, asleep, "{}: asleep at tick {}", rig.name, app.world.tick);
            assert!(current(&app), "{}: tick {}", rig.name, app.world.tick);
        }
        // The same world restored into a fresh app, and both edited and stepped side by side.
        let snap = app.snapshot().expect("snapshot");
        let mut fresh = common::app();
        fresh.restore(&snap).expect("restore");
        assert_eq!(fresh.state_hash(), app.state_hash(), "{}: restored", rig.name);
        let mut late = None;
        for tick in 0..90 {
            for a in [&mut app, &mut fresh] {
                if tick == 20 {
                    // A beam and its weld added while everything sleeps.
                    let y = 8.0 * rig.s;
                    let (beam, _) = bar(a, "late beam", at(len / 2.0, y), len, thick, json!({}));
                    late = Some(weld_end(a, "late weld", wall, beam, len, y, true));
                }
                if tick == 50 {
                    // A nudge wakes one beam.
                    call(a, "physics.apply_impulse", json!({"entity": beams[2].0, "impulse": [0.0, 1e-4 * beams[2].2 * G]}));
                }
                run(a, 1);
                assert!(current(a), "{}: step {tick}: a joint was solved and its load not read", rig.name);
            }
            assert_eq!(app.state_hash(), fresh.state_hash(), "{}: step {tick}: the restored app diverged", rig.name);
            for (i, (_, weld, _)) in beams.iter().enumerate() {
                let l = load(&app, *weld);
                assert_eq!(l, load(&fresh, *weld), "{}: step {tick}, weld {i}", rig.name);
                if i == 2 && tick == 50 {
                    assert!(l.solved, "{}: the woken beam's weld is solved: {l:?}", rig.name);
                } else if i != 2 || tick < 50 {
                    assert_eq!(l, asleep[i], "{}: step {tick}: weld {i} sleeps on", rig.name);
                }
            }
            if let Some(weld) = late {
                let l = load(&app, weld);
                assert_eq!(l, load(&fresh, weld), "{}: step {tick}, the late weld", rig.name);
                assert!(tick != 20 || l.solved, "{}: the late weld is solved in its first tick: {l:?}", rig.name);
            }
        }
    }
}

/// Loads are simulation state: a snapshot taken while one joint sleeps and another swings
/// restores to the same loads, and stepping on from it gives the same state hash and the same
/// loads as stepping on without the restore. Also into a fresh app.
#[test]
fn g_snapshot_restore_continues_with_the_same_hash_and_loads() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
        let (beam, _) = bar(&mut app, "beam", at(len / 2.0, 0.0), len, thick, json!({}));
        let weld = weld_end(&mut app, "weld", wall, beam, len, 0.0, true);
        // A pendulum let go from the horizontal: its hinge's load changes every tick.
        let (swing, _) = bar(&mut app, "swing", at(-len / 2.0, 3.0 * rig.s), len, thick, awake());
        let hinge =
            joint(&mut app, "hinge", wall, swing, json!({"revolute": {"anchor_a": [0.0, 3.0 * rig.s], "anchor_b": [len / 2.0, 0.0]}}));
        let mut ticks = 0;
        while !sleeping(&app, beam) {
            run(&mut app, 1);
            ticks += 1;
            assert!(ticks < 600, "{}: the beam never fell asleep", rig.name);
        }
        // One whole tick asleep.
        run(&mut app, 1);
        let loads = |app: &App| (load(app, weld), load(app, hinge));
        let snap = app.snapshot().expect("snapshot");
        let at_snap = (app.state_hash(), loads(&app));
        assert!(!at_snap.1.0.solved && at_snap.1.1.solved, "{}: {:?}", rig.name, at_snap.1);
        run(&mut app, 90);
        let straight = (app.state_hash(), loads(&app));
        assert_ne!(straight.1.1, at_snap.1.1, "{}: the pendulum's load should have changed", rig.name);

        app.restore(&snap).expect("restore");
        assert_eq!((app.state_hash(), loads(&app)), at_snap, "{}: restore did not reproduce the snapshot", rig.name);
        run(&mut app, 90);
        assert_eq!((app.state_hash(), loads(&app)), straight, "{}: continuation after restore diverged", rig.name);

        let mut fresh = common::app();
        fresh.restore(&snap).expect("restore into a fresh app");
        assert_eq!((fresh.state_hash(), loads(&fresh)), at_snap, "{}: fresh app", rig.name);
        run(&mut fresh, 90);
        assert_eq!((fresh.state_hash(), loads(&fresh)), straight, "{}: fresh-app continuation diverged", rig.name);
    }
}

// ------------------------------------------------------------------------------------ (h) signs

/// The convention: the load is the wrench the joint applies to its SECOND body `b`, in world
/// axes, the torque counter-clockwise positive about the joint's anchor on `b`; `a` gets the
/// opposite force.
#[test]
fn h_the_load_is_what_the_joint_does_to_its_second_body() {
    let rig = workshop();
    let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
    // A weld holds a beam up: the force on the beam points up...
    let (mut app, wall) = world(&rig);
    let (right, _) = bar(&mut app, "right", at(len / 2.0, 0.0), len, thick, awake());
    let (left, _) = bar(&mut app, "left", at(-len / 2.0, 0.0), len, thick, awake());
    let (held, _) = bar(&mut app, "held", at(len / 2.0, 0.1), len, thick, awake());
    let on_right = weld_end(&mut app, "on_right", wall, right, len, 0.0, true);
    let on_left = joint(&mut app, "on_left", wall, left, json!({"fixed": {"anchor_b": [len / 2.0, 0.0]}}));
    // ... and, for the same beam with the wall as `b`, the force on the wall points down.
    let on_wall = weld_end(&mut app, "on_wall", wall, held, len, 0.1, false);
    // A rope pulls its second body towards its first: the hanging weight up.
    let (hung, _) = bar(&mut app, "hung", at(0.0, -0.2), thick, thick, awake());
    let rope = joint(&mut app, "rope", wall, hung, json!({"rope": {"anchor_a": [0.0, -0.1], "length": 0.1}}));
    run(&mut app, 30);
    let (r, l, w, t) = (load(&app, on_right), load(&app, on_left), load(&app, on_wall), load(&app, rope));
    assert!(r.force[1] > 0.0, "the weld pushes the beam up: {r:?}");
    assert!(w.force[1] < 0.0, "the beam pulls the wall down: {w:?}");
    assert!(t.force[1] > 0.0, "the rope pulls the weight up: {t:?}");
    // The weld of a beam that reaches to the right of it turns the beam counter-clockwise
    // (against its weight, which turns it clockwise about the weld); to the left, clockwise.
    assert!(r.torque > 0.0, "{r:?}");
    assert!(l.torque < 0.0 && l.force[1] > 0.0, "{l:?}");
    assert!(w.torque < 0.0, "{w:?}");
}

// ------------------------------------------------------------------------------------ more

/// A moving load: a bar spinning about a hinge at its end, without gravity. The hinge pulls
/// its centre of mass towards the pivot with m·ω²·L/2 (ω: the bar's angular velocity now) and
/// applies no torque about the pivot.
#[test]
fn a_spinning_bar_pulls_on_its_hinge_with_the_centripetal_force() {
    for rig in rigs() {
        let (mut app, wall) = world(&rig);
        let (len, thick) = (4.0 * rig.s, 0.2 * rig.s);
        let m = DENSITY * len * thick;
        let b = spawn(
            &mut app,
            "bar",
            json!({"core.Transform2D": {"pos": at(len / 2.0, 0.0)}, "physics.RigidBody": {"can_sleep": false, "gravity_scale": 0.0},
                   "physics.Velocity": {"linvel": [0.0, 3.0 * len / 2.0], "angvel": 3.0},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [len / 2.0, thick / 2.0]}}, "density": DENSITY, "mask": 0}}),
        );
        let hinge = joint(&mut app, "hinge", wall, b, json!({"revolute": {"anchor_b": [-len / 2.0, 0.0]}}));
        run(&mut app, 2);
        for tick in 3..=120 {
            run(&mut app, 1);
            let l = load(&app, hinge);
            let omega = app.world.get::<Velocity>(b).expect("Velocity").angvel;
            let want = m * omega * omega * len / 2.0;
            let p = pos(&app, b);
            // Unit vector from the bar's centre to the pivot.
            let inward = [(WALL[0] - p[0]) / (len / 2.0), (WALL[1] - p[1]) / (len / 2.0)];
            let along = l.force[0] * inward[0] + l.force[1] * inward[1];
            let across = l.force[0] * inward[1] - l.force[1] * inward[0];
            let what = format!("{}, tick {tick}", rig.name);
            assert!(l.solved, "{what}: {l:?}");
            assert!((along - want).abs() <= 0.01 * want, "{what}: {along} N towards the pivot, expected m·ω²·L/2 = {want}");
            // The bar turns 0.05 rad a tick, and the load is the mean over the tick.
            assert!(across.abs() <= 0.05 * want, "{what}: {across} N across the bar, centripetal force {want}");
            assert!(l.torque.abs() <= 0.02 * want * len / 2.0, "{what}: torque {} N·m about the pivot", l.torque);
        }
    }
}

/// A blow: an impulse J on a welded beam at rest. Over the tick the weld has to give the beam
/// J back on top of its weight, so the mean force of that tick is m·g + J/dt (here J = m·g × 1 s:
/// 61 times the weight at 60 Hz), and the weight again from the next tick on. That is what the
/// load reads when every solver pass is measured, which is with one solver iteration (the
/// workshop's 8 substeps: the first reads 481 weights, the other seven one each).
///
/// The documented limit: with several solver iterations rapier keeps the impulses of the last
/// pass of a step only, and the first pass has already stopped the beam: the default four
/// iterations read the weight alone.
#[test]
fn a_blow_reads_in_full_with_one_solver_iteration_only() {
    let one_iteration = Rig { name: "defaults with 1 iteration", settings: json!({"num_solver_iterations": 1}), s: 1.0, passes: 1.0 };
    for (rig, seen) in [(workshop(), true), (one_iteration, true), (defaults(), false)] {
        let (mut app, wall) = world(&rig);
        let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
        let (beam, m) = bar(&mut app, "beam", at(len / 2.0, 0.0), len, thick, awake());
        let weld = weld_end(&mut app, "weld", wall, beam, len, 0.0, true);
        run(&mut app, 5);
        let (weight, moment) = (m * G, m * G * len / 2.0);
        let dt = app.world.resource::<Time>().dt;
        call(&mut app, "physics.apply_impulse", json!({"entity": beam, "impulse": [0.0, -weight]}));
        run(&mut app, 1);
        // The blow lands at the beam's centre, L/2 from the weld, like its weight.
        let k = if seen { 1.0 + 1.0 / dt } else { 1.0 };
        check(&format!("{}, the tick of the blow", rig.name), load(&app, weld), [0.0, k * weight], k * moment, k * weight, k * moment);
        run(&mut app, 1);
        check(&format!("{}, the tick after", rig.name), load(&app, weld), [0.0, weight], moment, weight, moment);
    }
}

/// No load without a joint in the physics world; a new joint reads zero, unsolved, until its
/// first step; `physics.joint` shows the same.
#[test]
fn a_joint_that_was_never_solved_has_no_load_to_show() {
    let rig = defaults();
    let (mut app, wall) = world(&rig);
    let (beam, _) = bar(&mut app, "beam", at(1.0, 0.0), 2.0, 0.2, awake());
    let thing = spawn(&mut app, "thing", json!({"core.Transform2D": {"pos": [0.0, 0.0]}}));
    let weld = weld_end(&mut app, "weld", wall, beam, 2.0, 0.0, true);
    let broken = joint(&mut app, "broken", wall, thing, json!({"fixed": {}}));
    // Not synced yet.
    assert_eq!(app.world.resource::<PhysicsState>().joint_load(weld), None);
    // `physics.settings` syncs without stepping.
    call(&mut app, "physics.settings", json!({}));
    assert_eq!(load(&app, weld), JointLoad::default());
    assert_eq!(
        call(&mut app, "physics.joint", json!({"joint": weld}))["load"],
        json!({"force": [0.0, 0.0], "torque": 0.0, "solved": false})
    );
    run(&mut app, 1);
    assert!(load(&app, weld).solved);
    // A joint with an error (its second entity has no body) and an entity without a joint.
    assert_eq!(app.world.resource::<PhysicsState>().joint_load(broken), None);
    assert_eq!(app.world.resource::<PhysicsState>().joint_load(beam), None);
    let info = call(&mut app, "physics.joint", json!({"joint": broken}));
    assert_eq!((&info["active"], &info["load"]), (&json!(false), &Value::Null), "{info}");
    // A despawned joint.
    app.world.despawn(weld);
    run(&mut app, 1);
    assert_eq!(app.world.resource::<PhysicsState>().joint_load(weld), None);
}

/// Changing a joint's motor updates the rapier joint in place: the load read so far stays
/// until the next step measures the new one.
#[test]
fn changing_the_motor_keeps_the_load_until_the_next_step() {
    let rig = workshop();
    let limit = |m: f32, len: f32| 0.3 * m * G * len / 2.0;
    let motor = |m: f32, len: f32, up: f32| json!({"target_vel": 2.0 * up, "damping": 5000.0, "max_force": limit(m, len)});
    let (mut app, hinge, _, m, len) = stalled(&rig, true, motor);
    run(&mut app, 60);
    let before = load(&app, hinge);
    let tau = limit(m, len);
    assert!((before.torque - tau).abs() <= 0.02 * tau, "{before:?}");
    let info = call(&mut app, "physics.joint_motor", json!({"joint": hinge, "max_force": tau / 2.0}));
    assert_eq!(info["load"], json!({"force": before.force, "torque": before.torque, "solved": true}), "{info}");
    assert_eq!(load(&app, hinge), before);
    run(&mut app, 30);
    let after = load(&app, hinge);
    assert!(
        after.solved && (after.torque - tau / 2.0).abs() <= 0.02 * tau / 2.0,
        "torque {} N·m, new motor limit {}",
        after.torque,
        tau / 2.0
    );
}

/// Nothing non-finite is ever stored: an impulse that takes a welded beam to speeds near what
/// an f32 holds leaves finite numbers in the load, whatever the solver made of it. An impulse
/// that would take it past that is refused; the velocity is then written from Rust, as a
/// system's bug would (rapier disables the body), and the load stays finite too.
#[test]
fn an_overflowing_body_never_leaves_a_non_finite_load() {
    let mut refused = 0;
    for rig in rigs() {
        for impulse in [1e30f32, 1e36, 1e38, 3e38] {
            let (mut app, wall) = world(&rig);
            let (len, thick) = (2.0 * rig.s, 0.2 * rig.s);
            let (beam, m) = bar(&mut app, "beam", at(len / 2.0, 0.0), len, thick, awake());
            let weld = weld_end(&mut app, "weld", wall, beam, len, 0.0, true);
            run(&mut app, 5);
            let overflows = !(impulse / m).is_finite();
            match app.call("physics.apply_impulse", json!({"entity": beam, "impulse": [impulse, impulse]})) {
                Ok(v) => {
                    assert!(!overflows && v["linvel"][0].is_number() && v["linvel"][1].is_number(), "{}, impulse {impulse}: {v}", rig.name)
                }
                Err(e) => {
                    assert!(
                        overflows && e.code == codes::INVALID_PARAMS && e.data.get("hint").is_some(),
                        "{}, impulse {impulse}: {e}",
                        rig.name
                    );
                    app.world.insert(beam, Velocity { linvel: [f32::INFINITY, f32::INFINITY], angvel: 0.0 });
                    refused += 1;
                }
            }
            for _ in 0..10 {
                app.step(1);
                let l = load(&app, weld);
                assert!(l.force[0].is_finite() && l.force[1].is_finite() && l.torque.is_finite(), "{}, impulse {impulse}: {l:?}", rig.name);
            }
        }
    }
    // The workshop's 0.29 kg beam: 1e38 and 3e38 N·s are more than an f32 velocity holds.
    assert_eq!(refused, 2);
}
