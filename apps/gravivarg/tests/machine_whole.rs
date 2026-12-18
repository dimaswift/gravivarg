//! Stage 5 of ADR 0009, part C: a machine as a whole (docs/systems/machine.md, "A machine as a
//! whole"). `machine.move` (rigid about the pivot, pins of the board along, velocities turned
//! in a running simulation, refused with what is in the way or what holds it), `machine.shift`
//! (all layers or nothing), `machine.copy` (connectors, root and scripts; the ground made again
//! on the board; refused whole; a loaded chain's copy holds), `machine.delete` (signals as
//! `body.destroy` gives them), `machine.save` and machine kinds in the catalog, scripts an agent
//! writes as code (`machine.write_script`), the hop, the example script, the editor's machine
//! selection, every method between ticks, and the session restored at every tick. Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test machine_whole`).
use gravivarg::build::{self, Anchor, Fastener, FastenerKind, Part};
use gravivarg::machine::{Machine, Member};
use gv_core::{App, Entity, Signal, Stage, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{DepthLayer, Joint};
use std::cell::RefCell;
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

mod stress;
use stress::*;

// ------------------------------------------------------------------------------------ worlds

/// A paused engine with the workshop's solver settings and no gravity: parts stay put.
fn space() -> Engine {
    space_over(&[])
}

fn space_over(extra: &[&std::path::Path]) -> Engine {
    let mut e = engine_over(Rig::Workshop, extra);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// A cart: a chassis (`rod_11`) on `layer`, two wheels on the layer in front turning on axles
/// in its holes 40 mm either side of its middle, and a mast (`rod_7`, upright) welded on top.
/// Rooted, named "cart", its pivot the chassis' middle.
struct Cart {
    chassis: Entity,
    wheels: [Entity; 2],
    mast: Entity,
    pins: [Entity; 2],
    weld: Entity,
    root: Entity,
}

impl Cart {
    fn bodies(&self) -> Vec<Entity> {
        let mut b = vec![self.chassis, self.wheels[0], self.wheels[1], self.mast];
        b.sort();
        b
    }
}

fn cart(app: &mut App, at: [f32; 2], layer: i32) -> Cart {
    let chassis = spawn(app, "rod_11", at, layer);
    let wheels = [spawn(app, "wheel", [at[0] - 0.04, at[1]], layer + 1), spawn(app, "wheel", [at[0] + 0.04, at[1]], layer + 1)];
    let mut pins = [chassis; 2];
    for (i, w) in wheels.iter().enumerate() {
        let r = call(app, "build.axle", json!({"at": pos(app, *w)}));
        assert_eq!((ent(&r["part"]), ent(&r["host"])), (*w, chassis), "{r}");
        pins[i] = ent(&r["pin"]);
    }
    let mast = spawn_turned(app, "rod_7", [at[0], at[1] + 0.0055 + 0.0355 + 0.001], layer, FRAC_PI_2);
    let weld = make(app, json!({"kind": "weld", "a": chassis, "b": mast, "at": [at[0], at[1] + 0.006]}));
    let root = ent(&call(app, "machine.root", json!({"entity": chassis, "name": "cart", "pivot": chassis}))["root"]);
    Cart { chassis, wheels, mast, pins, weld, root }
}

fn layer(app: &App, e: Entity) -> Option<i32> {
    app.world.get::<DepthLayer>(e).map(|d| d.index)
}

fn pin_layer(app: &App, e: Entity) -> i32 {
    app.world.get::<Anchor>(e).map(|a| a.layer).unwrap_or_else(|| panic!("{e} is no pin"))
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort();
    v
}

/// Where `from` goes when the pivot goes from `r0` to `r` (the editor's rule).
fn carried(r0: Transform2D, r: Transform2D, from: Transform2D) -> Transform2D {
    let (s0, c0) = (r0.rot.sin(), r0.rot.cos());
    let d = [from.pos[0] - r0.pos[0], from.pos[1] - r0.pos[1]];
    let local = [c0 * d[0] + s0 * d[1], -s0 * d[0] + c0 * d[1]];
    let (s, c) = (r.rot.sin(), r.rot.cos());
    Transform2D { pos: [r.pos[0] + c * local[0] - s * local[1], r.pos[1] + s * local[0] + c * local[1]], rot: from.rot + (r.rot - r0.rot) }
}

fn same_pose(what: &str, got: Transform2D, want: Transform2D) {
    assert!(dist(got.pos, want.pos) < 2e-5 && (got.rot - want.rot).abs() < 2e-5, "{what}: {got:?}, expected {want:?}");
}

fn poses(app: &App, es: &[Entity]) -> Vec<Transform2D> {
    es.iter().map(|e| tf(app, *e)).collect()
}

/// How many entities there are.
fn count(app: &App) -> usize {
    app.world.entity_count()
}

/// The `destroyed` signals of every tick: (tick, entity, data).
type Heard = Rc<RefCell<Vec<(u64, Entity, Value)>>>;

fn destroyed(app: &mut App) -> Heard {
    let heard: Heard = Rc::new(RefCell::new(Vec::new()));
    let into = heard.clone();
    app.add_system(Stage::PostTick, "test.destroyed", 950, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<Signal>().iter().filter(|s| s.name == "destroyed") {
            into.borrow_mut().push((tick, s.entity, s.data.clone()));
        }
    });
    heard
}

// ------------------------------------------------------------------------------------ move

/// `machine.move` puts every body where a rigid move about the pivot takes it (to | by, rot |
/// turn), from any entity of the machine; its root goes to the new pivot; the pins its bodies
/// host go with them, and a pin of the board that holds one of its parts comes along: the part
/// is held there afterwards.
#[test]
fn a_machine_moves_rigid_about_its_pivot_with_its_pins_of_the_board() {
    let mut e = space();
    let app = &mut e.app;
    let c = cart(app, [0.0, 0.1], 1);
    let gear = spawn(app, "gear_20", [0.3, 0.1], 0);
    let board_pin = ent(&call(app, "build.axle", json!({"at": [0.3, 0.1]}))["pin"]);
    assert!(app.world.get::<Anchor>(board_pin).unwrap().host.is_none(), "a pin of the board");
    step(app, 1);
    let bodies = c.bodies();
    let before = poses(app, &bodies);
    let r0 = tf(app, c.chassis);
    // From a wheel: the whole cart, about the chassis' middle.
    let r = call(app, "machine.move", json!({"entity": c.wheels[0], "by": [0.1, 0.05], "turn": 0.5}));
    let r1 = Transform2D { pos: [0.1, 0.15], rot: r0.rot + 0.5 };
    assert_eq!((ent(&r["root"]), f(&r["fraction"]), ents(&r["blocked_by"])), (c.root, 1.0, vec![]), "{r}");
    assert_eq!(sorted(ents(&r["moved"])), bodies, "{r}");
    for (b, p) in bodies.iter().zip(&before) {
        same_pose(&format!("body {b}"), tf(app, *b), carried(r0, r1, *p));
    }
    same_pose("the root", tf(app, c.root), r1);
    for (w, p) in c.wheels.iter().zip(&c.pins) {
        assert!(dist(pos(app, *w), pos(app, *p)) < 1e-5, "the pin went with its wheel");
    }
    // `to` and `rot` put the pivot there; nothing else changed in the meantime.
    call(app, "machine.move", json!({"entity": c.mast, "to": [0.0, 0.1], "rot": 0.0}));
    for (b, p) in bodies.iter().zip(&before) {
        same_pose(&format!("body {b} back"), tf(app, *b), *p);
    }
    step(app, 30);
    for (b, p) in bodies.iter().zip(&before) {
        assert!(dist(pos(app, *b), p.pos) < 1e-4, "{b} stays where it was put");
    }
    // A gear on a pin of the board: the pin comes along and holds it there, under gravity too.
    let r = call(app, "machine.move", json!({"entity": gear, "to": [0.35, 0.15]}));
    assert_eq!(ents(&r["moved"]), vec![gear, board_pin], "{r}");
    assert_eq!(app.world.get::<Anchor>(board_pin).unwrap().local, [0.35, 0.15]);
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -0.981]}));
    step(app, 60);
    assert!(dist(pos(app, gear), [0.35, 0.15]) < 1e-3, "held by its pin where it went: {:?}", pos(app, gear));
}

/// A move without room is refused whole, naming what is in the way (`blocked_by`) and moving
/// nothing; `slide: true` goes as far as there is room. Out of the workshop, ill-formed, or
/// held to something that does not move: refused with what to do.
#[test]
fn a_move_is_refused_with_what_is_in_the_way_and_moves_nothing() {
    let mut e = space();
    let app = &mut e.app;
    let c = cart(app, [0.0, 0.1], 1);
    let block = spawn(app, "block", [0.2, 0.1], 2);
    step(app, 1);
    let err = refused(app, "machine.move", json!({"entity": c.chassis, "by": [0.16, 0.0]}), codes::BAD_STATE);
    assert!(err.message.contains("in the way") && ents(&err.data["blocked_by"]) == vec![block], "{err}");
    // Its place on another layer is free: the wheel's layer is the one checked.
    let r = call(app, "machine.move", json!({"entity": c.chassis, "by": [0.16, 0.0], "slide": true}));
    let t = f(&r["fraction"]);
    assert!(t > 0.3 && t < 1.0 && ents(&r["blocked_by"]) == vec![block], "{r}");
    assert!(pos(app, c.wheels[1])[0] < 0.2 - 0.02 - 0.012 + 0.001, "the wheel stops at the block: {:?}", pos(app, c.wheels[1]));
    refused(app, "machine.move", json!({"entity": c.chassis, "to": [99.0, 0.0]}), codes::INVALID_PARAMS);
    refused(app, "machine.move", json!({"entity": c.chassis}), codes::INVALID_PARAMS);
    refused(app, "machine.move", json!({"entity": c.chassis, "to": [0.0, 0.0], "by": [0.0, 0.0]}), codes::INVALID_PARAMS);
    refused(app, "machine.move", json!({"entity": c.chassis, "rot": 0.0, "turn": 0.0}), codes::INVALID_PARAMS);
    refused(app, "machine.move", json!({"entity": c.chassis, "by": [0.0, 0.0], "bogus": 1}), codes::INVALID_PARAMS);
    // Held to a post (the bench, a body that cannot move): it stays; the hint says how.
    let p = post_at(app, [-0.3, 0.1]);
    let b = spawn(app, "block", [-0.3 + 0.0125 + 0.0105, 0.1], 1);
    let w = make(app, json!({"kind": "weld", "a": p, "b": b, "at": [-0.3 + 0.0105, 0.1]}));
    let err = refused(app, "machine.move", json!({"entity": b, "by": [0.0, 0.05]}), codes::BAD_STATE);
    assert!(ent(&err.data["held_by"]) == w && err.hint_text().is_some_and(|h| h.contains("build.delete")), "{err}");
    refused(app, "machine.shift", json!({"entity": b, "delta": 1}), codes::BAD_STATE);
    // The post itself is no machine.
    refused(app, "machine.move", json!({"entity": p, "by": [0.0, 0.05]}), codes::BAD_STATE);
}

