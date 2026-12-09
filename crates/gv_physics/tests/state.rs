//! State, determinism and hostile input of the joint load, the impacts, the spring joint and the
//! tight boxes (ADR 0009 stage 0; docs/systems/physics.md): save/step == restore/step at awkward
//! moments, one golden hash natively and as wasm for a scene that uses all of them, the state
//! format, nothing queued outside a tick, and bad values on every one of their fields.
//!
//! Runs natively (`cargo test -p gv_physics --test state`) and as wasm
//! (`cargo wtest -p gv_physics --test state`).
mod common;
use common::*;
use gv_core::{App, Entity, JsonSchema, Plugin, Resource, Signal, Stage, Transform2D, Value, codes, json};
use gv_physics::{Impact, JointLoad, PhysicsState, Velocity};
use serde::{Deserialize, Serialize};

/// Gravity of a new physics world, m/s² (downwards).
const G: f32 = 9.81;
/// Density of every part, kg/m².
const DENSITY: f32 = 800.0;

/// Solver settings and the size of the parts that go with them.
#[derive(Clone)]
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

/// gv's defaults (rapier's): one physics step per tick, 4 solver iterations.
fn defaults() -> Rig {
    Rig { name: "defaults", settings: json!({}), s: 1.0 }
}

fn rigs() -> [Rig; 2] {
    [workshop(), defaults()]
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

// ------------------------------------------------------------------------------------ recording

/// One published impact, as bits (so that the log compares and hashes exactly).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
struct Seen {
    tick: u64,
    a: Entity,
    b: Entity,
    point: [u32; 2],
    normal: [u32; 2],
    force: u32,
    impulse: u32,
}

/// Every `Impact` event and every `impact` signal (receiver, other), in the order they came.
/// A serialized resource: part of snapshots and of the state hash.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct ImpactLog {
    impacts: Vec<Seen>,
    signals: Vec<(u64, Entity, Entity)>,
    /// Impacts and `impact` signals that carried something that is not a finite number.
    malformed: Vec<String>,
}
impl Resource for ImpactLog {
    const NAME: &'static str = "test.ImpactLog";
}

fn impacts(app: &App) -> Vec<Seen> {
    app.world.resource::<ImpactLog>().impacts.clone()
}

/// Records impacts and `impact` signals in [`ImpactLog`] (PostTick, before the queues are cleared).
struct Recorder;
impl Plugin for Recorder {
    fn name(&self) -> &'static str {
        "test.recorder"
    }
    fn build(&self, app: &mut App) {
        app.world.register_resource::<ImpactLog>("test: impacts seen");
        app.add_system(Stage::PostTick, "test.record_impacts", 0, |app| {
            let tick = app.world.tick;
            let got: Vec<Impact> = app.events::<Impact>().to_vec();
            let sigs: Vec<(u64, Entity, Entity)> =
                app.events::<Signal>().iter().filter(|s| s.name == "impact").map(|s| (tick, s.entity, ent(&s.data["other"]))).collect();
            let mut malformed = Vec::new();
            for i in &got {
                let numbers = [i.point[0], i.point[1], i.normal[0], i.normal[1], i.force, i.impulse];
                if !numbers.iter().all(|x| x.is_finite()) {
                    malformed.push(format!("tick {tick}: {i:?}"));
                }
            }
            for s in app.events::<Signal>().iter().filter(|s| s.name == "impact") {
                let d = &s.data;
                let numbers = [&d["point"][0], &d["point"][1], &d["normal"][0], &d["normal"][1], &d["force"], &d["impulse"]];
                if !numbers.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)) {
                    malformed.push(format!("tick {tick}: signal to {}: {d}", s.entity));
                }
            }
            // Order: the impacts of a tick are sorted by (a, b) with a < b, a pair once. The
            // `impact` signals come after every other signal of the tick, in the order of the
            // impacts, a's copy first, and only to colliders that ask for them.
            if !got.windows(2).all(|w| (w[0].a, w[0].b) < (w[1].a, w[1].b)) || got.iter().any(|i| i.a >= i.b) {
                malformed.push(format!("tick {tick}: impacts out of order: {got:?}"));
            }
            let wants = |e: Entity| app.world.get::<gv_physics::Collider>(e).is_some_and(|c| c.impact_signal);
            let expected: Vec<(u64, Entity, Entity)> = got
                .iter()
                .flat_map(|i| [(i.a, i.b), (i.b, i.a)])
                .filter(|(to, _)| wants(*to))
                .map(|(to, other)| (tick, to, other))
                .collect();
            if expected != sigs {
                malformed.push(format!("tick {tick}: impact signals {sigs:?}, expected {expected:?}"));
            }
            let names: Vec<bool> = app.events::<Signal>().iter().map(|s| s.name == "impact").collect();
            if names.windows(2).any(|w| w[0] && !w[1]) {
                malformed.push(format!("tick {tick}: an impact signal before another signal"));
            }
            let mut log = app.world.resource_mut::<ImpactLog>();
            log.malformed.extend(malformed);
            log.impacts.extend(got.into_iter().map(|i| Seen {
                tick,
                a: i.a,
                b: i.b,
                point: i.point.map(f32::to_bits),
                normal: i.normal.map(f32::to_bits),
                force: i.force.to_bits(),
                impulse: i.impulse.to_bits(),
            }));
            log.signals.extend(sigs);
        });
    }
}

/// The scripted events of [`scene`] (a Tick system before `physics.sync`, so a restored
/// snapshot replays them): edits of joints and colliders, despawns, a blow.
struct Script {
    s: f32,
}
impl Plugin for Script {
    fn name(&self) -> &'static str {
        "test.script"
    }
    fn build(&self, app: &mut App) {
        let s = self.s;
        app.add_system(Stage::Tick, "test.script", 100, move |app| {
            let find = |app: &App, n: &str| app.world.find_by_name(n).first().copied();
            let patch = |app: &mut App, name: &str, component: &str, pointer: &str, value: Value| {
                if let Some(e) = find(app, name) {
                    app.call("entity.patch", json!({"entity": e, "component": component, "pointer": pointer, "value": value}))
                        .unwrap_or_else(|e| panic!("script patch {name} {pointer}: {e}"));
                }
            };
            let unit = DENSITY * s * s * G;
            match app.world.tick {
                // A spring's rest length, in place.
                30 => patch(app, "hang_spring", "physics.Joint", "/kind/spring/rest_length", json!(1.3 * s)),
                // A weld bends.
                45 => patch(app, "weld", "physics.Joint", "/kind/fixed/angle", json!(0.15)),
                // The rope breaks: its ball falls on the floor.
                60 => {
                    if let Some(e) = find(app, "rope") {
                        app.world.despawn(e);
                    }
                }
                // A body goes with a joint still on it.
                75 => {
                    if let Some(e) = find(app, "tip") {
                        app.world.despawn(e);
                    }
                }
                // The hinge is turned round: another rapier joint.
                90 => {
                    if let (Some(j), Some(post), Some(bar)) = (find(app, "hinge"), find(app, "post_hinge"), find(app, "swing")) {
                        let kind = json!({"revolute": {"anchor_a": [-s, 0.0], "anchor_b": [0.0, 0.0], "limits": [-0.8, 0.8]}});
                        app.call("entity.set", json!({"entity": j, "components": {"physics.Joint": {"a": bar, "b": post, "kind": kind}}}))
                            .expect("turn the hinge round");
                    }
                }
                // A resting box gets a threshold under its weight.
                105 => patch(app, "stack_1", "physics.Collider", "/impact_threshold", json!(0.5 * unit)),
                // A ball is lifted and dropped again.
                120 => {
                    if let Some(e) = find(app, "bouncy") {
                        app.world.insert(e, Transform2D { pos: [-3.0 * s, 5.0 * s], rot: 0.0 });
                        app.world.insert(e, Velocity::default());
                    }
                }
                // A spring is taken off (the component, not the entity).
                135 => {
                    if let Some(e) = find(app, "pair_spring") {
                        app.world.remove::<gv_physics::Joint>(e);
                    }
                }
                // A new spring between two bodies that were never joined.
                150 => {
                    if let (Some(a), Some(b)) = (find(app, "stack_2"), find(app, "sinker")) {
                        let kind = json!({"spring": {"rest_length": 2.0 * s, "stiffness": 40.0 * unit / s, "damping": 2.0 * unit / s}});
                        app.call(
                            "entity.spawn",
                            json!({"name": "late_spring", "components": {"physics.Joint": {"a": a, "b": b, "kind": kind}}}),
                        )
                        .expect("late spring");
                    }
                }
                // A blow on the welded beam.
                165 => {
                    if let Some(e) = find(app, "beam") {
                        app.call("physics.apply_impulse", json!({"entity": e, "impulse": [0.0, -2.0 * unit * 0.4]})).expect("blow");
                    }
                }
                // The floor stops asking.
                180 => patch(app, "floor", "physics.Collider", "/impact_threshold", Value::Null),
                _ => {}
            }
        });
    }
}

/// App with the rig's settings and the recorder.
fn rig_app(rig: &Rig) -> App {
    let mut app = app();
    call(&mut app, "physics.settings", rig.settings.clone());
    app.add_plugin(Recorder);
    app
}

/// [`rig_app`] with the script of [`scene`].
fn scripted_app(rig: &Rig) -> App {
    let mut app = rig_app(rig);
    app.add_plugin(Script { s: rig.s });
    app
}

// ------------------------------------------------------------------------------------ the scene

/// A scene that uses all of it: welds, a hinge with a motor and limits, a
/// rope (all with loads), springs (hanging, between two bodies on the floor, a damper, under a
/// sprung platform), colliders with and without thresholds and signals, bodies that fall
/// asleep. [`Script`] edits it while it runs.
fn scene(app: &mut App, rig: &Rig) {
    let s = rig.s;
    let unit = DENSITY * s * s * G;
    let at = |x: f32, y: f32| json!({"pos": [x * s, y * s]});
    let cuboid = |hx: f32, hy: f32| json!({"cuboid": {"half_extents": [hx * s, hy * s]}});
    let ball = |r: f32| json!({"circle": {"radius": r * s}});
    let merged = |mut a: Value, b: Value| {
        a.as_object_mut().expect("object").extend(b.as_object().expect("object").clone());
        a
    };
    let fixed = |app: &mut App, name: &str, x: f32, y: f32| {
        spawn(app, name, json!({"core.Transform2D": at(x, y), "physics.Collider": {"shape": cuboid(0.2, 0.2), "mask": 0}}))
    };
    let body = |app: &mut App, name: &str, x: f32, y: f32, shape: Value, rb: Value, col: Value| {
        let col = merged(json!({"shape": shape, "density": DENSITY}), col);
        spawn(app, name, json!({"core.Transform2D": at(x, y), "physics.RigidBody": rb, "physics.Velocity": {}, "physics.Collider": col}))
    };
    let joint = |app: &mut App, name: &str, a: Entity, b: Entity, kind: Value| {
        spawn(app, name, json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}))
    };
    let ghost = json!({"mask": 0});
    let awake = json!({"can_sleep": false});

    // The floor: its top is the line y = 0. It asks for impacts above a small force.
    let floor = spawn(
        app,
        "floor",
        json!({"core.Transform2D": at(0.0, -0.5),
               "physics.Collider": {"shape": cuboid(40.0, 0.5), "impact_threshold": 3.0 * unit, "impact_signal": true}}),
    );

    // A beam welded to a post (it falls asleep under load).
    let post = fixed(app, "post_weld", -12.0, 8.0);
    let beam = body(app, "beam", -11.0, 8.0, cuboid(1.0, 0.1), json!({}), ghost.clone());
    joint(app, "weld", post, beam, json!({"fixed": {"anchor_b": [-s, 0.0]}}));

    // A cantilever of two beams (a weld between two moving bodies), always awake.
    let post = fixed(app, "post_arm", -12.0, 11.0);
    let arm = body(app, "arm", -11.0, 11.0, cuboid(1.0, 0.1), awake.clone(), ghost.clone());
    let tip = body(app, "tip", -9.0, 11.0, cuboid(1.0, 0.1), awake.clone(), ghost.clone());
    joint(app, "arm_weld", post, arm, json!({"fixed": {"anchor_b": [-s, 0.0]}}));
    joint(app, "tip_weld", arm, tip, json!({"fixed": {"anchor_a": [s, 0.0], "anchor_b": [-s, 0.0]}}));

    // A bar on a hinge with a motor that drives it into its limit.
    let post = fixed(app, "post_hinge", -6.0, 8.0);
    let swing = body(app, "swing", -5.0, 8.0, cuboid(1.0, 0.1), awake.clone(), ghost.clone());
    joint(
        app,
        "hinge",
        post,
        swing,
        json!({"revolute": {"anchor_b": [-s, 0.0], "limits": [-0.8, 0.8], "motor": {"target_vel": 1.5, "max_force": 3.0 * unit * s}}}),
    );

    // A ball on a rope, let go from the side.
    let post = fixed(app, "post_rope", -2.0, 8.0);
    let bob = body(app, "bob", -0.5, 8.0, ball(0.3), json!({}), json!({"impact_threshold": 2.0 * unit, "impact_signal": true}));
    joint(app, "rope", post, bob, json!({"rope": {"length": 1.5 * s}}));

    // A weight hanging on a spring.
    let post = fixed(app, "post_spring", 2.0, 9.0);
    let hang = body(app, "hang", 2.0, 7.8, cuboid(0.25, 0.25), json!({}), ghost.clone());
    let m = DENSITY * 0.25 * s * s;
    let k = m * G / (0.2 * s);
    joint(app, "hang_spring", post, hang, json!({"spring": {"rest_length": s, "stiffness": k, "damping": 0.4 * (k * m).sqrt()}}));

    // Two boxes on the floor, pulled together by a spring.
    let left = body(app, "left", 6.0, 0.5, cuboid(0.5, 0.5), json!({}), json!({"impact_threshold": 4.0 * unit, "signals": false}));
    let right = body(app, "right", 9.0, 0.5, cuboid(0.5, 0.5), json!({}), json!({"impact_signal": true}));
    joint(app, "pair_spring", left, right, json!({"spring": {"rest_length": 2.0 * s, "stiffness": 6.0 * unit / s, "damping": unit / s}}));

    // A weight on a damper: it sinks to the floor.
    let post = fixed(app, "post_damper", 12.0, 3.0);
    let sinker = body(app, "sinker", 12.0, 2.0, cuboid(0.4, 0.4), json!({}), json!({"impact_threshold": 0.3 * unit}));
    joint(app, "damper", post, sinker, json!({"spring": {"rest_length": 0.0, "stiffness": 0.0, "damping": 0.64 * unit / s}}));

    // A platform on a vertical slide, carried by a spring; a ball lands on it.
    let platform = body(app, "platform", 16.0, 2.0, cuboid(1.5, 0.2), awake.clone(), json!({"impact_signal": true}));
    joint(app, "slide", floor, platform, json!({"prismatic": {"axis": [0.0, 1.0], "anchor_a": [16.0 * s, 2.5 * s]}}));
    joint(
        app,
        "suspension",
        floor,
        platform,
        json!({"spring": {"anchor_a": [16.0 * s, 0.5 * s], "rest_length": 2.0 * s, "stiffness": 12.0 * unit / s, "damping": 0.5 * unit / s}}),
    );
    body(app, "lander", 16.2, 5.0, ball(0.4), json!({}), json!({"impact_threshold": 2.0 * unit, "restitution": 0.3}));

    // Loose bodies: a bouncy ball, a quiet box that still reports impacts, a stack.
    body(app, "bouncy", -3.0, 4.0, ball(0.4), json!({}), json!({"impact_threshold": 3.0 * unit, "restitution": 0.6}));
    body(
        app,
        "quiet",
        0.5,
        3.0,
        cuboid(0.5, 0.3),
        json!({}),
        json!({"impact_threshold": 0.5 * unit, "impact_signal": true, "signals": false}),
    );
    for i in 0..3 {
        body(app, &format!("stack_{i}"), 20.0, 0.5 + 1.05 * i as f32, cuboid(0.5, 0.5), json!({}), json!({}));
    }
}

