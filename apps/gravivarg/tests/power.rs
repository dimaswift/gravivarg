//! Stage 6 of ADR 0009, part B: power (docs/systems/power.md). Circuits of batteries, lamps,
//! electric motors and switches, joined by wires docked in sockets, each checked against numbers
//! worked out by hand (written beside each assertion). Natively and as wasm under node.
use gv_core::{App, Entity, json};
use std::f32::consts::FRAC_PI_2;

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

/// The engine's step, s: 1/60 as an f32 (what `core.Time.dt` holds).
const TICK: f64 = (1.0f32 / 60.0) as f64;

/// A 9 V battery (1 Ω, 100 C) and a lamp of 89 Ω wired together. The bus: V = (9 / 1) / (1 / 1 +
/// 1 / 89) = 8.9 V; the lamp draws 8.9 / 89 = 0.1 A, the battery gives (9 - 8.9) / 1 = 0.1 A
/// and loses 0.1 A × 1/60 s a tick: 0.1 C in 60 ticks (its EMF falls 1.5 V per unit of charge
/// fraction: 0.0015 V over that, which changes the current by 2e-5 A: under 1e-5 C). The lamp
/// is on 3 ticks after the wire docks (power_on), off 3 ticks after it is pulled out
/// (power_off), with a spark: it carried 0.1 A.
#[test]
fn a_battery_lights_a_lamp_and_drains() {
    let mut e = power_engine("lamp", false);
    let app = &mut e.app;
    let heard = ears(app, &["power_on", "power_off", "docked", "undocked"]);
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    step(app, 2);
    assert_eq!(load_of(app, l).volts, 0.0, "not wired: dark");
    let (w, [pa, pb]) = wire(app, bs, ls);
    let wired = app.world.tick;
    step(app, 1);
    assert_eq!(pair(app, bs).0, Some(pa), "docked in one tick");
    assert_eq!(pair(app, ls).0, Some(pb));
    let (src, lmp) = (source(app, b), load_of(app, l));
    about("bus volts", lmp.volts, 8.9, 1e-9);
    about("lamp current", lmp.current, 0.1, 1e-9);
    about("battery current", src.current, 0.1, 1e-9);
    about("battery charge after a tick", src.charge, 100.0 - 0.1 * TICK, 1e-9);
    about("wire current", wire_of(app, w).current, 0.1, 1e-9);
    assert!(!lmp.on, "on only after 3 ticks");
    step(app, 2);
    assert!(load_of(app, l).on);
    let on = said(&heard, "power_on");
    assert_eq!(
        on.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
        vec![(wired + 3, l)],
        "power_on to the lamp on the 3rd tick of power: {on:?}"
    );
    step(app, 57);
    about("charge after 60 ticks", source(app, b).charge, 99.9, 2e-5);
    // power.info and power.nets say the same.
    let info = call(app, "power.info", json!({"entity": l}));
    about("info volts", info["net"]["volts"].as_f64().unwrap(), 8.9, 2e-3);
    assert_eq!(ent(&info["net"]["net"]), b.min(l).min(w), "{info}");
    let nets = call(app, "power.nets", json!({}));
    assert_eq!(nets["count"], 1, "{nets}");
    // Pulled out: dark, and a spark.
    call(app, "dock.unplug", json!({"plug": pb}));
    step(app, 1);
    assert_eq!(pair(app, ls).0, None);
    step(app, 1);
    let l2 = load_of(app, l);
    assert_eq!((l2.volts, l2.current), (0.0, 0.0), "dark at once");
    assert!(l2.on, "on for 3 ticks more");
    assert_eq!(wire_of(app, w).current, 0.0);
    let sparks = bursts(app, "power_spark");
    assert_eq!(sparks.len(), 1, "a spark: {sparks:?}");
    assert_eq!(sparks[0].2, json!(pb), "at the plug pulled out");
    step(app, 3);
    assert!(!load_of(app, l).on);
    assert_eq!(said(&heard, "power_off").len(), 1);
    let q = source(app, b).charge;
    step(app, 30);
    assert_eq!(source(app, b).charge, q, "no current, no drain");
}