/// A machine turned while it runs goes on moving the way it moved, turned with it.
#[test]
fn a_machine_turned_in_a_running_simulation_goes_on_the_way_it_went_turned() {
    let mut e = space();
    let app = &mut e.app;
    let a = spawn(app, "block", [0.0, 0.1], 1);
    let b = spawn(app, "block", [0.03, 0.1], 1);
    make(app, json!({"kind": "weld", "a": a, "b": b, "at": [0.015, 0.1]}));
    step(app, 1);
    for x in [a, b] {
        call(app, "physics.set_velocity", json!({"entity": x, "linvel": [0.1, 0.0], "angvel": 0.0}));
    }
    step(app, 2);
    let r = call(app, "machine.move", json!({"entity": a, "turn": FRAC_PI_2}));
    assert_eq!(r["turned"], 2, "{r}");
    for x in [a, b] {
        let v = call(app, "physics.body", json!({"entity": x}))["linvel"].clone();
        assert!(dist([f(&v[0]), f(&v[1])], [0.0, 0.1]) < 1e-3, "{x}: {v}");
    }
    let y = pos(app, a)[1];
    step(app, 30);
    assert!(pos(app, a)[1] > y + 0.04, "it goes up now: {:?}", pos(app, a));
}

// ------------------------------------------------------------------------------------ hands

fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

fn go(app: &mut App, p: u32, to: [f32; 2], ticks: u64) {
    call(app, "hand.move", json!({"player": p, "to": to}));
    step(app, ticks);
}

fn ghost_to_layer(app: &mut App, p: u32, layer: i64) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.grab", json!({"player": p, "on": false}));
    step(app, 1);
    for _ in 0..8 {
        let now = hand(app, p)["layer"].as_i64().unwrap();
        if now == layer {
            return;
        }
        call(app, "hand.hop", json!({"player": p, "delta": if layer > now { 1 } else { -1 }}));
        step(app, 1);
    }
    panic!("hand {p} did not reach layer {layer}");
}

/// Player `p` (a ghost on the part's layer) comes down over `part` at `x` and grips it.
fn pick(app: &mut App, p: u32, part: Entity, x: f32) {
    let l = layer(app, part).unwrap();
    ghost_to_layer(app, p, l as i64);
    let top = pos(app, part)[1];
    let mut y = top + 0.08;
    while y > top - 0.08 {
        let q = json!({"center": [x, y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": l});
        if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            break;
        }
        y -= 0.0005;
    }
    call(app, "hand.move", json!({"player": p, "to": [x, y + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p}));
    step(app, 2);
    go(app, p, [x, y], 30);
    call(app, "hand.grab", json!({"player": p}));
    step(app, 1);
    let h = hand(app, p);
    assert_eq!(h["grip"]["target"], json!(part), "hand {p} grips {part}: {h}");
}

/// Two blocks welded on the floor (layer 0) and a `rod_5` turning on an axle in the first:
/// (blocks, rod, pin).
fn pendulum(app: &mut App) -> ([Entity; 2], Entity, Entity) {
    let a = spawn(app, "block", [0.0, 0.012], 0);
    let b = spawn(app, "block", [0.03, 0.012], 0);
    make(app, json!({"kind": "weld", "a": a, "b": b, "at": [0.015, 0.012]}));
    let rod = spawn(app, "rod_5", [0.0, 0.012], 1);
    let r = call(app, "build.axle", json!({"at": [0.0, 0.012]}));
    assert_eq!((ent(&r["part"]), ent(&r["host"])), (rod, a), "{r}");
    (([a, b]), rod, ent(&r["pin"]))
}

/// A hand that holds a part of a machine keeps it where it is: a move or a shift is refused,
/// naming the hand and saying how to let go. Let go, it moves.
#[test]
fn a_machine_a_hand_holds_is_not_moved() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -0.5, 0.5, 0.0);
    let ([a, _], rod, _) = pendulum(app);
    step(app, 30);
    pick(app, 1, a, -0.006);
    let h = ent(&hand(app, 1)["entity"]);
    for (m, p) in [("machine.move", json!({"entity": rod, "by": [0.0, 0.05]})), ("machine.shift", json!({"entity": rod, "delta": 1}))] {
        let before = app.state_hash_hex();
        let err = app.call(m, p).unwrap_err();
        assert_eq!(app.state_hash_hex(), before);
        assert!(
            err.code == codes::BAD_STATE && ent(&err.data["hand"]) == h && err.hint_text().is_some_and(|t| t.contains("hand.grab")),
            "{m}: {err}"
        );
    }
    call(app, "hand.grab", json!({"on": false}));
    call(app, "hand.materialize", json!({"on": false}));
    step(app, 2);
    call(app, "machine.move", json!({"entity": rod, "by": [0.1, 0.0]}));
}

/// The hop takes what the held part carries; it takes the whole machine when the held part is
/// the machine's pivot body. The same rod on an axle, held, hops: alone off its axle when the
/// pivot is the block, with the blocks and its axle when the pivot is the rod.
#[test]
fn the_hop_takes_the_whole_machine_only_from_its_pivot_body() {
    for pivot_on_rod in [false, true] {
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        floor(app, -0.5, 0.5, 0.0);
        let ([a, b], rod, pin) = pendulum(app);
        let pivot = if pivot_on_rod { rod } else { a };
        call(app, "machine.root", json!({"entity": a, "pivot": pivot}));
        step(app, 30);
        pick(app, 1, rod, 0.015);
        call(app, "hand.hop", json!({"delta": 1}));
        step(app, 1);
        let layers = (layer(app, a), layer(app, b), layer(app, rod), pin_layer(app, pin));
        let locked = app.world.get::<Anchor>(pin).unwrap().lock.map(|l| l.part);
        eprintln!("HOP pivot on the rod {pivot_on_rod}: layers {layers:?}, the pin holds {locked:?}");
        assert_eq!(hand(app, 1)["grip"]["target"], json!(rod), "still held");
        if pivot_on_rod {
            assert_eq!(layers, (Some(1), Some(1), Some(2), 2), "the whole machine, its axle too");
            assert_eq!(locked, Some(rod));
        } else {
            assert_eq!(layers, (Some(0), Some(0), Some(2), 1), "the rod alone, off its axle");
            assert_eq!(locked, None);
        }
    }
}

// ------------------------------------------------------------------------------------ shift

/// `machine.shift` moves every body and pin of the machine `delta` layers, or nothing: one in
/// the way on any of the layers it goes to, or past the last layer, refuses all of it. A pin of
/// the board that holds one of its parts goes with it.
#[test]
fn a_shift_moves_all_layers_at_once_or_nothing() {
    let mut e = space();
    let app = &mut e.app;
    let c = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let pins0 = [pin_layer(app, c.pins[0]), pin_layer(app, c.pins[1])];
    let r = call(app, "machine.shift", json!({"entity": c.mast, "delta": 2}));
    assert_eq!((ent(&r["root"]), r["layers"].clone()), (c.root, json!([3, 4])), "{r}");
    assert_eq!(sorted(ents(&r["moved"])), c.bodies(), "{r}");
    assert_eq!(
        (layer(app, c.chassis), layer(app, c.mast), layer(app, c.wheels[0]), layer(app, c.wheels[1])),
        (Some(3), Some(3), Some(4), Some(4))
    );
    assert_eq!([pin_layer(app, c.pins[0]), pin_layer(app, c.pins[1])], [pins0[0] + 2, pins0[1] + 2]);
    step(app, 10);
    for (w, p) in c.wheels.iter().zip(&c.pins) {
        assert_eq!(app.world.get::<Anchor>(*p).unwrap().lock.map(|l| l.part), Some(*w), "still on its axle");
    }
    // One in the way of a wheel two layers on: nothing moves.
    let block = spawn(app, "block", [0.04, 0.1], 6);
    let err = refused(app, "machine.shift", json!({"entity": c.chassis, "delta": 2}), codes::BAD_STATE);
    assert!(ents(&err.data["blocked_by"]).contains(&block), "{err}");
    refused(app, "machine.shift", json!({"entity": c.chassis, "delta": 4}), codes::BAD_STATE);
    refused(app, "machine.shift", json!({"entity": c.chassis, "delta": 0}), codes::INVALID_PARAMS);
    refused(app, "machine.shift", json!({"entity": c.chassis, "delta": 9}), codes::INVALID_PARAMS);
    refused(app, "machine.shift", json!({"entity": c.chassis, "delta": -4}), codes::BAD_STATE);
    call(app, "machine.shift", json!({"entity": c.chassis, "delta": -3}));
    assert_eq!((layer(app, c.chassis), layer(app, c.wheels[0])), (Some(0), Some(1)));
    // A gear on a pin of the board: the pin goes with it.
    let gear = spawn(app, "gear_20", [0.3, 0.1], 0);
    let bp = ent(&call(app, "build.axle", json!({"at": [0.3, 0.1]}))["pin"]);
    let l0 = pin_layer(app, bp);
    let r = call(app, "machine.shift", json!({"entity": gear, "delta": 1}));
    assert_eq!((ents(&r["pins"]), layer(app, gear), pin_layer(app, bp)), (vec![bp], Some(1), l0 + 1), "{r}");
    step(app, 5);
    assert_eq!(app.world.get::<Anchor>(bp).unwrap().lock.map(|l| l.part), Some(gear));
}

// ------------------------------------------------------------------------------------ copy

/// `machine.copy` makes the whole machine again: its bodies where a rigid move takes them,
/// the fasteners and pins between them, a root of the same name, its scripts afresh with the
/// same vars; the copy's wheels turn on the copy's axles. Turned and on other layers too.
#[test]
fn a_copy_is_the_whole_machine_again() {
    let mut e = space();
    let app = &mut e.app;
    let c = cart(app, [0.0, 0.1], 1);
    let s = ent(&call(
        app,
        "machine.script",
        json!({"entity": c.chassis, "src": "core:/scripts/machine_impacts.lua", "vars": {"k": 1, "note": "@home"}}),
    )["script"]);
    step(app, 1);
    let bodies = c.bodies();
    let before = poses(app, &bodies);
    let r0 = tf(app, c.chassis);
    let r = call(app, "machine.copy", json!({"entity": c.wheels[1], "by": [0.25, 0.0]}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let of = |e: Entity| map.iter().find(|(o, _)| *o == e).map(|(_, c)| *c).unwrap_or_else(|| panic!("{e} was not copied: {r}"));
    let root = ent(&r["root"]);
    assert_eq!(
        (ent(&r["of"]), r["layer"].clone(), r["dropped"].clone(), r["board"].clone()),
        (c.root, json!(1), json!([]), json!([])),
        "{r}"
    );
    assert_eq!(sorted(ents(&r["bodies"])), sorted(bodies.iter().map(|b| of(*b)).collect()));
    let r1 = Transform2D { pos: [0.25, 0.1], rot: r0.rot };
    for (b, p) in bodies.iter().zip(&before) {
        same_pose(&format!("the copy of {b}"), tf(app, of(*b)), carried(r0, r1, *p));
        assert_eq!(app.world.get::<Member>(of(*b)).map(|m| m.machine), Some(root));
        assert_eq!(layer(app, of(*b)), layer(app, *b));
        assert_eq!(app.world.get::<Part>(of(*b)).map(|p| p.kind.clone()), app.world.get::<Part>(*b).map(|p| p.kind.clone()));
    }
    let m = app.world.get::<Machine>(root).unwrap().clone();
    assert_eq!((m.name.as_deref(), m.pivot.body), (Some("cart"), of(c.chassis)));
    for (w, p) in c.wheels.iter().zip(&c.pins) {
        let a = app.world.get::<Anchor>(of(*p)).unwrap().clone();
        assert_eq!((a.host, a.lock.map(|l| l.part), a.layer), (Some(of(c.chassis)), Some(of(*w)), pin_layer(app, *p)));
    }
    let j = app.world.get::<Joint>(of(c.weld)).unwrap().clone();
    assert_eq!((j.a, j.b), (of(c.chassis), of(c.mast)));
    // Its script: the same source and vars, afresh (no error, started in the next tick); a
    // string that only looks like a name is kept as it is.
    let sc = component(app, of(s), "script.Script");
    assert_eq!(
        (sc["src"].clone(), sc["vars"]["k"].clone(), sc["vars"]["note"].clone()),
        (json!("core:/scripts/machine_impacts.lua"), json!(1), json!("@home")),
        "{sc}"
    );
    let info = call(app, "machine.info", json!({"entity": root}));
    assert_eq!((info["bodies"].as_array().unwrap().len(), info["scripts"].as_array().unwrap().len()), (4, 1), "{info}");
    step(app, 30);
    let sc = component(app, of(s), "script.Script");
    assert!(sc["error"].is_null() && sc["vars"]["impacts"] == 0, "{sc}");
    for (w, p) in c.wheels.iter().zip(&c.pins) {
        assert!(dist(pos(app, of(*w)), pos(app, of(*p))) < 1e-4, "the copy's wheel on the copy's axle");
        assert!(dist(pos(app, *w), pos(app, *p)) < 1e-4, "the original's on its own");
    }
    // Turned, and on other layers: they keep theirs relative to the lowest.
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "at": [0.0, 0.35], "turn": 0.5, "layer": 4}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let of = |e: Entity| map.iter().find(|(o, _)| *o == e).map(|(_, c)| *c).unwrap();
    let r2 = Transform2D { pos: [0.0, 0.35], rot: r0.rot + 0.5 };
    for (b, p) in bodies.iter().zip(&before) {
        same_pose(&format!("the turned copy of {b}"), tf(app, of(*b)), carried(r0, r2, *p));
        assert_eq!(layer(app, of(*b)), layer(app, *b).map(|l| l + 3));
    }
    assert_eq!(pin_layer(app, of(c.pins[0])), pin_layer(app, c.pins[0]) + 3);
    step(app, 30);
    assert!(dist(pos(app, of(c.wheels[0])), pos(app, of(c.pins[0]))) < 1e-4);
}

/// A copy is refused whole, nothing made: without room (its own original counts), past the
/// last layer, past the limits of parts or connectors.
#[test]
fn a_copy_is_refused_whole() {
    let mut e = space();
    let app = &mut e.app;
    let c = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let n = count(app);
    let err = refused(app, "machine.copy", json!({"entity": c.chassis, "by": [0.01, 0.0]}), codes::BAD_STATE);
    assert!(ents(&err.data["blocked_by"]).contains(&c.chassis), "its original is in the way: {err}");
    let block = spawn(app, "block", [0.3, 0.1], 2);
    let err = refused(app, "machine.copy", json!({"entity": c.chassis, "at": [0.26, 0.1]}), codes::BAD_STATE);
    assert_eq!(ents(&err.data["blocked_by"]), vec![block], "{err}");
    refused(app, "machine.copy", json!({"entity": c.chassis, "by": [0.0, 0.0], "layer": 7}), codes::INVALID_PARAMS);
    refused(app, "machine.copy", json!({"entity": c.chassis, "by": [99.0, 0.0]}), codes::INVALID_PARAMS);
    refused(app, "machine.copy", json!({"entity": c.chassis}), codes::INVALID_PARAMS);
    refused(app, "machine.copy", json!({"entity": c.chassis, "at": [0.0, 0.0], "by": [0.0, 0.0]}), codes::INVALID_PARAMS);
    // On layers 3 and 4 there is room: 4 bodies, a weld, 2 pins, their 2 locks and the root.
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.0, 0.0], "layer": 3}));
    assert_eq!((r["map"].as_array().unwrap().len(), count(app)), (10, n + 1 + 10), "{r}");
    // The limits: parts, then connectors (counted as the workshop counts them).
    let have = app.world.store::<Part>().len();
    let filler: Vec<Entity> = (have..build::MAX_PARTS - 3)
        .map(|_| {
            let x = app.world.spawn();
            app.world.insert(x, Part { kind: "filler".into(), sockets: Vec::new() });
            x
        })
        .collect();
    let err = refused(app, "machine.copy", json!({"entity": c.chassis, "by": [0.3, 0.0]}), codes::BAD_STATE);
    assert_eq!(err.data["max_parts"], json!(build::MAX_PARTS), "{err}");
    for x in filler {
        app.world.despawn(x);
    }
    let have = build::connectors(&app.world);
    let filler: Vec<Entity> = (have..build::MAX_CONNECTORS - 2)
        .map(|_| {
            let x = app.world.spawn();
            app.world.insert(x, Fastener { kind: FastenerKind::Weld });
            x
        })
        .collect();
    let err = refused(app, "machine.copy", json!({"entity": c.chassis, "by": [0.3, 0.0]}), codes::BAD_STATE);
    assert_eq!(err.data["max_connectors"], json!(build::MAX_CONNECTORS), "{err}");
    for x in filler {
        app.world.despawn(x);
    }
    call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.3, 0.0]}));
}