/// Every number physics published or stored that can be read from outside is finite: poses,
/// velocities, joint loads, and what `physics.joint` and `physics.body` report. And no joint
/// was solved without its load being read.
fn scan(app: &mut App) -> Vec<String> {
    let mut bad = Vec::new();
    let ents: Vec<Entity> = app.world.entities().collect();
    for e in &ents {
        if let Some(t) = app.world.get::<Transform2D>(*e)
            && !(t.pos[0].is_finite() && t.pos[1].is_finite() && t.rot.is_finite())
        {
            bad.push(format!("{e}: core.Transform2D {:?}", *t));
        }
        if let Some(v) = app.world.get::<Velocity>(*e)
            && !(v.linvel[0].is_finite() && v.linvel[1].is_finite() && v.angvel.is_finite())
        {
            bad.push(format!("{e}: physics.Velocity {:?}", *v));
        }
        let load = app.world.resource::<PhysicsState>().joint_load(*e);
        if let Some(l) = load
            && !(l.force[0].is_finite() && l.force[1].is_finite() && l.torque.is_finite())
        {
            bad.push(format!("{e}: joint load {l:?}"));
        }
        if app.world.has::<gv_physics::Joint>(*e) {
            let info = call(app, "physics.joint", json!({"joint": e}));
            let l = &info["load"];
            if !l.is_null() && !(l["force"][0].is_number() && l["force"][1].is_number() && l["torque"].is_number()) {
                bad.push(format!("{e}: physics.joint load {l}"));
            }
        }
    }
    if !app.world.resource::<PhysicsState>().joint_loads_are_current() {
        bad.push("a joint was solved and its load was not read".into());
    }
    bad.extend(app.world.resource::<ImpactLog>().malformed.iter().cloned());
    bad
}

// ------------------------------------------------------------------------------------ golden

/// State hash of the scripted scene after [`GOLDEN_TICKS`] ticks, with the workshop's settings
/// and with the defaults: components, the physics world with every joint's load, and the log of
/// every impact and impact signal. The same natively and as wasm under node.
const GOLDEN_WORKSHOP: &str = "00d0e962ffd79356";
const GOLDEN_DEFAULTS: &str = "999288fa2880e168";
const GOLDEN_TICKS: u32 = 240;

#[test]
fn golden_scene_with_loads_impacts_and_springs_has_one_hash() {
    let mut got = Vec::new();
    for rig in rigs() {
        let mut app = scripted_app(&rig);
        scene(&mut app, &rig);
        let mut solved_springs = 0;
        for t in 0..GOLDEN_TICKS {
            run(&mut app, 1);
            let bad = scan(&mut app);
            assert!(bad.is_empty(), "{}: tick {t}: {bad:?}", rig.name);
            if t == 20 {
                // Every new thing is in use: welds, a hinge, a rope and a slider carry load,
                // the springs are solved.
                for n in ["weld", "arm_weld", "tip_weld", "hinge", "rope", "slide"] {
                    let l = load(&app, named(&app, n)).unwrap_or_else(|| panic!("{}: {n} has no load", rig.name));
                    assert!(l.solved && (n == "slide" || l.force[0].hypot(l.force[1]) > 0.0), "{}: {n}: {l:?}", rig.name);
                }
                for n in ["hang_spring", "pair_spring", "damper", "suspension"] {
                    let l = load(&app, named(&app, n)).unwrap_or_else(|| panic!("{}: {n} has no load", rig.name));
                    solved_springs += usize::from(l.solved);
                }
            }
        }
        assert!(solved_springs >= 3, "{}: springs solved at tick 20: {solved_springs}", rig.name);
        let log = app.world.resource::<ImpactLog>().clone();
        assert!(
            log.impacts.len() >= 10 && log.signals.len() >= 10,
            "{}: {} impacts, {} signals",
            rig.name,
            log.impacts.len(),
            log.signals.len()
        );
        // A joint whose body the script despawned is out of the physics world: no load.
        assert_eq!(load(&app, named(&app, "tip_weld")), None, "{}", rig.name);
        got.push(app.state_hash_hex());
    }
    assert_eq!(got, [GOLDEN_WORKSHOP, GOLDEN_DEFAULTS], "state hashes of the scripted scene (workshop, defaults)");
}

/// Save, step == restore, step from EVERY tick of the scripted scene, into a fresh app (no
/// solver caches, as in another process): the state hash (it holds the physics world with the
/// joint loads, and the recorded impacts and signals) is the same tick by tick.
#[test]
fn restore_then_step_equals_step_from_every_tick() {
    const TOTAL: usize = 230;
    const AHEAD: usize = 12;
    for rig in rigs() {
        let mut app = scripted_app(&rig);
        scene(&mut app, &rig);
        let mut snaps = Vec::new();
        let mut hashes = Vec::new();
        for t in 0..=TOTAL + AHEAD {
            if t <= TOTAL {
                snaps.push(app.snapshot().expect("snapshot"));
            }
            hashes.push(app.state_hash());
            run(&mut app, 1);
        }
        let mut wrong = Vec::new();
        for (t, snap) in snaps.iter().enumerate() {
            let mut fresh = scripted_app(&rig);
            fresh.restore(snap).expect("restore into a fresh app");
            if fresh.state_hash() != hashes[t] {
                wrong.push(format!("restore at tick {t} does not reproduce the snapshot"));
                continue;
            }
            for i in 1..=AHEAD {
                run(&mut fresh, 1);
                if fresh.state_hash() != hashes[t + i] {
                    wrong.push(format!("saved at tick {t}: diverged {i} ticks later"));
                    break;
                }
            }
        }
        assert!(wrong.is_empty(), "{}: {} of {} saves do not continue exactly: {:?}", rig.name, wrong.len(), snaps.len(), wrong);
    }
}

// ------------------------------------------------------------------------------------ between ticks

