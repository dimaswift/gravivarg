//! The numbers of a circuit (docs/systems/power.md, "The solve"): nets of one, two and ten
//! devices as Millman says, extreme nets finite with every charge within its capacity, and
//! energy not created (a generator spun and let go, a motor flicked past its speed: the power
//! is booked with the speed the step ended at). Natively and as wasm under node (`cargo wtest
//! -p gravivarg --test power_numbers`).
use gv_core::{App, Entity, Value, json};

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

// ------------------------------------------------------------------------------------ numerics

/// A net of one device (a battery alone), of two (a battery and a lamp) and of ten (three
/// batteries, one of them below its knee, and seven lamps on three nodes joined by two closed
/// switches) solve as Millman says: V = Σ(E/R) / Σ(1/R); each source gives (E - V) / R, each
/// lamp takes V / R, a switch carries what the lamps beyond it take, and a tick takes i × dt
/// from each charge.
#[test]
fn nets_of_one_two_and_ten_devices_solve_as_millman_says() {
    let mut e = power_engine("pn_millman", false);
    let app = &mut e.app;
    let src = |app: &mut App, name: &str, v: f64, r: f64, cap: f64, q: f64, node: Entity| {
        thing(app, name, json!({"power.Source": {"voltage": v, "resistance": r, "capacity": cap, "charge": q, "node": node}}))
    };
    let lmp =
        |app: &mut App, r: f64, node: Entity| thing(app, "lamp", json!({"power.Load": {"resistance": r, "rated": 9.0, "node": node}}));
    // One.
    let n1 = thing(app, "n1", json!({}));
    let b1 = src(app, "b1", 9.0, 2.0, 100.0, 100.0, n1);
    // Two.
    let n2 = thing(app, "n2", json!({}));
    let b2 = src(app, "b2", 6.0, 0.5, 50.0, 50.0, n2);
    let l2 = lmp(app, 30.0, n2);
    // Ten.
    let (m0, m1, m2) = (thing(app, "m0", json!({})), thing(app, "m1", json!({})), thing(app, "m2", json!({})));
    let sources = [(9.0, 1.0, 100.0, 100.0), (9.0, 2.0, 100.0, 60.0), (4.5, 0.5, 10.0, 0.5)];
    let bs: Vec<Entity> = sources.iter().map(|s| src(app, "b", s.0, s.1, s.2, s.3, m0)).collect();
    let loads = [(10.0, m0), (22.0, m1), (47.0, m1), (100.0, m1), (220.0, m2), (470.0, m2), (1000.0, m2)];
    let ls: Vec<Entity> = loads.iter().map(|l| lmp(app, l.0, l.1)).collect();
    let s01 = thing(app, "s01", json!({"power.Switch": {"a": m0, "b": m1, "closed": true}}));
    let s12 = thing(app, "s12", json!({"power.Switch": {"a": m1, "b": m2, "closed": true}}));
    step(app, 1);
    let dt = (1.0f32 / 60.0) as f64; // the tick as the engine has it (f32)
    let emf = |v: f64, q: f64, cap: f64| {
        let s = q / cap;
        if s >= 0.1 { v * (0.85 + 0.15 * (s - 0.1) / 0.9) } else { v * 0.85 * s / 0.1 }
    };
    let rel = |what: &str, got: f64, want: f64| {
        assert!((got - want).abs() <= 1e-12 * want.abs().max(1.0), "{what}: {got}, worked out {want}");
    };
    // One: no current, the EMF.
    let s = source(app, b1);
    rel("one: volts", s.volts, 9.0);
    rel("one: current", s.current, 0.0);
    rel("one: charge", s.charge, 100.0);
    // Two.
    let v2 = (6.0 / 0.5) / (1.0 / 0.5 + 1.0 / 30.0);
    rel("two: volts", source(app, b2).volts, v2);
    rel("two: battery current", source(app, b2).current, (6.0 - v2) / 0.5);
    rel("two: lamp current", load_of(app, l2).current, v2 / 30.0);
    rel("two: charge", source(app, b2).charge, 50.0 - (6.0 - v2) / 0.5 * dt);
    // Ten.
    let es: Vec<f64> = sources.iter().map(|s| emf(s.0, s.3, s.2)).collect();
    let num: f64 = es.iter().zip(&sources).map(|(e, s)| e / s.1).sum();
    let den: f64 = sources.iter().map(|s| 1.0 / s.1).sum::<f64>() + loads.iter().map(|l| 1.0 / l.0).sum::<f64>();
    let v = num / den;
    eprintln!("TEN: emfs {es:?}, V {v}");
    let mut given = 0.0;
    for (k, b) in bs.iter().enumerate() {
        let s = source(app, *b);
        let i = (es[k] - v) / sources[k].1;
        rel(&format!("ten: source {k} volts"), s.volts, v);
        rel(&format!("ten: source {k} current"), s.current, i);
        rel(&format!("ten: source {k} charge"), s.charge, (sources[k].3 - i * dt).clamp(0.0, sources[k].2));
        given += s.current;
    }
    let mut taken = 0.0;
    for (k, l) in ls.iter().enumerate() {
        let x = load_of(app, *l);
        rel(&format!("ten: lamp {k} volts"), x.volts, v);
        rel(&format!("ten: lamp {k} current"), x.current, v / loads[k].0);
        taken += x.current;
    }
    rel("ten: what the sources give is what the lamps take", given, taken);
    let beyond = |from: usize| loads[from..].iter().map(|l| v / l.0).sum::<f64>();
    rel("ten: the switch to m1 carries the lamps of m1 and m2", switch_of(app, s01).current, beyond(1));
    rel("ten: the switch to m2 carries the lamps of m2", switch_of(app, s12).current, beyond(4));
}

