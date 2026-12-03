//! Shared test helpers: app setup, spawning through the API (like an agent would), and the
//! golden demo scene used by the determinism / snapshot tests.
#![allow(dead_code)]
use gv_assets::{Assets, Collider2D};
use gv_core::{App, Entity, JsonSchema, Plugin, Resource, Signal, Stage, Transform2D, Value, json};
use gv_physics::PhysicsPlugin;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// App with assets (no roots: in-memory only), physics and the signal recorder.
pub fn app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(gv_assets::AssetsPlugin { roots: vec![] });
    app.add_plugin(PhysicsPlugin::default());
    app.add_plugin(SignalRecorder);
    app
}

/// Spawn through `entity.spawn` (all-or-nothing JSON, exactly what agents send).
pub fn spawn(app: &mut App, name: &str, comps: Value) -> Entity {
    let r = app.call("entity.spawn", json!({"name": name, "components": comps})).unwrap_or_else(|e| panic!("spawn {name}: {e}"));
    ent(&r["entity"])
}

pub fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

pub fn named(app: &App, name: &str) -> Entity {
    *app.world.find_by_name(name).first().unwrap_or_else(|| panic!("no entity named {name}"))
}

pub fn tf(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).expect("Transform2D")
}

pub fn pos(app: &App, e: Entity) -> [f32; 2] {
    tf(app, e).pos
}

pub fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Run `n` ticks and fail on any system panic.
pub fn run(app: &mut App, n: u64) {
    let done = app.step(n);
    assert_eq!(done, n, "sim stopped early: {:?}", app.last_panic);
    assert!(app.last_panic.is_none(), "system panicked: {:?}", app.last_panic);
}

// ------------------------------------------------------------------------------------ signals

/// Every physics signal seen so far, folded in PostTick (before the event queues are cleared).
/// A serialized resource, so it is part of the state hash and of snapshots.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug)]
pub struct SignalLog {
    pub count: u64,
    /// FNV-1a over the JSON of every signal, in delivery order.
    pub hash: u64,
    /// "<entity> <name>" → count.
    pub by_entity: BTreeMap<String, u64>,
    /// Last signal data (JSON text) per "<entity> <name>".
    pub last: BTreeMap<String, String>,
}
impl Resource for SignalLog {
    const NAME: &'static str = "test.SignalLog";
}

impl SignalLog {
    pub fn count(&self, e: Entity, name: &str) -> u64 {
        self.by_entity.get(&format!("{e} {name}")).copied().unwrap_or(0)
    }
    pub fn last(&self, e: Entity, name: &str) -> Option<Value> {
        self.last.get(&format!("{e} {name}")).map(|s| serde_json::from_str(s).expect("json"))
    }
}

pub struct SignalRecorder;
impl Plugin for SignalRecorder {
    fn name(&self) -> &'static str {
        "test.signals"
    }
    fn build(&self, app: &mut App) {
        app.world.register_resource::<SignalLog>("test: folded physics signals");
        app.add_system(Stage::PostTick, "test.record_signals", 0, |app| {
            let sigs: Vec<Signal> = app.events::<Signal>().to_vec();
            let mut log = app.world.resource_mut::<SignalLog>();
            for s in sigs {
                let txt = serde_json::to_string(&s).expect("signal json");
                let seed = if log.hash == 0 { 0xcbf29ce484222325u64 } else { log.hash };
                log.hash = txt.bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
                log.count += 1;
                let key = format!("{} {}", s.entity, s.name);
                *log.by_entity.entry(key.clone()).or_default() += 1;
                log.last.insert(key, s.data.to_string());
            }
        });
    }
}

pub fn signals(app: &App) -> SignalLog {
    app.world.resource::<SignalLog>().clone()
}

// ------------------------------------------------------------------------------------ geometry

/// The 8 unit directions at multiples of 45°, built with sqrt only (IEEE-exact everywhere; no
/// platform sin/cos in test data either).
pub fn dirs8() -> [[f32; 2]; 8] {
    let s = 0.5f32.sqrt();
    [[1.0, 0.0], [s, s], [0.0, 1.0], [-s, s], [-1.0, 0.0], [-s, -s], [0.0, -1.0], [s, -s]]
}

fn scale(d: [f32; 2], r: f32) -> [f32; 2] {
    [d[0] * r, d[1] * r]
}

/// The 12 unit directions at multiples of 30° (sqrt only, like [`dirs8`]).
pub fn dirs12() -> [[f32; 2]; 12] {
    let c = 3.0f32.sqrt() / 2.0;
    [
        [1.0, 0.0],
        [c, 0.5],
        [0.5, c],
        [0.0, 1.0],
        [-0.5, c],
        [-c, 0.5],
        [-1.0, 0.0],
        [-c, -0.5],
        [-0.5, -c],
        [0.0, -1.0],
        [0.5, -c],
        [c, -0.5],
    ]
}

