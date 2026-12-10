//! Stage 4 of ADR 0009, part B: connectors carry a load and break (`joint.Stress`,
//! docs/systems/joint.md). The gate is analytic: a beam held by one end carries its weight and
//! its weight times half its length, and a limit ten percent above holds while one ten percent
//! below breaks; with the workshop's solver settings and with the defaults. Runs natively and
//! as wasm under node (`cargo wtest -p gravivarg`). The rule against false breaks, real
//! overloads, blows and costs are in tests/joint_stress_rules.rs.
use gravivarg::joint::stress::{BOLT_ARM, BREAK_STRENGTH, DEFAULT_HOLD, QUIET_TICKS, SCREW_ARM, SLIDE_ARM, WELD_ARM};
use gv_core::{App, Entity, Value, codes, json};

mod stress;
use stress::*;

/// The tick a new connector over its limit breaks in: its quiet ticks, then `hold` in a row.
const BREAKS_AT: u64 = QUIET_TICKS as u64 + DEFAULT_HOLD as u64;
/// "Within `hold` and a few ticks of being loaded": where two welds made in one go settle
/// against each other (the defaults' solver reads under the static load for a tick or two),
/// the count starts that much later.
const A_FEW: u64 = 3;

/// `tick` is in time: no earlier than the quiet ticks and `hold` allow, a few ticks later
/// at most.
#[track_caller]
fn in_time(what: &str, tick: Option<u64>) -> u64 {
    let t = tick.unwrap_or_else(|| panic!("{what}: it did not break"));
    assert!((BREAKS_AT..=BREAKS_AT + A_FEW).contains(&t), "{what}: broke in tick {t}, expected {BREAKS_AT}..={}", BREAKS_AT + A_FEW);
    t
}

/// The Stress of a connector as `joint.info` shows it.
fn shown(app: &mut App, e: Entity) -> Value {
    info(app, e)["stress"].clone()
}

/// Step until `connector` is gone or `max` ticks ran: the tick it broke in.
fn runs_until_it_breaks(app: &mut App, connector: Entity, max: u64) -> Option<u64> {
    for _ in 0..max {
        step(app, 1);
        if !alive(app, connector) {
            return Some(app.world.tick);
        }
    }
    None
}

/// The two signals of one break: to `a` and to `b`, with the same data.
#[track_caller]
fn told_both(heard: &Heard, tick: u64, a: Entity, b: Entity) -> Value {
    let h = heard.borrow();
    let got: Vec<(u64, Entity)> = h.iter().map(|(t, e, _)| (*t, *e)).collect();
    assert_eq!(got, [(tick, a), (tick, b)], "joint_broke goes to both bodies in the tick of the break");
    assert_eq!(h[0].2, h[1].2);
    h[0].2.clone()
}

// ------------------------------------------------------------------------------------ the gate