/// What holds a machine to the ground is made again on the board where the copy is: a pin of
/// the board is a new pin of the board there; a weld to a post (to the bench, any body that
/// cannot move) is a weld to a new point of the board there: the post is not copied. Under
/// gravity both copies hang where they were made.
#[test]
fn a_copy_of_what_holds_to_the_ground_holds_to_the_board() {
    let mut e = space();
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.3, 0.1], 0);
    let bp = ent(&call(app, "build.axle", json!({"at": [0.3, 0.1]}))["pin"]);
    let p = post_at(app, [-0.3, 0.1]);
    let b = spawn(app, "block", [-0.3 + 0.0125 + 0.0105, 0.1], 1);
    let w = make(app, json!({"kind": "weld", "a": p, "b": b, "at": [-0.3 + 0.0105, 0.1]}));
    step(app, 1);
    let r = call(app, "machine.copy", json!({"entity": gear, "by": [0.0, 0.08]}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let pin = map.iter().find(|(o, _)| *o == bp).map(|(_, c)| *c).unwrap();
    let a = app.world.get::<Anchor>(pin).unwrap().clone();
    assert_eq!((a.host, a.local, a.lock.map(|l| l.part)), (None, [0.3, 0.18], Some(ent(&r["bodies"][0]))), "{r}");
    let r = call(app, "machine.copy", json!({"entity": b, "by": [0.0, 0.08]}));
    let board = ents(&r["board"]);
    assert_eq!(board.len(), 1, "{r}");
    assert!(build::is_board_point(&app.world, board[0]));
    let copy = ent(&r["bodies"][0]);
    let weld = ent(&r["map"].as_array().unwrap().iter().find(|m| ent(&m[0]) == w).unwrap()[1]);
    let j = app.world.get::<Joint>(weld).unwrap().clone();
    assert_eq!((j.a, j.b), (board[0], copy));
    assert_eq!(app.world.find_by_name("post").len(), 1, "the post is not copied");
    assert!(dist(pos(app, board[0]), [-0.3 + 0.0105, 0.18]) < 1e-5, "{:?}", pos(app, board[0]));
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -0.981]}));
    let (g0, b0) = (pos(app, map[0].1), pos(app, copy));
    step(app, 120);
    assert!(dist(pos(app, map[0].1), g0) < 1e-3, "the gear's copy hangs on its pin");
    assert!(dist(pos(app, copy), b0) < 1e-3, "the block's copy hangs on its point: {:?} from {b0:?}", pos(app, copy));
}

/// What one copy of a loaded chain did over its ticks.
#[derive(Debug, Default)]
struct Read {
    first: Option<u64>,
    off: f32,
    broke: Vec<(u64, usize)>,
}

