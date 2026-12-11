//! What the power tests share (tests/power.rs, tests/power_state.rs): rigs made of the dock
//! tests' plain parts (a socket block, a plug) with power components put on them by
//! `entity.set`: data, not code. No device kind exists yet; these are the test's own.
#![allow(dead_code)]
use crate::docks::*;
use crate::stress::*;
use gravivarg::power::{Load, Motor, Source, Switch, Wire};
use gv_core::{App, Entity, Value, json};
use gv_engine::Engine;

/// A paused engine with the dock tests' kinds (`plug`, `socket_block`), the workshop's solver
/// settings, and gravity 0.981 when `gravity`.
pub fn power_engine(name: &str, gravity: bool) -> Engine {
    dock_engine(&format!("pw_{name}"), gravity)
}

/// Put components on an entity.
pub fn put(app: &mut App, e: Entity, components: Value) {
    call(app, "entity.set", json!({"entity": e, "components": components}));
}

/// A plain entity with `components`.
pub fn thing(app: &mut App, name: &str, components: Value) -> Entity {
    ent(&call(app, "entity.spawn", json!({"name": name, "components": components}))["entity"])
}

/// A fixed socket block at `at` whose socket has a port onto the node `node` (None: the block):
/// (block, socket).
pub fn device(app: &mut App, at: [f32; 2], layer: i32, node: Option<Entity>) -> (Entity, Entity) {
    let (h, s) = host(app, at, layer);
    put(app, s, json!({"power.Port": {"node": node.unwrap_or(h)}}));
    (h, s)
}

/// A battery: a fixed socket block with `power.Source` (its node: the block), its socket a port:
/// (block, socket).
pub fn battery(app: &mut App, at: [f32; 2], layer: i32, volts: f64, ohms: f64, capacity: f64, charge: f64) -> (Entity, Entity) {
    let (h, s) = device(app, at, layer, None);
    put(app, h, json!({"power.Source": {"voltage": volts, "resistance": ohms, "capacity": capacity, "charge": charge, "node": h}}));
    (h, s)
}

/// A lamp: a fixed socket block with `power.Load` (its node: the block): (block, socket).
pub fn lamp(app: &mut App, at: [f32; 2], layer: i32, ohms: f64, rated: f64) -> (Entity, Entity) {
    let (h, s) = device(app, at, layer, None);
    put(app, h, json!({"power.Load": {"resistance": ohms, "rated": rated, "node": h}}));
    (h, s)
}

/// Another socket on `host`, at `local` (its way out `dir`), a port onto `node`.
pub fn socket_on(app: &mut App, host: Entity, local: [f32; 2], dir: [f32; 2], node: Entity) -> Entity {
    thing(
        app,
        "socket",
        json!({"dock.Socket": {"host": host, "local": local, "dir": dir, "accepts": "power"}, "power.Port": {"node": node}}),
    )
}

/// A wire of two spawned plugs between sockets `a` and `b` (`power.wire`); docked after the
/// next tick. Returns the wire (the rope) and its plugs.
pub fn wire(app: &mut App, a: Entity, b: Entity) -> (Entity, [Entity; 2]) {
    let r = call(app, "power.wire", json!({"a": a, "b": b, "kind": "plug"}));
    (ent(&r["wire"]), [ent(&r["plugs"][0]), ent(&r["plugs"][1])])
}

/// A part of `kind` at `at` on a motor pin of the board (`build.axle {motor}`, parked), made an
/// electric motor (`power.Motor`) on the node `node` (None: the pin): (part, pin).
pub fn motor(app: &mut App, kind: &str, at: [f32; 2], layer: i32, m: Value, node: Option<Entity>) -> (Entity, Entity) {
    let part = spawn(app, kind, at, layer);
    let r = call(app, "build.axle", json!({"at": at, "part": part, "motor": true, "speed": 0.0}));
    let pin = ent(&r["pin"]);
    let mut m = m;
    m["node"] = json!(node.unwrap_or(pin));
    put(app, pin, json!({"power.Motor": m}));
    (part, pin)
}

pub fn source(app: &App, e: Entity) -> Source {
    app.world.get_cloned::<Source>(e).unwrap_or_else(|| panic!("{e} has no power.Source"))
}

pub fn load_of(app: &App, e: Entity) -> Load {
    app.world.get_cloned::<Load>(e).unwrap_or_else(|| panic!("{e} has no power.Load"))
}

pub fn motor_of(app: &App, e: Entity) -> Motor {
    app.world.get_cloned::<Motor>(e).unwrap_or_else(|| panic!("{e} has no power.Motor"))
}

pub fn switch_of(app: &App, e: Entity) -> Switch {
    app.world.get_cloned::<Switch>(e).unwrap_or_else(|| panic!("{e} has no power.Switch"))
}

pub fn wire_of(app: &App, e: Entity) -> Wire {
    app.world.get_cloned::<Wire>(e).unwrap_or_else(|| panic!("{e} has no power.Wire"))
}

/// `got` is within `tol` (absolute) of `want`.
#[track_caller]
pub fn about(what: &str, got: f64, want: f64, tol: f64) {
    assert!((got - want).abs() <= tol, "{what}: {got}, worked out {want} (within {tol})");
}

/// The angular velocity of a body, rad/s, as physics has it.
pub fn spin(app: &mut App, e: Entity) -> f64 {
    call(app, "physics.body", json!({"entity": e}))["angvel"].as_f64().unwrap()
}

/// Player 1's ghost hand at `at` on `layer` (made by its first move, hopped there).
pub fn hand_at(app: &mut App, at: [f32; 2], layer: i64) {
    call(app, "hand.move", json!({"player": 1, "to": at}));
    step(app, 1);
    for _ in 0..12 {
        let now = call(app, "hand.state", json!({"player": 1}))["hands"][0]["layer"].as_i64().unwrap();
        if now == layer {
            break;
        }
        call(app, "hand.hop", json!({"player": 1, "delta": if layer > now { 1 } else { -1 }}));
        step(app, 1);
    }
    call(app, "hand.move", json!({"player": 1, "to": at}));
    step(app, 5);
}

/// Player 1's hand uses (`hand.use`): it acts in the next tick.
pub fn use_hand(app: &mut App) -> String {
    call(app, "hand.use", json!({"player": 1}));
    step(app, 1);
    call(app, "hand.state", json!({"player": 1}))["hands"][0]["note"].as_str().unwrap_or("").to_string()
}

/// The bounds of `power.solve` and `power.book` together, ms a tick, by the per-system clock in
/// the test profile (power_state.rs's `what_power_costs_a_tick`, circuit_cost.rs): about ten
/// times the larger of what was measured natively and in wasm under node (docs/systems/power.md,
/// "Cost"). Measured after the stage 6 review split the pass in two (both read the columns'
/// versions at rest, so the skip costs twice what one pass's did), native / wasm: no power
/// component 0.0016 / 0.0024; 100 nets at rest 0.0109 / 0.0100; 100 lit 0.35 / 0.41; one net of
/// 1000 devices 1.09 / 1.21; the same with its last switch flipped every tick (the big net
/// derived anew) 1.87 / 1.89; 100 changing (every switch flipped every tick) 0.87 / 1.02.
pub const BOUND_NONE: f64 = 0.025;
pub const BOUND_REST: f64 = 0.12;
pub const BOUND_LIT: f64 = 4.2;
pub const BOUND_BIG: f64 = 12.0;
pub const BOUND_BIG_CHANGING: f64 = 19.0;
pub const BOUND_CHANGING: f64 = 10.5;