/// Extremes: resistances of 1e-9 Ω (taken as 1 mΩ) and 1e9 Ω, a source of 0 V, a battery at 0
/// charge, a net with no conductance (nodes joined by a switch, nothing on them), two switches
/// that close a net onto itself, and one net of 1 000 devices: the volts as worked out, nothing
/// non-finite stored, and over 600 ticks no charge below 0 or above its capacity.
#[test]
fn extreme_nets_stay_finite_and_charges_stay_within_their_capacity() {
    let mut e = power_engine("pn_extremes", false);
    let app = &mut e.app;
    let src = |app: &mut App, v: f64, r: f64, cap: f64, q: f64, node: Entity| {
        thing(app, "src", json!({"power.Source": {"voltage": v, "resistance": r, "capacity": cap, "charge": q, "node": node}}))
    };
    let lmp =
        |app: &mut App, r: f64, node: Entity| thing(app, "lamp", json!({"power.Load": {"resistance": r, "rated": 9.0, "node": node}}));
    let n = |app: &mut App| thing(app, "node", json!({}));
    // A short: 1000 V behind 1e-9 Ω (1 mΩ) into 1e-9 Ω (1 mΩ): 500 V, 5e5 A.
    let a = n(app);
    let short = src(app, 1000.0, 1e-9, 1e9, 1e9, a);
    let short_l = lmp(app, 1e-9, a);
    // A lamp of 1e9 Ω on 9 V behind 1 Ω.
    let b = n(app);
    let far_b = src(app, 9.0, 1.0, 10.0, 10.0, b);
    let far_l = lmp(app, 1e9, b);
    // A source of 0 V on a lamp.
    let c = n(app);
    let zero = src(app, 0.0, 1.0, 10.0, 10.0, c);
    let zero_l = lmp(app, 10.0, c);
    // An empty battery on a lamp, and an empty battery on a full one.
    let d = n(app);
    let empty = src(app, 9.0, 1.0, 10.0, 0.0, d);
    let empty_l = lmp(app, 10.0, d);
    let f2 = n(app);
    let empty2 = src(app, 9.0, 1.0, 0.01, 0.0, f2);
    let full2 = src(app, 9.0, 1.0, 1.0, 1.0, f2);
    // No conductance.
    let (g1, g2) = (n(app), n(app));
    thing(app, "sw", json!({"power.Switch": {"a": g1, "b": g2, "closed": true}}));
    // A loop: two closed switches between two nodes of a battery and a lamp.
    let (h1, h2) = (n(app), n(app));
    let loop_b = src(app, 9.0, 1.0, 100.0, 100.0, h1);
    let loop_l = lmp(app, 89.0, h2);
    let sw1 = thing(app, "sw", json!({"power.Switch": {"a": h1, "b": h2, "closed": true}}));
    let sw2 = thing(app, "sw", json!({"power.Switch": {"a": h2, "b": h1, "closed": true}}));
    // One net of 1000: a battery and 999 lamps of 8900 Ω.
    let k = n(app);
    let big = src(app, 9.0, 1.0, 100.0, 100.0, k);
    let mut big_l = Vec::new();
    for _ in 0..999 {
        big_l.push(lmp(app, 8900.0, k));
    }
    step(app, 1);
    let near_ = |what: &str, got: f64, want: f64, tol: f64| {
        assert!((got - want).abs() <= tol * want.abs().max(1e-30), "{what}: {got}, worked out {want}")
    };
    near_("short: volts", source(app, short).volts, 500.0, 1e-12);
    near_("short: current", load_of(app, short_l).current, 5e5, 1e-12);
    let vfar = 9.0 / (1.0 + 1e-9);
    near_("1e9 Ω lamp: volts", load_of(app, far_l).volts, vfar, 1e-12);
    near_("1e9 Ω lamp: current", load_of(app, far_l).current, vfar / 1e9, 1e-9);
    assert_eq!((load_of(app, zero_l).volts, source(app, zero).current), (0.0, 0.0), "0 V");
    assert_eq!((load_of(app, empty_l).volts, source(app, empty).current), (0.0, 0.0), "empty");
    near_("an empty battery on a full one: volts", source(app, empty2).volts, 4.5, 1e-12);
    near_("an empty battery on a full one: it charges", source(app, empty2).current, -4.5, 1e-12);
    let vloop = 9.0 / (1.0 + 1.0 / 89.0);
    near_("a loop: volts", load_of(app, loop_l).volts, vloop, 1e-12);
    eprintln!("LOOP: switch currents {} and {}", switch_of(app, sw1).current, switch_of(app, sw2).current);
    let vbig = 9.0 / (1.0 + 999.0 / 8900.0);
    near_("1000: volts", source(app, big).volts, vbig, 1e-12);
    near_("1000: battery current", source(app, big).current, 9.0 - vbig, 1e-9);
    near_("1000: a lamp", load_of(app, big_l[998]).current, vbig / 8900.0, 1e-12);
    let nets = call(app, "power.nets", json!({"limit": 2048}));
    let dead = nets["nets"].as_array().unwrap().iter().find(|x| ents(&x["nodes"]).contains(&g1)).cloned().unwrap();
    assert_eq!((dead["live"].clone(), dead["volts"].clone()), (json!(false), json!(0.0)), "{dead}");
    all_finite(app);
    let watched = [short, far_b, zero, empty, empty2, full2, loop_b, big];
    for t in 0..600 {
        step(app, 1);
        for s in watched {
            let x = source(app, s);
            assert!(x.charge >= 0.0 && x.charge <= x.capacity && x.charge.is_finite(), "tick {t}: {s} {x:?}");
        }
    }
    assert_eq!(app.last_panic, None);
    all_finite(app);
}