/// Two batteries in parallel on a lamp with two sockets: 9 V behind 1 Ω and 9 V behind 2 Ω,
/// the lamp 89 Ω. V = (9 + 4.5) / (1 + 0.5 + 1/89) = 8.93309 V; they share the 0.100372 A the
/// lamp draws two to one: (9 - V) / 1 = 0.066914 A and (9 - V) / 2 = 0.033457 A. Then a third,
/// empty battery (EMF 0, 1 Ω) wired to the first alone (a net of two): the full one charges
/// it with (9 - 0) / 2 = 4.5 A at 4.5 V... not through the lamp's net: the lamp's net keeps the
/// second battery. The empty one's charge rises 4.5 A × dt a tick.
#[test]
fn two_batteries_in_parallel_share_a_lamp_and_a_full_one_charges_an_empty_one() {
    let mut e = power_engine("parallel", false);
    let app = &mut e.app;
    let (b1, s1) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (b2, s2) = battery(app, [0.0, 0.2], 1, 9.0, 2.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [0.1, 0.15], 1, 89.0, 9.0);
    let ls2 = socket_on(app, l, [0.015, 0.0], [1.0, 0.0], l);
    wire(app, s1, ls);
    wire(app, s2, ls2);
    step(app, 1);
    let v = 13.5 / (1.5 + 1.0 / 89.0);
    about("bus volts", load_of(app, l).volts, v, 1e-9);
    about("lamp", load_of(app, l).current, v / 89.0, 1e-9);
    about("battery 1", source(app, b1).current, 9.0 - v, 1e-9);
    about("battery 2", source(app, b2).current, (9.0 - v) / 2.0, 1e-9);
    let nets = call(app, "power.nets", json!({}));
    assert_eq!(nets["count"], 1, "one net through two wires: {nets}");
    assert_eq!(nets["nets"][0]["sources"].as_array().unwrap().len(), 2);
    // An empty battery on a battery of its own: 9 V and 0 V, 1 Ω each.
    let (b3, s3) = battery(app, [0.3, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (b4, s4) = battery(app, [0.4, 0.1], 1, 9.0, 1.0, 100.0, 0.0);
    wire(app, s3, s4);
    step(app, 1);
    about("the full one gives", source(app, b3).current, 4.5, 1e-9);
    about("the empty one takes", source(app, b4).current, -4.5, 1e-9);
    about("4.5 V between them", source(app, b4).volts, 4.5, 1e-9);
    about("charged a tick", source(app, b4).charge, 4.5 * TICK, 1e-12);
    // Its EMF rises with its charge (below a tenth of its capacity: 0.85 × 9 V × q / 10 C =
    // 0.765 q), the full one's falls (9 - 0.015 q): dq/dt = (9 - 0.78 q) / 2. A tick at a time
    // (the charge moves by the current of the tick before): q_n = 9 / 0.78 × (1 - (1 - 0.39
    // dt)^n), 3.7865 C after 61 ticks.
    step(app, 60);
    let s = source(app, b4);
    let q = 9.0 / 0.78 * (1.0 - (1.0 - 0.39 * TICK).powi(61));
    about("charged in 61 ticks", s.charge, q, 1e-6);
    let q60 = 9.0 / 0.78 * (1.0 - (1.0 - 0.39 * TICK).powi(60));
    about("the current falls (read from the charge before the tick)", -s.current, (9.0 - 0.78 * q60) / 2.0, 1e-5);
    let nets = call(app, "power.nets", json!({}));
    assert_eq!(nets["count"], 2, "{nets}");
}

/// The motor of the DC tests: k 1.5 V·s/rad, 3374 Ω, rated 9 V, on a 9 V battery of 1 Ω: R =
/// 3375 Ω in all. No-load speed V / k = 6 rad/s; stall current 9 / 3375 = 2.667 mA, stall
/// torque k × I = 4 mN·m; under a load torque τ the speed is (9 - 3375 τ / 1.5) / 1.5 = 6 -
/// 1500 τ rad/s and the current τ / k.
fn dc_motor() -> serde_json::Value {
    json!({"k": 1.5, "resistance": 3374.0, "rated": 9.0})
}

/// A battery of its own (an entity with power.Source on node `node`): 9 V, 1 Ω, 100 C.
fn cell(app: &mut App, node: Entity) -> Entity {
    thing(app, "cell", json!({"power.Source": {"voltage": 9.0, "resistance": 1.0, "capacity": 100.0, "charge": 100.0, "node": node}}))
}

/// A brake on the part at `at` (layer 0, on an electric motor pin): a wheel on the layer in
/// front, held fixed, on a self-powered motor pin hosted on that part whose target (100 rad/s
/// the other way) it never reaches: it always gives its whole `torque` against the part. A
/// constant load torque, N·m.
fn brake(app: &mut App, at: [f32; 2], torque: f64) -> Entity {
    let c = spawn(app, "wheel", at, 1);
    let r = call(app, "build.axle", json!({"at": at, "part": c, "motor": true, "speed": 100.0, "max_torque": torque}));
    call(app, "entity.patch", json!({"entity": c, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    ent(&r["pin"])
}

/// The DC motor: unloaded it runs at V / k (and at half that on half the volts); braked with a
/// load torque τ it runs at 6 - 1500 τ rad/s drawing τ / k; held still it draws the stall
/// current. The torque (k × the current, and the brake's torque that holds it) falls linearly
/// from the stall torque to zero at the no-load speed, and the battery drains faster the
/// harder it works.
#[test]
fn an_electric_motor_runs_like_a_dc_motor() {
    let mut e = power_engine("dc", true);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    // No load: a drum alone, on 9 V and on 4.5 V.
    let (_, free_pin) = motor(app, "drum", [-0.4, 0.15], 0, dc_motor(), None);
    let free_cell = cell(app, free_pin);
    let (_, half_pin) = motor(app, "drum", [-0.4, 0.3], 0, dc_motor(), None);
    thing(app, "cell", json!({"power.Source": {"voltage": 4.5, "resistance": 1.0, "capacity": 100.0, "charge": 100.0, "node": half_pin}}));
    // Braked: 1, 2 and 3 mN·m.
    let torques = [0.001f64, 0.002, 0.003];
    let mut rigs = Vec::new();
    for (i, tau) in torques.iter().enumerate() {
        let at = [-0.2 + i as f32 * 0.2, 0.15];
        let (_, pin) = motor(app, "drum", at, 0, dc_motor(), None);
        brake(app, at, *tau);
        let c = cell(app, pin);
        rigs.push((pin, c, *tau));
    }
    // Stalled: a drum held fixed.
    let (stall_drum, stall_pin) = motor(app, "drum", [0.6, 0.15], 0, dc_motor(), None);
    call(app, "entity.patch", json!({"entity": stall_drum, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let stall_cell = cell(app, stall_pin);
    step(app, 30);
    // Means over 30 ticks of the speed and the current the solve read.
    let pins: Vec<Entity> = [free_pin].into_iter().chain(rigs.iter().map(|r| r.0)).chain([stall_pin, half_pin]).collect();
    let mut sums = vec![(0.0f64, 0.0f64); pins.len()];
    let cells = [free_cell, rigs[0].1, rigs[2].1, stall_cell];
    let charge0: Vec<f64> = cells.iter().map(|c| source(app, *c).charge).collect();
    for _ in 0..30 {
        step(app, 1);
        for (k, p) in pins.iter().enumerate() {
            let m = motor_of(app, *p);
            sums[k].0 += m.speed / 30.0;
            sums[k].1 += m.current / 30.0;
        }
    }
    let line = |w: f64| (9.0 - 1.5 * w) / 3375.0;
    let mut table = Vec::new();
    for (k, (w, i)) in sums.iter().enumerate().take(5) {
        let (want_w, what) = match k {
            0 => (6.0, "no load".to_string()),
            1..=3 => (6.0 - 1500.0 * rigs[k - 1].2, format!("braked {} N·m", rigs[k - 1].2)),
            _ => (0.0, "stalled".to_string()),
        };
        table.push(format!("{what}: {w:.4} rad/s (worked out {want_w:.4}), {i:.7} A, torque k·I {:.6} N·m", 1.5 * i));
        about(&format!("{what}: speed"), *w, want_w, 0.02 * 6.0);
        about(&format!("{what}: current on the line"), *i, line(*w), 0.02 * line(0.0));
        if (1..=3).contains(&k) {
            about(&format!("{what}: the motor's torque holds the brake's"), 1.5 * i, rigs[k - 1].2, 0.03 * rigs[k - 1].2);
        }
    }
    eprintln!("DC motor:\n  {}", table.join("\n  "));
    // 60 ticks of stall current took 2.7 mC: the EMF fell 0.015 V/C × 2.7 mC = 40 µV, 12 nA.
    about("stall current", sums[4].1, 9.0 / 3375.0, 3e-8);
    about("no-load current", sums[0].1, 0.0, 0.02 * line(0.0));
    about("half the volts, half the speed", sums[5].0, 3.0, 0.02 * 3.0);
    // Faster drain the harder it works: the charge lost in the 30 ticks.
    let lost: Vec<f64> = cells.iter().zip(&charge0).map(|(c, q0)| q0 - source(app, *c).charge).collect();
    assert!(lost[0] < lost[1] && lost[1] < lost[2] && lost[2] < lost[3], "drains faster under load: {lost:?}");
    about("stalled drain: I × 30 ticks", lost[3], 9.0 / 3375.0 * 30.0 * TICK, 1e-8);
    about("braked drain", lost[2], 0.002 * 30.0 * TICK, 0.03 * 0.002 * 30.0 * TICK);
}

/// A winch on an electric motor lifts a weight at the drum's speed × 9 mm. The workshop's drum
/// winds its rope without the rope pulling on the drum (an ideal winch, workshop.md): the
/// weight does not slow the motor, which runs at its no-load speed.
#[test]
fn an_electric_winch_lifts_at_its_speed() {
    let mut e = power_engine("winch", true);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let (_, pin) = motor(app, "drum", [0.0, 0.15], 0, dc_motor(), None);
    let weight = spawn(app, "weight", [0.1, 0.1], 1);
    call(app, "entity.patch", json!({"entity": weight, "component": "physics.MassProps", "pointer": "/mass", "value": 0.2}));
    call(app, "build.rope", json!({"from": [0.0, 0.15], "via": [[0.1, 0.2]], "to": [0.1, 0.106]}));
    cell(app, pin);
    step(app, 10);
    let y0 = pos(app, weight)[1];
    step(app, 30);
    let up = pos(app, weight)[1] - y0;
    about("lifted 6 rad/s × 9 mm × 0.5 s", up as f64, 6.0 * 0.009 * 0.5, 0.0015);
    about("at its no-load speed", motor_of(app, pin).speed, 6.0, 0.01);
}

/// A generator: an electric motor (k 1.5, 9 Ω, idle free) whose rotor is turned at 10 rad/s
/// (a kinematic body: a hand that cannot be slowed), no battery of its own, wired to a battery
/// half charged (EMF 9 × (0.85 + 0.15 × 0.4 / 0.9) = 8.25 V, 1 Ω). V = (8.25 / 1 + 15 / 9) /
/// (1 + 1 / 9) = 8.925 V: the generator gives (15 - 8.925) / 9 = 0.675 A, the battery takes
/// it (current -0.675 A) and gains 0.675 / 60 C a tick. Turned slower than V / k it would
/// draw; stopped, nothing flows into it (free, no drive) and the battery is left alone. Then a
/// rotor that spins down: with a lamp on the generator it slows (the lamp brakes it), with
/// nothing on it, it keeps its speed.
#[test]
fn a_generator_turned_by_hand_charges_a_battery_through_a_wire() {
    let mut e = power_engine("generator", false);
    let app = &mut e.app;
    let (gen_block, gs) = device(app, [0.0, 0.1], 1, None);
    let (rotor, pin) =
        motor(app, "gear_20", [0.0, 0.2], 0, json!({"k": 1.5, "resistance": 9.0, "rated": 9.0, "idle": "free"}), Some(gen_block));
    let (b, bs) = battery(app, [0.15, 0.1], 1, 9.0, 1.0, 100.0, 50.0);
    wire(app, gs, bs);
    call(
        app,
        "entity.patch",
        json!({"entity": rotor, "component": "physics.RigidBody", "pointer": "/kind", "value": "kinematic_velocity"}),
    );
    call(app, "physics.set_velocity", json!({"entity": rotor, "linvel": [0.0, 0.0], "angvel": 10.0}));
    step(app, 2);
    let e0 = 9.0 * (0.85 + 0.15 * 0.4 / 0.9);
    let v = (e0 + 15.0 / 9.0) / (1.0 + 1.0 / 9.0);
    let m = motor_of(app, pin);
    about("speed", m.speed, 10.0, 1e-4);
    about("bus volts", m.volts, v, 1e-3);
    about("generator current (drawn: negative)", m.current, (v - 15.0) / 9.0, 1e-3);
    about("battery charging", source(app, b).current, (e0 - v) / 1.0, 1e-3);
    let q0 = source(app, b).charge;
    step(app, 60);
    let gained = source(app, b).charge - q0;
    about("charge gained in a second", gained, 0.675, 0.675 * 0.01);
    // Turned at 4 rad/s (6 V of back-EMF, under the battery's 8.26): it is a motor again.
    call(app, "physics.set_velocity", json!({"entity": rotor, "linvel": [0.0, 0.0], "angvel": 4.0}));
    step(app, 2);
    assert!(motor_of(app, pin).current > 0.0, "it draws: {:?}", motor_of(app, pin));
    // Stopped, throttle 0: free, nothing flows.
    call(app, "build.motor", json!({"anchor": pin, "throttle": 0.0}));
    step(app, 2);
    let m = motor_of(app, pin);
    assert_eq!((m.current, source(app, b).current), (0.0, 0.0), "{m:?}");

    // Spinning down: a dynamic rotor at 10 rad/s on a small generator (k 0.1, 700 Ω) with a
    // lamp of 700 Ω (no battery): the electric torque k² / (700 + 700) × ω brakes it, ω falls
    // as exp(-t k² / (I × 1400)); without the lamp it spins on.
    let mut speeds = Vec::new();
    for with_lamp in [true, false] {
        let x = if with_lamp { 0.4 } else { 0.7 };
        let (blk, s) = device(app, [x, 0.1], 1, None);
        let (r, p) = motor(app, "gear_20", [x, 0.2], 0, json!({"k": 0.1, "resistance": 700.0, "rated": 1.0, "idle": "free"}), Some(blk));
        if with_lamp {
            let (_, ls) = lamp(app, [x + 0.15, 0.1], 1, 700.0, 1.0);
            wire(app, s, ls);
        }
        speeds.push((r, p));
    }
    step(app, 1);
    for (r, _) in &speeds {
        call(app, "physics.set_velocity", json!({"entity": r, "linvel": [0.0, 0.0], "angvel": 10.0}));
    }
    step(app, 20);
    let (lit, dark) = (spin(app, speeds[0].0), spin(app, speeds[1].0));
    eprintln!("spin down after 20 ticks: with a lamp {lit:.3} rad/s, without {dark:.3} rad/s");
    assert!((dark - 10.0).abs() < 0.05, "nothing on it: it spins on ({dark})");
    // The time constant I (R + R_L) / k²: the rotor's inertia from physics.
    let inertia = call(app, "physics.body", json!({"entity": speeds[0].0}))["inertia"].as_f64().unwrap();
    let tau = inertia * 1400.0 / 0.01;
    let want = 10.0 * (-20.0 * TICK / tau).exp();
    eprintln!("inertia {inertia:e} kg·m², time constant {tau:.4} s: worked out {want:.3} rad/s");
    assert!(lit < 9.0, "the lamp brakes it: {lit}");
    about("spun down as worked out", lit, want, 0.02 * want);
    let lamp_on = motor_of(app, speeds[0].1);
    assert!(lamp_on.current < 0.0, "generating: {lamp_on:?}");
    // Alone, turned at 10 rad/s, it has its back-EMF across it (0.1 × 10 = 1 V, its rated
    // volts) but nothing else on its net gives it any: it is not powered.
    let alone = motor_of(app, speeds[1].1);
    about("its back-EMF across it", alone.volts, 0.1 * dark, 1e-4);
    assert!(!alone.on, "a motor is not powered by its own back-EMF: {alone:?}");
    assert!(!lamp_on.on, "nor by a lamp: {lamp_on:?}");
}

/// A switch between a battery's node and a lamp's: open, dark; closed (power.set), lit and
/// `switched` with the click; a hand's `use` flips it (a rocker: no watch sets it).
#[test]
fn a_switch_opens_and_closes_a_circuit() {
    let mut e = power_engine("switch", false);
    let app = &mut e.app;
    let heard = ears(app, &["switched", "power_on", "power_off"]);
    let (b, _) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, _) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let sw = spawn(app, "block", [0.05, 0.2], 1);
    call(app, "entity.patch", json!({"entity": sw, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    put(app, sw, json!({"power.Switch": {"a": b, "b": l}}));
    step(app, 5);
    assert_eq!(load_of(app, l).volts, 0.0, "open: dark");
    assert_eq!(switch_of(app, sw).seen, Some(false), "seen as it was, without a signal");
    assert!(said(&heard, "switched").is_empty());
    let r = call(app, "power.set", json!({"switch": sw, "closed": true}));
    assert_eq!((r["closed"].clone(), r["was"].clone()), (json!(true), json!(false)), "{r}");
    step(app, 1);
    about("closed: lit", load_of(app, l).volts, 8.9, 1e-9);
    about("the switch carries the lamp's current", switch_of(app, sw).current, 0.1, 1e-9);
    let s = said(&heard, "switched");
    assert_eq!(s.iter().map(|x| (x.1, x.2.clone())).collect::<Vec<_>>(), vec![(sw, json!({"closed": true}))]);
    assert_eq!(bursts(app, "switch").len(), 1, "a click");
    // A hand's use at the switch flips it.
    hand_at(app, [0.05, 0.2], 1);
    let note = use_hand(app);
    assert!(!switch_of(app, sw).closed, "use opened it: {note}");
    assert!(note.contains("switch"), "{note}");
    assert_eq!(load_of(app, l).volts, 0.0);
    step(app, 4);
    assert_eq!(said(&heard, "power_off").len(), 1);
    assert_eq!(said(&heard, "switched").len(), 2);
    // Refusals.
    refused(app, "power.set", json!({"switch": b, "closed": true}), gv_core::codes::BAD_STATE);
}

/// A button: a cap on a sprung slide with a watch on the slide's position that sets the
/// slide's power.Switch and says pressed / released. Pressed it says pressed, wired or not;
/// wired, the lamp lights while it is held down. A hand's `use` leaves a watched switch alone.
#[test]
fn a_button_says_pressed_wired_or_not_and_closes_its_circuit() {
    let mut e = power_engine("button", false);
    let app = &mut e.app;
    let heard = ears(app, &["pressed", "released", "switched", "power_on"]);
    let mut buttons = Vec::new();
    for x in [0.0f32, 0.3] {
        let post = post_at(app, [x, 0.2]);
        let cap = spawn(app, "block", [x, 0.2225], 1);
        let slide = make(
            app,
            json!({"kind": "slide", "a": cap, "b": post, "at": [x, 0.2225], "axis": [0.0, 1.0], "travel": [-0.004, 0.0], "spring": {"stiffness": 5.0, "damping": 0.3}}),
        );
        buttons.push((cap, slide));
    }
    // The first is wired: its switch joins a battery and a lamp; the second joins two nodes
    // nothing stands on.
    let (b, _) = battery(app, [0.0, 0.0], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, _) = lamp(app, [0.1, 0.0], 1, 89.0, 9.0);
    let loose = [thing(app, "node", json!({})), thing(app, "node", json!({}))];
    for (k, (_, slide)) in buttons.iter().enumerate() {
        let (a, bb) = if k == 0 { (b, l) } else { (loose[0], loose[1]) };
        put(
            app,
            *slide,
            json!({
                "power.Switch": {"a": a, "b": bb},
                "sense.Watch": {"source": {"joint": "position"}, "op": "<", "value": -0.002, "hold": 2, "signal": ["pressed", "released"], "sets": {"component": "power.Switch", "pointer": "/closed"}}
            }),
        );
    }
    step(app, 10);
    assert!(said(&heard, "pressed").is_empty());
    // A hand's use at the cap: the switch is watched, not flipped.
    hand_at(app, [0.0, 0.2225], 1);
    let note = use_hand(app);
    assert!(!switch_of(app, buttons[0].1).closed, "a watched switch is the watch's: {note}");
    // Pressed: both say pressed, the wired one lights its lamp.
    for _ in 0..15 {
        for (cap, _) in &buttons {
            call(app, "physics.set_velocity", json!({"entity": cap, "linvel": [0.0, -0.3], "angvel": 0.0}));
        }
        step(app, 1);
    }
    let pressed = said(&heard, "pressed");
    assert_eq!(pressed.len(), 2, "both buttons, wired or not: {pressed:?}");
    assert!(switch_of(app, buttons[0].1).closed && switch_of(app, buttons[1].1).closed);
    about("lit", load_of(app, l).volts, 8.9, 1e-3);
    assert_eq!(said(&heard, "power_on").len(), 1);
    // Let go: released, dark.
    step(app, 60);
    assert_eq!(said(&heard, "released").len(), 2);
    assert!(!switch_of(app, buttons[0].1).closed);
    assert_eq!(load_of(app, l).volts, 0.0);
}

/// A fuse: a switch whose watch reads its own current and keeps it closed while it is 0.15 A or
/// less (op <=, hold 2). One lamp (0.1 A): it holds. A second lamp on the same node (0.2 A at
/// 8.9 V... (9 / (1 + 2/89)) = 8.802 V, 0.1978 A): it blows after 2 ticks (blown), the lamps go
/// dark. With no current it closes again after 2 ticks (a polyfuse: it pulses while the fault
/// lasts; a latching fuse is left for later).
#[test]
fn a_fuse_opens_on_too_much_current() {
    let mut e = power_engine("fuse", false);
    let app = &mut e.app;
    let heard = ears(app, &["blown", "mended", "switched"]);
    let (b, _) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, _) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let fuse = thing(
        app,
        "fuse",
        json!({
            "power.Switch": {"a": b, "b": l, "closed": true},
            "sense.Watch": {"source": {"component": "power.Switch", "pointer": "/current"}, "op": "<=", "value": 0.15, "hold": 2, "on": true, "signal": ["mended", "blown"], "sets": {"component": "power.Switch", "pointer": "/closed"}}
        }),
    );
    step(app, 10);
    about("one lamp through the fuse", switch_of(app, fuse).current, 0.1, 1e-5);
    assert!(said(&heard, "blown").is_empty());
    let l2 = thing(app, "lamp2", json!({"power.Load": {"resistance": 89.0, "rated": 9.0, "node": l}}));
    step(app, 1);
    let v = 9.0 / (1.0 + 2.0 / 89.0);
    about("two lamps through the fuse", switch_of(app, fuse).current, 2.0 * v / 89.0, 1e-5);
    // The watch reads it in the next tick (it runs before the solve), flips after 2.
    let mut t = 0;
    while switch_of(app, fuse).closed {
        step(app, 1);
        t += 1;
        assert!(t <= 5, "blows");
    }
    eprintln!("the fuse blew {t} ticks after the overload");
    assert_eq!(said(&heard, "blown").len(), 1);
    step(app, 1);
    assert_eq!(load_of(app, l).volts, 0.0, "dark");
    assert_eq!(load_of(app, l2).volts, 0.0);
    assert_eq!(switch_of(app, fuse).current, 0.0);
}

/// A winch on an electric motor wired to a battery lifts a weight; its wire pulled out, the
/// motor holds the weight where it is (idle hold: a parked lock), draws nothing, and is off
/// after 3 ticks. Plugged in again it lifts on.
#[test]
fn a_wire_pulled_out_stops_the_motor_and_it_holds_its_load() {
    let mut e = power_engine("pulled", true);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let heard = ears(app, &["power_on", "power_off"]);
    let (housing, hs) = device(app, [-0.1, 0.05], 1, None);
    let (drum, pin) = motor(app, "drum", [0.0, 0.15], 0, dc_motor(), Some(housing));
    let weight = spawn(app, "weight", [0.1, 0.1], 1);
    call(app, "entity.patch", json!({"entity": weight, "component": "physics.MassProps", "pointer": "/mass", "value": 0.2}));
    call(app, "build.rope", json!({"from": [0.0, 0.15], "via": [[0.1, 0.2]], "to": [0.1, 0.106]}));
    let (_, bs) = battery(app, [-0.25, 0.05], 1, 9.0, 1.0, 100.0, 100.0);
    step(app, 30);
    let y0 = pos(app, weight)[1];
    assert!((y0 - 0.1).abs() < 0.003, "unpowered, the motor held it: {y0}");
    let (_, [pa, _]) = wire(app, bs, hs);
    step(app, 40);
    let y1 = pos(app, weight)[1];
    assert!(y1 > y0 + 0.01, "powered, it lifts: {y0} -> {y1}");
    assert_eq!(said(&heard, "power_on").len(), 1);
    call(app, "dock.unplug", json!({"plug": pa}));
    step(app, 2);
    let m = motor_of(app, pin);
    assert_eq!(m.current, 0.0, "{m:?}");
    let y2 = pos(app, weight)[1];
    step(app, 60);
    let y3 = pos(app, weight)[1];
    assert!((y3 - y2).abs() < 0.001, "held where it was: {y2} -> {y3}");
    assert_eq!(said(&heard, "power_off").len(), 1);
    let info = call(app, "build.motors", json!({}));
    let row = info["motors"].as_array().unwrap().iter().find(|r| r["pin"] == json!(pin)).cloned().unwrap();
    assert_eq!(row["power"]["running"], json!(false), "{row}");
    assert_eq!(row["motor"]["on"], json!(true), "held: {row}");
    let _ = drum;
    // Plugged again (dock.plug): it lifts on.
    call(app, "dock.plug", json!({"plug": pa, "socket": bs}));
    step(app, 40);
    assert!(pos(app, weight)[1] > y3 + 0.01, "lifts again: {:?}", pos(app, weight));
}

/// `build.motor` sets an electric motor's throttle and refuses a self-powered motor's fields
/// on it (and a throttle on a self-powered one); a hand's `use` cycles the throttle (forward →
/// reversed → stopped → forward); `build.axle` does not change its drive. Half throttle runs it
/// at half the no-load speed; reversed, the other way.
#[test]
fn the_throttle_is_set_by_build_motor_and_a_hands_use() {
    let mut e = power_engine("throttle", false);
    let app = &mut e.app;
    let (drum, pin) = motor(app, "drum", [0.0, 0.15], 0, dc_motor(), None);
    cell(app, pin);
    step(app, 30);
    about("full", motor_of(app, pin).speed, 6.0, 0.06);
    let r = call(app, "build.motor", json!({"anchor": drum, "throttle": 0.5}));
    assert_eq!(r["power"]["throttle"], json!(0.5), "the part stands for its pin: {r}");
    step(app, 30);
    about("half", motor_of(app, pin).speed, 3.0, 0.06);
    refused(app, "build.motor", json!({"anchor": pin, "speed": 2.0}), gv_core::codes::BAD_STATE);
    refused(app, "build.motor", json!({"anchor": pin, "on": false}), gv_core::codes::BAD_STATE);
    refused(app, "build.motor", json!({"anchor": pin, "throttle": 2.0}), gv_core::codes::INVALID_PARAMS);
    refused(app, "build.axle", json!({"at": [0.0, 0.15], "part": drum, "motor": false}), gv_core::codes::BAD_STATE);
    // A self-powered motor takes no throttle.
    let d2 = spawn(app, "drum", [0.2, 0.15], 0);
    let p2 = ent(&call(app, "build.axle", json!({"at": [0.2, 0.15], "part": d2, "motor": true, "speed": 1.0}))["pin"]);
    refused(app, "build.motor", json!({"anchor": p2, "throttle": 0.5}), gv_core::codes::BAD_STATE);
    // A hand's use: 0.5 → -0.5 → 0 → 1.
    hand_at(app, [0.0, 0.15], 0);
    let mut seen = Vec::new();
    for _ in 0..3 {
        let note = use_hand(app);
        assert!(note.contains("throttle"), "{note}");
        step(app, 30);
        let m = motor_of(app, pin);
        seen.push((m.throttle, m.speed));
    }
    eprintln!("use: {seen:?}");
    assert_eq!(seen.iter().map(|x| x.0).collect::<Vec<_>>(), vec![-0.5, 0.0, 1.0]);
    about("reversed", seen[0].1, -3.0, 0.06);
    about("stopped: held", seen[1].1, 0.0, 1e-6);
    about("forward", seen[2].1, 6.0, 0.06);
    let _ = FRAC_PI_2;
}

/// An electric motor hums by data: an `effect.Stream` of `motor_hum` on its pin, driven by its
/// `power.Motor` `/speed` (scale 1/6: full at its no-load 6 rad/s). The drive reads the speed
/// the solve wrote: 1 running, 0.5 at half throttle, 0 off (held).
#[test]
fn an_electric_motor_hums_by_its_speed() {
    let mut e = power_engine("hum", false);
    let app = &mut e.app;
    let (_, pin) = motor(app, "drum", [0.0, 0.15], 0, dc_motor(), None);
    cell(app, pin);
    put(
        app,
        pin,
        json!({"effect.Stream": {"effect": "motor_hum", "on": true, "drive": {"component": "power.Motor", "pointer": "/speed", "scale": 1.0 / 6.0, "pitch": [0.6, 1.4], "volume": [0.0, 1.0]}}}),
    );
    let level = |app: &mut App| {
        let r = call(app, "effect.streams", json!({}));
        let row = r["streams"].as_array().unwrap().iter().find(|s| s["entity"] == json!(pin)).cloned().unwrap_or_else(|| panic!("{r}"));
        assert!(row["drive"]["fault"].is_null(), "{row}");
        row["drive"]["level"].as_f64().unwrap()
    };
    step(app, 30);
    about("running", level(app), 1.0, 0.01);
    call(app, "build.motor", json!({"anchor": pin, "throttle": 0.5}));
    step(app, 30);
    about("half throttle", level(app), 0.5, 0.01);
    call(app, "build.motor", json!({"anchor": pin, "throttle": 0.0}));
    step(app, 5);
    about("off, held", level(app), 0.0, 1e-6);
}

/// Hostile power data: what is out of range is refused with the rule and changes nothing; a
/// motor on what is no pin and a port on what is no socket are removed by the next tick;
/// devices and switches on nodes that are gone, a wire whose plugs are gone, solve without a
/// panic and with finite numbers.
#[test]
fn hostile_power_data_is_refused_or_repaired_without_a_panic() {
    let mut e = power_engine("hostile", false);
    let app = &mut e.app;
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let (w, [pa, _]) = wire(app, bs, ls);
    step(app, 2);
    let set =
        |app: &mut App, ent: Entity, c: &str, v: serde_json::Value| app.call("entity.set", json!({"entity": ent, "components": {c: v}}));
    for (c, bad) in [
        ("power.Source", json!({"voltage": -1.0, "resistance": 1.0, "capacity": 1.0, "charge": 1.0, "node": b})),
        ("power.Source", json!({"voltage": 9.0, "resistance": 0.0, "capacity": 1.0, "charge": 1.0, "node": b})),
        ("power.Source", json!({"voltage": 9.0, "resistance": 1.0, "capacity": 0.0, "charge": 0.0, "node": b})),
        ("power.Source", json!({"voltage": 9.0, "resistance": 1.0, "capacity": 1.0, "charge": 2.0, "node": b})),
        ("power.Source", json!({"voltage": 1e4, "resistance": 1.0, "capacity": 1.0, "charge": 1.0, "node": b})),
        ("power.Source", json!({"voltage": 9.0, "resistance": 1.0, "capacity": 1.0, "charge": 1.0, "node": b, "colour": 1})),
        ("power.Load", json!({"resistance": 89.0, "rated": 0.0, "node": l})),
        ("power.Load", json!({"resistance": -89.0, "rated": 9.0, "node": l})),
        ("power.Motor", json!({"k": 0.0, "resistance": 1.0, "rated": 9.0, "node": l})),
        ("power.Motor", json!({"k": 1.0, "resistance": 1.0, "rated": 9.0, "throttle": 2.0, "node": l})),
        ("power.Motor", json!({"k": 1.0, "resistance": 1.0, "rated": 9.0, "idle": "coast", "node": l})),
        ("power.Switch", json!({"a": b, "b": b})),
        ("power.Switch", json!({"a": b, "b": l, "current": -1.0})),
        ("power.Wire", json!({"a": pa, "b": pa})),
        ("power.Port", json!({})),
    ] {
        let before = app.state_hash_hex();
        let r = set(app, l, c, bad.clone());
        assert!(r.is_err(), "{c} {bad}: {r:?}");
        assert_eq!(app.state_hash_hex(), before, "{c} {bad}: refused, nothing changed");
    }
    let err =
        set(app, b, "power.Source", json!({"voltage": 9.0, "resistance": 1.0, "capacity": 100.0, "charge": 120.0, "node": b})).unwrap_err();
    assert!(err.message.contains("charge 120 must be within 0..=capacity (100) C"), "{err}");
    // What the tick repairs: a motor on a block, a port on a block.
    let block = spawn(app, "block", [0.3, 0.1], 1);
    put(app, block, json!({"power.Motor": {"k": 1.0, "resistance": 1.0, "rated": 9.0, "node": b}, "power.Port": {"node": b}}));
    // Nodes and plugs that are gone.
    let gone = spawn(app, "block", [-0.3, 0.1], 1);
    call(app, "build.delete", json!({"entity": gone}));
    thing(app, "lamp", json!({"power.Load": {"resistance": 1.0, "rated": 1.0, "node": gone}}));
    thing(app, "switch", json!({"power.Switch": {"a": gone, "b": b, "closed": true}}));
    thing(app, "wire", json!({"power.Wire": {"a": gone, "b": pa}}));
    // A source of 1 mΩ floored, a battery of 1e9 Ω, one empty.
    thing(app, "short", json!({"power.Source": {"voltage": 1000.0, "resistance": 1e-9, "capacity": 1e9, "charge": 1e9, "node": l}}));
    thing(app, "far", json!({"power.Source": {"voltage": 1000.0, "resistance": 1e9, "capacity": 1e-9, "charge": 0.0, "node": l}}));
    step(app, 1);
    assert!(!app.world.has::<gravivarg::power::Motor>(block) && !app.world.has::<gravivarg::power::Port>(block), "removed");
    assert!(alive(app, block));
    step(app, 30);
    assert_eq!(app.last_panic, None);
    all_finite(app);
    let warned = call(app, "log.tail", json!({"limit": 200, "target": "power"})).to_string();
    assert!(warned.contains("which is no pin") && warned.contains("which is no socket"), "{warned}");
    let _ = w;
}

/// Every power method given every kind of entity (and none) answers or refuses: never a panic,
/// nothing non-finite stored.
#[test]
fn power_methods_given_any_entity_never_panic() {
    let mut e = power_engine("any", false);
    let app = &mut e.app;
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let (w, [pa, _]) = wire(app, bs, ls);
    let sw = thing(app, "switch", json!({"power.Switch": {"a": b, "b": l}}));
    let (_, fs) = battery(app, [0.3, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let free = plug_at(app, [0.3, 0.2], 1, 0.0);
    let (drum, pin) = motor(app, "drum", [0.5, 0.15], 0, dc_motor(), None);
    let gone = spawn(app, "block", [-0.3, 0.1], 1);
    call(app, "build.delete", json!({"entity": gone}));
    step(app, 3);
    let who = [b, bs, l, w, pa, sw, fs, free, drum, pin, gone, Entity::from_bits(u64::MAX >> 1)];
    for x in who {
        for y in who {
            for (m, q) in [
                ("power.info", json!({"entity": x})),
                ("power.set", json!({"switch": x, "closed": true})),
                ("power.wire", json!({"a": x, "b": y, "kind": "plug"})),
                ("power.wire", json!({"a": fs, "b": x, "plugs": [free, y]})),
                ("build.motor", json!({"anchor": x, "throttle": -0.5})),
            ] {
                let image = app.snapshot().unwrap();
                let _ = app.call(m, q);
                assert_eq!(app.last_panic, None);
                step(app, 1);
                assert_eq!(app.last_panic, None, "{m} {x} {y}");
                app.restore(&image).unwrap();
            }
        }
    }
    call(app, "power.nets", json!({"limit": 1}));
    all_finite(app);
}
