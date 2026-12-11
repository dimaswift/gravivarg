//! What the dock and sense tests share (tests/dock.rs, tests/dock_state.rs, tests/sense.rs): a
//! package of test kinds (a plug, a block with a socket on its top edge: data, not code), and
//! ears for the signals docks and watches send.
#![allow(dead_code)]
use crate::stress::*;
use gv_core::{App, Entity, Signal, Stage, Value, json};
use gv_engine::Engine;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// A brass plug, 6 × 3 mm (1.07 g), tagged "power": `dk:/prefabs/kinds/plug.prefab.json`.
pub const PLUG: &str = r#"{
  "doc": "Test plug, 6 x 3 mm, brass: docks into a socket that accepts \"power\" (its +x goes in)",
  "meta": {"kind": {"order": 900, "radius": 0.0034}},
  "components": {
    "body.Body": {"material": "brass", "volume": 1.26e-07},
    "build.Part": {"sockets": []},
    "dock.Plug": {"tag": "power"},
    "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.003, 0.0015]}}, "friction": 0.5, "layer": 1, "mask": 4294967295},
    "physics.MassProps": {"mass": 0.001071, "center": [0.0, 0.0]},
    "physics.RigidBody": {"kind": "dynamic", "linear_damping": 0.0, "angular_damping": 0.0},
    "render.Visual": {"mesh": "builtin:/prim/box?w=0.006&h=0.003&d=0.004&bevel=0.0004", "material": "pm/brass"}
  }
}"#;

/// A wooden block 24 × 24 mm with a "power" socket in the middle of its top edge (its way out
/// is up): a machine kind of two entities, `dk:/prefabs/kinds/socket_block.prefab.json`. The
/// socket's point, where a docked plug's origin is held, is 3 mm above the edge: a plug (6 mm
/// long) stands on the edge, not in the block, and comes out without pushing against it. Its
/// look is the file's: the slot drawn 5 mm back from the point, in the edge.
pub const SOCKET_BLOCK: &str = r#"{
  "doc": "Test: a wooden block, 24 x 24 mm, with a power socket on its top edge",
  "meta": {"kind": {"order": 901, "radius": 0.017}},
  "entities": [
    {
      "name": "body",
      "components": {
        "body.Body": {"material": "wood", "volume": 8.571428e-06, "friction": 0.7},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.012, 0.012]}}, "friction": 0.7, "layer": 1, "mask": 4294967295},
        "physics.MassProps": {"mass": 0.006, "center": [0.0, 0.0]},
        "physics.RigidBody": {"kind": "dynamic", "linear_damping": 0.0, "angular_damping": 0.0},
        "render.Visual": {"mesh": "builtin:/prim/box?w=0.024&h=0.024&d=0.007&bevel=0.0008", "material": "pm/wood"}
      }
    },
    {
      "name": "socket",
      "components": {
        "dock.Socket": {"host": "@body", "local": [0.0, 0.015], "dir": [0.0, 1.0], "accepts": "power"},
        "render.Visual": {"mesh": "builtin:/prim/box?w=0.004&h=0.007&d=0.003&bevel=0.0005", "material": "pm/steel_painted?tint=#8c9199", "offset": [-0.005, 0.0]}
      }
    }
  ]
}"#;

/// `dk:/scripts/ear.lua`: counts the signals its entity (or its machine, through the relay)
/// hears, by name, in `vars.heard`.
pub const EAR: &str = r#"
function on_signal(self, name, data)
	local v = self.vars
	v.heard = v.heard or {}
	v.heard[name] = (v.heard[name] or 0) + 1
end
"#;

/// The socket block's socket point above its middle, m: 3 mm over its top edge.
pub const TOP: f32 = 0.015;

/// A package root with the test kinds (one per test and target).
pub fn dock_package(name: &str) -> PathBuf {
    let root = tmp(&format!("dock_{name}"));
    package(
        &root,
        "dk",
        &[
            ("prefabs/kinds/plug.prefab.json", PLUG.into()),
            ("prefabs/kinds/socket_block.prefab.json", SOCKET_BLOCK.into()),
            ("scripts/ear.lua", EAR.into()),
        ],
    );
    root
}

/// A paused engine with the test kinds and the workshop's solver settings; no gravity unless
/// `gravity`.
pub fn dock_engine(name: &str, gravity: bool) -> Engine {
    let root = dock_package(name);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    if !gravity {
        call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    }
    e
}