/// Edits made between ticks (the engine paused, as an agent or the editor works): the snapshot
/// taken right after the call holds the pending edit, and stepping on from it equals restoring
/// and stepping, also into a fresh app. Nothing waits outside the state. Each edit is tried as
/// it is (pending until the next sync) and followed by a `physics.*` read (which syncs).
#[test]
fn edits_between_ticks_are_in_the_snapshot() {
    type Edit = (&'static str, fn(&mut App, f32));
    let edits: Vec<Edit> = vec![
        ("spring rest length", |app, s| {
            let e = named(app, "hang_spring");
            call(
                app,
                "entity.patch",
                json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/spring/rest_length", "value": 0.7 * s}),
            );
        }),
        ("spring gains to zero", |app, _| {
            let e = named(app, "suspension");
            call(
                app,
                "entity.patch",
                json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/spring/stiffness", "value": 0.0}),
            );
            call(app, "entity.patch", json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/spring/damping", "value": 0.0}));
        }),
        ("weld angle", |app, _| {
            let e = named(app, "arm_weld");
            call(app, "entity.patch", json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/fixed/angle", "value": -0.2}));
        }),
        ("weld becomes a spring", |app, s| {
            let (e, a, b) = (named(app, "tip_weld"), named(app, "arm"), named(app, "tip"));
            let unit = DENSITY * s * s * G;
            let kind = json!({"spring": {"anchor_a": [s, 0.0], "anchor_b": [-s, 0.0], "rest_length": 0.0, "stiffness": 50.0 * unit / s}});
            call(app, "entity.set", json!({"entity": e, "components": {"physics.Joint": {"a": a, "b": b, "kind": kind}}}));
        }),
        ("joint despawned", |app, _| {
            let e = named(app, "arm_weld");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("spring despawned", |app, _| {
            let e = named(app, "suspension");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("jointed body despawned", |app, _| {
            let e = named(app, "arm");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("sprung body despawned", |app, _| {
            let e = named(app, "platform");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("joint turned round", |app, s| {
            let (e, a, b) = (named(app, "weld"), named(app, "post_weld"), named(app, "beam"));
            let kind = json!({"fixed": {"anchor_a": [-s, 0.0]}});
            call(app, "entity.set", json!({"entity": e, "components": {"physics.Joint": {"a": b, "b": a, "kind": kind}}}));
        }),
        ("joint component removed", |app, _| {
            let e = named(app, "pair_spring");
            call(app, "entity.remove", json!({"entity": e, "components": ["physics.Joint"]}));
        }),
        ("threshold under a resting weight", |app, s| {
            let e = named(app, "stack_0");
            let unit = DENSITY * s * s * G;
            call(
                app,
                "entity.patch",
                json!({"entity": e, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 0.2 * unit}),
            );
        }),
        ("threshold taken off", |app, _| {
            let e = named(app, "floor");
            call(app, "entity.patch", json!({"entity": e, "component": "physics.Collider", "pointer": "/impact_threshold", "value": null}));
        }),
        ("impact signal switched", |app, _| {
            for n in ["floor", "left", "right", "quiet"] {
                let e = named(app, n);
                let was = app.world.get::<gv_physics::Collider>(e).expect("collider").impact_signal;
                call(
                    app,
                    "entity.patch",
                    json!({"entity": e, "component": "physics.Collider", "pointer": "/impact_signal", "value": !was}),
                );
            }
        }),
        ("collider with a threshold rebuilt", |app, s| {
            let e = named(app, "quiet");
            call(
                app,
                "entity.patch",
                json!({"entity": e, "component": "physics.Collider", "pointer": "/shape", "value": {"circle": {"radius": 0.4 * s}}}),
            );
        }),
        ("collider with a threshold removed", |app, _| {
            let e = named(app, "left");
            call(app, "entity.remove", json!({"entity": e, "components": ["physics.Collider"]}));
        }),
        ("floor despawned", |app, _| {
            let e = named(app, "floor");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("a blow on a welded beam", |app, s| {
            let e = named(app, "beam");
            let unit = DENSITY * s * s * G;
            call(app, "physics.apply_impulse", json!({"entity": e, "impulse": [0.0, -0.2 * unit]}));
        }),
        ("a body thrown at the floor", |app, s| {
            let e = named(app, "stack_2");
            call(app, "physics.set_velocity", json!({"entity": e, "linvel": [0.0, -40.0 * s], "angvel": 3.0}));
        }),
        ("motor reversed", |app, _| {
            let e = named(app, "hinge");
            call(app, "physics.joint_motor", json!({"joint": e, "target_vel": -3.0}));
        }),
        ("motor removed", |app, _| {
            let e = named(app, "hinge");
            call(app, "physics.joint_motor", json!({"joint": e, "remove": true}));
        }),
        ("substeps changed", |app, _| {
            call(app, "physics.settings", json!({"substeps": 3, "num_solver_iterations": 2}));
        }),
        ("gravity turned", |app, _| {
            call(app, "physics.set_gravity", json!({"gravity": [3.0, -4.0]}));
        }),
        ("teleport onto the floor", |app, s| {
            let e = named(app, "hang");
            call(app, "entity.set", json!({"entity": e, "components": {"core.Transform2D": {"pos": [3.0 * s, 0.2 * s]}}}));
        }),
    ];
    for rig in rigs() {
        // Ticks chosen so that a save falls in the tick of an impact, while joints carry
        // load, while bodies sleep, and right after the script's own edits.
        let mut probe = scripted_app(&rig);
        scene(&mut probe, &rig);
        run(&mut probe, 110);
        let hit = impacts(&probe).iter().map(|i| i.tick).filter(|t| *t > 3 && *t < 100).nth(1).expect("an impact");
        for at in [1, 2, hit - 1, hit, hit + 1, 30, 31, 45, 46, 60, 61, 75, 76, 90, 91, 105, 106, 140, 215] {
            for (what, edit) in &edits {
                for read in [false, true] {
                    let mut app = scripted_app(&rig);
                    scene(&mut app, &rig);
                    run(&mut app, at);
                    let present = |app: &App| {
                        [
                            "hang_spring",
                            "suspension",
                            "arm_weld",
                            "tip_weld",
                            "arm",
                            "tip",
                            "platform",
                            "weld",
                            "beam",
                            "pair_spring",
                            "hinge",
                            "post_hinge",
                            "swing",
                        ]
                        .iter()
                        .all(|n| !app.world.find_by_name(n).is_empty())
                    };
                    if !present(&app) {
                        continue;
                    }
                    edit(&mut app, rig.s);
                    if read {
                        call(&mut app, "physics.stats", json!({}));
                        let j = named(&app, "hinge");
                        call(&mut app, "physics.joint", json!({"joint": j}));
                    }
                    // Nothing is queued outside a tick.
                    assert!(app.events::<Impact>().is_empty(), "{}: {what} at tick {at}: an impact queued between ticks", rig.name);
                    assert!(app.events::<Signal>().is_empty(), "{}: {what} at tick {at}: a signal queued between ticks", rig.name);
                    let snap = app.snapshot().expect("snapshot");
                    let at_snap = app.state_hash();
                    let mut straight = Vec::new();
                    for _ in 0..10 {
                        run(&mut app, 1);
                        straight.push(app.state_hash());
                        let bad = scan(&mut app);
                        assert!(bad.is_empty(), "{}: {what} at tick {at}: {bad:?}", rig.name);
                    }
                    let bytes = app.snapshot().expect("snapshot");
                    app.restore(&snap).expect("restore");
                    assert_eq!(app.state_hash(), at_snap, "{}: {what} at tick {at} (read {read}): restore", rig.name);
                    for (i, h) in straight.iter().enumerate() {
                        run(&mut app, 1);
                        assert_eq!(
                            app.state_hash(),
                            *h,
                            "{}: {what} at tick {at} (read {read}): diverged {} ticks after the restore",
                            rig.name,
                            i + 1
                        );
                    }
                    assert_eq!(app.snapshot().expect("snapshot"), bytes, "{}: {what} at tick {at}: not byte-exact", rig.name);
                    let mut fresh = scripted_app(&rig);
                    fresh.restore(&snap).expect("restore into a fresh app");
                    for (i, h) in straight.iter().enumerate() {
                        run(&mut fresh, 1);
                        assert_eq!(
                            fresh.state_hash(),
                            *h,
                            "{}: {what} at tick {at} (read {read}): fresh app diverged {} ticks after the restore",
                            rig.name,
                            i + 1
                        );
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------------ a sync without a step

/// The full JSON image of the world (`physics.World` with its payload).
fn full_image(app: &mut App) -> Value {
    call(app, "snapshot.export", json!({"format": "json", "full": true}))
}

/// `physics.World` of the full JSON export: its envelope format.
fn world_format(app: &mut App) -> Value {
    full_image(app)["resources"]["physics.World"]["format"].clone()
}

/// A sync that no step follows (a game system that syncs after the tick's step, a mutating
/// call between ticks) removes, inserts and rewires rapier joints, and rapier tells its island
/// manager of that only in its next step, from a queue its own bytes leave out. The snapshot
/// taken then holds the queue (format 6): stepping on equals restoring and stepping, into the
/// same app and into a fresh one, tick by tick. Before, the restored world kept the island
/// link of a joint that was gone and missed the link of a new one: its hash differed at the
/// first tick, and rapier's island check panicked hundreds of ticks later.
#[test]
fn a_sync_that_no_step_follows_leaves_nothing_outside_the_snapshot() {
    type Edit = (&'static str, fn(&mut App, f32));
    let edits: Vec<Edit> = vec![
        ("joint despawned", |app, _| {
            let e = named(app, "tip_weld");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("jointed body despawned", |app, _| {
            let e = named(app, "arm");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("body between two joints despawned", |app, _| {
            let e = named(app, "platform");
            call(app, "entity.despawn", json!({"entity": e}));
        }),
        ("joint component removed", |app, _| {
            let e = named(app, "pair_spring");
            call(app, "entity.remove", json!({"entity": e, "components": ["physics.Joint"]}));
        }),
        ("a joint between two old bodies", |app, s| {
            let (a, b) = (named(app, "stack_0"), named(app, "stack_1"));
            let kind = json!({"fixed": {"anchor_a": [0.0, 0.5 * s], "anchor_b": [0.0, -0.55 * s]}});
            spawn(app, "glue", json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}));
        }),
        ("a joint from a sleeping body to an awake one", |app, s| {
            let (a, b) = (named(app, "beam"), named(app, "tip"));
            spawn(app, "tie", json!({"physics.Joint": {"a": a, "b": b, "kind": {"rope": {"length": 6.0 * s}}}}));
        }),
        ("joint turned round", |app, s| {
            let (e, a, b) = (named(app, "tip_weld"), named(app, "arm"), named(app, "tip"));
            let kind = json!({"fixed": {"anchor_a": [-s, 0.0], "anchor_b": [s, 0.0]}});
            call(app, "entity.set", json!({"entity": e, "components": {"physics.Joint": {"a": b, "b": a, "kind": kind}}}));
        }),
        ("joint moved to another body", |app, s| {
            let (e, a, b) = (named(app, "tip_weld"), named(app, "arm"), named(app, "stack_2"));
            let kind = json!({"rope": {"anchor_a": [s, 0.0], "length": 40.0 * s}});
            call(app, "entity.set", json!({"entity": e, "components": {"physics.Joint": {"a": a, "b": b, "kind": kind}}}));
        }),
        ("joint edited in place", |app, _| {
            let e = named(app, "arm_weld");
            call(app, "entity.patch", json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/fixed/angle", "value": -0.2}));
        }),
        ("a joint made and removed", |app, s| {
            let (a, b) = (named(app, "stack_0"), named(app, "stack_1"));
            let kind = json!({"fixed": {"anchor_a": [0.0, 0.5 * s], "anchor_b": [0.0, -0.55 * s]}});
            let glue = spawn(app, "glue", json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}));
            gv_physics::sync_world(&mut app.world);
            call(app, "entity.despawn", json!({"entity": glue}));
        }),
    ];
    const AHEAD: usize = 40;
    for rig in rigs() {
        for at in [2, 31, 76, 140, 215] {
            for (what, edit) in &edits {
                let mut app = rig_app(&rig);
                scene(&mut app, &rig);
                run(&mut app, at);
                let here = format!("{}: {what} at tick {at}", rig.name);
                assert_eq!(world_format(&mut app), json!(gv_physics::STATE_FORMAT), "{here}: nothing is pending after a tick");
                assert!(!app.world.resource::<PhysicsState>().has_pending_island_edits(), "{here}");
                edit(&mut app, rig.s);
                gv_physics::sync_world(&mut app.world);
                assert!(app.world.resource::<PhysicsState>().has_pending_island_edits(), "{here}: the sync changed a joint");
                assert_eq!(world_format(&mut app), json!(gv_physics::STATE_FORMAT_EDITS), "{here}");
                let snap = app.snapshot().expect("snapshot");
                let at_snap = app.state_hash();
                let mut straight = Vec::new();
                for i in 0..AHEAD {
                    run(&mut app, 1);
                    straight.push(app.state_hash());
                    if i == 0 {
                        assert_eq!(world_format(&mut app), json!(gv_physics::STATE_FORMAT), "{here}: the step took the edits");
                    }
                }
                let bytes = app.snapshot().expect("snapshot");
                app.restore(&snap).expect("restore");
                assert_eq!(app.state_hash(), at_snap, "{here}: restore");
                assert!(app.world.resource::<PhysicsState>().has_pending_island_edits(), "{here}: the restored world holds the edits");
                for (i, h) in straight.iter().enumerate() {
                    run(&mut app, 1);
                    assert_eq!(app.state_hash(), *h, "{here}: diverged {} ticks after the restore", i + 1);
                }
                assert_eq!(app.snapshot().expect("snapshot"), bytes, "{here}: not byte-exact");
                // Into another app, and through the JSON image.
                let mut fresh = rig_app(&rig);
                fresh.restore(&snap).expect("restore into a fresh app");
                let image = full_image(&mut fresh);
                let mut third = rig_app(&rig);
                call(&mut third, "snapshot.import", json!({"format": "json", "data": image}));
                assert_eq!(third.state_hash(), at_snap, "{here}: the JSON image");
                for (i, h) in straight.iter().enumerate() {
                    run(&mut fresh, 1);
                    assert_eq!(fresh.state_hash(), *h, "{here}: a fresh app diverged {} ticks after the restore", i + 1);
                    run(&mut third, 1);
                    assert_eq!(third.state_hash(), *h, "{here}: the imported image diverged {} ticks after the import", i + 1);
                }
            }
        }
    }
}

/// A body that carried two others on joints is despawned, the world is synced and saved with
/// no step in between, and the restored world steps on for as long as the one that went on.
/// (rapier checks its islands in every step of a debug build: the restored world used to fail
/// that check a few hundred ticks later, when the bodies the dead joints had linked fell
/// asleep apart.)
#[test]
fn a_world_restored_after_a_sync_that_removed_joints_steps_on() {
    for rig in rigs() {
        let s = rig.s;
        let mut app = rig_app(&rig);
        let at = |x: f32, y: f32| json!({"pos": [x * s, y * s]});
        spawn(
            &mut app,
            "floor",
            json!({"core.Transform2D": at(0.0, -0.5), "physics.Collider": {"shape": {"cuboid": {"half_extents": [40.0 * s, 0.5 * s]}}}}),
        );
        let body = |app: &mut App, name: &str, x: f32, y: f32, shape: Value| {
            let col = json!({"shape": shape, "density": DENSITY});
            spawn(
                app,
                name,
                json!({"core.Transform2D": at(x, y), "physics.RigidBody": {}, "physics.Velocity": {}, "physics.Collider": col}),
            )
        };
        let chassis = body(&mut app, "chassis", 0.0, 0.5, json!({"cuboid": {"half_extents": [2.0 * s, 0.1 * s]}}));
        let mut wheels = Vec::new();
        for (i, x) in [-2.0f32, 2.0].into_iter().enumerate() {
            let wheel = body(&mut app, &format!("wheel_{i}"), x, 0.5, json!({"circle": {"radius": 0.5 * s}}));
            let kind = json!({"revolute": {"anchor_a": [x * s, 0.0]}});
            spawn(&mut app, &format!("axle_{i}"), json!({"physics.Joint": {"a": chassis, "b": wheel, "kind": kind}}));
            wheels.push(wheel);
        }
        run(&mut app, 120);
        call(&mut app, "entity.despawn", json!({"entity": chassis}));
        gv_physics::sync_world(&mut app.world);
        let snap = app.snapshot().expect("snapshot");
        run(&mut app, 1500);
        let went_on = app.state_hash();
        app.restore(&snap).expect("restore");
        let done = app.step(1500);
        assert!(
            app.last_panic.is_none() && done == 1500,
            "{}: the restored world stopped after {done} ticks: {:?}",
            rig.name,
            app.last_panic
        );
        assert_eq!(app.state_hash(), went_on, "{}: 1500 ticks after the restore", rig.name);
        assert!(wheels.iter().all(|w| app.world.is_alive(*w)));
    }
}

/// A world is written as format 5 while rapier keeps nothing for its next step and as format 6
/// (the same payload, then the island edits) while it does: one state, one encoding. A payload
/// under the other label is refused as corrupt and nothing is touched.
#[test]
fn the_pending_island_edits_have_one_encoding() {
    assert_eq!((gv_physics::STATE_FORMAT, gv_physics::STATE_FORMAT_EDITS), (5, 6));
    let rig = defaults();
    let mut app = scripted_app(&rig);
    scene(&mut app, &rig);
    run(&mut app, 31);
    let at_rest = full_image(&mut app);
    let e = named(&app, "tip_weld");
    call(&mut app, "entity.despawn", json!({"entity": e}));
    gv_physics::sync_world(&mut app.world);
    let pending = full_image(&mut app);
    let world = |image: &Value| image["resources"]["physics.World"].clone();
    assert_eq!((&world(&at_rest)["format"], &world(&pending)["format"]), (&json!(5), &json!(6)));
    let payload = |image: &Value| unbase64(world(image)["postcard_base64"].as_str().expect("payload"));
    let with = |image: &Value, label: u32, bytes: &[u8]| {
        use base64::Engine as _;
        let mut forged = image.clone();
        forged["resources"]["physics.World"]["format"] = json!(label);
        forged["resources"]["physics.World"]["postcard_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
        forged["resources"]["physics.World"]["bytes"] = json!(bytes.len());
        forged
    };
    let (rest, held) = (payload(&at_rest), payload(&pending));
    // No edits written (three empty postcard fields): that world is format 5.
    let no_edits = [rest.clone(), vec![0, 0, 0]].concat();
    for (what, forged, why) in [
        ("a world at rest labelled 6", with(&at_rest, 6, &rest), "pending island edits"),
        ("format 6 with no edits", with(&at_rest, 6, &no_edits), "without pending island edits"),
        ("a world with edits labelled 5", with(&pending, 5, &held), "bytes left after it"),
        ("edits cut short", with(&pending, 6, &held[..held.len() - 1]), "pending island edits"),
        ("bytes after the edits", with(&pending, 6, &[held.clone(), vec![0]].concat()), "bytes left after it"),
    ] {
        let mut other = app_b();
        let before = other.state_hash();
        let e = other.call("snapshot.import", json!({"format": "json", "data": forged})).expect_err(what);
        assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
        assert!(e.message.contains("physics.World") && e.message.contains("corrupt") && e.message.contains(why), "{what}: {e}");
        assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: {e}");
        assert_eq!(other.state_hash(), before, "{what}: a refused image changes nothing");
    }
    // The images as they were written are taken, and are the states they were taken from.
    for image in [&at_rest, &pending] {
        let mut other = scripted_app(&rig);
        call(&mut other, "snapshot.import", json!({"format": "json", "data": image}));
        assert_eq!(&full_image(&mut other), image);
    }
}

// ------------------------------------------------------------------------------------ joint load lifecycle

fn load(app: &App, joint: Entity) -> Option<JointLoad> {
    app.world.resource::<PhysicsState>().joint_load(joint)
}

/// A beam welded by its left end to a fixed post; returns (post, beam, weld, weight, moment).
fn welded_beam(app: &mut App, rig: &Rig) -> (Entity, Entity, Entity, f32, f32) {
    let s = rig.s;
    let post = spawn(app, "post", json!({"core.Transform2D": {"pos": [3.0, 2.0]}, "physics.RigidBody": {"kind": "fixed"}}));
    let beam = spawn(
        app,
        "beam",
        json!({"core.Transform2D": {"pos": [3.0 + s, 2.0]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [s, 0.1 * s]}}, "density": DENSITY, "mask": 0}}),
    );
    let weld = spawn(app, "weld", json!({"physics.Joint": {"a": post, "b": beam, "kind": {"fixed": {"anchor_b": [-s, 0.0]}}}}));
    let m = DENSITY * 2.0 * s * 0.2 * s;
    (post, beam, weld, m * G, m * G * s)
}

fn info_load(info: &Value) -> Option<([f32; 2], f32, bool)> {
    let l = &info["load"];
    if l.is_null() {
        return None;
    }
    let f = |v: &Value| v.as_f64().expect("a number") as f32;
    Some(([f(&l["force"][0]), f(&l["force"][1])], f(&l["torque"]), l["solved"].as_bool().expect("solved")))
}

fn near(got: f32, want: f32, rel: f32) -> bool {
    (got - want).abs() <= rel * want.abs().max(1e-6)
}

/// The load of a joint that is new, replaced, turned round, without its body, and despawned.
#[test]
fn the_load_follows_the_life_of_its_joint() {
    for rig in rigs() {
        let mut app = rig_app(&rig);
        let (post, beam, weld, w, moment) = welded_beam(&mut app, &rig);
        // Not in the physics world yet.
        assert_eq!(load(&app, weld), None, "{}", rig.name);
        assert!(call(&mut app, "physics.joint", json!({"joint": weld}))["load"].is_null());
        // After its first tick: solved. (The first ticks of a weld hold a correction too.)
        run(&mut app, 1);
        assert!(load(&app, weld).expect("load").solved, "{}", rig.name);
        run(&mut app, 59);
        let l = load(&app, weld).expect("load");
        assert!(
            l.solved && l.force[0].abs() < 1e-3 * w && near(l.force[1], w, 0.01) && near(l.torque, moment, 0.02),
            "{}: {l:?}, weight {w} moment {moment}",
            rig.name
        );
        let info = call(&mut app, "physics.joint", json!({"joint": weld}));
        assert_eq!(info_load(&info), Some((l.force, l.torque, true)), "physics.joint shows the same load: {info}");

        // Turned round: a new rapier joint. After its first tick the force is the one on the post.
        call(
            &mut app,
            "entity.set",
            json!({"entity": weld, "components": {"physics.Joint": {"a": beam, "b": post, "kind": {"fixed": {"anchor_a": [-rig.s, 0.0]}}}}}),
        );
        run(&mut app, 1);
        let l = load(&app, weld).expect("load");
        assert!(l.solved && near(l.force[1], -w, 0.01) && near(l.torque, -moment, 0.02), "{}: turned round: {l:?}", rig.name);

        // Replaced by another kind in place: a hinge carries no torque, and its beam swings down.
        call(
            &mut app,
            "entity.set",
            json!({"entity": weld, "components": {"physics.Joint": {"a": beam, "b": post, "kind": {"revolute": {"anchor_a": [-rig.s, 0.0]}}}}}),
        );
        run(&mut app, 1);
        let l = load(&app, weld).expect("load");
        assert!(l.solved && l.torque.abs() < 1e-4 * moment && l.force[1] < 0.0 && l.force[1] > -w, "{}: weld -> hinge: {l:?}", rig.name);

        // Replaced by a spring between the same bodies: solved, and a spring carries no torque.
        let k = 100.0 * w / rig.s;
        call(
            &mut app,
            "entity.set",
            json!({"entity": weld, "components": {"physics.Joint": {"a": beam, "b": post, "kind": {"spring": {"anchor_a": [-rig.s, 0.0], "rest_length": 0.0, "stiffness": k}}}}}),
        );
        run(&mut app, 1);
        let l = load(&app, weld).expect("load");
        assert!(l.solved && l.torque.abs() < 1e-4 * moment, "{}: hinge -> spring: {l:?}", rig.name);

        // The joint component removed and put back: a new joint reads zero, unsolved, until its first step.
        let spec = app.world.get_json(weld, "physics.Joint").expect("joint");
        call(&mut app, "entity.remove", json!({"entity": weld, "components": ["physics.Joint"]}));
        run(&mut app, 1);
        assert_eq!(load(&app, weld), None, "{}: no component, no load", rig.name);
        call(&mut app, "entity.set", json!({"entity": weld, "components": {"physics.Joint": spec}}));
        call(&mut app, "physics.settings", json!({}));
        run(&mut app, 1);
        assert!(load(&app, weld).is_some(), "{}", rig.name);

        // Its body despawned: out of the physics world from the next sync, with the reason.
        call(&mut app, "entity.despawn", json!({"entity": beam}));
        run(&mut app, 1);
        assert_eq!(load(&app, weld), None, "{}: body despawned", rig.name);
        let info = call(&mut app, "physics.joint", json!({"joint": weld}));
        assert!(
            info["load"].is_null()
                && info["active"] == json!(false)
                && info["error"].as_str().is_some_and(|e| e.contains("no physics body")),
            "{info}"
        );
        let snap = app.snapshot().expect("snapshot");
        let mut fresh = rig_app(&rig);
        fresh.restore(&snap).expect("restore");
        assert_eq!(fresh.state_hash(), app.state_hash());
        assert_eq!(load(&fresh, weld), None);

        // A new body under the same joint: loaded again.
        let beam = spawn(
            &mut app,
            "beam2",
            json!({"core.Transform2D": {"pos": [3.0 + rig.s, 2.0]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [rig.s, 0.1 * rig.s]}}, "density": DENSITY, "mask": 0}}),
        );
        call(
            &mut app,
            "entity.set",
            json!({"entity": weld, "components": {"physics.Joint": {"a": post, "b": beam, "kind": {"fixed": {"anchor_b": [-rig.s, 0.0]}}}}}),
        );
        run(&mut app, 60);
        let l = load(&app, weld).expect("load");
        assert!(l.solved && near(l.force[1], w, 0.01) && near(l.torque, moment, 0.02), "{}: new body: {l:?}", rig.name);

        // The joint despawned: gone at once for the API, and from the state at the next sync.
        call(&mut app, "entity.despawn", json!({"entity": weld}));
        let e = app.call("physics.joint", json!({"joint": weld})).expect_err("a despawned joint");
        assert!(e.code == codes::NOT_FOUND && e.data.get("hint").is_some(), "{e}");
        run(&mut app, 1);
        assert_eq!(load(&app, weld), None, "{}: joint despawned", rig.name);
        let bad = scan(&mut app);
        assert!(bad.is_empty(), "{bad:?}");
    }
}

/// A joint whose body rapier disabled (its state became non-finite) is not solved: the load keeps
/// its last finite value with `solved: false`, snapshots carry that, and it is measured again
/// when the body is put back. A blow that stays finite is read in full.
#[test]
fn the_load_of_a_disabled_joint_stays_finite() {
    let rig = workshop();
    let mut app = rig_app(&rig);
    let (_post, beam, weld, w, moment) = welded_beam(&mut app, &rig);
    run(&mut app, 30);
    let before = load(&app, weld).expect("load");
    assert!(before.solved && near(before.force[1], w, 0.01), "{before:?}");
    // A blow that stays finite: read in full with the workshop's single iteration, then gone.
    call(&mut app, "physics.apply_impulse", json!({"entity": beam, "impulse": [1e10, -1e10]}));
    run(&mut app, 1);
    let l = load(&app, weld).expect("load");
    assert!(l.solved && near(l.force[0], -1e10 * 60.0, 0.01) && near(l.force[1], 1e10 * 60.0, 0.01), "{l:?}");
    run(&mut app, 1);
    assert_eq!(load(&app, weld), Some(before), "the weld held");
    // Disabled: a velocity that is not a number. No API call lets one through (an impulse that
    // would overflow the beam's velocity is refused), so it is written from Rust.
    let e = app.call("physics.apply_impulse", json!({"entity": beam, "impulse": [3e38, -3e38]})).expect_err("0.29 kg: 1e39 m/s");
    assert!(e.code == codes::INVALID_PARAMS && e.data.get("hint").is_some(), "{e}");
    assert_eq!(load(&app, weld), Some(before), "a refused impulse changes nothing");
    app.world.insert(beam, Velocity { linvel: [f32::INFINITY, f32::NEG_INFINITY], angvel: 0.0 });
    let mut disabled = false;
    for _ in 0..4 {
        run(&mut app, 1);
        disabled |= call(&mut app, "physics.body", json!({"entity": beam}))["quarantined"] == json!(true);
        let l = load(&app, weld).expect("the joint stays in the physics world");
        assert!(l.force[0].is_finite() && l.force[1].is_finite() && l.torque.is_finite(), "{l:?}");
    }
    assert!(disabled, "the beam was not disabled: {}", call(&mut app, "physics.body", json!({"entity": beam})));
    let l = load(&app, weld).expect("load");
    assert!(!l.solved, "a disabled joint is not solved: {l:?}");
    let info = call(&mut app, "physics.joint", json!({"joint": weld}));
    assert_eq!(info_load(&info), Some((l.force, l.torque, false)), "{info}");
    let snap = app.snapshot().expect("snapshot");
    let mut fresh = rig_app(&rig);
    fresh.restore(&snap).expect("restore");
    assert_eq!(load(&fresh, weld), Some(l));
    run(&mut app, 5);
    run(&mut fresh, 5);
    assert_eq!(app.state_hash(), fresh.state_hash());
    // Put back: measured again.
    for a in [&mut app, &mut fresh] {
        call(
            a,
            "entity.set",
            json!({"entity": beam, "components": {"core.Transform2D": {"pos": [3.0 + rig.s, 2.0], "rot": 0.01}, "physics.Velocity": {}}}),
        );
        run(a, 60);
    }
    assert_eq!(app.state_hash(), fresh.state_hash());
    let l = load(&app, weld).expect("load");
    assert!(l.solved && near(l.force[1], w, 0.01) && near(l.torque, moment, 0.03), "{l:?} weight {w} moment {moment}");
    let bad = scan(&mut app);
    assert!(bad.is_empty(), "{bad:?}");
}

// ------------------------------------------------------------------------------------ the state format

/// Snapshots written by the code before joint loads (commit b16f063, `STATE_FORMAT` 4, the
/// crates.io rapier 0.36.1), after 20 ticks. Scene A: a floor, a ball lying on it, a beam
/// welded to a post and a bob on a rope (binary, and `snapshot.export {full: true}` JSON).
/// Scene B: a drifting body and a fixed one without colliders or joints (binary).
const FORMAT_4_A_BIN: &str = "\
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\
AAABAAD/////D/////8P/////w8AAAAABQABBgABBwAAAAEFBQAEAQAAAQAAIEEAAAA/AAAAgD8AAQAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAA\
AL8AAAA/AAAAAAAADwH/////DwD/////D/////8PAAABAAAAAAAAAAAAAAABAAAAAAAAPwAAAIA/AAEBAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAD6\
9v8+AAAAPwAAAAAAAA8B/////w8A/////w//////DwAAAQAAAAAAAAAAAAABAQAAAQAAgD/NzMw9AAAAgD8AAQMAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA\
AACAQAAAAEAAAAA/AAAAAAAADwEAAP////8P/////w8AAAEAAAAAAAAAAAAAAwEAAADNzEw+AAAAgD8AAQQAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAABA\
QAAAAD8AAAA/AAAAAAAADwEAAP////8P/////w8AAAEAAAAAAAAAAAAABQAABAAABf////8P/////w//////D/////8PAAAAAQACBAEAAAEAAQABAwAAAAEC\
AgMCAAH/////DwMA/////w8ABAD/////DwECAgADAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAgL8AAAAABwAAAP//f////39/AAAAAP//f////39/AAAA\
AP//f////39/AAAAAAAAAAAAAAAAAAAAAAAAAAD//39/AAAAAAAAAAAAAAAAAAAAAAAAAAAA//9/fwAAAAAAAAAAAAAAAAAAAAAAAAAAAP//f38AAAAAAAAk\
dEkAAIA/AAAEAAAAAHDwhbwAAAAAAAAAAHDwhTwAAAAAPAAAf/////8P/////w8B/////w8AAQIABAAAAIA/AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAA\
AAABAAMAAAAAAADAPx9QqDv//3////9/fwAAAAD//3////9/fwAAAAAAAAAAAAAAAAAAAAAAAAAA//9/fwAAAAAAAAAAAAAAAAAAAAAAAAAAAP//f38AAAAA\
AAAAAAAAAAAAAAAAAAAAAAD//39/AAAAAAAAJHRJAACAPwAABgAAAAAAAAAAAAAAAAAAAAAfUKg7AAAAABQBAH8A/////w//////D/////8PAAIAAAQAAQEA\
AQIAAQMAAAABAAAAAAAAAAAEAAEBAAECAAEDAAAAAQAABQAAAAEAAAABAQAAIEEAAAA/AAAAAAAAAAAAAAAAAACAPwAAAD8AAAAAAAH/////DwEBAAAAAAAA\
AAC/AAAAAAAAAAAAAAEBAAEBAAEAAAAAAAAAAAAAAIA/AAAAAAABAAEAAAAAPwAAAAAAAAAAAAAAAAAAgD8AAAA/AAAAAAAB/////w8BAQAAAAAA+vb/PgAA\
AAAAAAAAAQAAAAAAAAAAAAAAAAACAgAAAQEAAAAAAAAAAAAAgD8AAAAAAAEAAAAAAABAQAAAAEAAAAAAAAAAAAAAAwMAAQIAAQAAAAAAAAAAAAAAgD8AAAAA\
AAAAAQEAAIA/zczMPQAAAAAAAAAAAAAAAAAAgD8AAAA/AAAAAAABAAEBAAAAgEAAAABAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAUEAAEDAAEAAAAAAAAAAAAA\
AIA/AAAAAAAAAAEAzcxMPgAAAAAAAAAAAAAAAAAAgD8AAAA/AAAAAAABAAEBAAAAQEAAAAA/AAAAAAAAAAABAAAAAIARrS0AAAAAAAIEAQAAAgMCAAAAAAAA\
AAAAAIC/AAAAAAAAAAAAAQIAAwAABgEBAAIFAwAAAAAAAAAAAAAAAAAAAAAAAMA/AAECAAQAAAAU";
const FORMAT_4_B_BIN: &str = "\
AhQCAAACAQEABQljb3JlLk5hbWUB/re03fn8q5JSEgIAB2RyaWZ0ZXIBBmFuY2hvchBjb3JlLlRyYW5zZm9ybTJEAbPY54jSu8CErwEbAgBAVZU/UFUFQGqq\
qj4BAACAvwAAAAAAAAAAEXBoeXNpY3MuTWFzc1Byb3BzAbz5vrO+mPO23QENAQAAAABAAAEAAIA/ABFwaHlzaWNzLlJpZ2lkQm9keQHQj87onNfcrxIrAgAA\
AAAAAAAAAAAAAAAAAAAAAAABAAEBAAAAAAAAAAAAAIA/AAAAAAABABBwaHlzaWNzLlZlbG9jaXR5Aba40aWfx9Sq0wEOAQAAAAA/AACAPgAAgD8ECGNvcmUu\
Um5nAfDYiYybk+K71AET686glorxz7jfAavw0/Sv7ry3PAljb3JlLlRpbWUBub2X5r6wkKrxAQSJiIg8EHBoeXNpY3MuU2V0dGluZ3MBkLTas6Tet/hfDwAA\
gD8EAQEBAAEBAADwQQ1waHlzaWNzLldvcmxkAYzv2N+gsoWC5wHbBwQGMC4zNi4xAAAAgMP1HMHJBwAAAIDD9RzBiYiIPD/DLjkAAPBBAAAgQQAAcEIAACBB\
AACAPwAAgD8BAAEBAQEBAQEAAAAAAAA/AQEBAQAAgD8CAAAAAAAAAQAD8AEK16M8AABAPwQAAIBACtejOwAAQEAK16M8AADIQwQBAQEBAc3MTD0AAAIBAQEB\
AAABAAABAQEBAAAAAAAAAAAAAAAAFAEAAAAAAAAAAAAAAAAAFAAAAAAAAAAAAIIBAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\
AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAEC\
AAAAAAEEAQAAAAAAvuhxP9SFpz5AVZU/UFUFQL7ocT/Uhac+QFWVP1BVBUAAAAAAAAAAAAAAAD8AAIA+AACAPwAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\
AABAVZU/UFUFQAAAAD8AAAA/AACAPwAAAAAAAAAAAAAAPwAAgD8AAQAAAAAAAAAAAAAAAD8AAIA/AAAAAP/+/z7//n8+kf9/P///f38AAAAAAAAAAM3MTD0A\
AAA/AAAAPwAAAAAAgEVzP7Bvnz4wRJQ/DBEFQAAAAAEAAP////8P/////w//////DwAAAAAAAQD/////D/////8P/////w//////DwAAgD8AAAAAAACAvwAA\
AAAAAIA/AAAAAAAAgL8AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAAAAAACAvwAAAAAAAAAAAAAAAAAAAAAAAAAA\
AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA//9/fwAAAAAAAAAAzcxMPQAAAD8AAAA/AAAAAAAAAIA/AAAAAAAAAAAAAAAAAAEAAQAA/////w//////\
D/////8PAAAAAAEAAQMAAAABAgIABAABAQABAgABAwAAAAEAAAAAAAQAAQEAAQIAAQMAAAABAAAAAAAABAABAQABAgABAwAAAAEAAAAAAAAAAAQAAQEAAQIA\
AQMAAAABAAACAAAAAAEAAAAAAAAAAAAAAAAAAAAAAAABAAAAAQAAAEAAAQAAgD8AQFWVP1BVBUBqqqo+aqqqPgEAAAA/AACAPgAAgD8AAQEAAAEBAAAAAAAA\
AAAAAIA/AAAAAAABAAAAAAAAgL8AAAAAAAAAAAAAAAAAAAAAFA==";
const FORMAT_4_A_JSON: &str = r#"{"alloc":{"alive":[true,true,true,true,true,true,true],"free":[],"generations":[0,0,0,0,0,0,0]},"components":{"core.Name":[["0v0","floor"],["1v0","ball"],["2v0","post"],["3v0","beam"],["4v0","weld"],["5v0","bob"],["6v0","rope"]],"core.Transform2D":[["0v0",{"pos":[0.0,-0.5],"rot":0.0}],["1v0",{"pos":[0.0,0.4999311566352844],"rot":0.0}],["2v0",{"pos":[3.0,2.0],"rot":0.0}],["3v0",{"pos":[4.0,2.0],"rot":0.0}],["5v0",{"pos":[3.0,0.5],"rot":0.0}]],"physics.Collider":[["0v0",{"density":1.0,"friction":0.5,"layer":1,"mask":4294967295,"offset":[0.0,0.0],"restitution":0.0,"rotation":0.0,"sensor":false,"shape":{"cuboid":{"half_extents":[10.0,0.5]}},"signals":true}],["1v0",{"density":1.0,"friction":0.5,"layer":1,"mask":4294967295,"offset":[0.0,0.0],"restitution":0.0,"rotation":0.0,"sensor":false,"shape":{"circle":{"radius":0.5}},"signals":true}],["3v0",{"density":1.0,"friction":0.5,"layer":1,"mask":0,"offset":[0.0,0.0],"restitution":0.0,"rotation":0.0,"sensor":false,"shape":{"cuboid":{"half_extents":[1.0,0.10000000149011612]}},"signals":true}],["5v0",{"density":1.0,"friction":0.5,"layer":1,"mask":0,"offset":[0.0,0.0],"restitution":0.0,"rotation":0.0,"sensor":false,"shape":{"circle":{"radius":0.20000000298023224}},"signals":true}]],"physics.Joint":[["4v0",{"a":"2v0","b":"3v0","contacts_enabled":false,"kind":{"fixed":{"anchor_a":[0.0,0.0],"anchor_b":[-1.0,0.0],"angle":0.0}}}],["6v0",{"a":"2v0","b":"5v0","contacts_enabled":false,"kind":{"rope":{"anchor_a":[0.0,0.0],"anchor_b":[0.0,0.0],"length":1.5}}}]],"physics.RigidBody":[["1v0",{"angular_damping":0.0,"can_sleep":true,"ccd":false,"gravity_scale":1.0,"kind":"dynamic","linear_damping":0.0,"lock_rotation":false,"soft_ccd":0.0}],["2v0",{"angular_damping":0.0,"can_sleep":true,"ccd":false,"gravity_scale":1.0,"kind":"fixed","linear_damping":0.0,"lock_rotation":false,"soft_ccd":0.0}],["3v0",{"angular_damping":0.0,"can_sleep":false,"ccd":false,"gravity_scale":1.0,"kind":"dynamic","linear_damping":0.0,"lock_rotation":false,"soft_ccd":0.0}],["5v0",{"angular_damping":0.0,"can_sleep":false,"ccd":false,"gravity_scale":1.0,"kind":"dynamic","linear_damping":0.0,"lock_rotation":false,"soft_ccd":0.0}]],"physics.Velocity":[["1v0",{"angvel":0.0,"linvel":[0.0,0.0]}],["3v0",{"angvel":0.0,"linvel":[0.0,0.0]}],["5v0",{"angvel":0.0,"linvel":[0.0,1.967559448701195e-11]}]]},"format":2,"resources":{"core.Rng":{"inc":4354685564936845355,"state":16100719998905362283},"core.Time":{"dt":0.01666666753590107},"physics.Settings":{"contact_frequency":30.0,"contact_recycling":true,"length_unit":1.0,"max_ccd_substeps":1,"num_internal_pgs_iterations":1,"num_internal_stabilization_iterations":1,"num_solver_iterations":4,"substeps":1,"warmstart_joints":false},"physics.World":{"bytes":3331,"format":4,"gravity":[-0.0,-9.8100004196167],"postcard_base64":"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AAAAAAAAAEBAAAAAP92l/kDdpf5AlPHGQwAAAAAAAAAA3aX+QJTxxkMAAQAAAAAAAAAAAAAAAAAAAAAAzcxMPgAAAAAAAAAAAAAAAM3MTD4AAAAAAAAAAQMAAACAvwAAgL8AAAA/AAAAAAAAAIA/AAAAAAAAQEAAAAA/AAAAAQAA/////w//////D/////8PAAAAAAUAAQYAAQcAAAABBQUABAEAAAEAACBBAAAAPwAAAIA/AAEAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAAC/AAAAPwAAAAAAAA8B/////w8A/////w//////DwAAAQAAAAAAAAAAAAAAAQAAAAAAAD8AAACAPwABAQAAAIA/AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAA+vb/PgAAAD8AAAAAAAAPAf////8PAP////8P/////w8AAAEAAAAAAAAAAAAAAQEAAAEAAIA/zczMPQAAAIA/AAEDAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAgEAAAABAAAAAPwAAAAAAAA8BAAD/////D/////8PAAABAAAAAAAAAAAAAAMBAAAAzcxMPgAAAIA/AAEEAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAQEAAAAA/AAAAPwAAAAAAAA8BAAD/////D/////8PAAABAAAAAAAAAAAAAAUAAAQAAAX/////D/////8P/////w//////DwAAAAEAAgQBAAABAAEAAQMAAAABAgIDAgAB/////w8DAP////8PAAQA/////w8BAgIAAwAAAIA/AAAAAAAAAAAAAAAAAACAPwAAAAAAAIC/AAAAAAcAAAD//3////9/fwAAAAD//3////9/fwAAAAD//3////9/fwAAAAAAAAAAAAAAAAAAAAAAAAAA//9/fwAAAAAAAAAAAAAAAAAAAAAAAAAAAP//f38AAAAAAAAAAAAAAAAAAAAAAAAAAAD//39/AAAAAAAAJHRJAACAPwAABAAAAABw8IW8AAAAAAAAAABw8IU8AAAAADwAAH//////D/////8PAf////8PAAECAAQAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAQADAAAAAAAAwD8fUKg7//9/////f38AAAAA//9/////f38AAAAAAAAAAAAAAAAAAAAAAAAAAP//f38AAAAAAAAAAAAAAAAAAAAAAAAAAAD//39/AAAAAAAAAAAAAAAAAAAAAAAAAAAA//9/fwAAAAAAACR0SQAAgD8AAAYAAAAAAAAAAAAAAAAAAAAAH1CoOwAAAAAUAQB/AP////8P/////w//////DwACAAAEAAEBAAECAAEDAAAAAQAAAAAAAAAABAABAQABAgABAwAAAAEAAAUAAAABAAAAAQEAACBBAAAAPwAAAAAAAAAAAAAAAAAAgD8AAAA/AAAAAAAB/////w8BAQAAAAAAAAAAvwAAAAAAAAAAAAABAQABAQABAAAAAAAAAAAAAACAPwAAAAAAAQABAAAAAD8AAAAAAAAAAAAAAAAAAIA/AAAAPwAAAAAAAf////8PAQEAAAAAAPr2/z4AAAAAAAAAAAEAAAAAAAAAAAAAAAAAAgIAAAEBAAAAAAAAAAAAAIA/AAAAAAABAAAAAAAAQEAAAABAAAAAAAAAAAAAAAMDAAECAAEAAAAAAAAAAAAAAIA/AAAAAAAAAAEBAACAP83MzD0AAAAAAAAAAAAAAAAAAIA/AAAAPwAAAAAAAQABAQAAAIBAAAAAQAAAAAAAAAAAAQAAAAAAAAAAAAAAAAAFBAABAwABAAAAAAAAAAAAAACAPwAAAAAAAAABAM3MTD4AAAAAAAAAAAAAAAAAAIA/AAAAPwAAAAAAAQABAQAAAEBAAAAAPwAAAAAAAAAAAQAAAACAEa0tAAAAAAACBAEAAAIDAgAAAAAAAAAAAACAvwAAAAAAAAAAAAECAAMAAAYBAQACBQMAAAAAAAAAAAAAAAAAAAAAAADAPwABAgAEAAAAFA==","rapier":"0.36.1"}},"tick":20}"#;

fn unbase64(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(text).expect("base64")
}

/// `STATE_FORMAT` is 5, and a physics world of format 4 is never decoded as one of format 5.
#[test]
fn a_format_4_world_is_refused_or_rebuilt_never_misread() {
    assert_eq!(gv_physics::STATE_FORMAT, 5);
    // Binary, with colliders and joints: the collider column changed its layout. Refused with
    // the reason and the way out; nothing is touched.
    let mut app = app_b();
    let before = app.state_hash();
    let e = app.restore(&unbase64(FORMAT_4_A_BIN)).expect_err("a format-4 snapshot with colliders").to_string();
    assert!(e.contains("physics.Collider") && e.contains("different layout") && e.contains("snapshot.export"), "{e}");
    assert_eq!(app.state_hash(), before, "a refused snapshot changes nothing");

    // Binary, bodies only: every column still reads, the physics world says format 4 and is
    // rebuilt from the components instead of being decoded.
    let mut app = app_b();
    app.restore(&unbase64(FORMAT_4_B_BIN)).expect("a format-4 snapshot of bodies");
    let stats = call(&mut app, "physics.stats", json!({}));
    assert_eq!(stats["rebuild"], json!({"format": 4, "rapier": "0.36.1", "pending": true}), "{stats}");
    assert_eq!(stats["rebuilt_from_components"], json!(true), "{stats}");
    run(&mut app, 10);
    let stats = call(&mut app, "physics.stats", json!({}));
    assert_eq!((&stats["rebuild"]["pending"], &stats["bodies"]), (&json!(false), &json!(2)), "{stats}");
    // Where the build that wrote it put the drifting body 10 ticks later.
    let drifter = named(&app, "drifter");
    let (p, v) = (pos(&app, drifter), *app.world.get::<Velocity>(drifter).expect("velocity"));
    assert!((p[0] - 1.249_996_2).abs() < 1e-6 && (p[1] - 2.124_998).abs() < 1e-6, "{p:?}");
    assert_eq!((v.linvel, v.angvel), ([0.5, 0.25], 1.0));

    // JSON with the payload: rebuilt too, and said so. The joints work and carry their loads
    // (the beam weighs 0.4 kg × g with its centre 1 m from the weld, the bob π·0.2² kg × g).
    let data: Value = serde_json::from_str(FORMAT_4_A_JSON).expect("json");
    assert_eq!(data["resources"]["physics.World"]["format"], json!(4));
    let mut app = rig_app(&defaults());
    let r = call(&mut app, "snapshot.import", json!({"format": "json", "data": data.clone()}));
    let notes = r["notes"].to_string();
    assert!(notes.contains("format 4") && notes.contains("rebuilt from components"), "{r}");
    assert_eq!(call(&mut app, "physics.stats", json!({}))["rebuild"]["format"], json!(4));
    let bad = run_scanning(&mut app, 60);
    assert!(bad.is_empty(), "{bad:?}");
    let stats = call(&mut app, "physics.stats", json!({}));
    assert_eq!((&stats["bodies"], &stats["joints"], &stats["joint_errors"]), (&json!(5), &json!(2), &json!([])), "{stats}");
    let weld = load(&app, named(&app, "weld")).expect("weld load");
    assert!(weld.solved && near(weld.force[1], 0.4 * G, 0.01) && near(weld.torque, 0.4 * G, 0.02), "{weld:?}");
    let rope = load(&app, named(&app, "rope")).expect("rope load");
    assert!(rope.solved && near(rope.force[1], std::f32::consts::PI * 0.04 * G, 0.01) && rope.torque == 0.0, "{rope:?}");
    assert!((pos(&app, named(&app, "ball"))[1] - 0.5).abs() < 0.01);

    // The same payload with the label of this build: refused as corrupt, nothing is touched.
    let mut forged = data;
    forged["resources"]["physics.World"]["format"] = json!(5);
    let mut app = app_b();
    let before = app.state_hash();
    let e = app.call("snapshot.import", json!({"format": "json", "data": forged})).expect_err("a format-4 payload labelled 5");
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    assert!(e.message.contains("physics.World") && e.message.contains("corrupt"), "{e}");
    assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{e}");
    assert_eq!(app.state_hash(), before);
}

fn app_b() -> App {
    app()
}

/// A damaged `physics.World` in an import is refused whole, with a structured error; a foreign
/// format label rebuilds. The envelope's own numbers do no harm.
#[test]
fn a_damaged_physics_world_is_refused_whole() {
    use base64::Engine as _;
    let enc = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let rig = defaults();
    let mut src = rig_app(&rig);
    let (_, beam, weld, w, _) = welded_beam(&mut src, &rig);
    run(&mut src, 30);
    let good = call(&mut src, "snapshot.export", json!({"format": "json", "full": true}));
    assert_eq!(good["resources"]["physics.World"]["format"], json!(5));
    let bytes = unbase64(good["resources"]["physics.World"]["postcard_base64"].as_str().expect("payload"));
    let mut longer = bytes.clone();
    longer.push(0);
    let mut flipped = bytes.clone();
    let n = flipped.len();
    flipped[n - 3] ^= 0xff;
    let refused = [
        ("truncated", json!({"postcard_base64": enc(&bytes[..bytes.len() - 7])})),
        ("empty", json!({"postcard_base64": ""})),
        ("one byte more", json!({"postcard_base64": enc(&longer)})),
        ("a flipped byte", json!({"postcard_base64": enc(&flipped)})),
        ("not base64", json!({"postcard_base64": "@@@"})),
        ("payload not text", json!({"postcard_base64": 5})),
        ("format -1", json!({"format": -1})),
        ("format 5.5", json!({"format": 5.5})),
        ("format as text", json!({"format": "5"})),
        ("format null", json!({"format": null})),
        ("gravity null", json!({"gravity": [null, 0.0]})),
        ("gravity of one", json!({"gravity": [0.0]})),
        ("rapier a number", json!({"rapier": 36})),
        ("an unknown field", json!({"load": 1})),
    ];
    for (what, change) in refused {
        let mut data = good.clone();
        for (k, v) in change.as_object().expect("object") {
            data["resources"]["physics.World"][k] = v.clone();
        }
        let mut app = rig_app(&rig);
        let before = app.state_hash();
        let e = app.call("snapshot.import", json!({"format": "json", "data": data})).expect_err(what);
        assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
        assert!(e.message.contains("physics.World"), "{what}: {e}");
        assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: {e}");
        assert_eq!(app.state_hash(), before, "{what}: a refused import changes nothing");
    }
    // Foreign labels rebuild. With this build's label the payload's own gravity counts, not
    // the envelope's: the world runs on, the weld carrying the beam. (A foreign label with a
    // bad envelope gravity: `a_foreign_world_with_an_infinite_gravity_is_not_taken`.)
    let accepted = [
        ("format 4", json!({"format": 4}), true),
        ("format 6", json!({"format": 6}), true),
        ("infinite gravity", json!({"gravity": [1e39, 0.0]}), false),
        ("huge gravity", json!({"gravity": [3e38, -3e38]}), false),
    ];
    for (what, change, rebuilt) in accepted {
        let mut data = good.clone();
        for (k, v) in change.as_object().expect("object") {
            data["resources"]["physics.World"][k] = v.clone();
        }
        let mut app = rig_app(&rig);
        let r = app.call("snapshot.import", json!({"format": "json", "data": data}));
        let Ok(r) = r else {
            // Refusing it is fine too, with a structured error.
            let e = r.expect_err("refused");
            assert!(e.code == codes::INVALID_PARAMS && e.data.get("hint").is_some(), "{what}: {e}");
            continue;
        };
        assert_eq!(r["notes"].to_string().contains("rebuilt from components"), rebuilt, "{what}: {r}");
        let bad = run_scanning(&mut app, 30);
        assert!(bad.is_empty(), "{what}: {bad:?}");
        let stats = call(&mut app, "physics.stats", json!({}));
        assert!(stats["gravity"][0].is_number() && stats["gravity"][1].is_number(), "{what}: gravity {}", stats["gravity"]);
        assert_eq!(stats["quarantined"], json!([]), "{what}: {stats}");
        let l = load(&app, weld).expect("load");
        assert!(l.solved && near(l.force[1], w, 0.01), "{what}: {l:?} for a weight of {w}");
        assert!((pos(&app, beam)[1] - 2.0).abs() < 1e-3, "{what}: the beam is at {:?}", pos(&app, beam));
    }
}

// ------------------------------------------------------------------------------------ sleep and wake

fn sleeping(app: &mut App, e: Entity) -> bool {
    call(app, "physics.body", json!({"entity": e}))["sleeping"] == json!(true)
}

/// A floor and a ball that lies on it; both ask for impacts under the ball's weight.
fn resting_ball(rig: &Rig) -> (App, Entity, Entity, f32) {
    let s = rig.s;
    let mut app = rig_app(rig);
    let r = 0.4 * s;
    let weight = DENSITY * std::f32::consts::PI * r * r * G;
    let floor = spawn(
        &mut app,
        "floor",
        json!({"core.Transform2D": {"pos": [0.0, -0.5 * s]},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [20.0 * s, 0.5 * s]}}, "impact_threshold": 0.5 * weight, "impact_signal": true}}),
    );
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, r + 0.2 * s]}, "physics.RigidBody": {}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"circle": {"radius": r}}, "density": DENSITY, "impact_threshold": 0.5 * weight, "impact_signal": true}}),
    );
    (app, floor, ball, weight)
}

/// Something done to a resting ball: (app, floor, ball, rig).
type Wake = Box<dyn Fn(&mut App, Entity, Entity, &Rig)>;

/// A ball that lies on a floor with a threshold under its weight gave one impact when it
/// landed. Nothing that wakes it, edits it in place or restores it gives another.
#[test]
fn a_resting_weight_gives_no_impact_when_it_wakes() {
    for rig in rigs() {
        let wakes: Vec<(&str, Wake)> = vec![
            ("nothing", Box::new(|_, _, _, _| {})),
            (
                "a tiny sideways impulse",
                Box::new(|app, _, ball, rig| {
                    call(app, "physics.apply_impulse", json!({"entity": ball, "impulse": [1e-6 * rig.s * rig.s, 0.0]}));
                }),
            ),
            (
                "the same gravity set again",
                Box::new(|app, _, _, _| {
                    call(app, "physics.set_gravity", json!({"gravity": [0.0, -9.81]}));
                }),
            ),
            (
                "a setting changed",
                Box::new(|app, _, _, _| {
                    let n = call(app, "physics.settings", json!({}))["settings"]["num_internal_pgs_iterations"].as_u64().unwrap();
                    call(app, "physics.settings", json!({"num_internal_pgs_iterations": n + 1}));
                }),
            ),
            (
                "the floor's friction patched",
                Box::new(|app, floor, _, _| {
                    call(
                        app,
                        "entity.patch",
                        json!({"entity": floor, "component": "physics.Collider", "pointer": "/friction", "value": 0.3}),
                    );
                }),
            ),
            (
                "the ball's friction patched",
                Box::new(|app, _, ball, _| {
                    call(
                        app,
                        "entity.patch",
                        json!({"entity": ball, "component": "physics.Collider", "pointer": "/friction", "value": 0.3}),
                    );
                }),
            ),
            (
                "the ball's velocity component written (zero)",
                Box::new(|app, _, ball, _| {
                    call(app, "entity.set", json!({"entity": ball, "components": {"physics.Velocity": {"linvel": [0.0, 0.0]}}}));
                }),
            ),
            (
                "the ball teleported to where it is",
                Box::new(|app, _, ball, _| {
                    let t = app.world.get_json(ball, "core.Transform2D").unwrap();
                    call(app, "entity.set", json!({"entity": ball, "components": {"core.Transform2D": t}}));
                }),
            ),
            (
                "can_sleep switched off",
                Box::new(|app, _, ball, _| {
                    call(
                        app,
                        "entity.patch",
                        json!({"entity": ball, "component": "physics.RigidBody", "pointer": "/can_sleep", "value": false}),
                    );
                }),
            ),
            (
                "a second ball spawned far away",
                Box::new(|app, _, _, rig| {
                    spawn(
                        app,
                        "far",
                        json!({"core.Transform2D": {"pos": [10.0 * rig.s, 5.0 * rig.s]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.1 * rig.s}}}}),
                    );
                }),
            ),
            (
                "a snapshot restored",
                Box::new(|app, _, _, _| {
                    let snap = app.snapshot().expect("snapshot");
                    app.restore(&snap).expect("restore");
                }),
            ),
            (
                "a full JSON export imported",
                Box::new(|app, _, _, _| {
                    let data = call(app, "snapshot.export", json!({"format": "json", "full": true}));
                    call(app, "snapshot.import", json!({"format": "json", "data": data}));
                }),
            ),
            (
                "a compact JSON export imported (rebuild)",
                Box::new(|app, _, _, _| {
                    let data = call(app, "snapshot.export", json!({"format": "json"}));
                    call(app, "snapshot.import", json!({"format": "json", "data": data}));
                }),
            ),
            (
                "the threshold raised and lowered again",
                Box::new(|app, floor, ball, _| {
                    for e in [floor, ball] {
                        let t = app.world.get_json(e, "physics.Collider").unwrap()["impact_threshold"].clone();
                        call(
                            app,
                            "entity.patch",
                            json!({"entity": e, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 1e9}),
                        );
                        call(
                            app,
                            "entity.patch",
                            json!({"entity": e, "component": "physics.Collider", "pointer": "/impact_threshold", "value": t}),
                        );
                    }
                }),
            ),
        ];
        for (what, wake) in &wakes {
            let (mut app, floor, ball, weight) = resting_ball(&rig);
            let mut asleep_at = None;
            for t in 0..900 {
                run(&mut app, 1);
                if sleeping(&mut app, ball) {
                    asleep_at = Some(t);
                    break;
                }
            }
            assert!(asleep_at.is_some(), "{}: {what}: the ball did not fall asleep", rig.name);
            let landed = impacts(&app);
            let sigs = app.world.resource::<ImpactLog>().signals.clone();
            assert_eq!((landed.len(), sigs.len()), (1, 2), "{}: {what}: one impact when it landed, a signal to each: {landed:?}", rig.name);
            assert_eq!((landed[0].a, landed[0].b), (floor, ball));
            assert!(f32::from_bits(landed[0].force) > 0.5 * weight, "{landed:?}");
            wake(&mut app, floor, ball, &rig);
            let bad = run_scanning(&mut app, 120);
            assert!(bad.is_empty(), "{}: {what}: {bad:?}", rig.name);
            let after = impacts(&app);
            assert_eq!(after, landed, "{}: {what}: a resting ball (weight {weight}) hit again", rig.name);
            assert_eq!(app.world.resource::<ImpactLog>().signals, sigs, "{}: {what}", rig.name);
        }
    }
}

// ------------------------------------------------------------------------------------ hostile values

/// Step `ticks` ticks; what [`scan`] found, with the tick.
fn run_scanning(app: &mut App, ticks: u32) -> Vec<String> {
    let mut bad = Vec::new();
    for _ in 0..ticks {
        run(app, 1);
        let tick = app.world.tick;
        bad.extend(scan(app).into_iter().map(|b| format!("tick {tick}: {b}")));
        if !bad.is_empty() {
            break;
        }
    }
    bad
}

/// Extreme but valid numbers in the fields of springs and thresholds, blows and weights, with a floor and balls that
/// report impacts: after every tick no pose, velocity, joint load, impact or impact signal holds
/// a number that is not finite, and what is refused is refused with a hint.
#[test]
fn extreme_values_leave_nothing_non_finite() {
    for rig in rigs() {
        let s = rig.s;
        let r = 0.3 * s;
        let unit = DENSITY * s * s * G;
        let mut app = rig_app(&rig);
        spawn(
            &mut app,
            "floor",
            json!({"core.Transform2D": {"pos": [0.0, -0.5 * s]},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [20.0 * s, 0.5 * s]}}, "impact_threshold": 0.01 * unit, "impact_signal": true}}),
        );
        let wall = spawn(&mut app, "wall", json!({"core.Transform2D": {"pos": [0.0, 3.0 * s]}, "physics.RigidBody": {"kind": "fixed"}}));
        let ball = |app: &mut App, name: &str, x: f32, y: f32| {
            spawn(
                app,
                name,
                json!({"core.Transform2D": {"pos": [x * s, y * s]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
                       "physics.Collider": {"shape": {"circle": {"radius": r}}, "density": DENSITY, "impact_threshold": 0.01 * unit, "impact_signal": true}}),
            )
        };
        let hung = ball(&mut app, "hung", 0.0, 1.5);
        let lying = ball(&mut app, "lying", 1.0, 0.3);
        let sane = json!({"rest_length": s, "stiffness": 50.0 * unit / s, "damping": 1.0});
        let j1 = spawn(&mut app, "s1", json!({"physics.Joint": {"a": wall, "b": hung, "kind": {"spring": sane}}}));
        let j2 = spawn(&mut app, "s2", json!({"physics.Joint": {"a": hung, "b": lying, "kind": {"spring": sane}}}));
        let bad = run_scanning(&mut app, 30);
        assert!(bad.is_empty(), "{}: sane: {bad:?}", rig.name);
        // Back to where they started (this also re-enables a body rapier switched off).
        let home = |app: &mut App| {
            for (e, x, y) in [(hung, 0.0, 1.5), (lying, 1.0, 0.3)] {
                call(
                    app,
                    "entity.set",
                    json!({"entity": e, "components": {"core.Transform2D": {"pos": [x * s, y * s], "rot": 0.1}, "physics.Velocity": {}}}),
                );
            }
        };
        let structured = |what: &str, e: &gv_core::ApiError| {
            assert!(e.code != codes::PANIC && e.code != codes::INTERNAL, "{what}: {e}");
            assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: no hint: {e}");
        };
        let springs = [
            json!({"rest_length": 0.0, "stiffness": 3e38, "damping": 0.0}),
            json!({"rest_length": 3e38, "stiffness": 3e38, "damping": 3e38}),
            json!({"rest_length": 1e38, "stiffness": 1e-30, "damping": 3e38}),
            json!({"rest_length": 0.0, "stiffness": 1e30, "damping": 1e30, "anchor_a": [1e30, 1e30]}),
            json!({"rest_length": 1e-45, "stiffness": 1e-45, "damping": 1e-45}),
            json!({"rest_length": s, "stiffness": 3e38, "damping": 0.0, "anchor_a": [0.0, -1.5 * s]}),
            json!({"rest_length": s, "stiffness": 1e20, "damping": 0.0}),
            json!({"rest_length": s, "stiffness": 0.0, "damping": 1e20}),
            json!({"rest_length": 3e38, "stiffness": 1.0, "damping": 0.0, "anchor_a": [3e38, 3e38], "anchor_b": [-3e38, 3e38]}),
        ];
        for spring in &springs {
            home(&mut app);
            run(&mut app, 2);
            for (j, a, b) in [(j1, wall, hung), (j2, hung, lying)] {
                if let Err(e) = app
                    .call("entity.set", json!({"entity": j, "components": {"physics.Joint": {"a": a, "b": b, "kind": {"spring": spring}}}}))
                {
                    structured(&spring.to_string(), &e);
                }
            }
            let bad = run_scanning(&mut app, 40);
            assert!(bad.is_empty(), "{}: spring {spring}: {bad:?}", rig.name);
            // A snapshot taken in that state restores and runs on alike.
            let snap = app.snapshot().expect("snapshot");
            let mut fresh = rig_app(&rig);
            fresh.restore(&snap).unwrap_or_else(|e| panic!("{}: spring {spring}: its own snapshot is refused: {e}", rig.name));
            run(&mut app, 3);
            run(&mut fresh, 3);
            assert_eq!(app.state_hash(), fresh.state_hash(), "{}: spring {spring}", rig.name);
        }
        for (j, a, b) in [(j1, wall, hung), (j2, hung, lying)] {
            call(&mut app, "entity.set", json!({"entity": j, "components": {"physics.Joint": {"a": a, "b": b, "kind": {"spring": sane}}}}));
        }
        // Blows and weights. (An impulse that overflows a light body's velocity is the subject
        // of `an_overflowing_impulse_stores_no_infinite_velocity`.)
        let blows = [
            ("physics.apply_impulse", json!({"entity": lying, "impulse": [0.0, -1e15]})),
            ("physics.apply_impulse", json!({"entity": hung, "impulse": [1e15, 1e15], "point": [1e15, 0.0]})),
            ("physics.set_velocity", json!({"entity": lying, "linvel": [0.0, -1e6], "angvel": 1e6})),
            ("physics.set_velocity", json!({"entity": hung, "linvel": [1e6, -1e6]})),
            ("physics.set_gravity", json!({"gravity": [1e6, -1e6]})),
            ("physics.set_gravity", json!({"gravity": [0.0, -9.81]})),
            ("entity.patch", json!({"entity": lying, "component": "physics.Collider", "pointer": "/density", "value": 1e9})),
            ("entity.patch", json!({"entity": lying, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 1e18})),
            ("entity.patch", json!({"entity": lying, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 1e-30})),
            ("entity.patch", json!({"entity": hung, "component": "physics.Collider", "pointer": "/density", "value": 1e-9})),
            ("physics.apply_impulse", json!({"entity": lying, "impulse": [0.0, -1e30]})),
            ("entity.patch", json!({"entity": lying, "component": "physics.Collider", "pointer": "/density", "value": DENSITY})),
            ("entity.patch", json!({"entity": hung, "component": "physics.Collider", "pointer": "/density", "value": DENSITY})),
        ];
        let mut hits = 0;
        for (method, params) in &blows {
            home(&mut app);
            run(&mut app, 2);
            let before = impacts(&app).len();
            if let Err(e) = app.call(method, params.clone()) {
                structured(&format!("{method} {params}"), &e);
            }
            let bad = run_scanning(&mut app, 40);
            assert!(bad.is_empty(), "{}: {method} {params}: {bad:?}", rig.name);
            hits += impacts(&app).len() - before;
        }
        assert!(hits > 5, "{}: the blows were heard: {hits} impacts", rig.name);
    }
}

/// The gravity in the envelope of a world with a foreign format label (one that is rebuilt
/// from components) passes the check of `physics.set_gravity`: 1e39 is infinite as an f32, and
/// anything over 1e6 m/s² is refused. The import is refused whole and nothing is changed.
#[test]
fn a_foreign_world_with_a_gravity_out_of_range_is_refused() {
    let rig = defaults();
    let mut src = rig_app(&rig);
    welded_beam(&mut src, &rig);
    run(&mut src, 5);
    let good = call(&mut src, "snapshot.export", json!({"format": "json", "full": true}));
    for label in ["format", "rapier"] {
        for gravity in [json!([1e39, 0.0]), json!([0.0, -1e39]), json!([3e38, -3e38]), json!([0.0, -2e6])] {
            let mut data = good.clone();
            data["resources"]["physics.World"][label] = if label == "format" { json!(4) } else { json!("0.0.0-other") };
            data["resources"]["physics.World"]["gravity"] = gravity.clone();
            let mut app = rig_app(&rig);
            welded_beam(&mut app, &rig);
            run(&mut app, 2);
            let before = app.state_hash();
            let e = app.call("snapshot.import", json!({"format": "json", "data": data})).expect_err("a gravity out of range");
            assert_eq!(e.code, codes::INVALID_PARAMS, "{label}, {gravity}: {e}");
            assert!(e.message.contains("gravity") && e.message.contains("9.81"), "{label}, {gravity}: {e}");
            assert_eq!(app.state_hash(), before, "{label}, {gravity}: a refused import changes nothing");
        }
        // A gravity in range is taken with the foreign world: rebuilt, and the bodies fall by it.
        let mut data = good.clone();
        data["resources"]["physics.World"][label] = if label == "format" { json!(4) } else { json!("0.0.0-other") };
        data["resources"]["physics.World"]["gravity"] = json!([0.0, -1e6]);
        let mut app = rig_app(&rig);
        call(&mut app, "snapshot.import", json!({"format": "json", "data": data}));
        run(&mut app, 2);
        let stats = call(&mut app, "physics.stats", json!({}));
        assert_eq!(stats["gravity"], json!([0.0, -1e6]), "{label}: {stats}");
        assert_eq!(stats["rebuild"]["pending"], json!(false), "{label}: {stats}");
    }
}

/// A rope that hangs slack is still solved and reads no force, and so does a slider that
/// carries nothing (unlike a spring switched off, which has no solver row: tests/spring.rs).
#[test]
fn a_slack_rope_reads_no_load() {
    for rig in rigs() {
        let s = rig.s;
        let mut app = rig_app(&rig);
        let wall = spawn(&mut app, "wall", json!({"core.Transform2D": {"pos": [0.0, 3.0 * s]}, "physics.RigidBody": {"kind": "fixed"}}));
        let r = 0.3 * s;
        let weight = DENSITY * std::f32::consts::PI * r * r * G;
        let ball = spawn(
            &mut app,
            "ball",
            json!({"core.Transform2D": {"pos": [0.0, 2.0 * s]}, "physics.RigidBody": {"can_sleep": false, "linear_damping": 2.0}, "physics.Velocity": {},
                   "physics.Collider": {"shape": {"circle": {"radius": r}}, "density": DENSITY}}),
        );
        let rope = spawn(&mut app, "rope", json!({"physics.Joint": {"a": wall, "b": ball, "kind": {"rope": {"length": s}}}}));
        let bar = spawn(
            &mut app,
            "bar",
            json!({"core.Transform2D": {"pos": [6.0 * s, 3.0 * s]}, "physics.RigidBody": {"can_sleep": false, "gravity_scale": 0.0}, "physics.Velocity": {},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [s, 0.1 * s]}}, "density": DENSITY}}),
        );
        let slider = spawn(
            &mut app,
            "slider",
            json!({"physics.Joint": {"a": wall, "b": bar, "kind": {"prismatic": {"axis": [1.0, 0.0], "limits": [0.0, 2.0 * s]}}}}),
        );
        run(&mut app, 120);
        let l = load(&app, rope).expect("load");
        assert!(l.solved && near(l.force[1], weight, 0.01), "{}: taut: {l:?} for {weight}", rig.name);
        assert_eq!(load(&app, slider), Some(JointLoad { force: [0.0, 0.0], torque: 0.0, solved: true }), "{}", rig.name);
        // Lifted: the rope is slack while the ball falls back.
        call(
            &mut app,
            "entity.set",
            json!({"entity": ball, "components": {"core.Transform2D": {"pos": [0.0, 2.9 * s]}, "physics.Velocity": {}}}),
        );
        run(&mut app, 2);
        assert_eq!(load(&app, rope), Some(JointLoad { force: [0.0, 0.0], torque: 0.0, solved: true }), "{}: slack", rig.name);
    }
}

/// `collider_box` with poses, offsets and shapes that are not finite, huge or broken: an error
/// that says why or a finite box, never a panic, and the world is not touched.
#[test]
fn collider_box_never_gives_a_box_that_is_not_finite() {
    use gv_physics::{Collider, NoBox, Shape, collider_box};
    let app = app_b();
    let before = app.state_hash();
    // (Sizes under zero: `collider_box_of_a_negative_size_is_not_inside_out`.)
    let numbers = [0.0, -0.0, 1.0, 1e-30, 1e18, 1e30, 3e38, f32::MAX, f32::MIN_POSITIVE, f32::NAN, f32::INFINITY];
    let shapes = |x: f32| {
        vec![
            Shape::Circle { radius: x },
            Shape::Cuboid { half_extents: [x, 1.0] },
            Shape::Cuboid { half_extents: [1.0, x] },
            Shape::Capsule { half_height: x, radius: 0.5 },
            Shape::Capsule { half_height: 0.5, radius: x },
            Shape::Polygon { points: vec![[0.0, 0.0], [x, 0.0], [0.0, x]] },
            Shape::Polyline { points: vec![[0.0, 0.0], [x, x], [-x, 2.0]] },
            Shape::ConvexParts { parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], vec![[x, 0.0], [x, 1.0], [2.0, x]]] },
            Shape::Segment { a: [x, 0.0], b: [1.0, x] },
            Shape::Asset { path: "no/such.gvcol".into(), solid: true },
        ]
    };
    let mut boxes = 0;
    let mut wrong: Vec<String> = Vec::new();
    let mut check = |c: &Collider, at: &Transform2D| match collider_box(&app.world, c, at) {
        Ok(b) => {
            boxes += 1;
            if !b.iter().flatten().all(|v| v.is_finite()) {
                wrong.push(format!("not finite: {:?} offset {:?} rotation {} at {at:?}: {b:?}", c.shape, c.offset, c.rotation));
            } else if !(b[0][0] <= b[1][0] && b[0][1] <= b[1][1]) {
                wrong.push(format!("min over max: {:?} at {at:?}: {b:?}", c.shape));
            }
        }
        Err(NoBox::Invalid(m) | NoBox::Loading(m)) => assert!(!m.is_empty(), "{c:?} at {at:?}: no reason"),
    };
    for x in numbers {
        for shape in shapes(x) {
            for y in [0.0, 1e30, f32::MAX, f32::NAN, f32::INFINITY] {
                check(&Collider::new(shape.clone()), &Transform2D { pos: [y, -y], rot: 0.7 });
                check(&Collider::new(shape.clone()), &Transform2D { pos: [0.0, 1.0], rot: y });
                check(&Collider { offset: [y, y], ..Collider::new(shape.clone()) }, &Transform2D { pos: [1.0, 1.0], rot: 0.3 });
                check(&Collider { rotation: y, ..Collider::new(shape.clone()) }, &Transform2D { pos: [1.0, 1.0], rot: 0.3 });
            }
        }
    }
    wrong.dedup_by_key(|w| w.split(" at ").next().map(str::to_string));
    assert!(wrong.is_empty(), "{} kinds of wrong boxes:\n{}", wrong.len(), wrong.join("\n"));
    assert!(boxes > 50, "some of them have a box: {boxes}");
    assert_eq!(app.state_hash(), before);
}