/// Gear: 12-gon hub (r = 1) + 12 tapered teeth from r = 0.9 (0.24 wide) to 1.25 (0.08 wide).
/// Two of them mesh at a centre distance of 2.35 with one rotated by half a pitch (pi/12).
pub fn gear_parts() -> Vec<Vec<[f32; 2]>> {
    let d = dirs12();
    let mut parts: Vec<Vec<[f32; 2]>> = vec![d.iter().map(|v| scale(*v, 1.0)).collect()];
    for v in d {
        let n = [-v[1], v[0]];
        let p = |r: f32, s: f32| [v[0] * r + n[0] * s, v[1] * r + n[1] * s];
        parts.push(vec![p(0.9, -0.12), p(1.25, -0.04), p(1.25, 0.04), p(0.9, 0.12)]);
    }
    parts
}

/// Closed ring (annulus) from 8 convex trapezoids: the hole stays empty.
pub fn ring_parts(inner: f32, outer: f32) -> Vec<Vec<[f32; 2]>> {
    let d = dirs8();
    (0..8).map(|k| vec![scale(d[k], inner), scale(d[k], outer), scale(d[(k + 1) % 8], outer), scale(d[(k + 1) % 8], inner)]).collect()
}

// ------------------------------------------------------------------------------------ demo