/// A socket block at `at` on `layer`, held fixed: (host, socket).
pub fn host(app: &mut App, at: [f32; 2], layer: i32) -> (Entity, Entity) {
    let r = call(app, "build.spawn", json!({"kind": "socket_block", "pos": at, "layer": layer}));
    let es: Vec<Entity> = r["entities"].as_array().unwrap().iter().map(ent).collect();
    let (h, s) = (es[0], es[1]);
    assert!(app.world.has::<gravivarg::dock::Socket>(s), "{r}");
    call(app, "entity.patch", json!({"entity": h, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    (h, s)
}

/// The socket block's socket point: 3 mm over the middle of its top edge.
pub fn socket_point(at: [f32; 2]) -> [f32; 2] {
    [at[0], at[1] + TOP]
}

/// A plug at `at` on `layer`, turned `rot` (-pi/2: pointing down, into a socket on a top edge),
/// whatever is in the way.
pub fn plug_at(app: &mut App, at: [f32; 2], layer: i32, rot: f32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": "plug", "pos": at, "layer": layer, "rot": rot, "force": true}))["entity"])
}

/// A plug standing over the socket of a block at `block`, pointing down, its origin 3 mm +
/// `gap` above the socket point (its lower end `gap` above where it is held docked).
pub fn plug_over(app: &mut App, block: [f32; 2], layer: i32, gap: f32) -> Entity {
    let p = socket_point(block);
    plug_at(app, [p[0], p[1] + 0.003 + gap], layer, -std::f32::consts::FRAC_PI_2)
}

/// What a tick said: (tick, to, signal, data). Ticks counted as `sim.step` counts them: the
/// first is 1.
pub type Said = Rc<RefCell<Vec<(u64, Entity, String, Value)>>>;

/// Listen for the signals named `names` (a system at the start of PostTick).
pub fn ears(app: &mut App, names: &'static [&'static str]) -> Said {
    let heard: Said = Rc::new(RefCell::new(Vec::new()));
    let into = heard.clone();
    app.add_system(Stage::PostTick, "test.ears", 1, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<Signal>().iter().filter(|s| names.contains(&s.name.as_ref())) {
            into.borrow_mut().push((tick, s.entity, s.name.to_string(), s.data.clone()));
        }
    });
    heard
}

/// The signals named `name` that were said, (tick, to, data).
pub fn said(s: &Said, name: &str) -> Vec<(u64, Entity, Value)> {
    s.borrow().iter().filter(|x| x.2 == name).map(|x| (x.0, x.1, x.3.clone())).collect()
}

/// The bursts of `effect.recent` of `effect`: (tick as `sim.step` counts it, source, entity).
pub fn bursts(app: &mut App, effect: &str) -> Vec<(u64, String, Value)> {
    let r = call(app, "effect.recent", json!({"limit": 256}));
    r["bursts"]
        .as_array()
        .unwrap_or_else(|| panic!("effect.recent: {r}"))
        .iter()
        .filter(|b| b["effect"] == effect)
        .map(|b| (u(&b["tick"]) + 1, b["source"].as_str().unwrap_or("").to_string(), b["entity"].clone()))
        .collect()
}

/// A socket's state: (plug, joint).
pub fn pair(app: &App, s: Entity) -> (Option<Entity>, Option<Entity>) {
    let x = app.world.get::<gravivarg::dock::Socket>(s).unwrap_or_else(|| panic!("{s} has no socket"));
    (x.plug, x.joint)
}

/// A plug's state: (socket, to, from).
pub fn plug_state(app: &App, p: Entity) -> (Option<Entity>, Option<Entity>, Option<Entity>) {
    let x = app.world.get::<gravivarg::dock::Plug>(p).unwrap_or_else(|| panic!("{p} has no plug"));
    (x.socket, x.to, x.from)
}

/// No component value anywhere holds a number that is not finite.
pub fn all_finite(app: &App) {
    fn walk(v: &Value) -> bool {
        match v {
            Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
            Value::Array(a) => a.iter().all(walk),
            Value::Object(o) => o.values().all(walk),
            _ => true,
        }
    }
    for e in app.world.entities() {
        for c in app.world.components_of(e) {
            let v = app.world.get_json(e, c).unwrap();
            assert!(walk(&v), "{e} {c}: {v}");
        }
    }
}