// ------------------------------------------------------------------------------------ wide rows

/// `n` beams welded by their ends to one fixed post (rapier solves 64 joints of a colour and
/// more on 4-wide rows), and a script that takes the count under 64 and back over it.
struct WideScript {
    s: f32,
}
const WIDE: usize = 70;

fn wide_beam(app: &mut App, s: f32, name: &str, i: usize) -> Entity {
    let post = named(app, "post");
    let y = i as f32 * 0.6 * s;
    let beam = spawn(
        app,
        name,
        json!({"core.Transform2D": {"pos": [s, y]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [s, 0.1 * s]}}, "density": DENSITY, "mask": 0}}),
    );
    spawn(
        app,
        &format!("weld_{name}"),
        json!({"physics.Joint": {"a": post, "b": beam, "kind": {"fixed": {"anchor_a": [0.0, y], "anchor_b": [-s, 0.0]}}}}),
    )
}

impl Plugin for WideScript {
    fn name(&self) -> &'static str {
        "test.wide_script"
    }
    fn build(&self, app: &mut App) {
        let s = self.s;
        app.add_system(Stage::Tick, "test.wide_script", 100, move |app| match app.world.tick {
            // 62 welds: back on the plain rows. The freed beams fall.
            6 => {
                for i in 0..8 {
                    let e = named(app, &format!("weld_beam{i}"));
                    app.world.despawn(e);
                }
            }
            // 70 again, with new beams.
            10 => {
                for i in 0..8 {
                    wide_beam(app, s, &format!("late{i}"), WIDE + i);
                }
            }
            // 60: ten beams despawned under their welds, which stay as joints without a body.
            14 => {
                for i in 20..30 {
                    let e = named(app, &format!("beam{i}"));
                    app.world.despawn(e);
                }
            }
            _ => {}
        });
    }
}