/// A beam (m, L) welded by one end to a fixed post carries F = m·g and m·g·L/2. With limits
/// ten percent above both it holds for 600 ticks, asleep and kept awake; with the force limit
/// ten percent under the weight, or the torque limit ten percent under the moment, it breaks
/// in the tick its quiet ticks and `hold` allow, and `joint_broke` carries the load.
#[test]
fn a_welded_beam_holds_ten_percent_under_its_limits_and_breaks_ten_percent_over() {
    for rig in RIGS {
        // Holds: asleep after half a second, and kept awake (counted in all 600 ticks).
        for awake in [false, true] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (post, rod) = beam_parts(app, 0.1, 1);
            let m = mass(app, rod);
            let (force, torque) = (m * rig.g(), m * rig.g() * HALF);
            let limits = json!({"break_force": 1.1 * force, "break_torque": 1.1 * torque});
            let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": limits}));
            if awake {
                keep_awake(app, rod);
            }
            for _ in 0..600 {
                step(app, 1);
                let (f, t, solved) = load(app, weld);
                assert!(solved || !awake, "{rig:?} tick {}", app.world.tick);
                if solved {
                    near("force", f, force, 0.01);
                    near("torque", t, torque, 0.02);
                }
            }
            assert!(alive(app, weld) && heard.borrow().is_empty(), "{rig:?}: it holds");
            let s = shown(app, weld);
            near("load.force", f(&s["load"]["force"]), force, 0.01);
            near("load.torque", f(&s["load"]["torque"]), torque, 0.02);
            near("peak.force", f(&s["peak"]["force"]), force, 0.01);
            near("peak.torque", f(&s["peak"]["torque"]), torque, 0.02);
            assert_eq!((u(&s["over"]), u(&s["quiet"]), u(&s["hold"])), (0, 0, 2), "{s}");
            assert_eq!(sleeping(app, rod), !awake);
            assert!(break_effects(app).is_empty());
        }
        // Breaks: by force, by torque, and by a `strength` whose arm the moment is over.
        for case in ["force", "torque", "strength"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (post, rod) = beam_parts(app, 0.1, 1);
            let m = mass(app, rod);
            let (force, torque) = (m * rig.g(), m * rig.g() * HALF);
            let mut p = json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1)});
            match case {
                "force" => p["stress"] = json!({"break_force": 0.9 * force, "break_torque": 1.1 * torque}),
                "torque" => p["stress"] = json!({"break_force": 1.1 * force, "break_torque": 0.9 * torque}),
                _ => p["strength"] = json!(0.9 * torque / WELD_ARM),
            }
            let weld = make(app, p);
            let y0 = pos(app, rod)[1];
            assert_eq!(runs_until_it_breaks(app, weld, 30), Some(BREAKS_AT), "{rig:?} {case}");
            let data = told_both(&heard, BREAKS_AT, post, rod);
            assert_eq!((&data["joint"], &data["kind"], &data["a"], &data["b"]), (&json!(weld), &json!("weld"), &json!(post), &json!(rod)));
            // Why: the limit it was furthest over. And how far it had bent: not at all with
            // limits that state no yield torque; with `strength` (a weld's yield torque is half
            // its break torque) one step of a sixtieth of a radian, in the first of the two
            // ticks it was over.
            assert_eq!(data["why"], if case == "force" { "force" } else { "torque" }, "{rig:?} {case}: {data}");
            let bent = f(&data["bent"]);
            assert!(if case == "strength" { (bent + 1.0 / 60.0).abs() < 1e-6 } else { bent == 0.0 }, "{rig:?} {case}: bent {bent}");
            near("force in joint_broke", f(&data["force"]), force, 0.01);
            near("torque in joint_broke", f(&data["torque"]), torque, 0.02);
            let at: [f32; 2] = serde_json::from_value(data["pos"].clone()).unwrap();
            assert!(dist(at, seam(0.1)) < 1e-4, "{at:?}");
            // The effect of the kind, where it broke, as strong as it was over: 0.7 at the
            // limit, here a ninth over it.
            let fx = break_effects(app);
            assert_eq!(fx.len(), 1, "{fx:?}");
            assert_eq!((fx[0].0, fx[0].1.as_str(), &fx[0].3), (BREAKS_AT, "break_weld", &json!(weld)));
            near("strength of the effect", fx[0].2, BREAK_STRENGTH + (1.0 - BREAK_STRENGTH) * (1.0 / 0.9 - 1.0), 0.02);
            // The rod falls from the next tick on, and nothing is said twice.
            step(app, 10);
            assert!(pos(app, rod)[1] < y0 - 1e-4 && alive(app, rod) && alive(app, post));
            assert_eq!(heard.borrow().len(), 2);
            assert_eq!(call(app, "joint.list", json!({}))["count"], 0);
        }
    }
}

/// What `strength` asks of a weld that holds a beam by its end: twenty times the beam's
/// weight. The moment is what a short bead cannot take (L/2 over the bead's 5.5 mm arm: ten
/// times the weight), and a weld starts to give at half the torque it breaks at. Under that
/// it sags, and snaps when it has sagged half a radian (tests/joint_bend.rs).
#[test]
fn a_strength_holds_by_the_arm_of_its_kind() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let (post, rod) = beam_parts(app, 0.1, 1);
        let m = mass(app, rod);
        let torque = m * rig.g() * HALF;
        let strength = 2.2 * torque / WELD_ARM;
        assert!(strength > 20.0 * m * rig.g());
        let r = call(app, "joint.make", json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "strength": strength}));
        let weld = ent(&r["connector"]);
        near("break_force", f(&r["stress"]["break_force"]), strength, 1e-6);
        near("break_torque", f(&r["stress"]["break_torque"]), strength * WELD_ARM, 1e-6);
        near("yield_torque", f(&r["stress"]["yield_torque"]), 1.1 * torque, 1e-5);
        keep_awake(app, rod);
        step(app, 600);
        assert!(alive(app, weld) && heard.borrow().is_empty(), "{rig:?}");
        let s = shown(app, weld);
        assert_eq!((u(&s["over"]), f(&s["bent"])), (0, 0.0), "{rig:?}: {s}");
        assert!(tf(app, rod).rot.abs() < 1e-4);
    }
}

