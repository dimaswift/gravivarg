//! Stage 4 of ADR 0009, part A: the one connectivity rule (`build::connected_set`, read through
//! `joint.connected`) and what uses it: layer changes take what a body carries, moves in
//! stasis take what is tied. On a paused nogpu engine, natively and as wasm under node.
//! tests/oracle has the two functions it replaced; tests/joint.rs the connectors themselves.
use gravivarg::build::{MAX_PARTS, MAX_SET, Rule};
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};

mod oracle;

const DT: f64 = 1.0 / 60.0;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game executable, with an empty world without gravity:
/// parts stay where they are put.
fn space() -> Engine {
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", "--scene=none", &format!("--packages={}", packages())]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2 && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    let path = format!("{}/core/scenes/workshop.scene.json", packages());
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap();
    call(&mut e.app, "physics.settings", scene["resources"]["physics.Settings"].clone());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

/// The call is refused with `code` and a hint, and leaves the state as it was (its hash).
fn refused(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    let before = app.state_hash_hex();
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should be refused"));
    assert_eq!(e.code, code, "{m} {p}: {e:?}");
    assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint in {e:?}");
    assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refusal changed the state");
    e
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).pos
}

fn layer(app: &App, e: Entity) -> Option<i32> {
    app.world.get::<gv_physics::DepthLayer>(e).map(|l| l.index)
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn make(app: &mut App, p: Value) -> Entity {
    ent(&call(app, "joint.make", p)["connector"])
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort();
    v
}

/// The bodies and the connectors `joint.connected` gives for `e` by `rule`.
fn set(app: &mut App, e: Entity, rule: &str) -> (Vec<Entity>, Vec<Entity>) {
    let r = call(app, "joint.connected", json!({"entity": e, "rule": rule}));
    assert_eq!((&r["cut"], &r["rule"], r["max"].as_u64()), (&json!(false), &json!(rule), Some(MAX_SET as u64)), "{r}");
    (ents(&r["bodies"]), ents(&r["connectors"]))
}

/// A pin as `build.state` reports it.
fn pin(app: &mut App, e: Entity) -> Value {
    let st = call(app, "build.state", json!({}));
    st["anchors"].as_array().unwrap().iter().find(|a| ent(&a["entity"]) == e).unwrap_or_else(|| panic!("no pin {e}: {st}")).clone()
}

fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

/// Player `p`'s hand, solid on `on`, takes hold of `part` from above it.
fn hold(app: &mut App, p: u32, part: Entity, on: i64, above: f32) -> Entity {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.grab", json!({"player": p, "on": false}));
    step(app, 1);
    for _ in 0..8 {
        let now = hand(app, p)["layer"].as_i64().unwrap();
        if now == on {
            break;
        }
        call(app, "hand.hop", json!({"player": p, "delta": if on > now { 1 } else { -1 }}));
        step(app, 1);
    }
    let at = pos(app, part);
    call(app, "hand.move", json!({"player": p, "to": [at[0], at[1] + above + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p}));
    step(app, 2);
    call(app, "hand.move", json!({"player": p, "to": [at[0], at[1] + above]}));
    step(app, 30);
    call(app, "hand.grab", json!({"player": p}));
    step(app, 1);
    let h = hand(app, p);
    assert_eq!(h["grip"]["target"], json!(part), "hand {p} grips {part}: {h}");
    ent(&h["entity"])
}

/// A machine with one of everything, as the picture in docs/systems/joint.md:
///
/// ```text
///   weight ~~rope~~ chassis ==spring== sprung        dock: chassis -- docked (a hand holds it)
///                   /  |  \
///          (pin a) (board pin) (pin b)               the chassis turns on the board pin,
///             |                   |                  the wheels on its two pins
///          wheel a             wheel b
///             |weld
///            cap
/// ```
struct Machine {
    chassis: Entity,
    wheels: [Entity; 2],
    pins: [Entity; 2],
    /// The pin of the board the chassis turns on, when it has one.
    board_pin: Option<Entity>,
    cap: Entity,
    weld: Entity,
    sprung: Entity,
    spring: Entity,
    weight: Entity,
    rope: Entity,
    docked: Entity,
    dock: Entity,
}

/// `at` is the chassis' middle, `on` its layer (the wheels are one layer in front).
fn machine(app: &mut App, at: [f32; 2], on: i32, with_board_pin: bool) -> Machine {
    let [x, y] = at;
    let chassis = spawn(app, "rod_11", at, on);
    let wheels = [spawn(app, "wheel", [x - 0.05, y], on + 1), spawn(app, "wheel", [x + 0.05, y], on + 1)];
    let pins = [
        make(app, json!({"kind": "hinge", "a": wheels[0], "b": chassis, "at": [x - 0.05, y]})),
        make(app, json!({"kind": "hinge", "a": wheels[1], "b": chassis, "at": [x + 0.05, y]})),
    ];
    let board_pin = with_board_pin.then(|| make(app, json!({"kind": "hinge", "a": chassis, "at": at})));
    let cap = spawn(app, "block", [x - 0.05, y + 0.034], on + 1);
    let weld = make(app, json!({"kind": "weld", "a": wheels[0], "b": cap, "at": [x - 0.05, y + 0.021]}));
    let sprung = spawn(app, "block", [x, y + 0.06], on);
    let spring = make(
        app,
        json!({"kind": "spring", "a": sprung, "b": chassis, "at": [x, y + 0.06], "at_b": [x + 0.02, y], "stiffness": 0.5, "damping": 0.05}),
    );
    let weight = spawn(app, "weight", [x + 0.1, y + 0.1], on);
    let rope =
        make(app, json!({"kind": "rope", "a": weight, "b": chassis, "at": [x + 0.1, y + 0.106], "at_b": [x + 0.04, y], "slack": 0.02}));
    // A dock is reserved: nothing makes one by hand, so this one is put there as data.
    let docked = spawn(app, "block", [x + 0.2, y], on);
    let joint = json!({"a": chassis, "b": docked, "kind": {"fixed": {"anchor_a": [0.2, 0.0]}}});
    let dock = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "dock", "components": {"physics.Joint": joint, "build.Fastener": {"kind": "dock"}}}),
    )["entity"]);
    Machine { chassis, wheels, pins, board_pin, cap, weld, sprung, spring, weight, rope, docked, dock }
}

