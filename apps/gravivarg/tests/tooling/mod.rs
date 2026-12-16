//! What the tool tests share (tests/tool.rs, tests/tool_state.rs): a package of test tools and
//! consumables (data, not code: the kinds and `tables/tools.json`), ears for the tool signals,
//! and the steps of a hand that takes a tool and works it.
#![allow(dead_code)]
use crate::stress::*;
use gv_core::{App, Entity, Signal, Stage, Value, json};
use gv_engine::Engine;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// The test tools: a welder (an electrode holder: loads rods, welds weldable parts that touch,
/// 30 ticks, the arc while it works), a driver (loads screws, bolts and nuts; takes a screw or
/// a bolt out and back in; joins stacked parts with a bolt and a nut, else with a screw), a
/// cutter (cuts a weld), a maker (removes a pellet at its tip, else makes one) and a wand (hands
/// the work to its script).
pub const TOOLS: &str = r#"{
  "doc": "Test tools (tests/tooling/mod.rs)",
  "tools": {
    "test_welder": {
      "doc": "An electrode holder: load a rod, weld two weldable parts that touch",
      "tip": [0.02, 0.0],
      "reach": 0.006,
      "grip": {"at": [-0.01, 0.0], "angle": 0.0},
      "holds": {"test_rod": 3},
      "shows": {"test_rod": {"mesh": "builtin:/prim/box?w=0.012&h=0.0015&d=0.0015", "material": "pm/steel_brushed", "at": [0.012, 0.0]}},
      "verbs": [
        {"load": {"kinds": ["test_rod"]}},
        {"join": {"targets": "touching", "uses": {"test_rod": 1}, "makes": {"kind": "weld", "strength": 5.0}, "ticks": 30, "needs": "weldable", "effect": "arc"}}
      ]
    },
    "test_driver": {
      "doc": "A screwdriver: screws, bolts and nuts",
      "tip": [0.02, 0.0],
      "reach": 0.004,
      "grip": {"at": [-0.01, 0.0]},
      "holds": {"test_screw": 4, "test_bolt": 2, "test_nut": 2},
      "verbs": [
        {"load": {"kinds": ["test_screw", "test_bolt", "test_nut"]}},
        {"unjoin": {"kinds": ["screw", "bolt"], "ticks": 10, "returns": "loaded"}},
        {"join": {"targets": "stacked", "uses": {"test_bolt": 1, "test_nut": 1}, "makes": {"kind": "bolt", "strength": 40.0}, "ticks": 30}},
        {"join": {"targets": "stacked", "uses": {"test_screw": 1}, "makes": {"kind": "screw", "stress": {"break_force": 20.0, "break_torque": 0.05}}, "ticks": 20}}
      ]
    },
    "test_cutter": {
      "tip": [0.02, 0.0],
      "reach": 0.006,
      "verbs": [{"unjoin": {"kinds": ["weld"], "ticks": 5}}]
    },
    "test_maker": {
      "tip": [0.025, 0.0],
      "reach": 0.004,
      "verbs": [{"destroy": {"kinds": ["test_pellet"], "ticks": 2}}, {"spawn": {"kind": "test_pellet", "ticks": 3}}]
    },
    "test_wand": {
      "tip": [0.02, 0.0],
      "reach": 0.01,
      "verbs": [{"signal": {"name": "probe", "ticks": 3}}]
    }
  }
}"#;

/// A tool kind: a steel box 30 × 6 mm with `tool.Tool {def}` (and `extra` components).
pub fn tool_kind(def: &str, order: u32, tint: &str, extra: &str) -> String {
    format!(
        r#"{{
  "doc": "Test tool {def}",
  "meta": {{"kind": {{"order": {order}, "radius": 0.016, "box": [0.015, 0.003]}}}},
  "components": {{
    "body.Body": {{"material": "steel", "volume": 7.2e-07}},
    "build.Part": {{"sockets": []}},
    "tool.Tool": {{"def": "{def}"}},
    "physics.Collider": {{"shape": {{"cuboid": {{"half_extents": [0.015, 0.003]}}}}, "friction": 0.5, "layer": 1, "mask": 4294967295}},
    "physics.MassProps": {{"mass": 0.00565, "center": [0.0, 0.0]}},
    "physics.RigidBody": {{"kind": "dynamic", "linear_damping": 0.0, "angular_damping": 0.0}},
    "render.Visual": {{"mesh": "builtin:/prim/box?w=0.03&h=0.006&d=0.006&bevel=0.0006", "material": "pm/steel_painted?tint={tint}"}}{extra}
  }}
}}"#
    )
}