/// The gate of ADR 0009 stage 5, part C: a chain of 64 blocks welded to a post, settled, its
/// limits a tenth over each link's static load, copied whole (`machine.copy`): its welds read
/// within 2 % of static from the first tick and nothing breaks in 600 ticks, in both rigs.
/// The copy's top weld holds to a new point of the board.
#[test]
fn the_copy_of_a_loaded_chain_holds_in_both_rigs() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let c = chain(app, 64, None, 3.0);
        settle(app, rig, &c);
        for (i, w) in c.welds.iter().enumerate() {
            call(app, "joint.set", json!({"joint": w, "stress": {"break_force": 1.1 * c.below[i] * rig.g()}}));
        }
        step(app, 10);
        assert!(chain_off(app, rig, &c) < 0.005, "{rig:?}: the original at rest");
        let r = call(app, "machine.copy", json!({"entity": c.bodies[0], "by": [0.1, 0.0]}));
        assert_eq!(ents(&r["board"]).len(), 1, "{r}");
        let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
        let welds: Vec<Entity> = c.welds.iter().map(|w| map.iter().find(|(o, _)| o == w).unwrap().1).collect();
        let mut read = Read::default();
        for t in 1..=600 {
            step(app, 1);
            let mut solved = false;
            for (i, w) in welds.iter().enumerate() {
                if !alive(app, *w) {
                    if !read.broke.iter().any(|(_, b)| *b == i) {
                        read.broke.push((t, i));
                    }
                    continue;
                }
                let (force, _, now) = load(app, *w);
                if now {
                    solved = true;
                    read.off = read.off.max((force / (c.below[i] * rig.g()) - 1.0).abs());
                }
            }
            if solved && read.first.is_none() {
                read.first = Some(t);
            }
        }
        eprintln!("MACHINE COPY {rig:?} 64: {read:?}");
        assert_eq!(read.first, Some(1), "{rig:?}: solved in its first tick");
        assert!(read.off <= 0.02, "{rig:?}: the copy reads {:.2} % off its static load", read.off * 100.0);
        assert!(read.broke.is_empty(), "{rig:?}: {read:?}");
        assert!(c.welds.iter().all(|w| alive(app, *w)) && chain_off(app, rig, &c) < 0.005, "{rig:?}: the original holds");
    }
}

// ------------------------------------------------------------------------------------ delete

/// `machine.delete` marks every body, its pins of the board, its root and scripts; the next
/// tick announces each body as `body.destroy` does (the same `destroyed` signals) and removes
/// all of it with the connectors between them.
#[test]
fn a_delete_takes_every_member_with_the_signals_of_body_destroy() {
    let build_world = |e: &mut Engine| -> (Cart, Entity, Entity, Entity, Heard) {
        let app = &mut e.app;
        let heard = destroyed(app);
        let c = cart(app, [0.0, 0.1], 1);
        let s = ent(&call(app, "machine.script", json!({"entity": c.chassis, "src": "core:/scripts/machine_impacts.lua"}))["script"]);
        let gear = spawn(app, "gear_20", [0.3, 0.1], 0);
        let bp = ent(&call(app, "build.axle", json!({"at": [0.3, 0.1]}))["pin"]);
        step(app, 1);
        (c, s, gear, bp, heard)
    };
    let mut e = space();
    let (c, s, gear, bp, heard) = build_world(&mut e);
    let app = &mut e.app;
    let r = call(app, "machine.delete", json!({"entity": c.mast}));
    assert_eq!(
        (ent(&r["root"]), sorted(ents(&r["bodies"])), ents(&r["connectors"]), r["already"].clone()),
        (c.root, c.bodies(), vec![c.weld], json!([])),
        "{r}"
    );
    assert_eq!(sorted(ents(&r["with"])), sorted(vec![c.root, s]), "{r}");
    assert!(c.bodies().iter().all(|b| alive(app, *b)), "a mark: nothing goes before the tick");
    assert_eq!(call(app, "machine.delete", json!({"entity": c.mast}))["already"].as_array().unwrap().len(), 4, "marked once");
    let r = call(app, "machine.delete", json!({"entity": gear}));
    assert_eq!(ents(&r["with"]), vec![bp], "{r}");
    step(app, 1);
    for x in c.bodies().into_iter().chain([c.weld, c.pins[0], c.pins[1], c.root, s, gear, bp]) {
        assert!(!alive(app, x), "{x} is gone");
    }
    let ours = heard.borrow().clone();
    // The same world, every body destroyed one by one.
    let mut twin = space();
    let (c2, _, gear2, _, heard2) = build_world(&mut twin);
    for b in c2.bodies().into_iter().chain([gear2]) {
        call(&mut twin.app, "body.destroy", json!({"entity": b}));
    }
    step(&mut twin.app, 1);
    assert_eq!(ours.len(), 5, "{ours:?}");
    assert_eq!(ours, *heard2.borrow(), "the signals of body.destroy");
}

// ------------------------------------------------------------------------------------ save

fn kinds(app: &mut App) -> Value {
    call(app, "build.catalog", json!({}))
}

/// `machine.save` writes a machine kind into a package; the catalog lists it with the room of
/// each body by layer; `build.spawn` makes it whole (every body a part, on its layer, the
/// wheels on their axles, a root of its kind with its scripts) or refuses before making
/// anything.
#[test]
fn a_saved_machine_is_a_kind_that_spawns_whole() {
    let root = tmp("machine_save");
    package(&root, "mtest", &[]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let c = cart(app, [0.0, 0.1], 1);
    call(app, "machine.script", json!({"entity": c.chassis, "src": "core:/scripts/machine_impacts.lua", "vars": {"k": 2}}));
    step(app, 1);
    let before = app.state_hash_hex();
    let dry = call(app, "machine.save", json!({"entity": c.wheels[0], "name": "cart", "package": "mtest", "dry_run": true}));
    assert_eq!(
        (dry["written"].clone(), dry["bodies"].clone(), dry["connectors"].clone(), dry["scripts"].clone()),
        (json!(false), json!(4), json!(3), json!(1)),
        "{dry}"
    );
    let r = call(app, "machine.save", json!({"entity": c.wheels[0], "name": "cart", "package": "mtest"}));
    assert_eq!((r["written"].clone(), r["path"].clone()), (json!(true), json!("mtest:/prefabs/kinds/cart.prefab.json")), "{r}");
    assert_eq!(app.state_hash_hex(), before, "a save changes nothing");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(root.join("mtest/prefabs/kinds/cart.prefab.json")).unwrap()).unwrap();
    assert_eq!(file, r["file"]);
    assert_eq!(file["entities"].as_array().unwrap().len(), 4 + 3 + 2 + 1 + 1, "bodies, connectors, locks, root, script");
    let cat = kinds(app);
    let k = cat["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == "cart").cloned().unwrap_or_else(|| panic!("{cat}"));
    eprintln!("MACHINE kind: {}", k["machine"]);
    assert_eq!(
        (k["machine"]["bodies"].clone(), k["machine"]["connectors"].clone(), k["machine"]["layers"].clone()),
        (json!(4), json!(3), json!(2)),
        "{k}"
    );
    assert_eq!(k["machine"]["rooms"].as_array().unwrap().len(), 4);
    // It and the five devices of the core package (stage 6 C).
    assert_eq!(cat["machines"], 6);
    // Whole or nothing: its place is taken by the original.
    let err = refused(app, "build.spawn", json!({"kind": "cart", "pos": [0.0, 0.1], "layer": 1}), codes::BAD_STATE);
    assert!(!ents(&err.data["blocked_by"]).is_empty(), "{err}");
    refused(app, "build.spawn", json!({"kind": "cart", "pos": [0.3, 0.1], "layer": 7}), codes::INVALID_PARAMS);
    let r = call(app, "build.spawn", json!({"kind": "cart", "pos": [0.3, 0.1], "layer": 3, "name": "second"}));
    let es = ents(&r["entities"]);
    let made = ent(&r["root"]);
    let m = app.world.get::<Machine>(made).unwrap().clone();
    assert_eq!((m.kind.as_deref(), m.name.as_deref(), ent(&r["entity"])), (Some("cart"), Some("second"), m.pivot.body), "{r}");
    let parts: Vec<(String, Option<i32>)> =
        es[..4].iter().map(|b| (app.world.get::<Part>(*b).unwrap().kind.clone(), layer(app, *b))).collect();
    let mut want = vec![("rod_11".to_string(), Some(3)), ("wheel".into(), Some(4)), ("wheel".into(), Some(4)), ("rod_7".into(), Some(3))];
    let mut got = parts.clone();
    got.sort();
    want.sort();
    assert_eq!(got, want, "{parts:?}");
    let pivot = tf(app, es[0]);
    for (o, n) in [c.chassis, c.wheels[0], c.wheels[1], c.mast].iter().zip(&es[..4]) {
        let want = carried(tf(app, c.chassis), Transform2D { pos: [0.3, 0.1], rot: 0.0 }, tf(app, *o));
        same_pose(&format!("{n}"), tf(app, *n), want);
    }
    same_pose("the pivot", pivot, Transform2D { pos: [0.3, 0.1], rot: 0.0 });
    let info = call(app, "machine.info", json!({"entity": made}));
    assert_eq!((info["bodies"].as_array().unwrap().len(), info["scripts"].as_array().unwrap().len()), (4, 1), "{info}");
    let pins: Vec<Entity> = es.iter().copied().filter(|x| app.world.has::<Anchor>(*x)).collect();
    assert_eq!(pins.len(), 2);
    for p in &pins {
        assert_eq!(pin_layer(app, *p), pin_layer(app, c.pins[0]) + 2);
    }
    step(app, 30);
    for p in &pins {
        let a = app.world.get::<Anchor>(*p).unwrap().clone();
        let wheel = a.lock.map(|l| l.part).expect("a wheel on each axle");
        assert!(dist(pos(app, wheel), pos(app, *p)) < 1e-4);
    }
    let s = es.iter().copied().find(|x| app.world.has::<gv_script::Script>(*x)).unwrap();
    let sc = component(app, s, "script.Script");
    assert!(sc["error"].is_null() && sc["vars"]["k"] == 2 && sc["vars"]["impacts"] == 0, "{sc}");
    // Refused: a part's name, a bad name, something held to the board, no package.
    refused(app, "machine.save", json!({"entity": c.chassis, "name": "gear_20", "package": "mtest"}), codes::BAD_STATE);
    refused(app, "machine.save", json!({"entity": c.chassis, "name": "Cart", "package": "mtest"}), codes::INVALID_PARAMS);
    refused(app, "machine.save", json!({"entity": c.chassis, "name": "cart"}), codes::INVALID_PARAMS);
    let gear = spawn(app, "gear_20", [-0.3, 0.1], 0);
    call(app, "build.axle", json!({"at": [-0.3, 0.1]}));
    refused(app, "machine.save", json!({"entity": gear, "name": "geared", "package": "mtest"}), codes::BAD_STATE);
}

/// A save never replaces a kind by chance: a name the catalog has as a machine kind already (a
/// device a package ships, such as the core package's `battery`; a machine saved before) is
/// refused, with the kind and its file, unless `replace: true`; then the reply says what it
/// replaced. A part kind's name is refused either way. Stage 8's review: `machine.save {name:
/// "battery"}` wrote over the core package's battery device (the boot scene's package, the
/// source tree), and `build.spawn {kind: "battery"}` then made the agent's machine.
#[test]
fn a_save_replaces_a_machine_kind_only_when_asked() {
    let root = tmp("machine_save_replace");
    package(&root, "mtest", &[]);
    let shipped = packages().join("core/prefabs/kinds/battery.prefab.json");
    let before_file = std::fs::read_to_string(&shipped).unwrap();
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let rod = spawn(app, "rod_5", [0.0, 0.1], 1);
    let written = |name: &str| root.join(format!("mtest/prefabs/kinds/{name}.prefab.json"));
    // A device the core package ships: refused, the dry run too; nothing written.
    for dry in [false, true] {
        let err =
            refused(app, "machine.save", json!({"entity": rod, "name": "battery", "package": "mtest", "dry_run": dry}), codes::BAD_STATE);
        assert!(err.message.contains("is a machine kind already"), "{}", err.message);
        assert_eq!(
            (err.data["kind"].clone(), err.data["source"].clone()),
            (json!("battery"), json!("core:/prefabs/kinds/battery.prefab.json"))
        );
        assert!(err.data["hint"].as_str().unwrap().contains("replace: true"), "{err:?}");
    }
    assert!(!written("battery").exists());
    // A new name: written, nothing replaced.
    let r = call(app, "machine.save", json!({"entity": rod, "name": "mypost", "package": "mtest"}));
    assert_eq!((r["written"].clone(), r["replaced"].clone()), (json!(true), Value::Null), "{r}");
    // Saved again: refused, unless replace: true, which says what it replaced.
    let err = refused(app, "machine.save", json!({"entity": rod, "name": "mypost", "package": "mtest"}), codes::BAD_STATE);
    assert_eq!(err.data["source"], json!("mtest:/prefabs/kinds/mypost.prefab.json"));
    call(app, "entity.set", json!({"entity": rod, "components": {"core.Transform2D": {"pos": [0.0, 0.1], "rot": 1.0}}}));
    let r = call(app, "machine.save", json!({"entity": rod, "name": "mypost", "package": "mtest", "replace": true}));
    assert_eq!((r["written"].clone(), r["replaced"].clone()), (json!(true), json!("mtest:/prefabs/kinds/mypost.prefab.json")), "{r}");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(written("mypost")).unwrap()).unwrap();
    assert_eq!(file, r["file"], "the file is the new save");
    // A part kind's name: refused even with replace.
    refused(app, "machine.save", json!({"entity": rod, "name": "gear_20", "package": "mtest", "replace": true}), codes::BAD_STATE);
    // replace: true over the core's battery writes this package's, which the catalog takes
    // (the topmost package's file); the core package's file is as it was.
    let r = call(app, "machine.save", json!({"entity": rod, "name": "battery", "package": "mtest", "replace": true}));
    assert_eq!(r["replaced"], json!("core:/prefabs/kinds/battery.prefab.json"), "{r}");
    assert!(written("battery").exists());
    assert_eq!(std::fs::read_to_string(&shipped).unwrap(), before_file, "the core package's battery is untouched");
}