/// The same with a weight (M) hung on the beam's end: the weld at the post carries (m + M)·g
/// and m·g·L/2 + M·g·d, d from the post to the middle of the weight. Two welds made in one
/// go: with the workshop's settings the load is the static one from the first tick; the
/// defaults' solver (one step of four iterations) reads 0.90, 1.28, 1.19, 0.96, 0.89, 0.97,
/// 1.03, 1.03, 1.00 of it in the first nine ticks (the torque: 0.87, 1.35, 1.23, 0.95, 0.87,
/// 0.96, 1.04, 1.04, 1.00), so there the break comes a tick or two later and carries up to 4 %
/// more than the static load.
#[test]
fn a_beam_with_a_weight_on_its_end_holds_and_breaks_by_the_sum() {
    for rig in RIGS {
        for (factor, breaks) in [(1.1, false), (0.9, true)] {
            for by_torque in [false, true] {
                let mut e = engine(rig);
                let app = &mut e.app;
                let heard = ear(app);
                let (post, rod) = beam_parts(app, 0.1, 1);
                let d = 2.0 * HALF + 0.0005 + 0.01;
                let weight = spawn(app, "weight", [d, 0.1], 1);
                let (m, big) = (mass(app, rod), mass(app, weight));
                let force = (m + big) * rig.g();
                let torque = (m * HALF + big * d) * rig.g();
                let (kf, kt) = if by_torque { (1.1, factor) } else { (factor, 1.1) };
                let limits = json!({"break_force": kf * force, "break_torque": kt * torque});
                let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": limits}));
                make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [2.0 * HALF, 0.1]}));
                keep_awake(app, rod);
                if breaks {
                    let tick = in_time(&format!("{rig:?} torque {by_torque}"), runs_until_it_breaks(app, weld, 30));
                    let data = told_both(&heard, tick, post, rod);
                    let tol = if rig == Rig::Workshop { 0.01 } else { 0.05 };
                    near("force", f(&data["force"]), force, tol);
                    near("torque", f(&data["torque"]), torque, tol);
                    eprintln!("GATE weight on the end, {rig:?}, by {}: broke in tick {tick}", if by_torque { "torque" } else { "force" });
                } else {
                    step(app, 600);
                    assert!(alive(app, weld) && heard.borrow().is_empty(), "{rig:?} torque {by_torque}");
                    let s = shown(app, weld);
                    near("force", f(&s["load"]["force"]), force, 0.01);
                    near("torque", f(&s["load"]["torque"]), torque, 0.02);
                    assert_eq!(u(&s["over"]), 0);
                }
            }
        }
    }
}

/// A screw between two layers: a short rod hangs by one hole from the end of a beam behind
/// it. The screw carries its weight and its weight times the 20 mm to its middle; a bolt the
/// same.
#[test]
fn a_screw_between_two_layers_holds_and_breaks_by_what_hangs_on_it() {
    for rig in RIGS {
        for kind in ["screw", "bolt"] {
            for (factor, breaks) in [(1.1, false), (0.9, true)] {
                for by_torque in [false, true] {
                    let mut e = engine(rig);
                    let app = &mut e.app;
                    let heard = ear(app);
                    let b = beam(app, rig, 0.1, json!({}));
                    let hole = [HALF + 0.05, 0.1];
                    let arm = spawn(app, "rod_5", [hole[0] + 0.02, 0.1], 2);
                    let m = mass(app, arm);
                    let (force, torque) = (m * rig.g(), m * rig.g() * 0.02);
                    let (kf, kt) = if by_torque { (1.1, factor) } else { (factor, 1.1) };
                    let limits = json!({"break_force": kf * force, "break_torque": kt * torque});
                    let screw = make(app, json!({"kind": kind, "a": arm, "b": b.rod, "at": hole, "stress": limits}));
                    keep_awake(app, arm);
                    if breaks {
                        let tick = in_time(&format!("{rig:?} {kind} torque {by_torque}"), runs_until_it_breaks(app, screw, 30));
                        // The body behind is the joint's first.
                        let data = told_both(&heard, tick, b.rod, arm);
                        assert_eq!(data["kind"], kind);
                        near("force", f(&data["force"]), force, 0.02);
                        near("torque", f(&data["torque"]), torque, 0.03);
                        assert_eq!(break_effects(app)[0].1, format!("break_{kind}"));
                    } else {
                        step(app, 600);
                        assert!(alive(app, screw) && heard.borrow().is_empty(), "{rig:?} {kind} torque {by_torque}");
                        let s = shown(app, screw);
                        near("force", f(&s["load"]["force"]), force, 0.02);
                        near("torque", f(&s["load"]["torque"]), torque, 0.03);
                    }
                }
            }
        }
    }
}