// ------------------------------------------------------------------------------------ the four rules

/// One machine, four answers: what each rule follows, from which side, and which connectors
/// are inside the set.
#[test]
fn the_four_rules_follow_what_they_say() {
    let mut e = space();
    let app = &mut e.app;
    let m = machine(app, [0.0, 0.1], 1, true);
    let holder = hold(app, 2, m.docked, 1, 0.019);
    let [wa, wb] = m.wheels;
    let [pa, pb] = m.pins;
    let board_pin = m.board_pin.unwrap();

    // fastened: welds, screws, bolts, links, slides, springs, docks. No pins, no ropes.
    assert_eq!(set(app, m.chassis, "fastened"), (sorted(vec![m.chassis, m.sprung, m.docked]), sorted(vec![m.spring, m.dock])));
    assert_eq!(set(app, wa, "fastened"), (sorted(vec![wa, m.cap]), vec![m.weld]));
    assert_eq!(set(app, wb, "fastened"), (vec![wb], vec![]));

    // carried: fastened, and one way through pins: from a host to what turns on it.
    let carried = sorted(vec![m.chassis, m.sprung, m.docked, wa, wb, m.cap]);
    assert_eq!(set(app, m.chassis, "carried"), (carried.clone(), sorted(vec![m.spring, m.dock, pa, pb, m.weld])));
    assert_eq!(set(app, m.sprung, "carried").0, carried, "from anything fastened to the host");
    assert_eq!(set(app, wa, "carried"), (sorted(vec![wa, m.cap]), vec![m.weld]), "never from a part to the host of its pin");
    assert_eq!(set(app, m.cap, "carried").0, sorted(vec![wa, m.cap]));
    assert_eq!(set(app, wb, "carried"), (vec![wb], vec![]));

    // bound: fastened but docks, and hinges both ways (the board pin too). A machine.
    let bound = sorted(vec![m.chassis, m.sprung, wa, wb, m.cap]);
    let bound_by = sorted(vec![m.spring, pa, pb, board_pin, m.weld]);
    for from in [m.chassis, wa, wb, m.cap, m.sprung] {
        assert_eq!(set(app, from, "bound"), (bound.clone(), bound_by.clone()), "from {from}");
    }
    assert_eq!(set(app, m.docked, "bound"), (vec![m.docked], vec![]), "a dock is not part of a machine");
    assert_eq!(set(app, m.weight, "bound"), (vec![m.weight], vec![]), "nor a rope");

    // tied: bound, and ropes, docks and the hands that hold a member.
    let tied = sorted(vec![m.chassis, m.sprung, wa, wb, m.cap, m.docked, m.weight, holder]);
    let tied_by = sorted(vec![m.spring, pa, pb, board_pin, m.weld, m.dock, m.rope]);
    for from in [m.chassis, wb, m.cap, m.docked, m.weight] {
        assert_eq!(set(app, from, "tied"), (tied.clone(), tied_by.clone()), "from {from}");
    }
    assert_eq!(set(app, holder, "tied"), (vec![holder], vec![]), "a hand goes with what it holds, not the other way round");
    // The hand's grip is a joint and no connector: `joint.info` calls it a grip.
    let grip = app.world.find_by_name("grip")[0];
    let i = call(app, "joint.info", json!({"joint": grip}));
    assert_eq!((&i["kind"], &i["connector"], ent(&i["a"]), ent(&i["b"])), (&json!("grip"), &json!(grip), holder, m.docked), "{i}");
    let listed = call(app, "joint.list", json!({"entity": m.docked}));
    assert_eq!(listed["connectors"].as_array().unwrap().len(), 1, "the dock, not the grip: {listed}");

    // Asked about a connector: the set starts from what the rule lets it join.
    assert_eq!(set(app, pa, "fastened"), (vec![], vec![pa]), "a pin joins nothing by `fastened`");
    assert_eq!(set(app, pa, "carried"), (sorted(vec![wa, m.cap]), sorted(vec![pa, m.weld])), "a pin carries its part");
    assert_eq!(set(app, pa, "bound").0, bound);
    assert_eq!(set(app, m.weld, "fastened"), (sorted(vec![wa, m.cap]), vec![m.weld]));
    assert_eq!(set(app, m.rope, "bound"), (vec![], vec![m.rope]), "a rope joins nothing by `bound`");
    assert_eq!(set(app, m.rope, "tied").0, tied);
    assert_eq!(set(app, m.dock, "bound"), (vec![], vec![m.dock]));
    assert_eq!(set(app, m.dock, "carried").0, carried);

    // The functions `connected_set` replaced say the same of every entity here.
    let seen = oracle::agrees(app, "one of everything");
    assert!(seen.fastened >= 5 && seen.tied >= 9 && seen.largest == tied.len() + 3, "{seen:?}");
    // The editor moves the tied set: its bodies and its pins.
    let (moving, cut) = gravivarg::editor::moving_set(&app.world, m.chassis);
    assert_eq!((moving, cut), (sorted([tied.clone(), vec![pa, pb, board_pin]].concat()), false));
    // In Rust, as the callers use it.
    let direct = gravivarg::build::connected_set(&app.world, m.chassis, Rule::Carried);
    assert_eq!((direct.bodies, direct.cut), (carried, false));
}