// ------------------------------------------------------------------------------------ written scripts

/// The controller the tests write, as an agent with only gv-mcp would: every motor pin of its
/// machine runs at `vars.speed`, and `vars.ticks` counts its ticks. It finds the pins through
/// its machine, never by ids kept in vars, so a copy or a spawned kind drives its own.
const DRIVE: &str = r#"-- drive: every motor pin of the machine at vars.speed (rad/s)
function on_tick(self, dt)
	local root = gv.get(self.entity, "machine.Member").machine
	for _, c in ipairs(gv.call("machine.info", { entity = root }).connectors) do
		if gv.has(c, "build.Anchor") and gv.get(c, "build.Anchor").motor then
			gv.call("build.motor", { anchor = c, on = true, speed = self.vars.speed })
		end
	end
	self.vars.ticks = (self.vars.ticks or 0) + 1
end
"#;

/// A chassis (`rod_11`) on `layer` with a wheel on a motor pin in the layer in front, rooted and
/// named `name`: (chassis, wheel, pin).
fn motor_cart(app: &mut App, at: [f32; 2], layer: i32, name: &str) -> (Entity, Entity, Entity) {
    let chassis = spawn(app, "rod_11", at, layer);
    let wheel = spawn(app, "wheel", [at[0] - 0.04, at[1]], layer + 1);
    let r = call(app, "build.axle", json!({"at": pos(app, wheel), "motor": true}));
    assert_eq!((ent(&r["part"]), ent(&r["host"])), (wheel, chassis), "{r}");
    call(app, "machine.root", json!({"entity": chassis, "name": name, "pivot": chassis}));
    (chassis, wheel, ent(&r["pin"]))
}

/// The speed a motor pin runs at (null: off).
fn motor_speed(app: &mut App, pin: Entity) -> Value {
    let m = component(app, pin, "build.Anchor")["motor"].clone();
    if m["on"] == json!(true) { m["speed"].clone() } else { Value::Null }
}