/// A hinge is judged by force: a rod hanging from a free hinge on the board carries its
/// weight. Over the limit the hinge frees the rod and keeps its pin; nothing puts the rod
/// back on.
#[test]
fn a_hinge_holds_and_breaks_by_force() {
    for rig in RIGS {
        for (factor, breaks) in [(1.1, false), (0.9, true)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            // Upright, its upper end hole at [0, 0.3].
            let rod = spawn_turned(app, "rod_11", [0.0, 0.25], 1, -std::f32::consts::FRAC_PI_2);
            let force = mass(app, rod) * rig.g();
            let pin = make(app, json!({"kind": "hinge", "a": rod, "at": [0.0, 0.3], "strength": factor * force}));
            keep_awake(app, rod);
            let s = shown(app, pin);
            near("break_force", f(&s["break_force"]), factor * force, 1e-6);
            assert_eq!(s["break_torque"], json!(null), "a hinge's strength is a force only: {s}");
            if !breaks {
                step(app, 600);
                let i = info(app, pin);
                assert_eq!((&i["kind"], &i["b"]), (&json!("hinge"), &json!(rod)), "{rig:?}: {i}");
                near("force", f(&i["stress"]["load"]["force"]), force, 0.01);
                assert!(heard.borrow().is_empty());
                continue;
            }
            let mut broke = None;
            for _ in 0..30 {
                step(app, 1);
                if info(app, pin)["b"].is_null() {
                    broke = Some(app.world.tick);
                    break;
                }
            }
            assert_eq!(broke, Some(BREAKS_AT), "{rig:?}");
            // The board is no body: the rod alone is told.
            let h = heard.borrow().clone();
            assert_eq!(h.len(), 1, "{h:?}");
            let (tick, to, data) = &h[0];
            assert_eq!((*tick, *to), (BREAKS_AT, rod));
            assert_eq!((&data["joint"], &data["kind"], &data["a"], &data["b"]), (&json!(pin), &json!("hinge"), &json!(null), &json!(rod)));
            near("force", f(&data["force"]), force, 0.01);
            let fx = break_effects(app);
            assert_eq!((fx.len(), fx[0].1.as_str()), (1, "break_hinge"));
            // The pin stays, with its Stress, and holds nothing; the rod falls and stays off.
            let y0 = pos(app, rod)[1];
            step(app, 30);
            let i = info(app, pin);
            assert_eq!((&i["kind"], &i["b"], &i["joint"]), (&json!("hinge"), &json!(null), &json!(null)), "{i}");
            assert_eq!((u(&i["stress"]["over"]), f(&i["stress"]["break_force"])), (0, factor * force));
            assert!(pos(app, rod)[1] < y0 - 0.001 && alive(app, pin));
            assert_eq!(heard.borrow().len(), 1);
        }
    }
}

/// A parked motor holds whatever torque it is given, so a hinge counts force only: a rod held
/// level by one end hole on a parked motor loads the lock with m·g times 50 mm, and it holds
/// under a force limit a tenth over its weight, with a torque limit written raw into the
/// Stress that the moment is a million times over.
#[test]
fn a_parked_motor_holds_any_torque() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let rod = spawn(app, "rod_11", [0.05, 0.3], 1);
        let force = mass(app, rod) * rig.g();
        let pin = make(app, json!({"kind": "hinge", "a": rod, "at": [0.0, 0.3], "motor": true, "strength": 1.1 * force}));
        call(app, "entity.patch", json!({"entity": pin, "component": "joint.Stress", "pointer": "/break_torque", "value": 1.0e-9}));
        keep_awake(app, rod);
        step(app, 600);
        let i = info(app, pin);
        assert_eq!((&i["b"], &i["physics"]), (&json!(rod), &json!("fixed")), "{rig:?}: {i}");
        near("force", f(&i["stress"]["load"]["force"]), force, 0.01);
        near("torque", f(&i["stress"]["load"]["torque"]), force * 0.05, 0.02);
        assert!(f(&i["stress"]["load"]["torque"]) > 1.0e5 * f(&i["stress"]["break_torque"]));
        assert_eq!(u(&i["stress"]["over"]), 0);
        assert!(heard.borrow().is_empty());
        // The API refuses the torque limit, with why.
        let err =
            refused(app, "joint.set", json!({"joint": pin, "stress": {"break_force": 1.0, "break_torque": 1.0}}), codes::INVALID_PARAMS);
        assert!(err.message.contains("parked motor holds whatever torque"), "{err}");
    }
}

/// The arms `strength` goes by, one for each kind that counts a torque.
#[test]
fn the_arm_of_each_kind() {
    assert_eq!((WELD_ARM, SCREW_ARM, BOLT_ARM, SLIDE_ARM), (0.0055, 0.0028, 0.0034, 0.006));
    assert_eq!(gravivarg::joint::stress::arm("hinge"), None);
    assert_eq!(gravivarg::joint::stress::arm("spring"), None);
    assert_eq!(gravivarg::joint::stress::arm("rope"), None);
}