/// The kinetic energy a rotor gives up, ½ I (ω0² - ω1²), J, against what its generator puts
/// into its net.
fn kinetic(inertia: f64, w: f64) -> f64 {
    0.5 * inertia * w * w
}

/// Energy is not created. The electric motor of the devices (k 1.5 V·s/rad, 66.5 Ω, a hold
/// motor: on a net without a source it is a generator braked by what it powers) with a wheel on
/// its pin (rubber, 20 mm, 30 g), wired to a lamp of 90 Ω (the lamp kind): the wheel is set
/// spinning at 10 rad/s and left alone. What the lamp and the winding take, Σ (V·I_lamp +
/// I²·R) dt, can be no more than the kinetic energy the wheel gives up. (Stage 6 review: booked
/// with the speed the step started at, they took 80 times what the wheel had: its drive stops
/// it within the first step, and that step was booked at 10 rad/s.)
#[test]
fn a_generator_spun_and_let_go_gives_its_lamp_no_more_than_its_wheel_loses() {
    let mut e = power_engine("pn_energy_lamp", false);
    let app = &mut e.app;
    let (blk, s) = device(app, [0.0, 0.1], 1, None);
    let (wheel, pin) = motor(app, "wheel", [0.0, 0.25], 0, json!({"k": 1.5, "resistance": 66.5, "rated": 9.0}), Some(blk));
    let (l, ls) = lamp(app, [0.15, 0.1], 1, 90.0, 9.0);
    wire(app, s, ls);
    step(app, 10);
    let inertia = call(app, "physics.body", json!({"entity": wheel}))["inertia"].as_f64().unwrap();
    let w0 = 10.0;
    call(app, "physics.set_velocity", json!({"entity": wheel, "linvel": [0.0, 0.0], "angvel": w0}));
    let (mut lamp_j, mut winding_j) = (0.0, 0.0);
    let mut first = None;
    for t in 0..60 {
        step(app, 1);
        let (ld, m) = (load_of(app, l), motor_of(app, pin));
        lamp_j += ld.volts * ld.current * DT;
        winding_j += m.current * m.current * 66.5 * DT;
        if t == 0 {
            first = Some((spin(app, wheel), ld.volts, ld.current, m.current));
        }
    }
    let w1 = spin(app, wheel);
    let lost = kinetic(inertia, w0) - kinetic(inertia, w1);
    eprintln!(
        "ENERGY lamp: inertia {inertia:e} kg·m², {w0} rad/s to {w1} rad/s: the wheel lost {lost:e} J; the lamp took {lamp_j:e} J and the winding {winding_j:e} J (×{:.1}); first tick (speed after, lamp V, lamp A, motor A) {first:?}",
        (lamp_j + winding_j) / lost
    );
    assert!(lamp_j + winding_j <= lost * 1.001, "energy created: the lamp and winding took {:e} J of {lost:e} J", lamp_j + winding_j);
}