/// Agent-friction #185: an agent with only gv-mcp gives a machine a script of its own.
/// `machine.write_script {entity, name, code, package}` checks the code, writes it into the
/// package (`scripts/machines/<machine>_<name>.lua`) and attaches it; its `on_tick` drives the
/// motor from the next tick, and a restore after the write runs as the uninterrupted run. Written
/// again under the same name, it replaces the code that script entity runs (no second one).
/// Another machine's file is written over only with `replace: true` (both run the new code), and
/// a script of that name that runs a package's own file is refused.
#[test]
fn an_agent_writes_a_machine_script_that_drives_its_motor() {
    let root = tmp("machine_write_script");
    package(&root, "mtest", &[]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let (chassis, wheel, pin) = motor_cart(app, [0.0, 0.1], 1, "cart");
    step(app, 1);
    let w = call(
        app,
        "machine.write_script",
        json!({"entity": wheel, "name": "drive", "code": DRIVE, "vars": {"speed": 3.0}, "package": "mtest"}),
    );
    let src = "mtest:/scripts/machines/cart_drive.lua";
    assert_eq!(
        (&w["src"], &w["name"], &w["written"], &w["replaced"], &w["added"], &w["rooted"], &w["hooks"], &w["others"]),
        (&json!(src), &json!("drive"), &json!(true), &json!(false), &json!(true), &json!(false), &json!(["on_tick"]), &json!([])),
        "{w}"
    );
    let file = root.join("mtest/scripts/machines/cart_drive.lua");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), DRIVE, "the file is the code");
    let script = ent(&w["script"]);
    let members = call(app, "machine.members", json!({"entity": chassis, "name": "drive"}));
    assert_eq!(
        (&members["count"], &members["members"][0]["entity"], &members["members"][0]["script"]),
        (&json!(1), &w["script"], &json!(src)),
        "{members}"
    );
    // It runs: the motor at its speed, the wheel turning on the chassis.
    let turn = |app: &App| tf(app, wheel).rot - tf(app, chassis).rot;
    let (turn0, image) = (turn(app), app.snapshot().unwrap());
    step(app, 30);
    assert_eq!(motor_speed(app, pin), json!(3.0));
    let sc = component(app, script, "script.Script");
    assert!(sc["error"].is_null() && sc["vars"]["ticks"] == 30, "{sc}");
    assert!((turn(app) - turn0).abs() > 0.2, "the wheel turned {} rad on the chassis", turn(app) - turn0);
    let hash = app.state_hash_hex();
    app.restore(&image).unwrap();
    step(app, 30);
    assert_eq!(app.state_hash_hex(), hash, "a restore after the write runs as the uninterrupted run");
    // Written again under its name: the same script entity runs the new code, its vars kept.
    let back = DRIVE.replace("speed = self.vars.speed", "speed = -self.vars.speed");
    let w = call(app, "machine.write_script", json!({"entity": chassis, "name": "drive", "code": back, "package": "mtest"}));
    assert_eq!((ent(&w["script"]), &w["added"], &w["replaced"], &w["src"]), (script, &json!(false), &json!(true), &json!(src)), "{w}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), back);
    step(app, 2);
    assert_eq!(motor_speed(app, pin), json!(-3.0), "the new code runs");
    assert_eq!(component(app, script, "script.Script")["vars"]["ticks"], json!(32), "with the vars it had");
    let scripts = call(app, "machine.members", json!({"entity": chassis, "with": ["script.Script"]}));
    assert_eq!(scripts["count"], json!(1), "{scripts}");
    // Another machine of the same name: its file is the first one's, refused unless replace.
    let (other, _, other_pin) = motor_cart(app, [0.0, -0.2], 1, "cart");
    step(app, 1);
    let p = json!({"entity": other, "name": "drive", "code": DRIVE, "vars": {"speed": 1.5}, "package": "mtest"});
    let err = refused(app, "machine.write_script", p.clone(), codes::BAD_STATE);
    assert_eq!((&err.data["src"], ents(&err.data["running"])), (&json!(src), vec![script]), "{err:?}");
    assert!(err.hint_text().is_some_and(|h| h.contains("replace: true") && h.contains("machine.name")), "{err:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), back, "nothing written");
    let mut p = p;
    p["replace"] = json!(true);
    let w = call(app, "machine.write_script", p);
    assert_eq!((&w["added"], &w["replaced"], ents(&w["others"])), (&json!(true), &json!(true), vec![script]), "{w}");
    step(app, 2);
    assert_eq!((motor_speed(app, pin), motor_speed(app, other_pin)), (json!(3.0), json!(1.5)), "both run the new code, each with its vars");
    // A script of that name running a package's own file is not written over.
    call(app, "machine.script", json!({"entity": chassis, "src": "core:/scripts/machine_impacts.lua", "name": "ear"}));
    let err = refused(
        app,
        "machine.write_script",
        json!({"entity": chassis, "name": "ear", "code": DRIVE, "package": "mtest"}),
        codes::BAD_STATE,
    );
    assert!(err.message.contains("core:/scripts/machine_impacts.lua"), "{err:?}");
}

/// Code that does not load is refused before anything is written, with the line: a syntax
/// error, top-level code that reads the world. So are a name that is no file name, code past the
/// limit, a package that is not loaded, a bundle (the browser's only place to write), and no
/// package at all (no scene booted); each hint says what to give. `dry_run` checks the code and
/// answers the file it would write, changing nothing.
#[test]
fn a_machine_script_that_does_not_load_is_refused_with_its_line() {
    let root = tmp("machine_write_script_refused");
    package(&root, "mtest", &[]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let (chassis, _, _) = motor_cart(app, [0.0, 0.1], 1, "cart");
    step(app, 1);
    let write = |code: &str| json!({"entity": chassis, "name": "drive", "code": code, "package": "mtest"});
    let err = refused(
        app,
        "machine.write_script",
        write("function on_tick(self, dt)\n\tlocal speed = 3\n\tspeed = = 4\nend\n"),
        codes::SCRIPT_ERROR,
    );
    assert_eq!((&err.data["kind"], &err.data["line"]), (&json!("syntax"), &json!(3)), "{err:?}");
    assert!(err.message.contains("cart_drive.lua:3:"), "{err:?}");
    assert!(err.hint_text().is_some_and(|h| h.contains("line 3") && h.contains("nothing was written")), "{err:?}");
    let err = refused(
        app,
        "machine.write_script",
        write("-- reads the world while it loads\nlocal n = gv.call(\"world.stats\", {})\n"),
        codes::SCRIPT_ERROR,
    );
    assert_eq!((&err.data["kind"], &err.data["line"]), (&json!("runtime"), &json!(2)), "{err:?}");
    let file = root.join("mtest/scripts/machines/cart_drive.lua");
    assert!(!file.exists(), "nothing written");
    assert_eq!(call(app, "machine.members", json!({"entity": chassis, "with": ["script.Script"]}))["count"], json!(0));
    // What it is given.
    for (p, code, says) in [
        (json!({"entity": chassis, "name": "Drive", "code": DRIVE, "package": "mtest"}), codes::INVALID_PARAMS, "lower-case"),
        (json!({"entity": chassis, "name": "", "code": DRIVE, "package": "mtest"}), codes::INVALID_PARAMS, "lower-case"),
        (json!({"entity": chassis, "code": "-- x\n".repeat(20_000), "package": "mtest"}), codes::INVALID_PARAMS, "65536"),
        (json!({"entity": chassis, "code": DRIVE, "package": "nopkg"}), codes::INVALID_PARAMS, "assets.packages"),
        (json!({"entity": chassis, "code": DRIVE, "package": "mtest:/scripts"}), codes::INVALID_PARAMS, "package id"),
        (json!({"entity": chassis, "code": DRIVE}), codes::INVALID_PARAMS, "--packages"),
    ] {
        let err = refused(app, "machine.write_script", p.clone(), code);
        let said = format!("{} {}", err.message, err.hint_text().unwrap_or(""));
        assert!(said.contains(says), "{p}: {err:?}");
    }
    call(app, "bundle.new", json!({"id": "wsbundle", "dependencies": {"core": ">=0.1"}}));
    let err = refused(app, "machine.write_script", json!({"entity": chassis, "code": DRIVE, "package": "wsbundle"}), codes::BAD_STATE);
    assert!(err.hint_text().is_some_and(|h| h.contains("folder package") && h.contains("--packages")), "{err:?}");
    // dry_run: the code checked, the file it would write, nothing changed.
    let before = app.state_hash_hex();
    let d =
        call(app, "machine.write_script", json!({"entity": chassis, "name": "drive", "code": DRIVE, "package": "mtest", "dry_run": true}));
    assert_eq!(
        (&d["written"], &d["script"], &d["src"], &d["hooks"]),
        (&json!(false), &Value::Null, &json!("mtest:/scripts/machines/cart_drive.lua"), &json!(["on_tick"])),
        "{d}"
    );
    assert_eq!(app.state_hash_hex(), before, "a dry run changes nothing");
    assert!(!file.exists());
    let err = refused(
        app,
        "machine.write_script",
        json!({"entity": chassis, "code": "x = = 1", "package": "mtest", "dry_run": true}),
        codes::SCRIPT_ERROR,
    );
    assert_eq!(err.data["line"], json!(1), "{err:?}");
}

/// A machine saved after its script was written names the file in its kind, so the kind spawns
/// with it and it runs, in another engine too (a later session): the saved vars and all.
#[test]
fn a_machine_saved_with_its_written_script_spawns_again_with_it() {
    let root = tmp("machine_write_script_save");
    package(&root, "mtest", &[]);
    let src = {
        let mut e = space_over(&[&root]);
        let app = &mut e.app;
        let (chassis, _, pin) = motor_cart(app, [0.0, 0.1], 1, "walker");
        let w = call(
            app,
            "machine.write_script",
            json!({"entity": chassis, "name": "drive", "code": DRIVE, "vars": {"speed": -4.0}, "package": "mtest"}),
        );
        step(app, 2);
        assert_eq!(motor_speed(app, pin), json!(-4.0));
        let s = call(app, "machine.save", json!({"entity": chassis, "name": "walker", "package": "mtest"}));
        let scripts: Vec<Value> =
            s["file"]["entities"].as_array().unwrap().iter().filter_map(|e| e["components"].get("script.Script").cloned()).collect();
        assert_eq!(scripts.len(), 1, "{s}");
        assert_eq!((&scripts[0]["src"], &scripts[0]["vars"]["ticks"]), (&w["src"], &json!(2)), "the kind names the written file: {s}");
        w["src"].clone()
    };
    // Another engine over the same packages: the kind spawns with its script, which runs.
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let r = call(app, "build.spawn", json!({"kind": "walker", "pos": [0.0, 0.1], "layer": 1}));
    let made = ent(&r["root"]);
    let m = call(app, "machine.members", json!({"entity": made, "with": ["script.Script"]}));
    assert_eq!((&m["count"], &m["members"][0]["script"], &m["members"][0]["name"]), (&json!(1), &src, &json!("drive")), "{m}");
    let script = ent(&m["members"][0]["entity"]);
    let info = call(app, "machine.info", json!({"entity": made}));
    let pin = ents(&info["connectors"]).into_iter().find(|c| app.world.has::<Anchor>(*c)).unwrap_or_else(|| panic!("{info}"));
    // The motor was saved running at -4: the script, not the kind, makes it run at 2.5.
    call(app, "entity.patch", json!({"entity": script, "component": "script.Script", "pointer": "/vars/speed", "value": 2.5}));
    step(app, 10);
    assert_eq!(motor_speed(app, pin), json!(2.5), "the script runs the spawned machine's own motor");
    let sc = component(app, script, "script.Script");
    assert!(sc["error"].is_null() && sc["vars"]["ticks"] == 12, "{sc}");
}

// ------------------------------------------------------------------------------------ the script

/// core:/scripts/machine_spare.lua copies the member named `part` when its machine hears
/// "spare", and leaves a copy of it behind when it is destroyed.
#[test]
fn the_spare_script_copies_its_part_on_a_signal_and_when_it_is_destroyed() {
    let mut e = space();
    let app = &mut e.app;
    let a = spawn(app, "block", [0.0, 0.1], 1);
    let fuse = ent(&call(app, "build.spawn", json!({"kind": "block", "pos": [0.03, 0.1], "layer": 1, "name": "fuse"}))["entity"]);
    make(app, json!({"kind": "weld", "a": a, "b": fuse, "at": [0.015, 0.1]}));
    let r = call(
        app,
        "machine.script",
        json!({"entity": a, "src": "core:/scripts/machine_spare.lua", "vars": {"part": "fuse", "by": [0.0, 0.05]}}),
    );
    let (root, s) = (ent(&r["root"]), ent(&r["script"]));
    step(app, 1);
    let blocks = |app: &mut App| call(app, "build.state", json!({}))["parts"].as_array().unwrap().len();
    assert_eq!(blocks(app), 2);
    call(app, "script.signal", json!({"entity": root, "name": "spare"}));
    step(app, 1);
    assert_eq!(blocks(app), 3, "a spare beside it");
    // Again: the spare's place is taken now; the script says why.
    call(app, "script.signal", json!({"entity": a, "name": "spare"}));
    step(app, 1);
    let v = component(app, s, "script.Script")["vars"].clone();
    assert_eq!((v["made"].clone(), v["refused"].clone()), (json!(1), json!(1)), "{v}");
    assert!(v["why"].as_str().is_some_and(|w| w.contains("no room")), "{v}");
    // Destroyed: a copy is left behind, 5 cm to the left.
    call(app, "body.destroy", json!({"entity": fuse}));
    let at = pos(app, fuse);
    call(app, "entity.patch", json!({"entity": s, "component": "script.Script", "pointer": "/vars/by", "value": [-0.05, 0.05]}));
    step(app, 1);
    assert!(!alive(app, fuse));
    let v = component(app, s, "script.Script")["vars"].clone();
    assert_eq!(v["made"], json!(2), "{v}");
    let st = call(app, "build.state", json!({}));
    assert!(
        st["parts"].as_array().unwrap().iter().any(|p| dist([f(&p["pos"][0]), f(&p["pos"][1])], [at[0] - 0.05, at[1] + 0.05]) < 1e-4),
        "the copy left behind: {st}"
    );
}

// ------------------------------------------------------------------------------------ principle 5

/// Every whole-machine method that changes the world, called between ticks: call, snapshot, step
/// 40 ticks and hash; restore, step, the same hashes. `machine.save` changes nothing.
#[test]
fn every_whole_machine_method_between_ticks_is_state() {
    let root = tmp("machine_p5");
    package(&root, "mtest", &[]);
    type Calls = fn(&Cart) -> Vec<(&'static str, Value)>;
    let cases: Vec<(&str, Calls)> = vec![
        ("machine.move", |c| vec![("machine.move", json!({"entity": c.wheels[0], "by": [0.05, 0.08], "turn": 0.4}))]),
        ("machine.move, sliding", |c| vec![("machine.move", json!({"entity": c.mast, "by": [0.1, 0.02], "slide": true}))]),
        ("machine.shift", |c| vec![("machine.shift", json!({"entity": c.chassis, "delta": 2}))]),
        ("machine.copy", |c| vec![("machine.copy", json!({"entity": c.chassis, "by": [0.2, 0.05], "turn": 0.3, "layer": 3}))]),
        ("machine.delete", |c| vec![("machine.delete", json!({"entity": c.wheels[1]}))]),
        ("build.spawn of a machine kind", |_| vec![("build.spawn", json!({"kind": "p5cart", "pos": [-0.25, 0.1], "layer": 2}))]),
    ];
    for (name, calls) in cases {
        let mut e = engine_over(Rig::Workshop, &[&root]);
        let app = &mut e.app;
        floor(app, -0.5, 0.5, 0.0);
        let c = cart(app, [0.0, 0.0205], 0);
        call(app, "machine.script", json!({"entity": c.chassis, "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"]}));
        spawn(app, "block", [0.0, 0.2], 0);
        step(app, 12);
        // Each case saves it again into the same package: over its last save.
        call(app, "machine.save", json!({"entity": c.chassis, "name": "p5cart", "package": "mtest", "replace": true}));
        let before = app.state_hash_hex();
        let again = json!({"entity": c.chassis, "name": "p5cart", "package": "mtest", "replace": true});
        for (m, p) in [("machine.save", again), ("build.catalog", json!({}))] {
            call(app, m, p);
            assert_eq!(app.state_hash_hex(), before, "{m} wrote something");
        }
        for (m, p) in calls(&c) {
            call(app, m, p);
        }
        assert_ne!(app.state_hash_hex(), before, "{name}: wrote nothing");
        let image = app.snapshot().unwrap();
        let run = |app: &mut App| -> Vec<String> {
            (0..40)
                .map(|_| {
                    step(app, 1);
                    assert_eq!(app.last_panic, None);
                    app.state_hash_hex()
                })
                .collect()
        };
        let first = run(app);
        app.restore(&image).unwrap();
        assert_eq!(first, run(app), "{name}: after a restore");
        eprintln!("MACHINE principle 5, {name}: {} entities after 40 ticks", count(app));
    }
}

/// The gate: a session that moves, copies, shifts and deletes machines while they run (under
/// gravity, on a floor) gives the hashes of the uninterrupted run when it is snapshotted and
/// restored at every tick.
#[test]
fn a_session_of_whole_machine_edits_is_the_same_after_a_restore_at_every_tick() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -0.5, 0.5, 0.0);
    let c = cart(app, [0.0, 0.0205], 0);
    call(app, "machine.script", json!({"entity": c.chassis, "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"]}));
    step(app, 10);
    let (chassis, root) = (c.chassis, c.root);
    let copies = move |app: &mut App| -> Vec<Entity> {
        let l = call(app, "machine.list", json!({"name": "cart"}));
        l["machines"].as_array().unwrap().iter().map(|m| ent(&m["root"])).filter(|r| *r != root).collect()
    };
    let plan = move |app: &mut App, t: u64| match t {
        2 => {
            call(app, "machine.move", json!({"entity": chassis, "by": [0.12, 0.03]}));
        }
        4 => {
            call(app, "machine.copy", json!({"entity": chassis, "by": [-0.25, 0.0]}));
        }
        6 => {
            let r = copies(app)[0];
            call(app, "machine.shift", json!({"entity": r, "delta": 2}));
        }
        8 => {
            call(app, "physics.set_velocity", json!({"entity": chassis, "linvel": [0.05, 0.1], "angvel": 0.0}));
            call(app, "machine.move", json!({"entity": root, "by": [0.0, 0.05], "turn": 0.3}));
        }
        11 => {
            let r = copies(app)[0];
            call(app, "machine.copy", json!({"entity": r, "by": [0.0, 0.1], "layer": 4}));
        }
        14 => {
            call(app, "machine.delete", json!({"entity": root}));
        }
        17 => {
            let r = copies(app)[1];
            call(app, "machine.move", json!({"entity": r, "by": [-0.05, 0.0], "slide": true}));
        }
        _ => {}
    };
    let ticks = 24;
    let start = app.world.tick;
    let mut images = vec![(app.snapshot().unwrap(), app.state_hash_hex())];
    for t in 1..=ticks {
        plan(app, t);
        step(app, 1);
        assert_eq!(app.last_panic, None);
        images.push((app.snapshot().unwrap(), app.state_hash_hex()));
    }
    assert!(!alive(app, c.root) && copies(app).len() == 2, "the original went, two copies stay");
    let hashes: Vec<String> = images.iter().map(|i| i.1.clone()).collect();
    for (k, (image, _)) in images[..images.len() - 1].iter().enumerate() {
        app.restore(image).unwrap();
        for t in k as u64 + 1..=ticks {
            plan(app, t);
            step(app, 1);
            assert_eq!(app.state_hash_hex(), hashes[t as usize], "restored after tick {}: tick {} differs", start + k as u64, start + t);
        }
    }
}

