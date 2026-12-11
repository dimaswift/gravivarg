//! Stage 6 of ADR 0009, part B: where power lives (docs/systems/power.md, "State"). Every
//! method callable between ticks under principle 5; a session that wires, switches, pulls out,
//! throttles, presses and deletes gives the same hashes and signals after a restore at every
//! tick, through `project.save` / `project.open`, and with frames; machines with power copied
//! and saved; a world at rest with power writes nothing; what `power.solve` costs by the
//! per-system clock. Natively and as wasm under node.
use gravivarg::dock::{Plug, Socket};
use gravivarg::power::{Load, Motor, Port, Source, Switch, Wire};
use gv_core::{App, Entity, Value, json};
use gv_engine::Engine;

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

/// The DC motor of tests/power.rs: k 1.5 V·s/rad, 3374 Ω, rated 9 V.
fn dc_motor() -> Value {
    json!({"k": 1.5, "resistance": 3374.0, "rated": 9.0})
}

/// A battery of its own (a plain entity with power.Source on node `node`): 9 V, 1 Ω, 100 C.
fn cell(app: &mut App, node: Entity) -> Entity {
    thing(app, "cell", json!({"power.Source": {"voltage": 9.0, "resistance": 1.0, "capacity": 100.0, "charge": 100.0, "node": node}}))
}

// ------------------------------------------------------------------------------------ principle 5