/// Golden demo: box stack, motorized gear pair (asset colliders, teeth mesh by contact),
/// motorized slider-crank (revolute + prismatic loop), elevator (prismatic with limits + servo
/// past the limit), washer (convex_parts plate with a hole: one ball falls THROUGH, one rests on
/// it), captive ball inside a falling ring, a sensor under the hole, a kinematic pusher.
/// Scripted events (DemoScript): despawns, a teleport, gravity change, impulse, motor change.
pub fn build_demo(app: &mut App) {
    app.add_plugin(DemoScript);
    {
        let mut assets = app.world.runtime_mut::<Assets>().expect("Assets runtime");
        let gear = Collider2D { convex_parts: gear_parts(), ..Default::default() };
        assets.insert_collider("test:/gear.gvcol", gear.clone()).unwrap();
        // Second gear goes through the cooked-bytes path (.gvcol decode).
        assets.insert_bytes("test:/gear_b.gvcol", gv_assets::encode_collider(&gear)).unwrap();
    }
    let ground = spawn(
        app,
        "ground",
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [30.0, 0.5]}}}}),
    );
    for i in 0..6 {
        spawn(
            app,
            &format!("stack_{i}"),
            json!({"core.Transform2D": {"pos": [-8.0, 0.5 + i as f32]}, "physics.RigidBody": {},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
        );
    }
    // Gear pair (layer 2 only collides with layer 2).
    let gear_a = spawn(
        app,
        "gear_a",
        json!({"core.Transform2D": {"pos": [0.0, 4.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"asset": {"path": "test:/gear.gvcol"}}, "layer": 2, "mask": 2}}),
    );
    let gear_b = spawn(
        app,
        "gear_b",
        json!({"core.Transform2D": {"pos": [2.35, 4.0], "rot": 0.2617994}, "physics.RigidBody": {"angular_damping": 0.5},
               "physics.Collider": {"shape": {"asset": {"path": "test:/gear_b.gvcol"}}, "layer": 2, "mask": 2}}),
    );
    spawn(
        app,
        "gear_a_axle",
        json!({"physics.Joint": {"a": ground, "b": gear_a, "kind": {"revolute": {"anchor_a": [0.0, 4.5],
               "motor": {"target_vel": 2.0, "max_force": 200.0}}}}}),
    );
    spawn(app, "gear_b_axle", json!({"physics.Joint": {"a": ground, "b": gear_b, "kind": {"revolute": {"anchor_a": [2.35, 4.5]}}}}));
    // Slider-crank (layer 4).
    let wheel = spawn(
        app,
        "wheel",
        json!({"core.Transform2D": {"pos": [8.0, 3.0]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"circle": {"radius": 0.8}}, "layer": 4, "mask": 4}}),
    );
    let rod = spawn(
        app,
        "rod",
        json!({"core.Transform2D": {"pos": [10.1, 3.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.5, 0.1]}}, "layer": 4, "mask": 4}}),
    );
    let piston = spawn(
        app,
        "piston",
        json!({"core.Transform2D": {"pos": [11.6, 3.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.3, 0.3]}}, "layer": 4, "mask": 4}}),
    );
    spawn(
        app,
        "crank_axle",
        json!({"physics.Joint": {"a": ground, "b": wheel, "kind": {"revolute": {"anchor_a": [8.0, 3.5],
               "motor": {"target_vel": 3.0, "max_force": 500.0}}}}}),
    );
    spawn(
        app,
        "rod_joint",
        json!({"physics.Joint": {"a": wheel, "b": rod, "kind": {"revolute": {"anchor_a": [0.6, 0.0], "anchor_b": [-1.5, 0.0]}}}}),
    );
    spawn(app, "piston_pin", json!({"physics.Joint": {"a": rod, "b": piston, "kind": {"revolute": {"anchor_a": [1.5, 0.0]}}}}));
    spawn(
        app,
        "piston_rail",
        json!({"physics.Joint": {"a": ground, "b": piston, "kind": {"prismatic": {"axis": [1.0, 0.0], "anchor_a": [11.6, 3.5],
               "limits": [-1.3, 0.1]}}}}),
    );
    // Elevator: servo target beyond the upper limit; the limit wins.
    let platform = spawn(
        app,
        "platform",
        json!({"core.Transform2D": {"pos": [16.0, 1.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.8, 0.1]}}}}),
    );
    spawn(
        app,
        "elevator",
        json!({"physics.Joint": {"a": ground, "b": platform, "kind": {"prismatic": {"axis": [0.0, 1.0], "anchor_a": [16.0, 1.5],
               "limits": [0.0, 2.0], "motor": {"target_pos": 5.0, "stiffness": 100.0, "damping": 20.0}}}}}),
    );
    spawn(
        app,
        "rider",
        json!({"core.Transform2D": {"pos": [16.0, 1.36]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.25}}}}),
    );
    // Washer = a plate with a 1.2 m hole, from two convex parts (a convex hull would close it).
    spawn(
        app,
        "washer",
        json!({"core.Transform2D": {"pos": [-3.0, 6.0]}, "physics.Collider": {"shape": {"convex_parts": {"parts": [
            [[-2.5, -0.15], [-0.6, -0.15], [-0.6, 0.15], [-2.5, 0.15]],
            [[0.6, -0.15], [2.5, -0.15], [2.5, 0.15], [0.6, 0.15]]]}}}}),
    );
    spawn(
        app,
        "ball_hole",
        json!({"core.Transform2D": {"pos": [-3.0, 8.0]}, "physics.RigidBody": {"ccd": true}, "physics.Collider": {"shape": {"circle": {"radius": 0.3}}}}),
    );
    spawn(
        app,
        "ball_slab",
        json!({"core.Transform2D": {"pos": [-1.5, 8.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.3}}}}),
    );
    spawn(
        app,
        "sensor",
        json!({"core.Transform2D": {"pos": [-3.0, 3.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.8, 0.4]}}, "sensor": true}}),
    );
    // Closed ring with a captive ball in its hole.
    spawn(
        app,
        "ring",
        json!({"core.Transform2D": {"pos": [5.0, 7.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"convex_parts": {"parts": ring_parts(1.0, 1.4)}}}}),
    );
    spawn(
        app,
        "captive",
        json!({"core.Transform2D": {"pos": [5.0, 7.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.4}}}}),
    );
    // Kinematic pusher sliding right along the ground.
    spawn(
        app,
        "pusher",
        json!({"core.Transform2D": {"pos": [-14.0, 0.6]}, "physics.RigidBody": {"kind": "kinematic_velocity"},
               "physics.Velocity": {"linvel": [1.0, 0.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
    );
}

/// Scripted mid-run events of the demo (a Tick system, so restored snapshots replay them).
pub struct DemoScript;
impl Plugin for DemoScript {
    fn name(&self) -> &'static str {
        "test.demo_script"
    }
    fn build(&self, app: &mut App) {
        app.add_system(Stage::Tick, "test.demo_script", 100, |app| {
            let find = |app: &App, n: &str| app.world.find_by_name(n).first().copied();
            match app.world.tick {
                90 => {
                    if let Some(e) = find(app, "stack_2") {
                        app.world.despawn(e);
                    }
                }
                150 => {
                    // Teleport (external Transform2D write) the resting ball over the hole.
                    if let Some(e) = find(app, "ball_slab") {
                        app.world.insert(e, Transform2D { pos: [-3.0, 9.0], rot: 0.0 });
                    }
                }
                200 => {
                    if let Some(e) = find(app, "rod_joint") {
                        app.world.despawn(e);
                    }
                }
                260 => {
                    app.call("physics.set_gravity", json!({"gravity": [0.5, -6.0]})).expect("set_gravity");
                }
                300 => {
                    let ring = find(app, "ring").expect("ring");
                    app.call("physics.apply_impulse", json!({"entity": ring, "impulse": [3.0, 8.0]})).expect("impulse");
                    let axle = find(app, "gear_a_axle").expect("axle");
                    app.call("physics.joint_motor", json!({"joint": axle, "target_vel": -2.0})).expect("motor");
                }
                _ => {}
            }
        });
    }
}

/// Ticks the golden demo runs.
pub const DEMO_TICKS: u64 = 360;