// ------------------------------------------------------------------------------------ the editor

/// A paused engine with the workshop scene and the editor's panels, loaded, and the packages in
/// `extra` (a folder of package folders).
fn workshop(extra: &std::path::Path) -> Engine {
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={},{}", packages().display(), extra.display())]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2
            && !e.app.world.find_by_name("bench").is_empty()
            && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0)
        {
            break;
        }
    }
    e
}

fn screen_of(app: &App, p: [f32; 2], layer: i32) -> [f32; 2] {
    let (_, view) = gv_engine::view::active_camera_view(&app.world).expect("a camera");
    let vp = app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    view.plane_to_screen_z(p, vp[0] / vp[1], build::layer_z(layer)).expect("in view")
}

fn mouse(e: &mut Engine, kind: &str, norm: [f32; 2]) {
    use gv_platform::{InputEvent, Modifiers, MouseButton};
    let vp = e.app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    let pos = [norm[0] * vp[0], norm[1] * vp[1]];
    let mods = Modifiers::default();
    let ev = match kind {
        "down" => InputEvent::MouseDown { button: MouseButton::Left, pos, norm, mods },
        "up" => InputEvent::MouseUp { button: MouseButton::Left, pos, norm, mods },
        _ => InputEvent::MouseMove { pos, norm, delta: [1.0, 0.0] },
    };
    gv_engine::ui_input::platform_event(&mut e.app, &ev, 1.0);
}

fn key(e: &mut Engine, k: gv_platform::Key) {
    use gv_platform::{InputEvent, Modifiers};
    gv_engine::ui_input::platform_event(&mut e.app, &InputEvent::KeyDown { key: k, repeat: false, mods: Modifiers::default() }, 1.0);
    gv_engine::ui_input::platform_event(&mut e.app, &InputEvent::KeyUp { key: k, mods: Modifiers::default() }, 1.0);
}

fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

fn click(e: &mut Engine, at: [f32; 2]) {
    mouse(e, "down", at);
    frame(e);
    mouse(e, "up", at);
    frame(e);
}

fn selected(app: &mut App) -> Value {
    call(app, "editor.state", json!({}))["selected"].clone()
}

fn act(app: &mut App, id: &str) {
    let r = call(app, "ui.act", json!({"id": id}));
    assert_eq!(r["ok"], true, "{id}: {r}");
}

fn view(app: &mut App, id: &str) -> Option<Value> {
    fn find(v: &Value, id: &str) -> Option<Value> {
        if v["id"] == id {
            return Some(v.clone());
        }
        v["children"].as_array().into_iter().flatten().find_map(|c| find(c, id))
    }
    let t = call(app, "ui.tree", json!({}));
    t["views"].as_array().unwrap().iter().find_map(|v| find(v, id))
}