// ------------------------------------------------------------------------------------ layer changes

/// The one change of behaviour of stage 4: a layer change takes what the body carries. A
/// chassis takes its pins, its wheels and what is welded to a wheel along, and they stay on
/// their axles: all of them change layer or none. (Before, a host could not leave the layer
/// behind its wheels at all: the move was refused, blocked by the wheel.)
#[test]
fn a_chassis_changes_layer_with_its_wheels() {
    let mut e = space();
    let app = &mut e.app;
    let m = machine(app, [0.0, 0.1], 2, false);
    let [wa, wb] = m.wheels;
    let all = sorted(vec![m.chassis, m.sprung, m.docked, wa, wb, m.cap]);
    let locks: Vec<Value> = m.pins.iter().map(|p| pin(app, *p)["lock"].clone()).collect();
    step(app, 5);
    let r = call(app, "build.snap", json!({"entity": m.chassis, "delta": 1}));
    assert_eq!((ents(&r["moved"]), ents(&r["released"]), ents(&r["locked"])), (all.clone(), vec![], vec![]), "{r}");
    assert_eq!([m.chassis, m.sprung, m.docked].map(|e| layer(app, e)), [Some(3); 3]);
    assert_eq!([wa, wb, m.cap].map(|e| layer(app, e)), [Some(4); 3]);
    for (p, lock) in m.pins.iter().zip(&locks) {
        let now = pin(app, *p);
        assert_eq!((&now["layer"], &now["lock"]), (&json!(4), lock), "the pin went along and still holds its wheel");
    }
    // The rope's weight is not carried: a rope reaches across layers.
    assert_eq!(layer(app, m.weight), Some(2));
    // It still runs as one machine: the wheels stay on their axles.
    call(app, "physics.set_velocity", json!({"entity": m.chassis, "linvel": [0.05, 0.02], "angvel": 0.5}));
    step(app, 60);
    for (w, p) in m.wheels.iter().zip(m.pins) {
        let at: [f32; 2] = serde_json::from_value(pin(app, p)["pos"].clone()).unwrap();
        assert!(gravivarg::build::dist(pos(app, *w), at) < 0.0005, "wheel {w} is on its pin");
    }
    // From anything fastened to the chassis the same set goes; back down again.
    let r = call(app, "build.snap", json!({"entity": m.sprung, "delta": -1}));
    assert_eq!(ents(&r["moved"]), all);
    assert_eq!((layer(app, m.chassis), layer(app, wb)), (Some(2), Some(3)));
    // A hand that holds the chassis hops with all of it.
    hold(app, 1, m.docked, 2, 0.019);
    call(app, "hand.hop", json!({"player": 1, "delta": 1}));
    step(app, 1);
    assert_eq!(hand(app, 1)["note"], json!(format!("hop: layer 3 with {} held", all.len())));
    assert_eq!([m.chassis, wa, wb, m.cap].map(|e| layer(app, e)), [Some(3), Some(4), Some(4), Some(4)]);
    assert_eq!(pin(app, m.pins[1])["lock"]["part"], json!(wb));
}