/// A world (no gravity) with a battery wired to a lamp, an open switch from the battery to a
/// second lamp, a drum on an electric motor with a battery of its own, and a free battery and
/// lamp with two free plugs lying by: (battery, wire plug, switch, motor pin, free battery's
/// socket, free lamp's socket, free plugs).
fn little_world(app: &mut App) -> (Entity, Entity, Entity, Entity, Entity, Entity, [Entity; 2]) {
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (_, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let (_, [pa, _]) = wire(app, bs, ls);
    let (l2, _) = lamp(app, [0.2, 0.1], 1, 89.0, 9.0);
    let sw = thing(app, "switch", json!({"power.Switch": {"a": b, "b": l2}}));
    let (_, pin) = motor(app, "drum", [0.3, 0.15], 0, dc_motor(), None);
    cell(app, pin);
    let (_, fbs) = battery(app, [-0.3, 0.1], 1, 9.0, 1.0, 100.0, 50.0);
    let (_, fls) = lamp(app, [-0.15, 0.1], 1, 89.0, 9.0);
    let f1 = plug_at(app, [-0.3, 0.2], 1, 0.0);
    let f2 = plug_at(app, [-0.15, 0.2], 1, 0.0);
    step(app, 20);
    (b, pa, sw, pin, fbs, fls, [f1, f2])
}

/// Principle 5: each method that writes, called between ticks; a snapshot; 30 ticks and a hash;
/// restored, the same 30 ticks give the same hash (and what was said is the same).
#[test]
fn power_methods_between_ticks_restore_to_the_same_hashes() {
    let mut e = power_engine("p5", false);
    let app = &mut e.app;
    let heard = ears(app, &["power_on", "power_off", "switched", "docked", "undocked"]);
    let (_, pa, sw, pin, fbs, fls, [f1, f2]) = little_world(app);
    assert!(motor_of(app, pin).on, "the motor runs: {:?}", motor_of(app, pin));
    let calls: Vec<(&str, Value)> = vec![
        ("power.set", json!({"switch": sw, "closed": true})),
        ("power.set", json!({"switch": sw, "closed": false})),
        ("power.wire", json!({"a": fbs, "b": fls, "kind": "plug"})),
        ("power.wire", json!({"a": fbs, "b": fls, "plugs": [f1, f2], "slack": 0.05})),
        ("build.motor", json!({"anchor": pin, "throttle": -1.0})),
        ("build.motor", json!({"anchor": pin, "throttle": 0.0})),
        ("build.motor", json!({"anchor": pin, "throttle": 0.25})),
        ("dock.unplug", json!({"plug": pa})),
    ];
    let base = app.snapshot().unwrap();
    for (m, q) in &calls {
        app.restore(&base).unwrap();
        call(app, m, q.clone());
        let image = app.snapshot().unwrap();
        heard.borrow_mut().clear();
        step(app, 30);
        let (h1, said1, nets1) = (app.state_hash_hex(), heard.borrow().clone(), call(app, "power.nets", json!({})));
        app.restore(&image).unwrap();
        heard.borrow_mut().clear();
        step(app, 30);
        assert_eq!(app.state_hash_hex(), h1, "{m} {q}");
        assert_eq!(*heard.borrow(), said1, "{m} {q}: what was said");
        assert_eq!(call(app, "power.nets", json!({})), nets1, "{m} {q}: the nets");
        eprintln!("P5 {m} {q}: {} signals in 30 ticks", said1.len());
    }
}

// ------------------------------------------------------------------------------------ the session

const SESSION_TICKS: u64 = 120;

type Action = Box<dyn Fn(&mut App)>;

/// The session (gravity, the workshop's solver settings): a winch on an electric motor whose
/// housing is wired to a battery at 1 (`power.wire`), lifting a weight; a rocker switch from the
/// battery to a lamp closed at 10 (`power.set`); the battery's plug pulled out at 20
/// (`dock.unplug`: the motor holds the weight) and plugged in again at 30 (`dock.plug`); the
/// throttle reversed at 40 and halved at 50 (`build.motor`); a button from the battery to a
/// second lamp pushed in from 60 to 70 and let go; the rocker opened at 80; the first lamp
/// deleted at 90; the throttle 0 at 100 (held).
fn session(app: &mut App) -> Vec<(u64, Action)> {
    floor(app, -1.0, 1.0, 0.0);
    let (b, bs) = battery(app, [-0.3, 0.05], 1, 9.0, 1.0, 100.0, 100.0);
    let (housing, hs) = device(app, [-0.1, 0.05], 1, None);
    let (_, pin) = motor(app, "drum", [0.0, 0.15], 0, dc_motor(), Some(housing));
    let weight = spawn(app, "weight", [0.1, 0.1], 1);
    call(app, "entity.patch", json!({"entity": weight, "component": "physics.MassProps", "pointer": "/mass", "value": 0.2}));
    call(app, "build.rope", json!({"from": [0.0, 0.15], "via": [[0.1, 0.2]], "to": [0.1, 0.106]}));
    let (l, _) = lamp(app, [0.3, 0.05], 1, 89.0, 9.0);
    let rocker = spawn(app, "block", [0.2, 0.25], 1);
    call(app, "entity.patch", json!({"entity": rocker, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    put(app, rocker, json!({"power.Switch": {"a": b, "b": l}}));
    let (l2, _) = lamp(app, [0.5, 0.05], 1, 89.0, 9.0);
    let post = post_at(app, [0.4, 0.3]);
    let cap = spawn(app, "block", [0.4, 0.3225], 1);
    let slide = make(
        app,
        json!({"kind": "slide", "a": cap, "b": post, "at": [0.4, 0.3225], "axis": [0.0, 1.0], "travel": [-0.004, 0.0], "spring": {"stiffness": 5.0, "damping": 0.3}}),
    );
    put(
        app,
        slide,
        json!({
            "power.Switch": {"a": b, "b": l2},
            "sense.Watch": {"source": {"joint": "position"}, "op": "<", "value": -0.002, "hold": 2, "signal": ["pressed", "released"], "sets": {"component": "power.Switch", "pointer": "/closed"}}
        }),
    );
    let plugs = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Entity>::new()));
    let (p1, p2) = (plugs.clone(), plugs.clone());
    let mut plan: Vec<(u64, Action)> = vec![
        (
            1,
            Box::new(move |app: &mut App| {
                let r = call(app, "power.wire", json!({"a": bs, "b": hs, "kind": "plug"}));
                *p1.borrow_mut() = ents(&r["plugs"]);
            }),
        ),
        (10, Box::new(move |app: &mut App| drop(call(app, "power.set", json!({"switch": rocker, "closed": true}))))),
        (20, Box::new(move |app: &mut App| drop(call(app, "dock.unplug", json!({"socket": bs}))))),
        (
            30,
            Box::new(move |app: &mut App| {
                let p = p2.borrow()[0];
                call(app, "dock.plug", json!({"plug": p, "socket": bs}));
            }),
        ),
        (40, Box::new(move |app: &mut App| drop(call(app, "build.motor", json!({"anchor": pin, "throttle": -1.0}))))),
        (50, Box::new(move |app: &mut App| drop(call(app, "build.motor", json!({"anchor": pin, "throttle": 0.5}))))),
        (80, Box::new(move |app: &mut App| drop(call(app, "power.set", json!({"switch": rocker, "closed": false}))))),
        (90, Box::new(move |app: &mut App| drop(call(app, "build.delete", json!({"entity": l}))))),
        (100, Box::new(move |app: &mut App| drop(call(app, "build.motor", json!({"anchor": pin, "throttle": 0.0}))))),
    ];
    for t in 60..70 {
        plan.push((
            t,
            Box::new(move |app: &mut App| {
                drop(call(app, "physics.set_velocity", json!({"entity": cap, "linvel": [0.0, -0.3], "angvel": 0.0})))
            }),
        ));
    }
    plan
}

fn session_engine(name: &str) -> Engine {
    let mut e = power_engine(name, true);
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    e
}

fn run_plan(e: &mut Engine, plan: &[(u64, Action)], to: u64, frames: bool, mut each: impl FnMut(&mut App)) {
    while e.app.world.tick < to {
        let t = e.app.world.tick;
        for (at, act) in plan {
            if *at == t {
                act(&mut e.app);
            }
        }
        step(&mut e.app, 1);
        assert_eq!(e.app.last_panic, None, "a system panicked at tick {}", e.app.world.tick);
        if frames {
            assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        }
        each(&mut e.app);
    }
}

/// The nets as the API shows them (the derived state).
fn nets_now(app: &mut App) -> String {
    call(app, "power.nets", json!({"limit": 2048})).to_string()
}

const HEARD: &[&str] = &["power_on", "power_off", "switched", "pressed", "released", "docked", "undocked"];

/// The session's state hashes and what it said, with frames or without.
fn session_run(name: &str, frames: bool) -> (Vec<String>, Vec<String>) {
    let mut e = session_engine(name);
    let heard = ears(&mut e.app, HEARD);
    let plan = session(&mut e.app);
    let mut hashes = vec![e.app.state_hash_hex()];
    run_plan(&mut e, &plan, SESSION_TICKS, frames, |app| hashes.push(app.state_hash_hex()));
    let said: Vec<String> = heard.borrow().iter().map(|x| format!("{} {} {} {}", x.0, x.1, x.2, x.3)).collect();
    (hashes, said)
}

/// The session says what it is meant to, and the same with frames between its ticks.
#[test]
fn the_power_session_says_what_it_should_with_and_without_frames() {
    let (hashes, said) = session_run("session_plain", false);
    let (with_frames, said_f) = session_run("session_frames", true);
    assert_eq!(hashes, with_frames, "frames change nothing");
    assert_eq!(said, said_f);
    let has = |what: &str| said.iter().filter(|s| s.contains(what)).count();
    eprintln!("SESSION said:\n  {}", said.join("\n  "));
    for (what, n) in [
        (" power_on ", 4),
        (" power_off ", 3),
        (" switched {\"closed\":true}", 2),
        (" switched {\"closed\":false}", 2),
        (" pressed ", 1),
        (" released ", 1),
        (" docked ", 3),
        (" undocked ", 1),
    ] {
        assert!(has(what) >= n, "{what}: {} of {n}:\n{}", has(what), said.join("\n"));
    }
    eprintln!("SESSION final hash {}", hashes.last().unwrap());
}

/// The session restored at every tick runs on with the same hashes, says the same, and lists
/// the same nets right after the restore; the same through `project.save` / `project.open` at
/// every 10th tick.
#[test]
fn the_power_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let mut e = session_engine("session_restore");
    let heard = ears(&mut e.app, HEARD);
    let plan = session(&mut e.app);
    let mut images: Vec<(u64, Vec<u8>, String, String)> =
        vec![(e.app.world.tick, e.app.snapshot().unwrap(), e.app.state_hash_hex(), nets_now(&mut e.app))];
    run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
        let d = nets_now(app);
        images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex(), d));
    });
    let said_all: Vec<(u64, Entity, String, Value)> = heard.borrow().clone();
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    let mut bad = Vec::new();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        heard.borrow_mut().clear();
        e.app.restore(&image.1).unwrap();
        if nets_now(&mut e.app) != image.3 {
            bad.push(format!("the nets right after a restore at tick {}", image.0));
        }
        let mut i = k;
        let mut wrong = None;
        run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("restored at tick {}: tick {t} has another hash", image.0));
        }
        let expected: Vec<_> = said_all.iter().filter(|s| s.0 > image.0).cloned().collect();
        if *heard.borrow() != expected {
            bad.push(format!("restored at tick {}: something else was said", image.0));
        }
    }
    for at in (1..SESSION_TICKS).step_by(10) {
        e.app.restore(&images[at as usize].1).unwrap();
        let name = format!("power{at}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0].1).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        assert_eq!(e.app.world.tick, at, "project opened at {at}");
        if e.app.state_hash_hex() != hashes[at as usize] {
            bad.push(format!("project saved and opened at tick {at}: another hash"));
        }
        if nets_now(&mut e.app) != images[at as usize].3 {
            bad.push(format!("project saved and opened at tick {at}: other nets"));
        }
        let mut i = at as usize;
        let mut wrong = None;
        run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("project saved and opened at tick {at}: tick {t} has another hash"));
        }
    }
    eprintln!("restore: {} images, {} signals", images.len(), said_all.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ machines

/// A battery block (a machine) wired to a lamp and delivering: `machine.copy` makes a battery
/// of the copy's own (its node and its port's node the copy's block) with nothing flowing in
/// it until it is wired, the same charge; `machine.save` writes it with nothing flowing, and
/// the saved kind spawns a battery that lights a lamp once wired.
#[test]
fn machines_with_power_copy_and_save() {
    let mut e = power_engine("machines", false);
    let app = &mut e.app;
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 80.0);
    let (_, ls) = lamp(app, [0.15, 0.1], 1, 89.0, 9.0);
    wire(app, bs, ls);
    // A machine is of bodies that can move (no gravity here: it stays).
    call(app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/kind", "value": "dynamic"}));
    call(app, "machine.root", json!({"entity": b, "name": "battery"}));
    step(app, 5);
    assert!(source(app, b).current > 0.0);
    let r = call(app, "machine.copy", json!({"entity": b, "by": [0.0, 0.1]}));
    let made: Vec<Entity> = r["map"].as_array().unwrap().iter().map(|m| ent(&m[1])).collect();
    let bc = made.iter().copied().find(|x| app.world.has::<Source>(*x)).unwrap_or_else(|| panic!("a battery in the copy: {r}"));
    let sc = made.iter().copied().find(|x| app.world.has::<Port>(*x)).unwrap_or_else(|| panic!("a port in the copy: {r}"));
    let s = source(app, bc);
    assert_eq!((s.node, s.volts, s.current), (bc, 0.0, 0.0), "{s:?}");
    assert_eq!(app.world.get::<Port>(sc).unwrap().node, bc);
    let charge = source(app, b).charge;
    about("the same charge", s.charge, charge, 0.0);
    step(app, 3);
    assert_eq!(source(app, bc).current, 0.0, "not wired");
    // Save: nothing flowing in the file.
    let r = call(app, "machine.save", json!({"entity": b, "name": "battery_block", "package": "dk"}));
    let file = r["file"].to_string();
    let src = r["file"]["entities"].as_array().unwrap().iter().find_map(|x| x["components"].get("power.Source").cloned()).unwrap();
    assert!(
        src["volts"] == json!(0.0) && src["current"] == json!(0.0) && src["node"].as_str().is_some_and(|n| n.starts_with('@')),
        "{src}"
    );
    assert!(file.contains("power.Port"), "{file}");
    let r = call(app, "build.spawn", json!({"kind": "battery_block", "pos": [0.4, 0.1], "layer": 1}));
    let spawned = ents(&r["entities"]);
    let nb = spawned.iter().copied().find(|x| app.world.has::<Source>(*x)).unwrap();
    let ns = spawned.iter().copied().find(|x| app.world.has::<Socket>(*x)).unwrap();
    call(app, "entity.patch", json!({"entity": nb, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let (l3, l3s) = lamp(app, [0.55, 0.1], 1, 89.0, 9.0);
    wire(app, ns, l3s);
    step(app, 1);
    assert!(load_of(app, l3).volts > 8.0, "the saved kind lights a lamp: {:?}", load_of(app, l3));
}

// ------------------------------------------------------------------------------------ at rest

/// The write version of the columns power touches.
fn versions(app: &App) -> Vec<(&'static str, u64)> {
    let w = &app.world;
    vec![
        ("power.Port", w.store_version::<Port>()),
        ("power.Wire", w.store_version::<Wire>()),
        ("power.Source", w.store_version::<Source>()),
        ("power.Load", w.store_version::<Load>()),
        ("power.Motor", w.store_version::<Motor>()),
        ("power.Switch", w.store_version::<Switch>()),
        ("dock.Socket", w.store_version::<Socket>()),
        ("dock.Plug", w.store_version::<Plug>()),
        ("build.Anchor", w.store_version::<gravivarg::build::Anchor>()),
        ("physics.Joint", w.store_version::<gv_physics::Joint>()),
    ]
}

/// `n` nets of a battery wired to a hub, a switch from the hub to a lamp's node: closed or
/// open. Returns the switches and the plugs.
fn nets_of_three(app: &mut App, n: usize, closed: bool) -> (Vec<Entity>, Vec<Entity>) {
    let (mut switches, mut plugs) = (Vec::new(), Vec::new());
    for i in 0..n {
        let (layer, col) = ((i % 8) as i32, (i / 8) as f32);
        let x = -9.0 + col * 0.15;
        let (_, bs) = battery(app, [x, 0.0121], layer, 9.0, 1.0, 100.0, 100.0);
        let (hub, hs) = device(app, [x + 0.06, 0.0121], layer, None);
        let (_, p) = wire(app, bs, hs);
        let node = thing(app, "node", json!({}));
        thing(app, "lamp", json!({"power.Load": {"resistance": 89.0, "rated": 9.0, "node": node}}));
        switches.push(thing(app, "switch", json!({"power.Switch": {"a": hub, "b": node, "closed": closed}})));
        plugs.extend(p);
    }
    (switches, plugs)
}

/// Nets at rest (gravity, on a floor): batteries wired to hubs behind open switches, motors with
/// throttle 0 held on a live net, motors on a dead net (held), a free-running motor stopped:
/// once the plugs sleep, 600 ticks write none of these columns, and nothing is said. The same
/// after a restore (no cache).
#[test]
fn power_at_rest_writes_nothing() {
    let mut e = power_engine("rest", true);
    let app = &mut e.app;
    floor(app, -10.0, 10.0, 0.0);
    let heard = ears(app, &["power_on", "power_off", "switched", "docked", "undocked"]);
    let (_, plugs) = nets_of_three(app, 40, false);
    let mut pins = Vec::new();
    for i in 0..10 {
        let x = 1.0 + i as f32 * 0.1;
        let (_, pin) = motor(app, "drum", [x, 0.3], 0, dc_motor(), None);
        cell(app, pin);
        call(app, "build.motor", json!({"anchor": pin, "throttle": 0.0}));
        let (_, dead) = motor(app, "drum", [x, 0.5], 0, dc_motor(), None);
        let (_, free) = motor(app, "drum", [x, 0.7], 0, json!({"k": 1.5, "resistance": 3374.0, "rated": 9.0, "idle": "free"}), None);
        pins.extend([pin, dead, free]);
    }
    let mut t = 0;
    while !plugs.iter().all(|b| sleeping(app, *b)) {
        step(app, 10);
        t += 10;
        assert!(t <= 1500, "asleep");
    }
    step(app, 2);
    heard.borrow_mut().clear();
    let before = versions(app);
    let image = app.snapshot().unwrap();
    step(app, 600);
    let after = versions(app);
    let written: Vec<&str> = before.iter().zip(&after).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect();
    assert!(written.is_empty(), "written at rest: {written:?}");
    assert!(heard.borrow().is_empty(), "{:?}", heard.borrow());
    // And after a restore (no cache), the same.
    app.restore(&image).unwrap();
    step(app, 2);
    let before = versions(app);
    step(app, 100);
    assert_eq!(versions(app), before, "at rest after a restore");
    let nets = call(app, "power.nets", json!({"limit": 2048}));
    // 40 batteries with their hubs, 40 lamps behind open switches, 30 motors on nets of their own.
    assert_eq!(nets["count"], 110, "{}", nets["count"]);
}

// ------------------------------------------------------------------------------------ cost

fn cost(e: &mut Engine, frames: usize, between: &mut dyn FnMut(&mut App)) -> f64 {
    let mut own = 0.0;
    for _ in 0..frames {
        between(&mut e.app);
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        own += e.app.perf.systems.get("power.solve").map_or(0.0, |p| p.last_ms);
    }
    own / frames as f64
}

/// One net of `n` devices: a battery on node 0 and `n - 1` lamps, lamp k on node k, the nodes
/// joined in a chain by closed switches. Returns the switches.
fn one_big_net(app: &mut App, n: usize) -> Vec<Entity> {
    let nodes: Vec<Entity> = (0..n).map(|_| thing(app, "node", json!({}))).collect();
    cell(app, nodes[0]);
    let mut switches = Vec::new();
    for k in 1..n {
        thing(app, "lamp", json!({"power.Load": {"resistance": 8900.0, "rated": 9.0, "node": nodes[k]}}));
        switches.push(thing(app, "switch", json!({"power.Switch": {"a": nodes[k - 1], "b": nodes[k], "closed": true}})));
    }
    switches
}

/// What `power.solve` (210) costs a tick (the test profile, the per-system clock): with no power
/// component; 100 nets of a battery wired to a hub and a switch to a lamp at rest (open); the
/// same lit (closed: current flows, solved every tick, the nets kept); one net of 1000 devices
/// (a battery, 999 lamps, 999 closed switches in a chain); the same with its last switch flipped
/// in every tick (the big net derived anew); and the 100 lit nets with every switch flipped in
/// every tick (the nets derived anew, the signals and clicks). The lowest of three runs of 60
/// frames. The numbers are printed (docs/systems/power.md has them); the
/// bounds asserted are about ten times the largest measured, natively and in wasm.
#[test]
fn what_power_costs_a_tick() {
    let mut lines = Vec::new();
    let mut got: Vec<(&str, f64)> = Vec::new();
    for scenario in ["none", "100 at rest", "100 lit", "one net of 1000", "one net of 1000 changing", "100 changing"] {
        let mut e = power_engine(&format!("cost_{}", scenario.replace(' ', "_")), true);
        let app = &mut e.app;
        floor(app, -10.0, 10.0, 0.0);
        let mut switches = Vec::new();
        match scenario {
            "none" => {
                for i in 0..100 {
                    spawn(app, "block", [-9.0 + (i / 8) as f32 * 0.15, 0.0121], i % 8);
                }
            }
            "one net of 1000" => drop(one_big_net(app, 1000)),
            "one net of 1000 changing" => switches = one_big_net(app, 1000).split_off(998),
            _ => switches = nets_of_three(app, 100, scenario != "100 at rest").0,
        }
        step(app, 300);
        call(app, "sim.resume", json!({}));
        let mut turn = 0u64;
        let mut between = |app: &mut App| {
            if !scenario.ends_with("changing") {
                return;
            }
            turn += 1;
            for s in &switches {
                call(app, "power.set", json!({"switch": s, "closed": !turn.is_multiple_of(2)}));
            }
        };
        let best = (0..3).map(|_| cost(&mut e, 60, &mut between)).fold(f64::INFINITY, f64::min);
        if scenario == "one net of 1000" {
            let nets = call(&mut e.app, "power.nets", json!({}));
            assert_eq!(nets["count"], 1, "one net");
        }
        lines.push(format!("{scenario}: power.solve {best:.4} ms"));
        got.push((scenario, best));
    }
    eprintln!("COST power: {}", lines.join("; "));
    let g = |k: &str| got.iter().find(|x| x.0 == k).unwrap().1;
    assert!(g("none") < BOUND_NONE, "none: {got:?}");
    assert!(g("100 at rest") < BOUND_REST, "at rest: {got:?}");
    assert!(g("100 lit") < BOUND_LIT, "lit: {got:?}");
    assert!(g("one net of 1000") < BOUND_BIG, "one net of 1000: {got:?}");
    assert!(g("one net of 1000 changing") < BOUND_BIG_CHANGING, "one net of 1000 changing: {got:?}");
    assert!(g("100 changing") < BOUND_CHANGING, "changing: {got:?}");
}

/// The bounds of `what_power_costs_a_tick`, ms: about ten times the larger of what was measured
/// natively and in wasm (docs/systems/power.md, "Cost"). Measured, native / wasm: no power
/// component 0.0007 / 0.0013 to 0.0017; 100 nets at rest 0.0051 / 0.0059 (the skip: one look
/// at the columns' versions); 100 lit 0.22 / 0.27; one net of 1000 devices 0.69 / 0.78; the
/// same with its last switch flipped every tick (the big net derived anew) 1.44 / 1.42; 100
/// changing (every switch flipped every tick: the nets derived anew) 0.72 / 0.83.
const BOUND_NONE: f64 = 0.015;
const BOUND_REST: f64 = 0.06;
const BOUND_LIT: f64 = 2.7;
const BOUND_BIG: f64 = 8.0;
const BOUND_BIG_CHANGING: f64 = 15.0;
const BOUND_CHANGING: f64 = 8.5;