// ------------------------------------------------------------------------------------ a chain

/// A chain of 64 welds at rest: 63 blocks and, as its 33rd body, a weight of 40 g (so the
/// load steps by a fifth there). Made in one go under gravity a chain of 64 swings for
/// seconds (the load of a link reaches twice its static value, docs/systems/joint.md), so it
/// is made without limits, settled with damping (to half a percent of the static load on
/// every link for a second), and the damping is taken off again.
fn chain_at_rest(app: &mut App, rig: Rig) -> Chain {
    let c = chain(app, 64, Some(32), 3.0);
    let damp = |app: &mut App, d: f32| {
        for b in &c.bodies {
            call(app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/linear_damping", "value": d}));
        }
    };
    damp(app, 5.0);
    for b in &c.bodies {
        keep_awake(app, *b);
    }
    let off =
        |app: &App| c.welds.iter().enumerate().map(|(i, w)| (load(app, *w).0 / (c.below[i] * rig.g()) - 1.0).abs()).fold(0.0f32, f32::max);
    let mut calm = 0;
    for _ in 0..2000 {
        step(app, 1);
        calm = if off(app) < 0.005 { calm + 1 } else { 0 };
        if calm == 60 {
            break;
        }
    }
    assert_eq!(calm, 60, "{rig:?}: the chain settles ({} off)", off(app));
    damp(app, 0.0);
    step(app, 30);
    assert!(off(app) < 0.005, "{rig:?}: at rest without damping: {}", off(app));
    c
}

/// The connectors `joint_broke` named, in the order it was sent (each goes to two bodies).
fn broke_in_order(heard: &Heard) -> Vec<(u64, Entity)> {
    let mut out: Vec<(u64, Entity)> = Vec::new();
    for (tick, _, data) in heard.borrow().iter() {
        let j = ent(&data["joint"]);
        if out.last() != Some(&(*tick, j)) {
            out.push((*tick, j));
        }
    }
    out
}

/// One limit for every link, between the load of the link that holds the weight and the load
/// of the link under it (a tenth from each): the 33 links from the weight up are over it, the
/// 31 under the weight are not. The top two carry more than twice the limit, which counts
/// double: they break first, in the first tick that is counted, the top one before the other.
/// The chain under them is free from then on, but the release takes ticks to travel down it:
/// links further down that still read over the limit in the next tick break then. No link
/// under the weight ever breaks, though the chain it is part of falls.
#[test]
fn of_a_chain_of_64_welds_the_links_over_their_limit_break_the_top_one_first() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let c = chain_at_rest(app, rig);
        let g = rig.g();
        let limit = (c.below[32] * c.below[33]).sqrt() * g;
        assert!(c.below[32] * g > 1.1 * limit && 1.1 * c.below[33] * g < limit, "a tenth from each");
        assert!(c.below[1] * g > 2.0 * limit && c.below[2] * g < 2.0 * limit, "the top two carry twice the limit");
        for w in &c.welds {
            call(app, "joint.set", json!({"joint": w, "stress": {"break_force": limit}}));
        }
        let start = app.world.tick;
        step(app, 90);
        let broke = broke_in_order(&heard);
        let link = |w: Entity| c.welds.iter().position(|x| *x == w).unwrap();
        let first = start + QUIET_TICKS as u64 + 1;
        assert_eq!(broke[..2], [(first, c.welds[0]), (first, c.welds[1])], "{rig:?}: the top one first");
        assert!(broke[2..].iter().all(|(tick, w)| *tick > first && (2..=32).contains(&link(*w))), "{rig:?}: {broke:?}");
        for (i, w) in c.welds.iter().enumerate() {
            assert_eq!(alive(app, *w), !broke.iter().any(|(_, b)| b == w), "{rig:?}: link {i}");
            assert!(i <= 32 || alive(app, *w), "{rig:?}: link {i} is under the weight and its limit is over what hangs on it");
        }
        // The top two said what they carried: the weight under them.
        for (_, _, data) in heard.borrow().iter().take(4) {
            near("force", f(&data["force"]), c.below[link(ent(&data["joint"]))] * g, 0.01);
        }
        let later: Vec<(u64, usize)> = broke[2..].iter().map(|(t, w)| (t - start, link(*w))).collect();
        eprintln!("CHAIN {rig:?}: links 0 and 1 in tick {}; then (tick, link): {later:?}", first - start);
        // What is left hangs together and falls.
        let st = shown(app, c.welds[40]);
        assert!(f(&st["load"]["force"]) < 0.05 * c.below[40] * g && f(&st["peak"]["force"]) < limit, "{st}");
        assert!(pos(app, c.bodies[63])[1] < 3.0 - 64.0 * 0.0245 - 0.05);
    }
}