/// A small part: a box of `half` extents, of `material`.
pub fn small_kind(doc: &str, order: u32, half: [f32; 2], material: &str, look: &str) -> String {
    let (w, h) = (half[0] * 2.0, half[1] * 2.0);
    let volume = w * h * 0.004;
    let radius = (half[0] * half[0] + half[1] * half[1]).sqrt() + 0.0005;
    format!(
        r#"{{
  "doc": "{doc}",
  "meta": {{"kind": {{"order": {order}, "radius": {radius}, "box": [{}, {}]}}}},
  "components": {{
    "body.Body": {{"material": "{material}", "volume": {volume}}},
    "build.Part": {{"sockets": []}},
    "physics.Collider": {{"shape": {{"cuboid": {{"half_extents": [{}, {}]}}}}, "friction": 0.6, "layer": 1, "mask": 4294967295}},
    "physics.MassProps": {{"mass": 0.001, "center": [0.0, 0.0]}},
    "physics.RigidBody": {{"kind": "dynamic", "linear_damping": 0.0, "angular_damping": 0.0}},
    "render.Visual": {{"mesh": "builtin:/prim/box?w={w}&h={h}&d=0.004&bevel=0.0003", "material": "{look}"}}
  }}
}}"#,
        half[0], half[1], half[0], half[1]
    )
}

/// `tl:/scripts/wand.lua`: counts what its tool hears, by name, in `vars.heard`; keeps the last
/// `tool_work` in `vars.last`.
pub const WAND: &str = r#"
function on_signal(self, name, data)
	local v = self.vars
	v.heard = v.heard or {}
	v.heard[name] = (v.heard[name] or 0) + 1
	if name == "tool_work" then v.last = data end
end
"#;

/// The files of the test package `tl`.
pub fn files() -> Vec<(&'static str, String)> {
    vec![
        ("tables/tools.json", TOOLS.to_string()),
        ("prefabs/kinds/test_welder.prefab.json", tool_kind("test_welder", 950, "#2c6fc8", "")),
        ("prefabs/kinds/test_driver.prefab.json", tool_kind("test_driver", 951, "#c8a22c", "")),
        ("prefabs/kinds/test_cutter.prefab.json", tool_kind("test_cutter", 952, "#c82c2c", "")),
        ("prefabs/kinds/test_maker.prefab.json", tool_kind("test_maker", 953, "#2cc86f", "")),
        (
            "prefabs/kinds/test_wand.prefab.json",
            tool_kind("test_wand", 954, "#8c2cc8", ",\n    \"script.Script\": {\"src\": \"tl:/scripts/wand.lua\"}"),
        ),
        ("prefabs/kinds/test_rod.prefab.json", small_kind("Test weld rod", 960, [0.008, 0.001], "steel", "pm/steel_brushed")),
        ("prefabs/kinds/test_screw.prefab.json", small_kind("Test screw", 961, [0.0015, 0.0015], "steel", "pm/steel_brushed")),
        ("prefabs/kinds/test_bolt.prefab.json", small_kind("Test bolt", 962, [0.0015, 0.0015], "steel", "pm/steel_cast")),
        ("prefabs/kinds/test_nut.prefab.json", small_kind("Test nut", 963, [0.0015, 0.0015], "brass", "pm/brass")),
        ("prefabs/kinds/test_pellet.prefab.json", small_kind("Test pellet", 964, [0.002, 0.002], "steel", "pm/steel_cast")),
        ("prefabs/kinds/test_plate.prefab.json", small_kind("Test plate, steel", 965, [0.01, 0.005], "steel", "pm/steel_brushed")),
        ("scripts/wand.lua", WAND.to_string()),
    ]
}

/// A package root with the test tools (one per test and target).
pub fn tool_package(name: &str) -> PathBuf {
    let root = tmp(&format!("tool_{name}"));
    package(&root, "tl", &files());
    root
}

/// A paused engine with the test tools and the workshop's solver settings, without gravity:
/// what is put somewhere stays there.
pub fn tool_engine(name: &str) -> Engine {
    let root = tool_package(name);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// A tool's def tip, [x, y] m in its frame.
pub fn tip_of(app: &mut App, def: &str) -> [f32; 2] {
    let k = call(app, "tool.kit", json!({}));
    let t = &k["tools"][def]["tip"];
    [f(&t[0]), f(&t[1])]
}

/// A tool of `kind` (its def is the kind's name) turned `rot`, put so that its tip is at `tip`.
pub fn tool_at(app: &mut App, kind: &str, tip: [f32; 2], layer: i32, rot: f32) -> Entity {
    let local = tip_of(app, kind);
    let (s, c) = (rot.sin(), rot.cos());
    let at = [tip[0] - (c * local[0] - s * local[1]), tip[1] - (s * local[0] + c * local[1])];
    let e = ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "rot": rot}))["entity"]);
    assert!(app.world.has::<gravivarg::tool::Tool>(e), "{kind} is a tool");
    e
}