#[test]
fn wide_joint_rows_restore_across_the_64_joint_boundary() {
    const TOTAL: usize = 20;
    const AHEAD: usize = 5;
    for rig in rigs() {
        let wide_app = || {
            let mut app = rig_app(&rig);
            app.add_plugin(WideScript { s: rig.s });
            app
        };
        let mut app = wide_app();
        spawn(&mut app, "post", json!({"core.Transform2D": {"pos": [0.0, 0.0]}, "physics.RigidBody": {"kind": "fixed"}}));
        let welds: Vec<Entity> = (0..WIDE).map(|i| wide_beam(&mut app, rig.s, &format!("beam{i}"), i)).collect();
        let w = DENSITY * 2.0 * rig.s * 0.2 * rig.s * G;
        let mut snaps = vec![app.snapshot().expect("snapshot")];
        let mut hashes = vec![app.state_hash()];
        for t in 1..=TOTAL + AHEAD {
            run(&mut app, 1);
            let bad = scan(&mut app);
            assert!(bad.is_empty(), "{}: tick {t}: {bad:?}", rig.name);
            hashes.push(app.state_hash());
            if t <= TOTAL {
                snaps.push(app.snapshot().expect("snapshot"));
            }
            let joints = call(&mut app, "physics.stats", json!({}))["joints"].as_u64().expect("joints");
            // The script's tick n is the run after n ticks.
            let want = match t {
                0..=6 => 70,
                7..=10 => 62,
                11..=14 => 70,
                _ => 60,
            };
            assert_eq!(joints, want, "{}: tick {t}", rig.name);
            // Every weld that still holds a beam reads its weight, on the wide rows and off them.
            if [6, 10, 14, TOTAL].contains(&t) {
                for (i, weld) in welds.iter().enumerate().skip(8) {
                    match load(&app, *weld) {
                        Some(l) => assert!(l.solved && near(l.force[1], w, 0.02), "{}: tick {t}: weld {i}: {l:?} for {w}", rig.name),
                        None => assert!(t >= 15 && (20..30).contains(&i), "{}: tick {t}: weld {i} has no load", rig.name),
                    }
                }
            }
        }
        for (t, snap) in snaps.iter().enumerate() {
            let mut fresh = wide_app();
            fresh.restore(snap).expect("restore into a fresh app");
            assert_eq!(fresh.state_hash(), hashes[t], "{}: restore of tick {t}", rig.name);
            for k in 1..=AHEAD {
                run(&mut fresh, 1);
                assert_eq!(fresh.state_hash(), hashes[t + k], "{}: saved at tick {t}: diverged {k} ticks after the restore", rig.name);
            }
        }
    }
}