/// The other direction is as it was: a wheel taken to another layer comes off its axle (the
/// host of a part's pin is not carried), with what is welded to the wheel.
#[test]
fn a_wheel_changes_layer_alone_and_comes_off_its_axle() {
    let mut e = space();
    let app = &mut e.app;
    let m = machine(app, [0.0, 0.1], 2, false);
    let [wa, wb] = m.wheels;
    let r = call(app, "build.snap", json!({"entity": wa, "delta": 1}));
    assert_eq!((ents(&r["moved"]), ents(&r["released"])), (sorted(vec![wa, m.cap]), vec![m.pins[0]]), "{r}");
    assert_eq!([wa, m.cap, m.chassis, wb].map(|e| layer(app, e)), [Some(4), Some(4), Some(2), Some(3)]);
    assert!(pin(app, m.pins[0])["lock"].is_null() && pin(app, m.pins[1])["lock"]["part"] == json!(wb));
    // A hand holding the other wheel hops with the wheel alone.
    hold(app, 1, wb, 3, 0.027);
    call(app, "hand.hop", json!({"player": 1, "delta": 1}));
    step(app, 1);
    assert_eq!(hand(app, 1)["note"], json!("hop: layer 4 with 1 held"));
    assert_eq!((layer(app, wb), layer(app, m.chassis)), (Some(4), Some(2)));
    assert!(pin(app, m.pins[1])["lock"].is_null());
    // Toward the board a wheel cannot land on the chassis it turned on.
    let m2 = machine(app, [0.0, -0.3], 2, false);
    // (The dock was put there as data: it is in the physics state after a tick.)
    step(app, 1);
    let err = refused(app, "build.snap", json!({"entity": m2.wheels[1], "delta": -1}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([m2.chassis]), "{err:?}");
}

/// All of them or none: when one carried body has no room where it goes, nothing moves and the
/// refusal names what is in the way; a carried set does not leave the workshop's layers.
#[test]
fn a_carried_set_moves_whole_or_not_at_all() {
    let mut e = space();
    let app = &mut e.app;
    let m = machine(app, [0.0, 0.1], 2, false);
    let [wa, wb] = m.wheels;
    // Something where the cap (welded to a wheel) would land.
    let in_the_way = spawn(app, "block", [-0.05, 0.14], 4);
    let err = refused(app, "build.snap", json!({"entity": m.chassis, "delta": 1}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([in_the_way]), "{err:?}");
    assert!(err.message.contains(&format!("blocked by {in_the_way}")), "{err:?}");
    assert_eq!([m.chassis, wa, wb, m.cap].map(|e| layer(app, e)), [Some(2), Some(3), Some(3), Some(3)]);
    // And where the chassis itself would land, on the way down.
    let below = spawn(app, "block", [0.03, 0.1], 1);
    let err = refused(app, "build.snap", json!({"entity": m.chassis, "delta": -1}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([below]), "{err:?}");
    call(app, "build.delete", json!({"entity": in_the_way}));
    // Up to the last layer the wheels can be on, and no further.
    for to in 3..=6 {
        call(app, "build.snap", json!({"entity": m.chassis, "delta": 1}));
        assert_eq!((layer(app, m.chassis), layer(app, wa)), (Some(to), Some(to + 1)));
    }
    let err = refused(app, "build.snap", json!({"entity": m.chassis, "delta": 1}), codes::BAD_STATE);
    assert!(err.message.contains("there is no layer 8"), "{err:?}");
    assert_eq!((layer(app, m.chassis), layer(app, wb), pin(app, m.pins[1])["lock"]["part"].clone()), (Some(6), Some(7), json!(wb)));
    // A connector is no body: it goes where its bodies go.
    for c in [m.pins[0], m.weld, m.rope, m.spring] {
        let err = refused(app, "build.snap", json!({"entity": c, "delta": -1}), codes::BAD_STATE);
        assert!(err.message.contains("is a connector"), "{err:?}");
    }
}

/// A pin on the board stays on the board: a chassis that turns on one comes off it when it
/// changes layer, and takes its own wheels along; a body held to the board by a slide or a
/// spring does not change layer at all.
#[test]
fn what_is_pinned_or_held_to_the_board() {
    let mut e = space();
    let app = &mut e.app;
    let m = machine(app, [0.0, 0.1], 1, true);
    let [wa, wb] = m.wheels;
    let board_pin = m.board_pin.unwrap();
    assert_eq!((pin(app, board_pin)["host"].clone(), pin(app, board_pin)["lock"]["part"].clone()), (Value::Null, json!(m.chassis)));
    let r = call(app, "build.snap", json!({"entity": m.chassis, "delta": 1}));
    assert_eq!(ents(&r["moved"]), sorted(vec![m.chassis, m.sprung, m.docked, wa, wb, m.cap]));
    assert_eq!(ents(&r["released"]), vec![board_pin], "the chassis came off the board's pin: {r}");
    let board = pin(app, board_pin);
    assert_eq!((&board["layer"], &board["lock"]), (&json!(1), &Value::Null), "the board's pin stays where it is");
    assert_eq!((layer(app, m.chassis), layer(app, wa), pin(app, m.pins[0])["lock"]["part"].clone()), (Some(2), Some(3), json!(wa)));
    // A wheel on a pin of the board comes off it, as before.
    let lone = spawn(app, "wheel", [0.3, 0.3], 0);
    let lone_pin = make(app, json!({"kind": "hinge", "a": lone, "at": [0.3, 0.3]}));
    let r = call(app, "build.snap", json!({"entity": lone, "delta": 1}));
    assert_eq!((ents(&r["moved"]), ents(&r["released"])), (vec![lone], vec![lone_pin]));
    // Held to the board by a slide: the point of the board does not move, so nothing does.
    let slider = spawn(app, "block", [-0.3, 0.3], 1);
    make(app, json!({"kind": "slide", "a": slider, "at": [-0.3, 0.3], "axis": [1, 0], "travel": [-0.01, 0.01]}));
    let err = refused(app, "build.snap", json!({"entity": slider, "delta": 1}), codes::BAD_STATE);
    assert!(err.message.contains("held to the board by a slide or a spring"), "{err:?}");
    // And one welded to it does not either.
    let beside = spawn(app, "block", [-0.27, 0.3], 1);
    make(app, json!({"kind": "weld", "a": slider, "b": beside, "at": [-0.285, 0.3]}));
    let err = refused(app, "build.snap", json!({"entity": beside, "delta": 1}), codes::BAD_STATE);
    assert!(err.message.contains("held to the board"), "{err:?}");
}

// ------------------------------------------------------------------------------------ size

/// A chain of `n` blocks, each welded to the next, in rows that turn back at the workshop's
/// edge. Returns the blocks in the chain's order.
fn chain(app: &mut App, n: usize) -> Vec<Entity> {
    // 24 mm blocks 6 mm apart: 30 mm a step, 500 to a row.
    const ROW: usize = 500;
    let at = |i: usize| -> [f32; 2] {
        let (row, col) = (i / ROW, i % ROW);
        let col = if row % 2 == 0 { col } else { ROW - 1 - col };
        [-7.5 + 0.03 * col as f32, 0.03 * row as f32]
    };
    let blocks: Vec<Entity> = (0..n).map(|i| spawn(app, "block", at(i), 1)).collect();
    for i in 1..n {
        let (p, q) = (at(i - 1), at(i));
        let seam = [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5];
        make(app, json!({"kind": "weld", "a": blocks[i - 1], "b": blocks[i], "at": seam}));
    }
    blocks
}

/// As many welded parts as the workshop holds, in one chain: the whole chain is one set by
/// every rule, from either end and from the middle, with nothing cut; it changes layer as one.
#[test]
fn a_chain_of_1024_welded_parts_is_one_set() {
    let mut e = space();
    let app = &mut e.app;
    let blocks = chain(app, MAX_PARTS);
    let all = sorted(blocks.clone());
    for from in [blocks[0], blocks[MAX_PARTS / 2], blocks[MAX_PARTS - 1]] {
        for rule in ["fastened", "carried", "bound", "tied"] {
            let (bodies, connectors) = set(app, from, rule);
            assert_eq!((bodies.len(), connectors.len()), (MAX_PARTS, MAX_PARTS - 1), "{rule} from {from}");
            assert_eq!(bodies, all);
        }
    }
    // The functions it replaced say the same (asked of three blocks: they look at every weld
    // for every body, a million looks a question).
    for from in [blocks[0], blocks[MAX_PARTS / 2], blocks[MAX_PARTS - 1]] {
        assert_eq!(oracle::group_of(&app.world, from), all);
        assert_eq!(oracle::rigid_set(&app.world, from), all);
    }
    let r = call(app, "build.snap", json!({"entity": blocks[7], "delta": 1}));
    assert_eq!(ents(&r["moved"]).len(), MAX_PARTS);
    assert!(blocks.iter().all(|b| layer(app, *b) == Some(2)));
    // One block in the way of the last one: none moves.
    let in_the_way = spawn_forced(app, pos(app, blocks[MAX_PARTS - 1]), 3);
    step(app, 1);
    let err = refused(app, "build.snap", json!({"entity": blocks[0], "delta": 1}), codes::BAD_STATE);
    assert_eq!(err.data["blocked_by"], json!([in_the_way]));
    assert!(blocks.iter().all(|b| layer(app, *b) == Some(2)));
}

/// A body that is no part (the workshop is full of parts), in the way on `layer`.
fn spawn_forced(app: &mut App, at: [f32; 2], layer: i32) -> Entity {
    let c = json!({
        "core.Transform2D": {"pos": at},
        "physics.RigidBody": {},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.01]}}},
        "physics.DepthLayer": {"index": layer},
    });
    ent(&call(app, "entity.spawn", json!({"name": "in_the_way", "components": c}))["entity"])
}