/// A second click on the selected part selects its machine (the inspector shows its name,
/// members and root); a drag, the turn and layer buttons, Duplicate and Delete then act on the
/// whole machine through the whole-machine methods; Escape goes back to the part, a click
/// elsewhere to nothing. The overlay outlines every member. Saved, the machine is listed in the
/// parts panel under "Machines" and spawned from there, selected as a machine. All in stasis:
/// no tick runs.
#[test]
fn the_editor_selects_and_edits_a_machine() {
    let root = tmp("machine_editor");
    package(&root, "mtest", &[]);
    let mut e = workshop(&root);
    step(&mut e.app, 1);
    call(&mut e.app, "ui.tree", json!({}));
    for _ in 0..3 {
        frame(&mut e);
    }
    let c = cart(&mut e.app, [0.0, 0.2], 1);
    call(&mut e.app, "machine.script", json!({"entity": c.chassis, "src": "core:/scripts/machine_impacts.lua"}));
    step(&mut e.app, 1);
    let tick = e.app.world.tick;
    // The chassis, between the wheels and under the mast: clicked once, then again.
    let at = screen_of(&e.app, [0.0, 0.2], 1);
    click(&mut e, at);
    let sel = selected(&mut e.app);
    assert_eq!((ent(&sel["entity"]), sel["what"].clone(), ent(&sel["machine_root"])), (c.chassis, json!("part"), c.root), "{sel}");
    assert!(view(&mut e.app, "inspector.machine.select").is_some(), "the inspector offers its machine");
    click(&mut e, at);
    let sel = selected(&mut e.app);
    assert_eq!(
        (sel["what"].clone(), sel["kind"].clone(), sel["machine"]["members"].clone(), ent(&sel["machine"]["root"])),
        (json!("machine"), json!("cart"), json!(5), c.root),
        "{sel}"
    );
    let text = view(&mut e.app, "inspector.machine.what").unwrap()["text"].clone();
    assert!(text.as_str().unwrap().contains("cart: 5 members (4 parts, 1 script), root"), "{text}");
    let o = call(&mut e.app, "editor.state", json!({"viewport": [1280, 720]}))["overlay"].clone();
    let circles = o.as_array().unwrap().iter().filter(|x| x.get("circle").is_some()).count();
    let lines = o.as_array().unwrap().iter().filter(|x| x.get("line").is_some()).count();
    assert!(circles >= 2 && lines >= 8, "every member outlined: {o}");
    // A drag moves the whole machine, rigid.
    let bodies = c.bodies();
    let before = poses(&e.app, &bodies);
    let to = screen_of(&e.app, [0.03, 0.22], 1);
    mouse(&mut e, "down", at);
    frame(&mut e);
    mouse(&mut e, "move", to);
    frame(&mut e);
    mouse(&mut e, "up", to);
    frame(&mut e);
    let d = [pos(&e.app, c.chassis)[0] - before[0].pos[0], pos(&e.app, c.chassis)[1] - before[0].pos[1]];
    assert!(dist(d, [0.03, 0.02]) < 0.002, "dragged by its pivot: {d:?}");
    for (b, p) in bodies.iter().zip(&before) {
        assert!(dist([pos(&e.app, *b)[0] - p.pos[0], pos(&e.app, *b)[1] - p.pos[1]], d) < 1e-5, "{b} went along");
    }
    // The inspector's buttons: turn about the pivot, one layer forward, duplicate, delete.
    let before = poses(&e.app, &bodies);
    let r0 = tf(&e.app, c.chassis);
    act(&mut e.app, "inspector.turn_right");
    let r1 = Transform2D { pos: r0.pos, rot: r0.rot + gravivarg::hand::TURN_STEP };
    for (b, p) in bodies.iter().zip(&before) {
        same_pose(&format!("{b} turned"), tf(&e.app, *b), carried(r0, r1, *p));
    }
    act(&mut e.app, "inspector.layer_up");
    assert_eq!((layer(&e.app, c.chassis), layer(&e.app, c.wheels[0])), (Some(2), Some(3)));
    call(&mut e.app, "editor.move", json!({"by": [-0.03, 0.0]}));
    assert!((pos(&e.app, c.chassis)[0] - (r0.pos[0] - 0.03)).abs() < 1e-5, "editor.move moves the pivot");
    act(&mut e.app, "inspector.duplicate");
    let sel = selected(&mut e.app);
    let copy = ent(&sel["entity"]);
    assert!(copy != c.chassis && sel["what"] == "machine", "the copy is selected as a machine: {sel}");
    assert_eq!(call(&mut e.app, "machine.list", json!({"name": "cart"}))["count"], 2);
    let copy_root = ent(&sel["machine"]["root"]);
    act(&mut e.app, "inspector.delete");
    assert!(!alive(&e.app, copy) && !alive(&e.app, copy_root) && selected(&mut e.app).is_null(), "deleted at once");
    assert_eq!(call(&mut e.app, "machine.list", json!({"name": "cart"}))["count"], 1);
    // Escape goes back to the part, a click elsewhere to nothing.
    call(&mut e.app, "editor.select", json!({"entity": c.wheels[0], "machine": true}));
    assert_eq!(selected(&mut e.app)["what"], "machine");
    key(&mut e, gv_platform::Key::Escape);
    frame(&mut e);
    let sel = selected(&mut e.app);
    assert_eq!((ent(&sel["entity"]), sel["what"].clone()), (c.wheels[0], json!("part")), "{sel}");
    act(&mut e.app, "inspector.machine.select");
    assert_eq!(selected(&mut e.app)["what"], "machine");
    click(&mut e, [0.02, 0.02]);
    assert!(selected(&mut e.app).is_null());
    assert_eq!(e.app.world.tick, tick, "stasis: no ticks");
    // Saved, it is in the parts panel (after the next UI action: the panel reads the catalog
    // then), under Machines; a double click spawns one, selected as a machine.
    assert!(view(&mut e.app, "parts.machines").is_none(), "no machine kinds yet");
    call(&mut e.app, "machine.save", json!({"entity": c.chassis, "name": "wcart", "package": "mtest"}));
    let r = call(&mut e.app, "ui.act", json!({"id": "parts.filter", "value": ""}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(view(&mut e.app, "parts.machines").is_some(), "the heading");
    let item = view(&mut e.app, "parts.kind.wcart").expect("the saved machine in the parts panel");
    assert!(item["tooltip"].as_str().is_some_and(|t| t.ends_with("(4 parts on 2 layers)")), "{item}");
    let r = call(&mut e.app, "ui.act", json!({"id": "parts.kind.wcart", "event": "double_click"}));
    assert_eq!(r["ok"], true, "{r}");
    let sel = selected(&mut e.app);
    assert_eq!(
        (sel["what"].clone(), sel["machine"]["bodies"].clone(), sel["machine"]["scripts"].clone()),
        (json!("machine"), json!(4), json!(1)),
        "{sel}"
    );
    assert_ne!(ent(&sel["machine"]["root"]), c.root);
    assert_eq!(e.app.world.tick, tick, "stasis: no ticks");
    // The bench is no machine.
    let err = e.app.call("editor.select", json!({"entity": e.app.world.find_by_name("bench")[0], "machine": true})).unwrap_err();
    assert!(err.code == codes::BAD_STATE || err.code == codes::INVALID_PARAMS, "{err}");
}

// ------------------------------------------------------------------------------------ cost

/// The stores the machine pass reads: a world at rest writes none of them.
fn versions(app: &App) -> [u64; 8] {
    let w = &app.world;
    [
        w.store_version::<Machine>(),
        w.store_version::<Member>(),
        w.store_version::<Fastener>(),
        w.store_version::<Joint>(),
        w.store_version::<Anchor>(),
        w.store_version::<gravivarg::connect::Cable>(),
        w.store_version::<gv_physics::RigidBody>(),
        w.store_version::<gv_physics::Collider>(),
    ]
}

/// A machine of `n` blocks welded in a zigzag of rows of 250, on layer 1, rooted.
fn blocks(app: &mut App, n: usize) -> Vec<Entity> {
    const ROW: usize = 250;
    const W: f32 = 0.03;
    let at = |i: usize| -> [f32; 2] {
        let (row, col) = (i / ROW, i % ROW);
        let col = if row % 2 == 0 { col } else { ROW - 1 - col };
        [-7.5 + W * col as f32, 0.5 + W * row as f32]
    };
    let b: Vec<Entity> = (0..n).map(|i| spawn(app, "block", at(i), 1)).collect();
    for i in 1..n {
        let (p, q) = (at(i - 1), at(i));
        make(app, json!({"kind": "weld", "a": b[i - 1], "b": b[i], "at": [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5]}));
    }
    call(app, "machine.root", json!({"entity": b[0]}));
    b
}

/// What whole-machine edits cost (the test profile): each method's call, timed around
/// `app.call` (wall clock; a method runs between ticks, outside the per-system clock), and the
/// tick after it by the per-system clock (`machine.track`, `machine.follow`, `build.prepare`,
/// `joint.stress`, `script.signals`, and the whole tick), for a cart and a machine of 500
/// blocks. No system was added: once its bodies sleep after the edits, 60 ticks at rest run no
/// machine pass, write none of the stores it reads and move nothing (the transform store's
/// version moves every frame in an empty world too: the camera's and the hands' writes). The numbers are printed (docs/systems/machine.md
/// has them); the bounds asserted are about ten times the largest measured.
#[test]
fn what_whole_machine_edits_cost() {
    const SYSTEMS: [&str; 5] = ["machine.track", "machine.follow", "build.prepare", "joint.stress", "script.signals"];
    for size in [4usize, 500] {
        let mut e = space();
        let (first, by) = {
            let app = &mut e.app;
            if size == 4 {
                let c = cart(app, [0.0, 0.1], 1);
                (c.chassis, [0.0, 0.2])
            } else {
                (blocks(app, size)[0], [0.0, 0.2])
            }
        };
        step(&mut e.app, 2);
        call(&mut e.app, "sim.resume", json!({}));
        let mut copy = None;
        let mut lines = Vec::new();
        for m in ["machine.move", "machine.shift", "machine.copy", "machine.delete"] {
            let p = match m {
                "machine.move" => json!({"entity": first, "by": [0.02, 0.01], "turn": 0.01}),
                "machine.shift" => json!({"entity": first, "delta": 1}),
                "machine.copy" => json!({"entity": first, "by": by}),
                _ => json!({"entity": copy.unwrap()}),
            };
            let t = std::time::Instant::now();
            let r = e.app.call(m, p).unwrap_or_else(|err| panic!("{m}: {err}"));
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if m == "machine.copy" {
                copy = Some(ent(&r["root"]));
            }
            assert_eq!(e.frame(DT), Step::Continue);
            let own: Vec<f64> = SYSTEMS.iter().map(|n| e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms)).collect();
            let tick: f64 = e.app.perf.systems.values().map(|p| p.last_ms).sum();
            lines.push(format!(
                "{size} bodies, {m}: the call {ms:.3} ms; the tick after: track {:.3}, follow {:.3}, prepare {:.3}, stress {:.3}, signals {:.3} ms of {tick:.3} ms",
                own[0], own[1], own[2], own[3], own[4]
            ));
            let bound = if size == 4 { 20.0 } else { 1500.0 };
            assert!(ms < bound, "{size} bodies, {m}: {ms:.3} ms");
        }
        // Long enough for every body to fall asleep.
        for _ in 0..300 {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        let snap = |app: &App| -> Vec<(Entity, Transform2D)> { app.world.store::<Transform2D>().iter().map(|(x, t)| (x, *t)).collect() };
        let t0 = snap(&e.app);
        let (passes, v) = (gravivarg::machine::passes(&e.app), versions(&e.app));
        let mut most = 0.0f64;
        for _ in 0..60 {
            assert_eq!(e.frame(DT), Step::Continue);
            most = most.max(SYSTEMS.iter().map(|n| e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms)).sum());
        }
        assert!(t0 == snap(&e.app), "{size} bodies: at rest, nothing moves");
        assert!(most < 1.5, "{size} bodies at rest: the five {most:.4} ms a tick");
        assert_eq!(
            (gravivarg::machine::passes(&e.app) - passes, versions(&e.app)),
            (0, v),
            "{size} bodies: at rest, nothing runs or writes"
        );
        for l in &lines {
            eprintln!("MACHINE COST {l}");
        }
        eprintln!("MACHINE COST {size} bodies at rest: the five at most {most:.4} ms a tick");
    }
}