// ------------------------------------------------------------------------------------ spawn order

/// Three balls land on a floor in the same tick. Whatever order they were spawned in, each
/// ball's impact has the same tick, force and impulse to the bit, and the tick's impacts come
/// sorted by entity (the recorder checks that order, and the order of the signals).
#[test]
fn impacts_do_not_depend_on_the_spawn_order() {
    for rig in rigs() {
        let s = rig.s;
        let landings = |order: [&str; 3]| -> Vec<(String, u64, u32, u32, [u32; 2])> {
            let mut app = rig_app(&rig);
            let unit = DENSITY * s * s * G;
            spawn(
                &mut app,
                "floor",
                json!({"core.Transform2D": {"pos": [0.0, -0.5 * s]},
                       "physics.Collider": {"shape": {"cuboid": {"half_extents": [20.0 * s, 0.5 * s]}}, "impact_threshold": 2.0 * unit, "impact_signal": true}}),
            );
            for name in order {
                let x = match name {
                    "left" => -4.0,
                    "mid" => 0.0,
                    _ => 4.0,
                };
                spawn(
                    &mut app,
                    name,
                    json!({"core.Transform2D": {"pos": [x * s, 2.0 * s]}, "physics.RigidBody": {}, "physics.Velocity": {},
                           "physics.Collider": {"shape": {"circle": {"radius": 0.4 * s}}, "density": DENSITY, "impact_signal": name != "mid"}}),
                );
            }
            let bad = run_scanning(&mut app, 90);
            assert!(bad.is_empty(), "{}: {order:?}: {bad:?}", rig.name);
            let log = app.world.resource::<ImpactLog>().clone();
            // The floor hears of all three, the left and the right ball of their own.
            assert_eq!(log.signals.len(), 5, "{}: {order:?}: {:?}", rig.name, log.signals);
            let name = |e: Entity| app.world.get::<gv_core::Name>(e).map(|n| n.0.clone()).unwrap_or_default();
            let mut got: Vec<_> = log.impacts.iter().map(|i| (name(i.b), i.tick, i.force, i.impulse, i.normal)).collect();
            assert_eq!(got.len(), 3, "{}: {order:?}: {got:?}", rig.name);
            assert!(got.iter().all(|g| g.1 == got[0].1), "{}: {order:?}: they land in one tick: {got:?}", rig.name);
            got.sort();
            got
        };
        let first = landings(["left", "mid", "right"]);
        for order in [["right", "mid", "left"], ["mid", "right", "left"], ["right", "left", "mid"]] {
            assert_eq!(landings(order), first, "{}: spawned as {order:?}", rig.name);
        }
        // Alone, a ball lands as it does among the others.
        assert_eq!(first[0].2, first[1].2, "{}: three equal balls, three equal forces: {first:?}", rig.name);
    }
}