/// 2 049 members: the set stops at 2 048 bodies and says so; a layer change and a move in
/// stasis of it are refused whole instead of moving a part of it. (No `build.*` or `joint.*`
/// method can make a set this large: these are bodies and joints put there as data.)
#[test]
fn a_set_past_the_cap_is_cut_and_says_so() {
    let mut e = space();
    let app = &mut e.app;
    let n = MAX_SET + 1;
    let mut bodies = Vec::with_capacity(n);
    for i in 0..n {
        let c = json!({"core.Transform2D": {"pos": [0.001 * i as f32 - 1.0, 0.5]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 1}});
        bodies.push(ent(&call(app, "entity.spawn", json!({"components": c}))["entity"]));
    }
    for w in bodies.windows(2) {
        let joint = json!({"a": w[0], "b": w[1], "kind": {"fixed": {"anchor_a": [0.001, 0.0]}}});
        call(app, "entity.spawn", json!({"components": {"physics.Joint": joint, "build.Fastener": {"kind": "weld"}}}));
    }
    for rule in ["fastened", "carried", "bound", "tied"] {
        let r = call(app, "joint.connected", json!({"entity": bodies[0], "rule": rule}));
        assert_eq!(r["cut"], true, "{rule}");
        assert_eq!((r["bodies"].as_array().unwrap().len(), r["max"].as_u64()), (MAX_SET, Some(MAX_SET as u64)), "{rule}");
        assert!(r["connectors"].as_array().unwrap().len() <= MAX_SET, "{rule}");
    }
    let last = bodies[n - 1];
    let other_end = call(app, "joint.connected", json!({"entity": last, "rule": "tied"}));
    assert_eq!(other_end["cut"], true, "from the other end too");
    let err = refused(app, "build.snap", json!({"entity": bodies[0], "delta": 1}), codes::BAD_STATE);
    assert!(err.message.contains(&format!("more than {MAX_SET} bodies or connectors are joined to it")), "{err:?}");
    assert!(bodies.iter().all(|b| layer(app, *b) == Some(1)), "no part of it moved");
    let (moving, cut) = gravivarg::editor::moving_set(&app.world, bodies[0]);
    assert!(cut && moving.len() == MAX_SET);
    // One fewer fits: nothing is cut.
    call(app, "entity.despawn", json!({"entity": last}));
    let r = call(app, "joint.connected", json!({"entity": bodies[0], "rule": "tied"}));
    assert_eq!((r["cut"].clone(), r["bodies"].as_array().unwrap().len()), (json!(false), MAX_SET), "2 048 bodies are a whole set");
    assert_eq!(r["connectors"].as_array().unwrap().len(), MAX_SET - 1, "the weld to the body that is gone is not followed");
    let r = call(app, "build.snap", json!({"entity": bodies[0], "delta": 1}));
    assert_eq!(r["moved"].as_array().unwrap().len(), MAX_SET);
}