/// Energy is not created: the same motor on a battery half charged (9 V, 1 Ω: EMF 8.25 V)
/// runs its wheel at its no-load speed (5.5 rad/s); spun past it to 30 rad/s (a hand's flick)
/// and let go, it is a generator until it is back at its speed. What the battery gains, EMF ×
/// the charge it gains over the same ticks without the flick, can be no more than the kinetic
/// energy the flick gave the wheel. (Stage 6 review: 28 times, booked with the start speed.)
#[test]
fn a_motor_spun_past_its_speed_charges_its_battery_with_no_more_than_the_spin_gave() {
    let mut e = power_engine("pn_energy_battery", false);
    let app = &mut e.app;
    let (blk, s) = device(app, [0.0, 0.1], 1, None);
    let (wheel, pin) = motor(app, "wheel", [0.0, 0.25], 0, json!({"k": 1.5, "resistance": 66.5, "rated": 9.0}), Some(blk));
    let (b, bs) = battery(app, [0.15, 0.1], 1, 9.0, 1.0, 100.0, 50.0);
    wire(app, s, bs);
    step(app, 60);
    let m = motor_of(app, pin);
    assert!(m.on && (m.speed - 5.5).abs() < 0.05, "it runs at its no-load speed: {m:?}");
    let inertia = call(app, "physics.body", json!({"entity": wheel}))["inertia"].as_f64().unwrap();
    let wb = spin(app, wheel);
    let image = app.snapshot().unwrap();
    // Without the flick.
    let q0 = source(app, b).charge;
    step(app, 60);
    let (qc, wc) = (source(app, b).charge, spin(app, wheel));
    // With it.
    app.restore(&image).unwrap();
    let wk = 30.0;
    call(app, "physics.set_velocity", json!({"entity": wheel, "linvel": [0.0, 0.0], "angvel": wk}));
    step(app, 1);
    let after1 = (spin(app, wheel), source(app, b).current, motor_of(app, pin).current);
    step(app, 59);
    let (qk, wkend) = (source(app, b).charge, spin(app, wheel));
    let e0 = source(app, b).current; // ~0 again
    let emf_now = gravivarg::power::emf(9.0, qk, 100.0);
    let gained = emf_now * (qk - qc);
    let given = kinetic(inertia, wk) - kinetic(inertia, wb) - (kinetic(inertia, wkend) - kinetic(inertia, wc));
    eprintln!(
        "ENERGY battery: inertia {inertia:e}, before {wb} rad/s, flicked to {wk}, after one tick (speed, battery A, motor A) {after1:?}; charge {q0} -> {qc} (no flick) / {qk} (flick); the battery gained {gained:e} J of the {given:e} J the flick gave (×{:.1}); current now {e0}",
        gained / given
    );
    assert!(gained <= given * 1.001, "energy created: the battery gained {gained:e} J, the flick gave the wheel {given:e} J");
}