/// Move a tool so that its tip is at `tip` (a teleport), at rest.
pub fn move_tip(app: &mut App, tool: Entity, tip: [f32; 2]) {
    let kind = app.world.get::<gravivarg::tool::Tool>(tool).unwrap().def.clone();
    let local = tip_of(app, &kind);
    let rot = tf(app, tool).rot;
    let (s, c) = (rot.sin(), rot.cos());
    let at = [tip[0] - (c * local[0] - s * local[1]), tip[1] - (s * local[0] + c * local[1])];
    call(app, "entity.patch", json!({"entity": tool, "component": "core.Transform2D", "pointer": "/pos", "value": at}));
    // A tool `tool.use` holds still (`tool.Steady`) is kinematic: it is where it is written.
    if app.world.get_json(tool, "physics.RigidBody").is_ok_and(|b| b["kind"] == "dynamic") {
        call(app, "physics.set_velocity", json!({"entity": tool, "linvel": [0.0, 0.0], "angvel": 0.0}));
    }
}

pub fn tool_info(app: &mut App, tool: Entity) -> Value {
    call(app, "tool.info", json!({"tool": tool}))
}

pub fn note(app: &mut App, tool: Entity) -> String {
    tool_info(app, tool)["note"].as_str().unwrap().to_string()
}

pub fn loaded(app: &mut App, tool: Entity, kind: &str) -> u64 {
    tool_info(app, tool)["loaded"].get(kind).and_then(Value::as_u64).unwrap_or(0)
}

/// Work a tool for `ticks` (tool.use), then step them.
pub fn work(app: &mut App, tool: Entity, ticks: u32) {
    call(app, "tool.use", json!({"tool": tool, "ticks": ticks}));
    step(app, ticks as u64);
}

/// Two steel plates on `layer`, one on the other (20 × 10 mm each, touching along y =
/// `at[1]`), centred on x = `at[0]`; the seam's left end is 10 mm left of it.
pub fn plates(app: &mut App, at: [f32; 2], layer: i32) -> (Entity, Entity) {
    (spawn(app, "test_plate", [at[0], at[1] - 0.005], layer), spawn(app, "test_plate", [at[0], at[1] + 0.005], layer))
}

/// Where a tool coming from the left touches a seam at `at` of [`plates`]: 2 mm left of it.
pub fn seam_tip(at: [f32; 2]) -> [f32; 2] {
    [at[0] - 0.012, at[1]]
}

/// The connectors of `kind` (weld, screw, bolt...) in the world.
pub fn connectors(app: &mut App, kind: &str) -> Vec<Entity> {
    let r = call(app, "joint.list", json!({}));
    r["connectors"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).map(|c| ent(&c["connector"])).collect()
}

/// The parts of `kind` in the world.
pub fn parts(app: &mut App, kind: &str) -> Vec<Entity> {
    let r = call(app, "world.query", json!({"with": ["build.Part"], "include": ["build.Part"], "limit": 4096}));
    r["entities"].as_array().unwrap().iter().filter(|x| x["components"]["build.Part"]["kind"] == kind).map(|x| ent(&x["entity"])).collect()
}

pub type Said = Rc<RefCell<Vec<(u64, Entity, String, Value)>>>;

/// Every signal named in `names`, as it is sent: (tick as `sim.step` counts it, to, name, data).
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

pub const TOOL_SIGNALS: &[&str] = &["tool_started", "tool_done", "tool_refused", "tool_work"];

// ------------------------------------------------------------------------------------ hands

pub fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

/// Player `player`'s hand appears solid at `at` (a free spot) and grabs what it touches there.
pub fn take(app: &mut App, player: u32, at: [f32; 2], layer: i32) -> Entity {
    call(app, "hand.move", json!({"player": player, "to": at}));
    step(app, 1);
    let h = ent(&hand(app, player)["entity"]);
    let now = hand(app, player)["layer"].as_i64().unwrap() as i32;
    for _ in 0..(layer - now).abs() {
        call(app, "hand.hop", json!({"player": player, "delta": (layer - now).signum()}));
        step(app, 1);
    }
    call(app, "hand.materialize", json!({"player": player, "on": true}));
    step(app, 2);
    assert_eq!(hand(app, player)["solid"], json!(true), "{}", hand(app, player));
    call(app, "hand.grab", json!({"player": player, "on": true}));
    step(app, 1);
    h
}

/// Move the hand of `player`, holding a tool by its grip (rot 0), so that the tool's tip goes
/// to `tip`, and let it settle.
pub fn carry_tip(app: &mut App, player: u32, def: &str, tip: [f32; 2]) {
    let k = call(app, "tool.kit", json!({}));
    let (t, g) = (&k["tools"][def]["tip"], &k["tools"][def]["grip"]["at"]);
    let to = [tip[0] - (f(&t[0]) - f(&g[0])), tip[1] - (f(&t[1]) - f(&g[1]))];
    call(app, "hand.move", json!({"player": player, "to": to}));
    step(app, 90);
}