/// Every link with a limit of its own, a tenth over what hangs on it, but four of them a tenth
/// under: those four break, in the tick their count is full, and with the workshop's settings
/// no other. And with every limit a tenth over, the chain hangs for 600 ticks.
///
/// The defaults' solver (one step of four iterations) cannot hold 64 links rigid: the chain
/// hangs stretched by its own weight, and the pieces the four breaks free spring back as they
/// fall. That is a load, and it is counted: links of a falling piece whose own limit is a
/// few block weights break in the recoil, six ticks later (docs/systems/joint.md, "Known
/// limits"). Nothing that still hangs from the post breaks.
#[test]
fn only_the_links_whose_limit_is_under_the_weight_below_them_break() {
    for rig in RIGS {
        for weak in [vec![], vec![5usize, 20, 40, 63]] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let c = chain_at_rest(app, rig);
            for (i, w) in c.welds.iter().enumerate() {
                let k = if weak.contains(&i) { 0.9 } else { 1.1 };
                call(app, "joint.set", json!({"joint": w, "stress": {"break_force": k * c.below[i] * rig.g()}}));
            }
            let start = app.world.tick;
            step(app, if weak.is_empty() { 600 } else { BREAKS_AT + 60 });
            let mut broke = broke_in_order(&heard);
            broke.sort();
            let expected: Vec<(u64, Entity)> = weak.iter().map(|i| (start + BREAKS_AT, c.welds[*i])).collect();
            let link = |w: Entity| c.welds.iter().position(|x| *x == w).unwrap();
            let in_time: Vec<(u64, Entity)> = broke.iter().filter(|(t, _)| *t <= start + BREAKS_AT).cloned().collect();
            assert_eq!(in_time, expected, "{rig:?}");
            let recoil: Vec<(u64, usize)> =
                broke.iter().filter(|(t, _)| *t > start + BREAKS_AT).map(|(t, w)| (t - start, link(*w))).collect();
            if rig == Rig::Workshop || weak.is_empty() {
                assert!(recoil.is_empty(), "{rig:?}: {recoil:?}");
            } else {
                // In the pieces that fall, never above the first break.
                assert!(recoil.iter().all(|(_, i)| *i > weak[0]), "{rig:?}: {recoil:?}");
                eprintln!(
                    "CHAIN {rig:?}: after links {weak:?} broke in tick {BREAKS_AT}, the recoil of the falling pieces broke (tick, link): {recoil:?}"
                );
            }
            for (i, w) in c.welds.iter().enumerate() {
                assert_eq!(alive(app, *w), !broke.iter().any(|(_, b)| b == w), "{rig:?}: link {i}");
            }
        }
    }
}

// ------------------------------------------------------------------------------------ restore