// ------------------------------------------------------------------------------------ motion as before

/// FNV-1a over the bits of every pose and velocity, in entity order.
fn motion_digest(app: &App, seed: u64) -> u64 {
    let mut h = seed;
    let mut eat = |v: u64| {
        for b in v.to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
    };
    let mut ents: Vec<Entity> = app.world.entities().collect();
    ents.sort_unstable();
    for e in ents {
        let Some(t) = app.world.get_json(e, "core.Transform2D").ok() else { continue };
        eat(e.to_bits());
        for v in [&t["pos"][0], &t["pos"][1], &t["rot"]] {
            eat((v.as_f64().expect("number") as f32).to_bits() as u64);
        }
        if let Ok(v) = app.world.get_json(e, "physics.Velocity") {
            for v in [&v["linvel"][0], &v["linvel"][1], &v["angvel"]] {
                eat((v.as_f64().expect("number") as f32).to_bits() as u64);
            }
        }
    }
    h
}

/// A scene without any impact threshold and without a spring: welds, hinges with motors and
/// limits, ropes, a slider with a servo, stacks, bouncing and sliding bodies, a compound and a
/// polyline. `s`: the size of a part.
fn neutral_scene(app: &mut App, s: f32) {
    let d = 800.0f32;
    let unit = d * s * s * 9.81;
    let sp = |app: &mut App, name: &str, comps: Value| -> Entity {
        let r = app.call("entity.spawn", json!({"name": name, "components": comps})).unwrap_or_else(|e| panic!("spawn {name}: {e}"));
        serde_json::from_value(r["entity"].clone()).expect("entity")
    };
    let at = |x: f32, y: f32| json!({"pos": [x * s, y * s]});
    let cuboid = |hx: f32, hy: f32| json!({"cuboid": {"half_extents": [hx * s, hy * s]}});
    let floor = sp(app, "floor", json!({"core.Transform2D": at(0.0, -0.5), "physics.Collider": {"shape": cuboid(40.0, 0.5)}}));
    sp(
        app,
        "ramp",
        json!({"core.Transform2D": at(-20.0, 0.0),
               "physics.Collider": {"shape": {"polyline": {"points": [[0.0, 3.0 * s], [3.0 * s, 0.5 * s], [6.0 * s, 0.0]]}}, "friction": 0.1}}),
    );
    let post = |app: &mut App, name: &str, x: f32, y: f32| {
        sp(app, name, json!({"core.Transform2D": at(x, y), "physics.Collider": {"shape": cuboid(0.2, 0.2), "mask": 0}}))
    };
    let body = |app: &mut App, name: &str, x: f32, y: f32, rot: f32, shape: Value, rb: Value, col: Value| {
        let mut c = json!({"shape": shape, "density": d});
        c.as_object_mut().expect("object").extend(col.as_object().expect("object").clone());
        sp(
            app,
            name,
            json!({"core.Transform2D": {"pos": [x * s, y * s], "rot": rot}, "physics.RigidBody": rb, "physics.Velocity": {}, "physics.Collider": c}),
        )
    };
    let joint = |app: &mut App, name: &str, a: Entity, b: Entity, kind: Value| {
        sp(app, name, json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}))
    };
    let ghost = json!({"mask": 0});
    // Welds: a beam, and a cantilever of two.
    let p = post(app, "post_weld", -12.0, 8.0);
    let beam = body(app, "beam", -11.0, 8.0, 0.0, cuboid(1.0, 0.1), json!({}), ghost.clone());
    joint(app, "weld", p, beam, json!({"fixed": {"anchor_b": [-s, 0.0]}}));
    let p = post(app, "post_arm", -12.0, 11.0);
    let arm = body(app, "arm", -11.0, 11.0, 0.0, cuboid(1.0, 0.1), json!({"can_sleep": false}), ghost.clone());
    let tip = body(app, "tip", -9.0, 11.0, 0.0, cuboid(1.0, 0.1), json!({"can_sleep": false}), ghost.clone());
    joint(app, "arm_weld", p, arm, json!({"fixed": {"anchor_b": [-s, 0.0]}}));
    joint(app, "tip_weld", arm, tip, json!({"fixed": {"anchor_a": [s, 0.0], "anchor_b": [-s, 0.0], "angle": 0.2}}));
    // A hinge with a motor that runs into its limit; a free pendulum that hits the floor.
    let p = post(app, "post_hinge", -6.0, 8.0);
    let swing = body(app, "swing", -5.0, 8.0, 0.0, cuboid(1.0, 0.1), json!({"can_sleep": false}), ghost.clone());
    joint(
        app,
        "hinge",
        p,
        swing,
        json!({"revolute": {"anchor_b": [-s, 0.0], "limits": [-0.8, 0.8], "motor": {"target_vel": 1.5, "max_force": 3.0 * unit * s}}}),
    );
    let p = post(app, "post_pendulum", 0.0, 2.2);
    let pend = body(app, "pendulum", 2.0, 2.2, 0.0, cuboid(2.0, 0.15), json!({}), json!({"restitution": 0.3}));
    joint(app, "pivot", p, pend, json!({"revolute": {"anchor_b": [-2.0 * s, 0.0]}}));
    // A ball on a rope, and a chain of two rope links.
    let p = post(app, "post_rope", -2.0, 8.0);
    let bob = body(app, "bob", -0.5, 8.0, 0.0, json!({"circle": {"radius": 0.3 * s}}), json!({}), json!({}));
    joint(app, "rope", p, bob, json!({"rope": {"length": 1.5 * s}}));
    let link = body(app, "link", 4.0, 8.0, 0.0, json!({"capsule": {"half_height": 0.3 * s, "radius": 0.1 * s}}), json!({}), json!({}));
    let end = body(app, "end", 5.0, 8.0, 0.0, cuboid(0.3, 0.3), json!({}), json!({"friction": 0.9}));
    let p = post(app, "post_chain", 3.0, 8.0);
    joint(app, "chain_0", p, link, json!({"rope": {"length": 1.2 * s}}));
    joint(app, "chain_1", link, end, json!({"rope": {"length": 1.1 * s, "anchor_a": [0.0, -0.3 * s]}}));
    // An elevator: a slider with limits and a servo; a rider on it.
    let platform = body(app, "platform", 16.0, 1.0, 0.0, cuboid(1.5, 0.2), json!({"can_sleep": false}), json!({}));
    joint(
        app,
        "elevator",
        floor,
        platform,
        json!({"prismatic": {"axis": [0.0, 1.0], "anchor_a": [16.0 * s, 1.5 * s], "limits": [0.0, 2.0 * s],
                             "motor": {"target_pos": 5.0 * s, "stiffness": 100.0, "damping": 20.0}}}),
    );
    body(app, "rider", 16.2, 1.6, 0.0, json!({"circle": {"radius": 0.4 * s}}), json!({}), json!({"restitution": 0.3}));
    // Loose bodies.
    body(app, "bouncy", -3.0, 4.0, 0.0, json!({"circle": {"radius": 0.4 * s}}), json!({}), json!({"restitution": 0.6}));
    body(app, "quiet", 0.5, 5.0, 0.4, cuboid(0.5, 0.3), json!({}), json!({"signals": false}));
    body(app, "slider", -19.0, 3.2, 0.0, json!({"circle": {"radius": 0.3 * s}}), json!({"ccd": true}), json!({"friction": 0.1}));
    let part = |x0: f32, y0: f32, x1: f32, y1: f32| json!([[x0 * s, y0 * s], [x1 * s, y0 * s], [x1 * s, y1 * s], [x0 * s, y1 * s]]);
    body(
        app,
        "angle",
        8.0,
        3.5,
        0.8,
        json!({"convex_parts": {"parts": [part(-0.6, -0.6, 0.6, -0.3), part(-0.6, -0.3, -0.3, 0.6)]}}),
        json!({}),
        json!({}),
    );
    for i in 0..4 {
        body(app, &format!("stack_{i}"), 20.0, 0.5 + 1.05 * i as f32, 0.0, cuboid(0.5, 0.5), json!({}), json!({}));
    }
    body(
        app,
        "wedge",
        20.3,
        7.0,
        -0.4,
        json!({"polygon": {"points": [[-0.5 * s, -0.5 * s], [0.5 * s, -0.5 * s], [-0.5 * s, 0.5 * s]]}}),
        json!({}),
        json!({"friction": 0.2}),
    );
}