/// A break is the same after a restore at any of its ticks. A beam at rest under limits a
/// tenth over its load; between two ticks the force limit is set a tenth under it. From the
/// tick before that to five ticks after the rod is free, the state is saved at every tick;
/// restored from each, the run goes on through the same states (the hash of every tick) and
/// says the same (`joint_broke`, the effect). The same for a hinge, and for a break that
/// `joint.break` asked for.
#[test]
fn a_break_is_the_same_after_a_restore_at_any_of_its_ticks() {
    for rig in RIGS {
        for case in ["weld", "hinge", "asked"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (connector, rod, force) = if case == "hinge" {
                let rod = spawn_turned(app, "rod_11", [0.0, 0.25], 1, -std::f32::consts::FRAC_PI_2);
                let force = mass(app, rod) * rig.g();
                (make(app, json!({"kind": "hinge", "a": rod, "at": [0.0, 0.3], "strength": 1.1 * force})), rod, force)
            } else {
                let b = beam(app, rig, 0.1, json!({}));
                call(app, "joint.set", json!({"joint": b.weld, "stress": {"break_force": 1.1 * b.force, "break_torque": 1.1 * b.torque}}));
                (b.weld, b.rod, b.force)
            };
            keep_awake(app, rod);
            step(app, 20);
            // The run: (tick, image, hash) from the tick before the limit goes under the load.
            let mut images = vec![(app.world.tick, app.snapshot().unwrap(), app.state_hash_hex())];
            step(app, 1);
            if case == "asked" {
                call(app, "joint.break", json!({"joint": connector}));
            } else {
                call(app, "joint.set", json!({"joint": connector, "stress": {"break_force": 0.9 * force}}));
            }
            let set_at = app.world.tick;
            images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex()));
            let gone = |app: &mut App| if case == "hinge" { info(app, connector)["b"].is_null() } else { !alive(app, connector) };
            let mut broke_at = None;
            while broke_at.is_none_or(|b| app.world.tick < b + 5) {
                step(app, 1);
                if broke_at.is_none() && gone(app) {
                    broke_at = Some(app.world.tick);
                }
                images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex()));
                assert!(app.world.tick < set_at + 20, "{rig:?} {case}: it breaks");
            }
            let broke_at = broke_at.unwrap();
            assert_eq!(broke_at - set_at, if case == "asked" { 1 } else { DEFAULT_HOLD as u64 }, "{rig:?} {case}");
            let said: Vec<(u64, Entity, Value)> = heard.borrow().clone();
            assert_eq!(said.len(), if case == "hinge" { 1 } else { 2 });
            let fx = break_effects(app);
            assert_eq!(fx.len(), 1);
            // From every image but the first (the limits were not yet set there): the same run.
            for k in 1..images.len() {
                heard.borrow_mut().clear();
                app.restore(&images[k].1).unwrap();
                assert_eq!(app.state_hash_hex(), images[k].2, "{rig:?} {case}: restored at tick {}", images[k].0);
                for (tick, _, hash) in &images[k + 1..] {
                    step(app, 1);
                    assert_eq!(app.world.tick, *tick);
                    assert_eq!(&app.state_hash_hex(), hash, "{rig:?} {case}: tick {tick} after a restore at tick {}", images[k].0);
                }
                let again: Vec<(u64, Entity, Value)> = heard.borrow().clone();
                let expected: Vec<(u64, Entity, Value)> = said.iter().filter(|s| s.0 > images[k].0).cloned().collect();
                assert_eq!(again, expected, "{rig:?} {case}: what was said after a restore at tick {}", images[k].0);
            }
            // And from the tick before: the limit set again, the same run again.
            app.restore(&images[0].1).unwrap();
            step(app, 1);
            if case == "asked" {
                call(app, "joint.break", json!({"joint": connector}));
            } else {
                call(app, "joint.set", json!({"joint": connector, "stress": {"break_force": 0.9 * force}}));
            }
            for (tick, _, hash) in &images[2..] {
                step(app, 1);
                assert_eq!(&app.state_hash_hex(), hash, "{rig:?} {case}: tick {tick} after a restore at the tick before");
            }
        }
    }
}

// ------------------------------------------------------------------------------------ golden

/// A workshop where a weld, a screw, a hinge, a spring and a link of a chain break and a
/// second weld holds: the state after 90 ticks and the `joint_broke` signals on the way are
/// one thing natively and in wasm (this test runs in both and holds the same constants).
/// `stated`: the two welds that take a `strength` state the same limits as `stress
/// {break_force, break_torque}` instead, which gives them no yield torque: the workshop of
/// part B, before welds bent. Returns (hash, digest of the signals, digest of the signals as
/// part B sent them: without `why` and `bent`, how many signals).
fn breaks_of_a_workshop(rig: Rig, stated: bool) -> (String, String, String, usize) {
    let mut e = engine(rig);
    let app = &mut e.app;
    let heard = ear(app);
    let g = rig.g();
    // What a weld is asked to hold: the short form, or the limits it gave a weld in part B.
    let holds = |strength: f32| {
        if stated {
            json!({"stress": {"break_force": strength, "break_torque": strength * WELD_ARM}})
        } else {
            json!({"strength": strength})
        }
    };
    // A weld under its moment, and one that holds.
    let weak = beam(app, rig, 0.1, json!({"stress": {"break_torque": 0.9 * ROD_11 * g * HALF}}));
    let strong = beam(app, rig, 0.2, holds(100.0 * ROD_11 * g));
    // A screw two layers share, holding half of what hangs on it.
    let arm = spawn(app, "rod_5", [HALF + 0.07, 0.2], 2);
    make(app, json!({"kind": "screw", "a": arm, "b": strong.rod, "at": [HALF + 0.05, 0.2], "strength": 0.5 * ROD_5_KG * g}));
    // A hinge under the weight of its rod.
    let hung = spawn_turned(app, "rod_11", [0.3, 0.25], 1, -std::f32::consts::FRAC_PI_2);
    make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3], "strength": 0.9 * ROD_11 * g}));
    // A spring that lets go at 1.1 times its weight (it overshoots to 1.35 and more; with
    // the defaults for one counted tick only).
    let weight = spawn(app, "weight", [0.5, 0.1], 1);
    let w = mass(app, weight) * g;
    let k = w / 0.005;
    let c = 0.6 * (k * mass(app, weight)).sqrt();
    make(
        app,
        json!({"kind": "spring", "a": weight, "at": [0.5, 0.106], "at_b": [0.5, 0.2], "stiffness": k, "damping": c, "strength": 1.1 * w}),
    );
    // A chain of eight whose fourth link holds a tenth less than hangs on it.
    let chain = chain(app, 8, None, 0.6);
    let mut link = holds(0.9 * chain.below[3] * g);
    link["joint"] = json!(chain.welds[3]);
    call(app, "joint.set", link);
    assert_eq!(stress_of(app, strong.weld).unwrap().yield_torque.is_some(), !stated);
    assert_eq!(stress_of(app, chain.welds[3]).unwrap().yield_torque.is_some(), !stated);
    step(app, 90);
    assert!(!alive(app, weak.weld) && alive(app, strong.weld) && !alive(app, chain.welds[3]) && alive(app, chain.welds[2]), "{rig:?}");
    // The welds with a yield torque are far under it (the beam at a fifth) or carry no moment
    // (the link). With the workshop's settings nothing bends. With the defaults (ten times
    // the gravity) the links that fall off the chain land on the beam in tick 46 with 2.4
    // times its weld's yield torque for that one tick: one step of a sixtieth of a radian, a
    // dent (and not a break: over the break torque for one tick, and `hold` is two).
    let dent = stress_of(app, strong.weld).unwrap().bent;
    assert!(
        if stated || rig == Rig::Workshop { dent == 0.0 } else { (dent + 1.0 / 60.0).abs() < 1e-6 },
        "{rig:?} stated {stated}: bent {dent}"
    );
    let h = heard.borrow();
    assert!(h.iter().all(|(_, _, data)| data["bent"] == 0.0 && data["why"].is_string()), "{h:?}");
    let digest = |as_part_b: bool| {
        let said: Vec<String> = h
            .iter()
            .map(|(tick, to, data)| {
                let data: serde_json::Map<String, Value> = data
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(k, _)| !as_part_b || (*k != "why" && *k != "bent"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                format!("{tick} {to} {}", Value::Object(data))
            })
            .collect();
        format!("{:016x}", gv_core::snapshot::fnv1a(said.join("\n").as_bytes()))
    };
    (app.state_hash_hex(), digest(false), digest(true), h.len())
}

/// What a `rod_11` weighs, kg (its kind file).
const ROD_11: f32 = 0.021810625;

/// Part B's goldens: (state hash after 90 ticks, digest of the signals, signals). With the
/// workshop's settings eight signals: screw 2 (tick 5), weld 2, hinge 1, link 2 (tick 6),
/// spring 1 (tick 8). With the defaults seven: there the spring swings back under its limit a
/// tick after its quiet ticks (it is over for one counted tick, and `hold` is two), and holds.
/// They hold for the workshop whose welds state their limits (no yield torque: a weld that
/// does not bend is the weld of part B) and for the signals without `why` and `bent`.
const GOLDEN_BREAKS_B: [(&str, &str, usize); 2] =
    [("518dea54eda23151", "66c57748bada25e9", 8), ("ba162ab7f95a4eb3", "4c2c1302e9f89b6b", 7)];

/// The same workshop as it is written since part C, the welds with a `strength`: (state hash,
/// digest of the signals with `why` and `bent`). The states differ from part B's by what a
/// weld's `strength` now writes into its Stress (`yield_torque`, `bend_rate`, `max_bend`) and,
/// with the defaults, by the dent the falling links leave in the beam's weld. What breaks,
/// when and under what load is part B's: the signals without `why` and `bent` are the same.
/// The defaults' state hash changed on purpose in the stage 4 review fixes (was
/// 8ac67c0d8dcd47f4): the dent turns the beam with its weld's rest angle (bend.rs); the
/// signals are the same.
const GOLDEN_BREAKS: [(&str, &str); 2] = [("3969732169bc1b9a", "6f7d5cb212b40c3b"), ("1688fe8d60dc2602", "58395ca271546b8d")];

#[test]
fn golden_breaks_of_a_workshop() {
    for (i, rig) in RIGS.iter().enumerate() {
        let (hash, _, as_part_b, signals) = breaks_of_a_workshop(*rig, true);
        assert_eq!(
            (hash.as_str(), as_part_b.as_str(), signals),
            GOLDEN_BREAKS_B[i],
            "{rig:?}: a workshop without a yield torque is no longer part B's"
        );
        let (hash, digest, as_part_b, signals) = breaks_of_a_workshop(*rig, false);
        assert_eq!(
            (as_part_b.as_str(), signals),
            (GOLDEN_BREAKS_B[i].1, GOLDEN_BREAKS_B[i].2),
            "{rig:?}: what breaks, and when, with what load"
        );
        assert_eq!(
            (hash.as_str(), digest.as_str()),
            GOLDEN_BREAKS[i],
            "{rig:?}: the breaks of a workshop changed (native vs wasm drift, or a sim change)"
        );
    }
}