/// Edits of the neutral scene while it runs (a Tick system before `physics.sync`).
fn neutral_script(app: &mut App, s: f32) {
    let find = |app: &App, n: &str| app.world.find_by_name(n).first().copied();
    let unit = 800.0 * s * s * 9.81;
    match app.world.tick {
        40 => {
            if let Some(e) = find(app, "weld") {
                app.call("entity.patch", json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/fixed/angle", "value": 0.15}))
                    .expect("patch");
            }
        }
        70 => {
            if let Some(e) = find(app, "rope") {
                app.world.despawn(e);
            }
        }
        100 => {
            if let Some(e) = find(app, "tip") {
                app.world.despawn(e);
            }
        }
        130 => {
            if let Some(e) = find(app, "hinge") {
                app.call("physics.joint_motor", json!({"joint": e, "target_vel": -2.0})).expect("motor");
            }
        }
        160 => {
            if let Some(e) = find(app, "stack_0") {
                app.call("physics.apply_impulse", json!({"entity": e, "impulse": [2.0 * unit * 0.3, 0.0]})).expect("impulse");
            }
        }
        190 => {
            if let Some(e) = find(app, "bouncy") {
                app.call("entity.set", json!({"entity": e, "components": {"core.Transform2D": {"pos": [20.0 * s, 9.0 * s]}}}))
                    .expect("teleport");
            }
        }
        220 => {
            if let Some(e) = find(app, "elevator") {
                app.call(
                    "entity.patch",
                    json!({"entity": e, "component": "physics.Joint", "pointer": "/kind/prismatic/motor/target_pos", "value": 0.5 * s}),
                )
                .expect("patch");
            }
        }
        _ => {}
    }
}

const WORKSHOP_SETTINGS: &str = r#"{"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4, "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0}"#;

struct NeutralScript(f32);
impl Plugin for NeutralScript {
    fn name(&self) -> &'static str {
        "test.neutral_script"
    }
    fn build(&self, app: &mut App) {
        let s = self.0;
        app.add_system(Stage::Tick, "test.neutral_script", 100, move |app| neutral_script(app, s));
    }
}

/// Scenes without a threshold and without a spring move as they did before joint loads,
/// impacts and springs existed. The numbers are digests of every pose and velocity after every
/// tick; they were taken with the sources of commit b16f063 (the last one before them, on the
/// crates.io rapier) compiled
/// into this test beside the current crate, both run tick by tick and compared bit for bit
/// (poses, velocities and the signal log), and are pinned here so that the comparison stays.
#[test]
fn golden_motion_without_thresholds_and_springs_is_as_before_them() {
    const START: u64 = 0xcbf2_9ce4_8422_2325;
    let fold = |app: &mut App, ticks: u64| {
        let mut h = START;
        for _ in 0..ticks {
            run(app, 1);
            h = motion_digest(app, h);
        }
        format!("{h:016x}")
    };
    // The golden demo of tests/determinism.rs, with its script.
    let mut demo = app();
    build_demo(&mut demo);
    assert_eq!(fold(&mut demo, DEMO_TICKS), "8be95b6e8840e99c", "the golden demo");
    for (name, settings, s, want) in
        [("workshop", WORKSHOP_SETTINGS, 0.03f32, "6149e3b49d21ed57"), ("defaults", "{}", 1.0, "c1610e8b62cb066e")]
    {
        let mut app = app();
        call(&mut app, "physics.settings", serde_json::from_str(settings).expect("settings"));
        app.add_plugin(NeutralScript(s));
        neutral_scene(&mut app, s);
        assert_eq!(fold(&mut app, 300), want, "{name}");
    }
}
