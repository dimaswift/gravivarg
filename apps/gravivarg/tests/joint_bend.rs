//! Stage 4 of ADR 0009, part C: a weld sags before it snaps (`joint.Stress` with a
//! `yield_torque`, docs/systems/joint.md, "Bending"). The gate is analytic: a beam (m, L) held
//! level by a weld at one end sags until m·g·(L/2)·cos(angle) is the yield torque and stays
//! there; with a yield torque over m·g·L/2 it never moves; with a `max_bend` under that angle
//! it snaps when it has bent that far. With the workshop's solver settings and with the
//! defaults, natively and as wasm under node (`cargo wtest -p gravivarg --test joint_bend`).
use gravivarg::joint::stress::{
    BEND_PAUSE, BEND_STRENGTH, BREAK_STRENGTH, CREAK_EVERY, DEFAULT_BEND_RATE, MAX_BEND_RATE, MAX_BENT, QUIET_TICKS, WELD_ARM,
    WELD_MAX_BEND, WELD_YIELD_PART,
};
use gravivarg::joint::{Bending, Stress};
use gv_core::{App, Entity, Signal, Stage, Value, codes, json};
use gv_engine::{Engine, Step};
use gv_physics::{Joint, JointKind, PhysicsState};
use std::cell::RefCell;
use std::f32::consts::TAU;
use std::rc::Rc;

mod stress;
use stress::*;

/// The tick a new connector over its yield torque makes its first step in: the first tick
/// after its quiet ticks.
const FIRST: u64 = QUIET_TICKS as u64 + 1;
/// Three degrees, rad: what the gate allows between the angle a sag ends at and the angle
/// the statics give.
const THREE_DEGREES: f32 = 3.0 * TAU / 360.0;
/// What a `rod_11` weighs, kg (its kind file).
const ROD_11: f32 = 0.021810625;

// ------------------------------------------------------------------------------------ helpers

/// Every `joint_bent` a tick sent: (tick, entity it went to, data), ticks counted as
/// `sim.step` counts them (the `ear` of tests/stress hears `joint_broke`).
fn hear_bent(app: &mut App) -> Heard {
    let heard: Heard = Rc::new(RefCell::new(Vec::new()));
    let into = heard.clone();
    app.add_system(Stage::PostTick, "test.hear_bent", 2, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<Signal>().iter().filter(|s| s.name == "joint_bent") {
            into.borrow_mut().push((tick, s.entity, s.data.clone()));
        }
    });
    heard
}

/// A creak as `effect.recent` lists it: (tick, effect, strength, connector).
type Creak = (u64, String, f32, Value);

/// The creaks of `effect.recent`.
fn creaks(app: &mut App) -> Vec<Creak> {
    let r = call(app, "effect.recent", json!({"limit": 256}));
    r["bursts"]
        .as_array()
        .unwrap_or_else(|| panic!("effect.recent: {r}"))
        .iter()
        .filter(|b| b["source"] == "bend")
        .map(|b| (u(&b["tick"]) + 1, b["effect"].as_str().unwrap().to_string(), f(&b["strength"]), b["entity"].clone()))
        .collect()
}

fn bent(app: &App, weld: Entity) -> f32 {
    stress_of(app, weld).unwrap_or_else(|| panic!("{weld} has no Stress")).bent
}

fn bending(app: &App, weld: Entity) -> Option<Bending> {
    app.world.get_cloned::<Bending>(weld)
}

/// The fixed joint of a connector: (a, b, anchor on a, anchor on b, rest angle of b against a).
fn fixed(app: &App, weld: Entity) -> (Entity, Entity, [f32; 2], [f32; 2], f32) {
    let j = app.world.get::<Joint>(weld).unwrap_or_else(|| panic!("{weld} has no joint"));
    match j.kind {
        JointKind::Fixed { anchor_a, anchor_b, angle } => (j.a, j.b, anchor_a, anchor_b, angle),
        _ => panic!("{weld} is no fixed joint"),
    }
}

/// A point of a body's own frame, in the world.
fn in_world(app: &App, body: Entity, local: [f32; 2]) -> [f32; 2] {
    let t = tf(app, body);
    let (s, c) = t.rot.sin_cos();
    [t.pos[0] + c * local[0] - s * local[1], t.pos[1] + s * local[0] + c * local[1]]
}

fn gravity(app: &mut App, g: [f32; 2]) {
    call(app, "physics.set_gravity", json!({"gravity": g}));
}

fn kinetic(app: &App, e: Entity) -> f64 {
    let st = app.world.resource::<PhysicsState>();
    st.body_handle(e).and_then(|h| st.world.bodies.get(h)).map_or(0.0, |b| b.kinetic_energy() as f64)
}

fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

/// A [`Beam`] whose weld starts to bend at `c` times the beam's moment m·g·L/2, at up to
/// `rate` rad/s, and breaks when it has bent `max` (None: never by bending). Its post lets the
/// rod through (its collider meets nothing): the rod turns about the weld point alone, as the
/// rule's statics have it. (A rod whose round end presses on its post rolls on it from 25
/// degrees down: bend.rs; `a_bend_turns_a_part_on_the_edge_it_presses_on`.)
fn yielding(app: &mut App, rig: Rig, y: f32, c: f32, rate: f32, max: Option<f32>) -> Beam {
    let (post, rod) = beam_parts(app, y, 1);
    call(app, "entity.patch", json!({"entity": post, "component": "physics.Collider", "pointer": "/mask", "value": 0}));
    let m = mass(app, rod);
    let torque = m * rig.g() * HALF;
    let mut limits = json!({"yield_torque": c * torque, "bend_rate": rate});
    if let Some(max) = max {
        limits["max_bend"] = json!(max);
    }
    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(y), "stress": limits}));
    Beam { post, rod, weld, force: m * rig.g(), torque }
}

/// One more tick of the rule by hand, in f64: a beam that has bent `a` and whose weld yields
/// at `c` of its moment. The moment falls with the cosine of the bend, and the rest angle
/// moves by rate × dt × min(1, (torque − yield) / yield).
fn rule_step(a: f64, c: f64, rate: f64) -> f64 {
    let over = (a.cos() - c) / c;
    if over > 0.0 { a + rate * DT * over.min(1.0) } else { a }
}

/// How far the rule bends such a beam in `steps` judged ticks.
fn by_the_rule(c: f64, rate: f64, steps: u64) -> f64 {
    (0..steps).fold(0.0, |a, _| rule_step(a, c, rate))
}

/// The first step with which the rule has bent it `to` or further.
fn steps_by_the_rule(c: f64, rate: f64, to: f64) -> u64 {
    let (mut a, mut n) = (0.0, 0);
    while a < to {
        a = rule_step(a, c, rate);
        n += 1;
        assert!(n < 1_000_000, "the rule never bends it {to}");
    }
    n
}

/// The ticks at which a connector creaks, by its state alone: the tick its bend starts (it
/// had no `joint.Bending`) and every tick in which |bent| passed another 0.05 rad. `trace`
/// is (tick, bent before the tick, bent after it, bending before the tick).
fn creaks_by_the_state(trace: &[(u64, f32, f32, bool)]) -> Vec<u64> {
    let every = |x: f32| (x.abs() / CREAK_EVERY) as u32;
    trace.iter().filter(|(_, was, now, bending)| now != was && (!*bending || every(*now) != every(*was))).map(|t| t.0).collect()
}

/// One tick, and what it did to the bend of `weld`: (tick, bent before, bent after, whether
/// it was bending before).
fn traced(app: &mut App, weld: Entity) -> (u64, f32, f32, bool) {
    let (was, was_bending) = (bent(app, weld), bending(app, weld).is_some());
    step(app, 1);
    (app.world.tick, was, stress_of(app, weld).map_or(was, |s| s.bent), was_bending)
}

// ------------------------------------------------------------------------------------ the sign

/// The first thing to prove: a beam welded at its left end sags DOWN. The joint's load is the
/// wrench it applies to its second body; the load turns that body the other way, and the rest
/// angle is the angle of the second body against the first. So whichever body is the second,
/// and whichever end the weld is at, the free end goes down: `bent` is the angle the second
/// body has turned against the first, and the bodies follow it within a tick.
#[test]
fn a_beam_welded_at_its_left_end_sags_down() {
    for rig in RIGS {
        let mut seen = Vec::new();
        for (at_left, rod_asked_second) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let y = 0.1;
            let (post, rod, free_end) = if at_left {
                let (post, rod) = beam_parts(app, y, 1);
                (post, rod, [HALF, 0.0])
            } else {
                (post_at(app, [0.0005 + 0.01, y]), spawn(app, "rod_11", [-HALF, y], 1), [-HALF, 0.0])
            };
            let torque = mass(app, rod) * rig.g() * HALF;
            let (a, b) = if rod_asked_second { (post, rod) } else { (rod, post) };
            let weld = make(app, json!({"kind": "weld", "a": a, "b": b, "at": seam(y), "stress": {"yield_torque": 0.5 * torque}}));
            let (ja, jb, ..) = fixed(app, weld);
            let rod_second = jb == rod;
            assert!((ja == rod) != rod_second && (ja == post || jb == post));
            seen.push(rod_second);
            let tip0 = in_world(app, rod, free_end);
            step(app, 30);
            let (tip, rot) = (in_world(app, rod, free_end), tf(app, rod).rot);
            let what = format!(
                "{rig:?}, welded at its {} end, the rod the joint's {}",
                if at_left { "left" } else { "right" },
                if rod_second { "second" } else { "first" }
            );
            // 26 steps of a sixtieth of a radian at most: the free end is some 4 cm lower.
            assert!(tip[1] < tip0[1] - 0.03 && tip[1] > tip0[1] - 0.05, "{what}: its free end went from {tip0:?} to {tip:?}");
            assert!(if at_left { rot < -0.3 } else { rot > 0.3 }, "{what}: the rod turned {rot}");
            // `bent` is the turn of the second body against the first, and has its sign.
            let s = bent(app, weld);
            let turned = tf(app, jb).rot - tf(app, ja).rot;
            assert!((turned - s).abs() < 0.02 && s.abs() > 0.3, "{what}: bent {s}, the second body turned {turned} against the first");
            assert_eq!(s < 0.0, at_left == rod_second, "{what}: bent {s}");
            assert!(tf(app, post).rot == 0.0 && alive(app, weld));
        }
        // Both orders were there: the rod as the joint's second body and as its first.
        assert!(seen.contains(&true) && seen.contains(&false), "{rig:?}: {seen:?}");
    }
}

// ------------------------------------------------------------------------------------ the gate

/// The gate: a horizontal beam (m, L) welded at one end, its yield torque under m·g·L/2 and no
/// `max_bend`, sags and comes to rest where m·g·(L/2)·cos(angle) is the yield torque, within
/// three degrees. On the way it follows the rule tick by tick. At rest the world is asleep,
/// nothing says it is bending and nothing is written any more.
#[test]
fn a_beam_sags_to_where_its_moment_is_its_yield_torque() {
    for rig in RIGS {
        for (c, rate) in [(0.5f32, 1.0f32), (0.8, 3.0), (0.95, MAX_BEND_RATE)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (said, broke) = (hear_bent(app), ear(app));
            let b = yielding(app, rig, 0.1, c, rate, None);
            let analytic = c.acos();
            let what = format!("{rig:?}, yield {c} of the moment, {rate} rad/s");
            // The rule, tick by tick, while it is far from its end.
            step(app, FIRST - 1);
            assert_eq!(bent(app, b.weld), 0.0, "{what}: the quiet ticks");
            let mut at = 0;
            for steps in [1u64, 10, 30, 60] {
                step(app, steps - at);
                at = steps;
                let (got, rule) = (-bent(app, b.weld), by_the_rule(c as f64, rate as f64, steps) as f32);
                assert!((got - rule).abs() <= 0.005 * rule + 1e-5, "{what}: bent {got} after {steps} steps, the rule gives {rule}");
            }
            // To rest.
            let mut asleep_at = None;
            for _ in 0..6000 {
                step(app, 1);
                if sleeping(app, b.rod) {
                    asleep_at = Some(app.world.tick);
                    break;
                }
            }
            let asleep_at = asleep_at.unwrap_or_else(|| panic!("{what}: it never came to rest; bent {}", bent(app, b.weld)));
            let s = stress_of(app, b.weld).unwrap();
            let rot = tf(app, b.rod).rot;
            let off = (-s.bent - analytic).abs();
            assert!(off < THREE_DEGREES, "{what}: it rests at {} rad, the statics say {analytic}", -s.bent);
            assert!((rot - s.bent).abs() < 1e-4, "{what}: the rod is at {rot}, the weld bent {}", s.bent);
            // The moment where it rests is the yield torque: by the pose, and by what the joint read.
            near("m g (L/2) cos(angle)", b.torque * rot.cos(), c * b.torque, 0.001);
            near("the torque it read last", s.load.torque, c * b.torque, 0.001);
            assert!(alive(app, b.weld) && broke.borrow().is_empty(), "{what}: without a max_bend bending never breaks it");
            assert_eq!(
                said.borrow().iter().map(|h| (h.0, h.1)).collect::<Vec<_>>(),
                [(FIRST, b.post), (FIRST, b.rod)],
                "{what}: joint_bent, once"
            );
            eprintln!(
                "GATE sag, {what}: rests at {:.5} rad ({:.3} deg), the statics say {analytic:.5} ({:.5} deg off), asleep in tick {asleep_at}",
                -s.bent,
                (-s.bent).to_degrees(),
                off.to_degrees()
            );
            // At rest nothing is written.
            assert!(bending(app, b.weld).is_none(), "{what}: nothing that sleeps is bending");
            let versions =
                |app: &App| (app.world.store_version::<Stress>(), app.world.store_version::<Bending>(), app.world.store_version::<Joint>());
            let before = versions(app);
            step(app, 120);
            assert_eq!(versions(app), before, "{what}: a world at rest writes nothing");
            assert!(sleeping(app, b.rod) && bent(app, b.weld) == s.bent);
            assert_eq!(info(app, b.weld)["stress"]["bending"], false);
        }
    }
}

/// The gate: with a yield torque over m·g·L/2 the beam never moves. `bent` is exactly 0 in
/// every one of 600 ticks, the rest angle is the one it was made with, nothing is said or
/// heard, and the world goes to sleep; kept awake, the same over 600 solved ticks.
#[test]
fn a_yield_torque_over_its_moment_never_moves_it() {
    for rig in RIGS {
        for (c, awake) in [(1.1f32, false), (1.1, true), (1.02, true)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (said, broke) = (hear_bent(app), ear(app));
            let b = yielding(app, rig, 0.1, c, 1.0, Some(0.5));
            if awake {
                keep_awake(app, b.rod);
            }
            let (.., angle) = fixed(app, b.weld);
            for _ in 0..600 {
                step(app, 1);
                assert!(
                    bent(app, b.weld) == 0.0 && fixed(app, b.weld).4 == angle && bending(app, b.weld).is_none(),
                    "{rig:?} {c}: tick {}",
                    app.world.tick
                );
            }
            assert_eq!(sleeping(app, b.rod), !awake, "{rig:?} {c}: the world goes to sleep");
            assert!(tf(app, b.rod).rot.abs() < 1e-4 && alive(app, b.weld));
            assert!(said.borrow().is_empty() && broke.borrow().is_empty() && creaks(app).is_empty());
            let s = stress_of(app, b.weld).unwrap();
            near("the moment it carries", s.peak.torque, b.torque, 0.02);
            eprintln!(
                "GATE no bend, {rig:?}, yield {c} of the moment, awake {awake}: bent 0 over 600 ticks, peak torque {:.4} of the moment",
                s.peak.torque / b.torque
            );
        }
    }
}

/// The gate: with a `max_bend` under the angle it would rest at, the weld snaps in the tick
/// |bent| reaches it, which is the tick the rule gives; `joint_broke` goes to both bodies and
/// says why ("bent") and how far; the weld's break effect plays as a break at its limit does.
#[test]
fn with_a_max_bend_under_that_angle_it_snaps_and_says_why() {
    for rig in RIGS {
        for max in [0.2f32, 0.5, 1.0] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (said, broke) = (hear_bent(app), ear(app));
            let (c, rate) = (0.5f32, 1.0f32);
            assert!(max < c.acos());
            let b = yielding(app, rig, 0.1, c, rate, Some(max));
            let y0 = pos(app, b.rod)[1];
            // The step that reaches max_bend, by the rule.
            let steps = steps_by_the_rule(c as f64, rate as f64, max as f64);
            let mut trace = Vec::new();
            let mut broke_at = None;
            for _ in 0..FIRST + steps + 30 {
                let t = traced(app, b.weld);
                if !alive(app, b.weld) {
                    broke_at = Some(t.0);
                    break;
                }
                assert!(t.2.abs() < max, "{rig:?} max {max}: bent {} and it holds", t.2);
                trace.push(t);
            }
            let broke_at = broke_at.unwrap_or_else(|| panic!("{rig:?} max {max}: it did not snap"));
            assert!(
                broke_at.abs_diff(FIRST + steps - 1) <= 1,
                "{rig:?} max {max}: it snapped in tick {broke_at}, the rule gives {}",
                FIRST + steps - 1
            );
            let h = broke.borrow().clone();
            assert_eq!(h.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), [(broke_at, b.post), (broke_at, b.rod)], "{rig:?} max {max}");
            let data = &h[0].2;
            assert_eq!(h[1].2, *data);
            assert_eq!(
                (&data["why"], &data["kind"], &data["joint"], &data["a"], &data["b"]),
                (&json!("bent"), &json!("weld"), &json!(b.weld), &json!(b.post), &json!(b.rod))
            );
            let last = trace.last().unwrap().2;
            let at_break = f(&data["bent"]);
            assert!(
                at_break <= -max && at_break > -(max + rate / 60.0) - 1e-6 && at_break < last,
                "{rig:?} max {max}: bent {at_break} in joint_broke, {last} the tick before"
            );
            near("force in joint_broke", f(&data["force"]), b.force, 0.01);
            near("torque in joint_broke", f(&data["torque"]), b.torque * last.cos(), 0.02);
            // Said once that it bends, in the tick of the first step; then it broke.
            assert_eq!(said.borrow().iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), [(FIRST, b.post), (FIRST, b.rod)]);
            // Heard: the creaks its state gives, then the break of a weld at its limit.
            let heard: Vec<u64> = creaks(app).iter().map(|c| c.0).collect();
            assert_eq!(heard, creaks_by_the_state(&trace), "{rig:?} max {max}");
            assert_eq!(
                heard.len(),
                1 + ((max - 1e-4) / CREAK_EVERY) as usize,
                "{rig:?} max {max}: one when it starts, one for every 0.05 rad"
            );
            let fx = break_effects(app);
            assert_eq!((fx.len(), fx[0].0, fx[0].1.as_str(), fx[0].2), (1, broke_at, "break_weld", BREAK_STRENGTH), "{fx:?}");
            eprintln!(
                "GATE snap, {rig:?}, max_bend {max}: snapped in tick {broke_at} at bent {at_break:.4}, {} creaks before it",
                heard.len()
            );
            step(app, 10);
            assert!(pos(app, b.rod)[1] < y0 - 1e-4 && alive(app, b.rod) && bending(app, b.weld).is_none());
            assert_eq!(broke.borrow().len(), 2, "nothing is said twice");
        }
    }
}

/// What was heard: the creaks and the breaks of `effect.recent`, (tick, effect, strength).
fn sounds(app: &mut App) -> Vec<(u64, String, f32)> {
    let mut all: Vec<(u64, String, f32)> = creaks(app).into_iter().map(|c| (c.0, c.1, c.2)).collect();
    all.extend(break_effects(app).into_iter().map(|c| (c.0, c.1, c.2)));
    all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    all
}

/// The gate: a save at every tick of a sag and of the break that ends it, and of a sag that
/// comes to rest. Restored from each, the run goes on through the same states (the hash of
/// every tick, for a second; from the first save, to the end), says the same and is heard the
/// same. (The sag that comes to rest takes 7 s to sleep at `MAX_BEND_RATE`: every save run to
/// the end would be 100 000 ticks.)
#[test]
fn a_sag_and_its_snap_are_the_same_after_a_restore_at_any_tick() {
    const WINDOW: usize = 60;
    for rig in RIGS {
        // (what, yield of the moment, rate, max_bend, ticks)
        let cases: [(&str, f32, f32, Option<f32>, u64); 2] =
            [("a sag and the snap that ends it", 0.5, 1.0, Some(0.3), 40), ("a sag that comes to rest", 0.8, MAX_BEND_RATE, None, 450)];
        for (what, c, rate, max, ticks) in cases {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (bent_said, broke_said) = (hear_bent(app), ear(app));
            let b = yielding(app, rig, 0.1, c, rate, max);
            // What was said after tick `from`: (tick, name, to, data).
            let said = |from: u64| {
                let mut all: Vec<(u64, &'static str, Entity, Value)> =
                    bent_said.borrow().iter().map(|h| (h.0, "joint_bent", h.1, h.2.clone())).collect();
                all.extend(broke_said.borrow().iter().map(|h| (h.0, "joint_broke", h.1, h.2.clone())));
                all.retain(|s| s.0 > from);
                all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.2.cmp(&b.2)));
                all
            };
            // (tick, snapshot, hash): before the first tick and after every tick.
            let mut images = vec![(app.world.tick, app.snapshot().unwrap(), app.state_hash_hex())];
            for _ in 0..ticks {
                step(app, 1);
                images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex()));
            }
            let (all_said, all_heard) = (said(0), sounds(app));
            // The run is what it is meant to be.
            if max.is_some() {
                let broke_at =
                    all_said.iter().find(|s| s.1 == "joint_broke").unwrap_or_else(|| panic!("{rig:?} {what}: it did not break")).0;
                assert!(!alive(app, b.weld) && all_said.iter().any(|s| s.1 == "joint_broke" && s.3["why"] == "bent"), "{rig:?} {what}");
                assert!(broke_at + 5 <= ticks && broke_at > FIRST + 5, "{rig:?} {what}: it broke in tick {broke_at}");
            } else {
                assert!(
                    alive(app, b.weld) && sleeping(app, b.rod) && bending(app, b.weld).is_none(),
                    "{rig:?} {what}: bent {}, asleep {}",
                    bent(app, b.weld),
                    sleeping(app, b.rod)
                );
                near("where it rests", -bent(app, b.weld), c.acos(), 0.01);
            }
            assert!(all_said.len() >= 2 && all_heard.len() >= 4, "{rig:?} {what}: {all_heard:?}");
            // From every image: the same run.
            for k in 0..images.len() - 1 {
                bent_said.borrow_mut().clear();
                broke_said.borrow_mut().clear();
                app.restore(&images[k].1).unwrap();
                let from = images[k].0;
                assert_eq!(app.state_hash_hex(), images[k].2, "{rig:?} {what}: restored at tick {from}");
                // A second on from each (to the end from the first: the whole run).
                let to = if k == 0 { images.len() } else { (k + 1 + WINDOW).min(images.len()) };
                for (tick, _, hash) in &images[k + 1..to] {
                    step(app, 1);
                    assert_eq!(&app.state_hash_hex(), hash, "{rig:?} {what}: tick {tick} after a restore at tick {from}");
                }
                let until = images[to - 1].0;
                let expected: Vec<_> = all_said.iter().filter(|s| s.0 > from && s.0 <= until).cloned().collect();
                assert_eq!(said(from), expected, "{rig:?} {what}: what was said after a restore at tick {from}");
                // A restore empties the list of what was heard: what follows is heard again.
                let expected: Vec<_> = all_heard.iter().filter(|s| s.0 > from && s.0 <= until).cloned().collect();
                assert_eq!(sounds(app), expected, "{rig:?} {what}: what was heard after a restore at tick {from}");
            }
            eprintln!(
                "GATE restore, {rig:?}, {what}: restored at each of {ticks} ticks, the same hashes from each (for {WINDOW} ticks; to the end from the first)"
            );
        }
    }
}

// ------------------------------------------------------------------------------------ golden

/// A workshop where one weld sags to rest, one sags and snaps, a screw turns in its hole and
/// a bolt holds: the state after 240 ticks, what was said (`joint_bent`, `joint_broke`) and
/// when it creaked are one thing natively and in wasm (this test runs in both and holds the
/// same constants). Returns (hash, digest of what was said and heard, signals, creaks).
fn sags_of_a_workshop(rig: Rig) -> (String, String, usize, usize) {
    let mut e = engine(rig);
    let app = &mut e.app;
    let (bent_said, broke_said) = (hear_bent(app), ear(app));
    let g = rig.g();
    let moment = ROD_11 * g * HALF;
    // A weld that sags to 37 degrees and stays, and one that snaps at 0.3 rad.
    let rests = beam(app, rig, 0.1, json!({"stress": {"yield_torque": 0.8 * moment, "bend_rate": 3.0}}));
    let snaps = beam(app, rig, 0.3, json!({"stress": {"yield_torque": 0.5 * moment, "max_bend": 0.3}}));
    // A beam that holds, with a short rod screwed to its end that turns in its hole, and one
    // with a short rod bolted on that does not.
    let holds = beam(app, rig, 0.5, json!({"strength": 100.0 * ROD_11 * g}));
    let arm = spawn(app, "rod_5", [HALF + 0.07, 0.5], 2);
    let hang = ROD_5_KG * g * 0.02;
    let screw = make(
        app,
        json!({"kind": "screw", "a": arm, "b": holds.rod, "at": [HALF + 0.05, 0.5], "stress": {"yield_torque": 0.7 * hang, "bend_rate": 0.5}}),
    );
    let still = beam(app, rig, 0.7, json!({}));
    let arm2 = spawn(app, "rod_5", [HALF + 0.07, 0.7], 2);
    let bolt =
        make(app, json!({"kind": "bolt", "a": arm2, "b": still.rod, "at": [HALF + 0.05, 0.7], "stress": {"yield_torque": 1.2 * hang}}));
    step(app, 240);
    assert!(
        alive(app, rests.weld) && !alive(app, snaps.weld) && alive(app, holds.weld) && alive(app, screw) && alive(app, bolt),
        "{rig:?}"
    );
    assert!(
        bent(app, rests.weld) < -0.6 && bent(app, holds.weld) == 0.0 && bent(app, screw).abs() > 0.3 && bent(app, bolt) == 0.0,
        "{rig:?}: {} {} {} {}",
        bent(app, rests.weld),
        bent(app, holds.weld),
        bent(app, screw),
        bent(app, bolt)
    );
    let mut said: Vec<String> = bent_said.borrow().iter().map(|(tick, to, data)| format!("{tick} bent {to} {data}")).collect();
    said.extend(broke_said.borrow().iter().map(|(tick, to, data)| format!("{tick} broke {to} {data}")));
    let signals = said.len();
    let heard = creaks(app);
    said.extend(heard.iter().map(|(tick, effect, strength, on)| format!("{tick} {effect} {strength} {on}")));
    (app.state_hash_hex(), format!("{:016x}", gv_core::snapshot::fnv1a(said.join("\n").as_bytes())), signals, heard.len())
}

/// (state hash after 240 ticks, digest of what was said and heard, signals, creaks) with the
/// workshop's settings and with the defaults. Eight signals: `joint_bent` to both bodies of
/// the two welds and of the screw, `joint_broke` to both of the weld that snaps. Changed on
/// purpose in the stage 4 review fixes (were 0a3d65a7d2d2d781 / 820523dae9dfe847 and
/// 672ee53e86a0c4b7 / 6a53599393b82e6c): a bend turns what hangs on the connector at once
/// (bend.rs), so the sagging parts are where their welds' rest angles put them, and the bends,
/// creaks and the snap come at other ticks and loads; the counts are the same.
const GOLDEN_SAGS: [(&str, &str, usize, usize); 2] =
    [("2d3a3903cefe8397", "0a6d4cff633331b0", 8, 38), ("ea68c012f5164c28", "82f6f7386d505b0b", 8, 37)];

#[test]
fn golden_sags_of_a_workshop() {
    let got: Vec<(String, String, usize, usize)> = RIGS.iter().map(|rig| sags_of_a_workshop(*rig)).collect();
    let got: Vec<(&str, &str, usize, usize)> = got.iter().map(|(a, b, n, m)| (a.as_str(), b.as_str(), *n, *m)).collect();
    assert_eq!(got, GOLDEN_SAGS, "the sags of a workshop changed (native vs wasm drift, or a sim change)");
}

// ------------------------------------------------------------------------------------ the rules

/// Plastic: the bend stays when the load goes. A beam sags for half a second; with the gravity
/// gone it stays exactly where it is, and half a second later nothing says it is bending.
/// Under a load the other way it bends back, through straight and on: `bent` is the signed
/// sum. `joint.set {bent: 0}` puts the rest angle back, and the rod is level again a tick
/// later; nothing else takes a bend out (new limits and `reset_peak` leave it).
#[test]
fn a_bend_stays_when_the_load_goes_and_joint_set_takes_it_out() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let said = hear_bent(app);
        let b = yielding(app, rig, 0.1, 0.5, 1.0, None);
        keep_awake(app, b.rod);
        let (.., angle0) = fixed(app, b.weld);
        step(app, FIRST + 29);
        let sagged = bent(app, b.weld);
        assert!(sagged < -0.4 && sagged > -0.5, "{rig:?}: {sagged}");
        assert_eq!(info(app, b.weld)["stress"]["bending"], true);
        // The load goes.
        gravity(app, [0.0, 0.0]);
        for k in 1..=120u64 {
            step(app, 1);
            assert_eq!(bent(app, b.weld), sagged, "{rig:?}: no load, tick {k}");
            // The first tick still brings the rod to where the last step put the weld.
            if k > 1 {
                assert!((tf(app, b.rod).rot - sagged).abs() < 1e-4, "{rig:?}: the rod is at {}", tf(app, b.rod).rot);
            }
            assert_eq!(
                bending(app, b.weld),
                (k < BEND_PAUSE as u64).then_some(Bending { still: k as u16 }),
                "{rig:?}: tick {k} without a step"
            );
            assert_eq!(info(app, b.weld)["stress"]["bending"], false);
        }
        let moved = fixed(app, b.weld).4 - angle0;
        assert!((moved - sagged).abs() < 1e-6, "{rig:?}: the rest angle moved {moved}, it bent {sagged}");
        // New limits and a new peak leave the bend.
        let torque = b.torque;
        call(
            app,
            "joint.set",
            json!({"joint": b.weld, "stress": {"yield_torque": 0.5 * torque, "break_force": 100.0}, "reset_peak": true}),
        );
        assert_eq!(bent(app, b.weld), sagged);
        // A load the other way: it bends back, through straight and on.
        gravity(app, [0.0, rig.g()]);
        let mut through = false;
        for _ in 0..80 {
            let before = bent(app, b.weld);
            step(app, 1);
            assert!(bent(app, b.weld) >= before, "{rig:?}: it bends the way the load pushes");
            through |= before < 0.0 && bent(app, b.weld) >= 0.0;
        }
        let up = bent(app, b.weld);
        assert!(through && up > 0.3, "{rig:?}: bent {up} under a load the other way");
        assert!((tf(app, b.rod).rot - up).abs() < 0.02);
        // Said again: the second bend started more than half a second after the first ended.
        assert_eq!(said.borrow().len(), 4, "{rig:?}: {:?}", said.borrow());
        // Straightened.
        gravity(app, [0.0, 0.0]);
        step(app, 2);
        let up = bent(app, b.weld);
        let r = call(app, "joint.set", json!({"joint": b.weld, "bent": 0.0}));
        assert_eq!((f(&r["stress"]["bent"]), &r["stress"]["bending"]), (0.0, &json!(false)), "{r}");
        assert!(bending(app, b.weld).is_none(), "a bend that was put somewhere is over");
        // The rest angle is back to within what the sums of the steps round to.
        let back = (fixed(app, b.weld).4 - angle0).abs();
        assert!(back < 1e-5, "{rig:?}: the rest angle is {back} rad from where it was made");
        step(app, 1);
        assert!(tf(app, b.rod).rot.abs() < 1e-3, "{rig:?}: the rod is level a tick later: {} (it was at {up})", tf(app, b.rod).rot);
        let (v, w) = speed(app, b.rod);
        step(app, 30);
        assert!(bent(app, b.weld) == 0.0 && tf(app, b.rod).rot.abs() < 1e-4 && alive(app, b.weld));
        eprintln!(
            "MEASURED straightened, {rig:?}: rest angle {back:.2e} rad off after {:.3} rad down and {up:.3} rad up; the rod at {v:.4} m/s, {w:.4} rad/s after the tick that brought it back",
            -sagged
        );
    }
}

/// `joint.set {bent}` moves a body in one tick, and that is no blow to its weld: no quiet
/// ticks follow it. A beam whose weld breaks a tenth over its weight and its moment, and does
/// not bend, is put half a radian down and, half a second later, straight again, under its
/// load: the tick that brings the rod there reads the load within a few percent of the
/// static one, the count stays at 0 and the weld holds.
#[test]
fn putting_a_bend_somewhere_is_no_blow() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let broke = ear(app);
        let b = beam(app, rig, 0.1, json!({}));
        call(app, "joint.set", json!({"joint": b.weld, "stress": {"break_force": 1.1 * b.force, "break_torque": 1.1 * b.torque}}));
        keep_awake(app, b.rod);
        step(app, 30);
        let mut line = String::new();
        for to in [-0.5f32, 0.0] {
            call(app, "joint.set", json!({"joint": b.weld, "bent": to}));
            assert_eq!(stress_of(app, b.weld).unwrap().quiet, 0, "{rig:?}: no quiet ticks");
            // What the weld carries with the rod at `to`: its weight, and its moment by the cosine.
            let (force, torque) = (b.force, b.torque * to.cos());
            let (mut worst_f, mut worst_t) = (0.0f32, 0.0f32);
            for k in 1..=30 {
                step(app, 1);
                let s = stress_of(app, b.weld).unwrap_or_else(|| panic!("{rig:?}: the weld broke {k} ticks after it was put at {to}"));
                assert_eq!(s.over, 0, "{rig:?}: tick {k} after it was put at {to}: {s:?}");
                let (rf, rt) = (s.load.force / force, s.load.torque / torque);
                if k <= 2 {
                    line += &format!(" at {to} tick {k}: force {rf:.4}, torque {rt:.4} of the static load;");
                }
                (worst_f, worst_t) = (worst_f.max((rf - 1.0).abs()), worst_t.max((rt - 1.0).abs()));
            }
            // Measured: the torque 2.1 % (workshop) and 3.5 % (defaults) off at most, in the first
            // tick; exact from the second. The force is exact.
            assert!(worst_f < 0.06 && worst_t < 0.06, "{rig:?}: put at {to}, the load read {worst_f} and {worst_t} off the static one");
            assert!((tf(app, b.rod).rot - to).abs() < 1e-4 && bent(app, b.weld) == to);
        }
        assert!(alive(app, b.weld) && broke.borrow().is_empty());
        eprintln!("MEASURED put, {rig:?}:{line}");
    }
}

/// A beam with a weight welded on its end, for which the torque at the post wobbles as the
/// sag slows down. `yield_torque` and `break_torque` of `limits` are parts of the moment at
/// the post. Returns (post, rod, weight, weld at the post, the moment at the post).
fn loaded(app: &mut App, rig: Rig, limits: Value) -> (Entity, Entity, Entity, Entity, f32) {
    let (post, rod) = beam_parts(app, 0.1, 1);
    // The post lets the rod through, as in [`yielding`].
    call(app, "entity.patch", json!({"entity": post, "component": "physics.Collider", "pointer": "/mask", "value": 0}));
    let d = 2.0 * HALF + 0.0005 + 0.01;
    let weight = spawn(app, "weight", [d, 0.1], 1);
    let torque = (mass(app, rod) * HALF + mass(app, weight) * d) * rig.g();
    let mut limits = limits;
    for key in ["yield_torque", "break_torque"] {
        if let Some(part) = limits.get(key).and_then(Value::as_f64) {
            limits[key] = json!(part as f32 * torque);
        }
    }
    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": limits}));
    make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [2.0 * HALF, 0.1]}));
    (post, rod, weight, weld, torque)
}

/// `joint_bent` is sent to both bodies in the tick a bend starts, with the connector, where it
/// is, the torque that bent it and the first step; and not again while the bend goes on.
/// "Goes on" is not "the tick before made a step": as a sag slows down the torque wobbles
/// around the yield torque and single ticks make no step (counted here: a bend that would
/// have "started" several times by the letter). A bend that paused for under half a second
/// goes on; one that starts later than that is said again.
#[test]
fn joint_bent_is_said_once_when_a_bend_starts() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let said = hear_bent(app);
        let (post, rod, _, weld, torque) = loaded(app, rig, json!({"yield_torque": 0.6}));
        keep_awake(app, rod);
        // The sag, tick by tick: the steps, and the steps after a tick without one.
        let (mut steps, mut by_the_letter, mut longest_gap, mut gap) = (0, 0, 0u64, None::<u64>);
        for _ in 0..1200 {
            let t = traced(app, weld);
            if t.2 != t.1 {
                steps += 1;
                if gap != Some(0) {
                    by_the_letter += 1;
                    longest_gap = longest_gap.max(gap.unwrap_or(0));
                }
                gap = Some(0);
            } else if let Some(g) = gap.as_mut() {
                *g += 1;
            }
        }
        let h = said.borrow().clone();
        assert_eq!(
            h.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
            [(FIRST, post), (FIRST, rod)],
            "{rig:?}: once, to both bodies, in the tick of the first step"
        );
        let data = &h[0].2;
        assert_eq!(h[1].2, *data);
        assert_eq!(
            (&data["joint"], &data["kind"], &data["a"], &data["b"]),
            (&json!(weld), &json!("weld"), &json!(post), &json!(rod)),
            "{data}"
        );
        let at: [f32; 2] = serde_json::from_value(data["pos"].clone()).unwrap();
        assert!(dist(at, seam(0.1)) < 1e-4, "{at:?}");
        // The defaults' solver reads two welds made in one go up to a third off for a few ticks.
        near("torque in joint_bent", f(&data["torque"]), torque, if rig == Rig::Workshop { 0.01 } else { 0.4 });
        let first = f(&data["bent"]);
        assert!((-DEFAULT_BEND_RATE / 60.0 - 1e-6..0.0).contains(&first), "the first step: {first}");
        assert!(
            by_the_letter >= 2 && longest_gap < BEND_PAUSE as u64,
            "{rig:?}: {by_the_letter} starts by the letter, the longest gap {longest_gap} ticks"
        );
        near("where it ends", -bent(app, weld), 0.6f32.acos(), 0.01);
        eprintln!(
            "MEASURED joint_bent, {rig:?}: {steps} steps in 1200 ticks, {by_the_letter} of them after a tick without one (gaps of {longest_gap} ticks at most), said once"
        );
        // Half a second and more without a step: over. The next bend is said again, and heard.
        gravity(app, [0.0, 0.0]);
        step(app, BEND_PAUSE as u64 + 2);
        assert!(bending(app, weld).is_none());
        let heard = creaks(app).len();
        gravity(app, [0.0, -2.0 * rig.g()]);
        let t0 = app.world.tick;
        step(app, 20);
        let h = said.borrow();
        assert_eq!(h.len(), 4, "{rig:?}: {:?}", h.iter().map(|x| x.0).collect::<Vec<_>>());
        assert!(h[2].0 > t0 && h[2].0 <= t0 + 3 && (h[2].1, h[3].1) == (post, rod));
        let now = creaks(app);
        assert!(now.len() > heard && now[heard].0 == h[2].0, "{rig:?}: a bend that starts creaks: {:?}", &now[heard..]);
    }
}

/// Heard: `bend_weld` for a weld, the common `bend` for a screw and a bolt, when the bend
/// starts and again each time `bent` has passed another 0.05 rad, decided from the state
/// alone. As strong as it bends fast: 0.5 when it creeps, 1 at the full `bend_rate`. The same
/// with a frame after every tick, without frames and without any audio; and the state is the
/// same in all three.
#[test]
fn it_creaks_when_it_starts_and_for_every_twentieth_of_a_radian() {
    for rig in RIGS {
        let mut runs: Vec<(String, Vec<Creak>)> = Vec::new();
        for ears in ["frames", "no frames", "no audio"] {
            let mut e = engine(rig);
            if ears == "no audio" {
                drop(e.app.world.take_runtime::<gv_audio::AudioRuntime>());
            }
            let b = yielding(&mut e.app, rig, 0.1, 0.5, 1.0, None);
            let mut fixed_ones = vec![(b.weld, "weld", "bend_weld")];
            // A short rod on a screw at a beam's end, and one on a bolt: they turn in their holes.
            let hang = ROD_5_KG * rig.g() * 0.02;
            for (kind, y) in [("screw", 0.3), ("bolt", 0.5)] {
                let carrier = beam(&mut e.app, rig, y, json!({}));
                let arm = spawn(&mut e.app, "rod_5", [HALF + 0.07, y], 2);
                let j = make(
                    &mut e.app,
                    json!({"kind": kind, "a": arm, "b": carrier.rod, "at": [HALF + 0.05, y], "stress": {"yield_torque": 0.5 * hang}}),
                );
                fixed_ones.push((j, kind, "bend"));
            }
            let mut traces: Vec<Vec<(u64, f32, f32, bool)>> = vec![Vec::new(); 3];
            let mut speeds: Vec<Vec<(u64, f32)>> = vec![Vec::new(); 3];
            for _ in 0..150 {
                let before: Vec<(f32, bool)> = fixed_ones.iter().map(|x| (bent(&e.app, x.0), bending(&e.app, x.0).is_some())).collect();
                step(&mut e.app, 1);
                if ears == "frames" {
                    frame(&mut e);
                }
                for (i, x) in fixed_ones.iter().enumerate() {
                    let s = stress_of(&e.app, x.0).unwrap();
                    traces[i].push((e.app.world.tick, before[i].0, s.bent, before[i].1));
                    // How fast the rule bends it at the torque it read: 0..=1 of its rate.
                    let y = s.yield_torque.unwrap();
                    speeds[i].push((e.app.world.tick, ((s.load.torque - y) / y).clamp(0.0, 1.0)));
                }
            }
            let app = &mut e.app;
            let all = creaks(app);
            for (i, (j, kind, effect)) in fixed_ones.iter().enumerate() {
                let mine: Vec<&(u64, String, f32, Value)> = all.iter().filter(|c| c.3 == json!(j)).collect();
                let expected = creaks_by_the_state(&traces[i]);
                assert_eq!(mine.iter().map(|c| c.0).collect::<Vec<_>>(), expected, "{rig:?} {ears}: the creaks of the {kind}");
                assert!(expected.len() >= 5 && expected[0] == FIRST, "{rig:?} {kind}: {expected:?}");
                for c in &mine {
                    assert_eq!(c.1, *effect, "{rig:?}: a {kind} plays {effect}");
                    let speed = speeds[i].iter().find(|s| s.0 == c.0).unwrap().1;
                    let strength = BEND_STRENGTH + (1.0 - BEND_STRENGTH) * speed;
                    assert!(
                        (c.2 - strength).abs() < 1e-3 && (BEND_STRENGTH..=1.0).contains(&c.2),
                        "{rig:?} {kind}: strength {} at tick {}, {strength} by its speed",
                        c.2,
                        c.0
                    );
                }
                // The first among the strongest (the torque is at about twice the yield); the last weaker.
                assert!(
                    mine[0].2 > 0.8 && mine.last().unwrap().2 < mine[0].2,
                    "{rig:?} {kind}: {:?}",
                    mine.iter().map(|c| c.2).collect::<Vec<_>>()
                );
            }
            if ears == "frames" {
                let of_weld: Vec<f32> = all.iter().filter(|c| c.1 == "bend_weld").map(|c| c.2).collect();
                eprintln!(
                    "MEASURED creaks, {rig:?}: the weld creaked {} times in 150 ticks (bent {:.3}), strength {:.3} at first, {:.3} at last",
                    of_weld.len(),
                    bent(app, b.weld),
                    of_weld[0],
                    of_weld[of_weld.len() - 1]
                );
            }
            runs.push((app.state_hash_hex(), all));
        }
        assert!(runs[0] == runs[1] && runs[0] == runs[2], "{rig:?}: the state and the creaks do not depend on frames or audio");
    }
}

/// A bending joint is never at rest. At 0.01 rad/s a beam moves a hundredth of a millimetre a
/// tick and has no speed to speak of, and yet it does not fall asleep while its weld is over
/// its yield torque: the sag goes on until it is within three degrees of its end (some 12 000
/// ticks, as the rule gives), every step the way the load pushes.
#[test]
fn a_slow_bend_does_not_fall_asleep_before_its_end() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let (c, rate) = (0.5f32, 0.01f32);
        let b = yielding(app, rig, 0.1, c, rate, None);
        let end = c.acos() - THREE_DEGREES;
        let by_rule = steps_by_the_rule(c as f64, rate as f64, end as f64);
        step(app, FIRST - 1);
        let (mut ticks, mut fastest, mut idle) = (0u64, 0.0f32, 0u64);
        while -bent(app, b.weld) < end {
            let before = bent(app, b.weld);
            step(app, 100);
            ticks += 100;
            let now = bent(app, b.weld);
            assert!(now < before, "{rig:?}: after {ticks} ticks it stopped at {now}, short of {end}");
            assert!(
                !sleeping(app, b.rod) && bending(app, b.weld) == Some(Bending { still: 0 }),
                "{rig:?}: asleep after {ticks} ticks at {now}"
            );
            let (v, w) = speed(app, b.rod);
            fastest = fastest.max(w).max(v);
            idle += u64::from(!load(app, b.weld).2);
            assert!(ticks < 20_000, "{rig:?}: still at {now} after {ticks} ticks");
        }
        assert_eq!(idle, 0, "{rig:?}: the solver worked on it in every tick looked at");
        assert!(ticks.abs_diff(by_rule) <= by_rule / 50 + 100, "{rig:?}: {ticks} ticks to within three degrees, the rule gives {by_rule}");
        eprintln!(
            "MEASURED slow bend, {rig:?}: within three degrees of its end after {ticks} ticks (the rule: {by_rule}), never asleep, fastest {fastest:.2e} (m/s, rad/s)"
        );
    }
}

/// The energy of bodies: kinetic, and their height against gravity `g`.
fn energy(app: &mut App, bodies: &[Entity], g: f32) -> (f64, f64) {
    let (mut kin, mut pot) = (0.0, 0.0);
    for b in bodies {
        kin += kinetic(app, *b);
        pot += (mass(app, *b) * g) as f64 * pos(app, *b)[1] as f64;
    }
    (kin, pot)
}

/// Bending adds no energy. Through a sag the bodies go down and have next to no speed: what
/// their height loses is gone (it is the work of bending the weld), and the sum of height and
/// motion never rises from one tick to the next. Of what the height lost, the part that is ever
/// motion is nothing for a beam alone (the solver moves it by correcting its position), a
/// ten-thousandth with a weight welded on its end under the workshop's settings, and a
/// hundredth under the defaults, where a chain of two welds swings a little while the first
/// one gives. The break that ends the sag throws nothing: in its tick the bodies have what
/// the sag gave them, and after it what a fall adds to that.
#[test]
fn bending_adds_no_energy() {
    for rig in RIGS {
        for with_weight in [false, true] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let broke = ear(app);
            let (bodies, weld) = if with_weight {
                let (_, rod, weight, weld, torque) = loaded(app, rig, json!({}));
                // Settled first (the defaults' solver swings two welds made in one go).
                step(app, 60);
                call(app, "joint.set", json!({"joint": weld, "stress": {"yield_torque": 0.6 * torque, "max_bend": 0.4, "quiet": 0}}));
                (vec![rod, weight], weld)
            } else {
                let b = yielding(app, rig, 0.1, 0.5, 1.0, Some(0.4));
                (vec![b.rod], b.weld)
            };
            let g = rig.g();
            let total: f32 = bodies.iter().map(|b| mass(app, *b)).sum();
            let (k0, p0) = energy(app, &bodies, g);
            let scale = p0.abs().max(1e-9);
            let (mut sum, mut kin_max, mut broke_at, mut after) = (k0 + p0, k0, None, 0u64);
            let (mut kin_at_break, mut fell, mut worst_rise) = (0.0f64, 0.0f64, 0.0f64);
            for _ in 0..200 {
                step(app, 1);
                let (kin, pot) = energy(app, &bodies, g);
                worst_rise = worst_rise.max(kin + pot - sum);
                sum = kin + pot;
                if broke_at.is_none() && !alive(app, weld) {
                    broke_at = Some(app.world.tick);
                    (kin_at_break, fell) = (kin, p0 - pot);
                } else if broke_at.is_none() {
                    kin_max = kin_max.max(kin);
                } else {
                    after += 1;
                    // k ticks of free fall on top of what they had: every body is faster by g·k·dt.
                    let v = (g as f64) * after as f64 * DT;
                    let fall = 0.5 * total as f64 * v * v;
                    let most = (kin_at_break.sqrt() + fall.sqrt()).powi(2);
                    assert!(
                        kin <= most * 1.05 + 1e-12,
                        "{rig:?} weight {with_weight}: {after} ticks after the break {kin:e} J, a fall from what it had gives {most:e}"
                    );
                    if after == 10 {
                        break;
                    }
                }
            }
            let broke_at = broke_at.unwrap_or_else(|| panic!("{rig:?} weight {with_weight}: it did not break"));
            assert_eq!(broke.borrow()[0].2["why"], "bent");
            eprintln!(
                "MEASURED energy, {rig:?}, weight {with_weight}: the sag lost {fell:.3e} J of height, kinetic energy {kin_max:.2e} J at most through it ({:.1e} of it) and {kin_at_break:.2e} J in the tick of the break (tick {broke_at}); the sum rose by {:.1e} of the height's energy in a tick at most",
                kin_max / fell,
                worst_rise / scale
            );
            // Never up, to within the rounding of the sum.
            assert!(worst_rise <= 1e-6 * scale, "{rig:?} weight {with_weight}: the energy rose by {worst_rise:e} J in a tick");
            // The sag is slow: the bodies move with a small part of what their height lost.
            // Measured: 2e-19 and 4e-18 (a beam alone), 1.2e-4 (a weight on it, the workshop's
            // settings), 1.3e-2 (the same with the defaults: the two welds swing).
            let part = if !with_weight {
                1e-9
            } else if rig == Rig::Workshop {
                1e-3
            } else {
                5e-2
            };
            assert!(
                fell > 0.0 && kin_max < part * fell,
                "{rig:?} weight {with_weight}: {kin_max:e} J of motion at most, {fell:e} J of height lost"
            );
            // In the tick it lets go the bodies have what the sag gave them, no more.
            assert!(
                kin_at_break <= kin_max * 1.5 + 1e-12,
                "{rig:?} weight {with_weight}: {kin_at_break:e} J in the tick of the break, {kin_max:e} before"
            );
        }
    }
}

/// The fixed joint is edited in place: through a sag the weld is the same entity with the
/// same joint in the solver, no joint is removed or made, and its load is measured in every
/// next tick: the moment at the angle the tick before left it at (the rod is turned with the
/// joint, in the tick of the step). And where the two parts
/// meet stays where they meet: the weld point on the one is the weld point on the other, to
/// a hundredth of a millimetre, and where `joint.info` (and the weld's mark) puts it.
#[test]
fn the_joint_is_edited_in_place_and_the_parts_still_meet_at_the_weld() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let b = yielding(app, rig, 0.1, 0.5, 1.0, None);
        step(app, FIRST - 1);
        let handle = app.world.resource::<PhysicsState>().joint_handle(b.weld).unwrap();
        let count = |app: &App| (app.world.store::<Joint>().len(), app.world.resource::<PhysicsState>().world.impulse_joints.len());
        let joints = count(app);
        let (ja, jb, anchor_a, anchor_b, _) = fixed(app, b.weld);
        let mut apart = 0.0f32;
        for k in 0..90 {
            let before = bent(app, b.weld);
            step(app, 1);
            let now = bent(app, b.weld);
            assert!(now < before, "{rig:?}: step {k}");
            assert_eq!(app.world.resource::<PhysicsState>().joint_handle(b.weld), Some(handle), "{rig:?}: the same joint in the solver");
            assert_eq!(count(app), joints, "{rig:?}: no joint made or removed");
            // The load of this tick: the moment at the angle the tick before left.
            let (force, torque, solved) = load(app, b.weld);
            assert!(solved, "{rig:?}: step {k}");
            near("the force it carries", force, b.force, 0.01);
            near("the torque it carries", torque, b.torque * before.cos(), 0.01);
            // The rod is where this tick's step turned it (a bend turns the side it moves at
            // once, in the tick: stage 4 review), and has no speed.
            assert!((tf(app, b.rod).rot - now).abs() < 1e-4, "{rig:?}: the rod at {}, the weld bent {now}", tf(app, b.rod).rot);
            let (v, w) = speed(app, b.rod);
            assert!(v < 1e-4 && w < 1e-3, "{rig:?}: the rod moves at {v} m/s, {w} rad/s");
            // The parts still meet at the weld.
            let (on_a, on_b) = (in_world(app, ja, anchor_a), in_world(app, jb, anchor_b));
            apart = apart.max(dist(on_a, on_b));
            let shown: [f32; 2] = serde_json::from_value(info(app, b.weld)["pos"].clone()).unwrap();
            assert!(
                dist(on_a, on_b) < 1e-5 && dist(shown, seam(0.1)) < 1e-5 && dist(shown, on_a) < 1e-6,
                "{rig:?}: step {k}: {on_a:?} {on_b:?} {shown:?}"
            );
        }
        assert!(bent(app, b.weld) < -0.9);
        eprintln!(
            "MEASURED weld point, {rig:?}: the two parts' weld points {apart:.2e} m apart at most through {:.2} rad of sag",
            -bent(app, b.weld)
        );
    }
}

/// The short form. `strength` gives a weld `break_force` = strength, `break_torque` =
/// strength × 5.5 mm, a yield torque of half that, 1 rad/s and a `max_bend` of 0.5 rad: a weld
/// that part B's rule held (its break torque a tenth over the moment) now sags for most of a
/// second and snaps, and holds without bending from twice the moment up. In between it sags
/// and holds. A screw and a bolt get no yield from `strength`: they hold or let go.
/// `stress {..}` states everything itself: without a `yield_torque` in it nothing bends.
#[test]
fn strength_gives_a_weld_a_yield_torque_and_a_screw_none() {
    assert_eq!((WELD_YIELD_PART, DEFAULT_BEND_RATE, WELD_MAX_BEND), (0.5, 1.0, 0.5));
    for rig in RIGS {
        // (the break torque as a multiple of the beam's moment, what becomes of it)
        for (k, fate) in [(1.1f32, "snaps"), (1.9, "sags"), (2.2, "holds")] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (said, broke) = (hear_bent(app), ear(app));
            let (post, rod) = beam_parts(app, 0.1, 1);
            let torque = mass(app, rod) * rig.g() * HALF;
            let strength = k * torque / WELD_ARM;
            let r = call(app, "joint.make", json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "strength": strength}));
            let weld = ent(&r["connector"]);
            let s = &r["stress"];
            near("break_force", f(&s["break_force"]), strength, 1e-6);
            near("break_torque", f(&s["break_torque"]), k * torque, 1e-5);
            near("yield_torque", f(&s["yield_torque"]), 0.5 * k * torque, 1e-5);
            assert_eq!((f(&s["bend_rate"]), f(&s["max_bend"]), f(&s["bent"]), &s["bending"]), (1.0, 0.5, 0.0, &json!(false)), "{s}");
            keep_awake(app, rod);
            let mut gone = None;
            for _ in 0..600 {
                step(app, 1);
                if gone.is_none() && !alive(app, weld) {
                    gone = Some(app.world.tick);
                }
            }
            match fate {
                "snaps" => {
                    let at = gone.unwrap_or_else(|| panic!("{rig:?}: a weld at {k} of the moment holds"));
                    let h = broke.borrow();
                    assert_eq!((h.len(), &h[0].2["why"]), (2, &json!("bent")), "{rig:?}: {:?}", h[0].2);
                    assert!(f(&h[0].2["bent"]) <= -0.5 && said.borrow().len() == 2);
                    // It sags for most of a second: at 1 rad/s at most, slower as the moment falls.
                    assert!((FIRST + 30..FIRST + 60).contains(&at), "{rig:?}: it snapped in tick {at}");
                    eprintln!(
                        "MEASURED short form, {rig:?}: break torque {k} of the moment: sags from tick {FIRST}, snaps in tick {at} ({:.2} s)",
                        (at - FIRST) as f32 / 60.0
                    );
                }
                "sags" => {
                    // The yield torque is 0.95 of the moment: it rests at acos(0.95), under max_bend.
                    assert!(gone.is_none() && broke.borrow().is_empty(), "{rig:?}: {:?}", broke.borrow());
                    let got = -bent(app, weld);
                    assert!(got > 0.25 && got < 0.95f32.acos() + 1e-3, "{rig:?}: bent {got}, it rests at {}", 0.95f32.acos());
                    assert_eq!(said.borrow().len(), 2);
                }
                _ => {
                    assert!(gone.is_none() && broke.borrow().is_empty() && said.borrow().is_empty());
                    assert!(bent(app, weld) == 0.0 && stress_of(app, weld).unwrap().over == 0, "{rig:?}");
                }
            }
        }
        // A screw and a bolt: `strength` gives no yield torque, and under it they do not turn.
        for kind in ["screw", "bolt"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let broke = ear(app);
            let b = beam(app, rig, 0.1, json!({}));
            let hole = [HALF + 0.05, 0.1];
            let arm = spawn(app, "rod_5", [hole[0] + 0.02, 0.1], 2);
            let hang = mass(app, arm) * rig.g() * 0.02;
            let arm_of_kind = gravivarg::joint::stress::arm(kind).unwrap();
            // Its break torque half over what hangs on it: a weld would sag and snap.
            let r = call(app, "joint.make", json!({"kind": kind, "a": arm, "b": b.rod, "at": hole, "strength": 1.5 * hang / arm_of_kind}));
            let s = &r["stress"];
            assert_eq!((&s["yield_torque"], f(&s["bend_rate"]), &s["max_bend"]), (&Value::Null, 0.0, &Value::Null), "{rig:?} {kind}: {s}");
            let j = ent(&r["connector"]);
            keep_awake(app, arm);
            step(app, 300);
            assert!(alive(app, j) && broke.borrow().is_empty(), "{rig:?} {kind}: {:?}", broke.borrow().first());
            // It did not turn in its hole (the defaults' solver lets it hang 0.005 rad low).
            assert!(bent(app, j) == 0.0 && tf(app, arm).rot.abs() < 0.01, "{rig:?} {kind}: the arm at {}", tf(app, arm).rot);
            let peak = stress_of(app, j).unwrap().peak.torque / hang;
            assert!(peak > 0.9 && peak < 1.5, "{rig:?} {kind}: its torque peaked at {peak} of what hangs on it");
            // With a yield torque stated it turns in its hole.
            call(app, "joint.set", json!({"joint": j, "stress": {"yield_torque": 0.5 * hang}}));
            step(app, 60);
            assert!(bent(app, j).abs() > 0.3 && tf(app, arm).rot < -0.3, "{rig:?} {kind}: bent {}", bent(app, j));
        }
        // A weld whose `stress` states its break torque and no yield torque: a tenth over the
        // moment it holds as in part B, and does not bend.
        let mut e = engine(rig);
        let app = &mut e.app;
        let b = beam(app, rig, 0.1, json!({}));
        call(app, "joint.set", json!({"joint": b.weld, "stress": {"break_force": 1.1 * b.force, "break_torque": 1.1 * b.torque}}));
        keep_awake(app, b.rod);
        step(app, 600);
        let s = stress_of(app, b.weld).unwrap();
        assert!(
            alive(app, b.weld) && s.bent == 0.0 && s.yield_torque.is_none() && s.bend_rate == 0.0 && s.max_bend.is_none(),
            "{rig:?}: {s:?}"
        );
    }
}

/// A weld that bends breaks by force or torque all the same, and says which: the break has
/// the tick. A sagging beam whose gravity doubles between two ticks is over its break torque:
/// in the first tick over it (one of `hold` two) it still bends, in the second it breaks and
/// makes no step, and `joint_broke` says "torque" and how far it had bent. What `joint.break`
/// asks for says "asked"; a force limit says "force".
#[test]
fn a_break_says_why_and_a_bending_weld_breaks_all_the_same() {
    for rig in RIGS {
        for why in ["torque", "force", "asked"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let broke = ear(app);
            let (post, rod) = beam_parts(app, 0.1, 1);
            let (force, torque) = (mass(app, rod) * rig.g(), mass(app, rod) * rig.g() * HALF);
            let mut limits = json!({"yield_torque": 0.5 * torque});
            match why {
                "torque" => limits["break_torque"] = json!(1.5 * torque),
                "force" => limits["break_force"] = json!(1.5 * force),
                _ => {}
            }
            let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": limits}));
            step(app, FIRST + 14);
            let sagging = bent(app, weld);
            assert!(sagging < -0.2 && alive(app, weld));
            if why == "asked" {
                call(app, "joint.break", json!({"joint": weld}));
            } else {
                gravity(app, [0.0, -2.0 * rig.g()]);
            }
            let t0 = app.world.tick;
            let mut last = sagging;
            let mut steps = 0;
            while alive(app, weld) {
                step(app, 1);
                if let Some(s) = stress_of(app, weld) {
                    steps += u32::from(s.bent != last);
                    last = s.bent;
                }
                assert!(app.world.tick < t0 + 10, "{rig:?} {why}: it does not break");
            }
            let h = broke.borrow();
            assert_eq!((h.len(), &h[0].2["why"]), (2, &json!(why)), "{rig:?}: {:?}", h[0].2);
            // Asked for: the next tick, without a step. Over a limit: `hold` ticks, and it bent in
            // all of them but the one it broke in.
            assert_eq!((app.world.tick - t0, steps), if why == "asked" { (1, 0) } else { (2, 1) }, "{rig:?} {why}");
            assert_eq!(f(&h[0].2["bent"]), last, "{rig:?} {why}: no step in the tick of the break");
        }
    }
}

/// A blow dents a weld. The rule has no `hold`: one tick over the yield torque is one step.
/// A beam whose weld yields at three times its moment gets an impulse on its free end that
/// the weld has to take in one tick: the weld reads the blow in that tick and gives by
/// `bend_rate` × dt × min(1, (torque − yield) / yield), once; it says `joint_bent` and creaks
/// like any bend that starts, and then it holds where the blow left it. A blow under the
/// yield torque leaves nothing.
///
/// With the workshop's settings only: with the defaults' four solver iterations a joint's
/// load is that of the last pass, and an impulse given between two ticks is spent in the
/// first (docs/systems/physics.md, "Several solver iterations"). A blow of a body that lands
/// is read there too: the links that fall on a beam in `golden_breaks_of_a_workshop`
/// (tests/joint_stress.rs) leave its weld one step of a sixtieth of a radian.
#[test]
fn a_blow_over_the_yield_torque_dents_a_weld() {
    for rig in [Rig::Workshop] {
        let mut e = engine(rig);
        let app = &mut e.app;
        let (said, broke) = (hear_bent(app), ear(app));
        let b = yielding(app, rig, 0.1, 3.0, 1.0, None);
        let yields = 3.0 * b.torque;
        keep_awake(app, b.rod);
        step(app, 30);
        // The impulse on the free end that turns the weld with `k` times the beam's moment for
        // a tick (on top of the moment).
        let hit = |app: &mut App, k: f32| {
            let impulse = k * b.torque * DT as f32 / (2.0 * HALF);
            let tip = in_world(app, b.rod, [HALF, 0.0]);
            call(app, "physics.apply_impulse", json!({"entity": b.rod, "impulse": [0.0, -impulse], "point": tip}));
        };
        // Under the yield torque: 2.5 times the moment in all.
        hit(app, 1.5);
        step(app, 1);
        let read = stress_of(app, b.weld).unwrap().load.torque / b.torque;
        assert!(read > 2.0 && read < 3.0, "{rig:?}: the weld read {read} times the moment");
        step(app, 40);
        assert!(bent(app, b.weld) == 0.0 && said.borrow().is_empty() && creaks(app).is_empty(), "{rig:?}: a blow under the yield torque");
        // Over it, twice, more than half a second apart.
        let mut dent = 0.0f32;
        for blow in 1..=2 {
            hit(app, 4.5);
            let t = traced(app, b.weld);
            let s = stress_of(app, b.weld).unwrap();
            let read = s.load.torque;
            assert!(read > 1.5 * yields && read < 2.0 * yields, "{rig:?}: the weld read {} times its yield torque", read / yields);
            let step_by_rule = (read - yields) / yields / 60.0;
            assert!((t.1 - t.2 - step_by_rule).abs() < 1e-6, "{rig:?} blow {blow}: a step of {}, the rule gives {step_by_rule}", t.1 - t.2);
            dent += step_by_rule;
            let at = t.0;
            {
                let h = said.borrow();
                assert_eq!(h.len(), 2 * blow, "{rig:?}: said once for each blow");
                assert_eq!([(h[2 * blow - 2].0, h[2 * blow - 2].1), (h[2 * blow - 1].0, h[2 * blow - 1].1)], [(at, b.post), (at, b.rod)]);
                near("torque in joint_bent", f(&h[2 * blow - 1].2["torque"]), read, 1e-5);
            }
            let heard = creaks(app);
            assert_eq!((heard.len(), heard[blow - 1].0, heard[blow - 1].1.as_str()), (blow, at, "bend_weld"), "{rig:?}: {heard:?}");
            // And it holds where the blow left it.
            for _ in 0..60 {
                let t = traced(app, b.weld);
                assert_eq!(t.1, t.2, "{rig:?} blow {blow}: a step in tick {}", t.0);
            }
            assert!((bent(app, b.weld) + dent).abs() < 1e-6 && (tf(app, b.rod).rot + dent).abs() < 1e-3 && bending(app, b.weld).is_none());
            eprintln!(
                "MEASURED blow {blow}, {rig:?}: the weld read {:.2} times its yield torque for a tick and gave {:.5} rad ({:.2} deg)",
                read / yields,
                step_by_rule,
                step_by_rule.to_degrees()
            );
        }
        assert!(alive(app, b.weld) && broke.borrow().is_empty());
    }
}

// ------------------------------------------------------------------------------------ the API

/// From here: snapshot, `ticks` ticks; restored, the same ticks give the same hash after each
/// and the same signals.
fn same_after_a_restore(app: &mut App, heard: &[&Heard], ticks: u64) {
    let image = app.snapshot().unwrap();
    let run = |app: &mut App| {
        heard.iter().for_each(|h| h.borrow_mut().clear());
        let hashes: Vec<String> = (0..ticks)
            .map(|_| {
                step(app, 1);
                app.state_hash_hex()
            })
            .collect();
        (hashes, heard.iter().map(|h| h.borrow().clone()).collect::<Vec<_>>())
    };
    let first = run(app);
    app.restore(&image).unwrap();
    let again = run(app);
    assert_eq!(first.0, again.0, "the hashes after a restore");
    assert_eq!(first.1, again.1, "the signals after a restore");
}

/// Principle 5 of ADR 0009 for what this part lets a caller do between ticks: `joint.make`
/// and `joint.set` with a yield torque, `joint.set {bent}` on a weld that is straight and on
/// one that is sagging, alone and with new limits, and the Stress taken off a sagging weld.
/// Each: call, snapshot, step, hash; restore, step, the same hash. And what each leaves is
/// what it says.
#[test]
fn what_the_methods_write_between_ticks_is_state() {
    for rig in RIGS {
        let moment = ROD_11 * rig.g() * HALF;
        let yields = json!({"yield_torque": 0.5 * moment, "max_bend": 0.6});
        // (name, the beam's own limits, ticks run before the call, the call)
        let cases: [(&str, Value, u64, Value); 8] = [
            ("joint.make with a yield torque", json!({"stress": yields}), 0, Value::Null),
            ("joint.make strength", json!({"strength": 1.1 * moment / WELD_ARM}), 0, Value::Null),
            ("joint.set a yield torque, the first limits", json!({}), 30, json!({"stress": yields})),
            (
                "joint.set a yield torque on a weld that holds",
                json!({"stress": {"break_torque": 2.0 * moment}}),
                30,
                json!({"stress": yields}),
            ),
            ("joint.set bent on a straight weld", json!({"stress": {}}), 30, json!({"bent": -0.4})),
            ("joint.set bent: 0 on a sagging weld", json!({"stress": yields}), 20, json!({"bent": 0.0})),
            (
                "joint.set bent and limits at once",
                json!({"stress": yields}),
                20,
                json!({"bent": 0.1, "stress": {"yield_torque": 2.0 * moment}}),
            ),
            ("joint.set stress: null on a sagging weld", json!({"stress": yields}), 20, json!({"stress": null})),
        ];
        for (name, made_with, ticks, then) in cases {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (said, broke) = (hear_bent(app), ear(app));
            let b = beam(app, rig, 0.1, made_with);
            keep_awake(app, b.rod);
            step(app, ticks);
            let was = stress_of(app, b.weld).map(|s| s.bent);
            if !then.is_null() {
                let before = app.state_hash_hex();
                let mut p = then.clone();
                p["joint"] = json!(b.weld);
                let reply = call(app, "joint.set", p);
                assert_ne!(app.state_hash_hex(), before, "{rig:?} {name}: it wrote nothing ({reply})");
                if let Some(to) = then.get("bent") {
                    assert_eq!((f(&reply["stress"]["bent"]), bending(app, b.weld)), (f(to), None), "{rig:?} {name}: {reply}");
                    // The rest angle is there at once (it was made at 0).
                    assert!((fixed(app, b.weld).4 - f(to)).abs() < 1e-5, "{rig:?} {name}: the rest angle is {}", fixed(app, b.weld).4);
                }
            }
            let t0 = app.world.tick;
            same_after_a_restore(app, &[&said, &broke], 60);
            let s = stress_of(app, b.weld);
            match name {
                // Sags from the tick after its quiet ticks and snaps at 0.6 rad.
                "joint.make with a yield torque" | "joint.set a yield torque, the first limits" => {
                    assert!(
                        !alive(app, b.weld) && said.borrow()[0].0 == t0 + FIRST && broke.borrow()[0].2["why"] == "bent",
                        "{rig:?} {name}"
                    );
                }
                // The short form: 0.5 rad.
                "joint.make strength" => {
                    let at = f(&broke.borrow()[0].2["bent"]);
                    assert!(!alive(app, b.weld) && at <= -0.5 && at > -0.52, "{rig:?} {name}: {at}")
                }
                // It had a Stress: no quiet ticks, it bends from the next tick.
                "joint.set a yield torque on a weld that holds" => {
                    assert!(!alive(app, b.weld) && said.borrow()[0].0 == t0 + 1, "{rig:?} {name}: {:?}", said.borrow().first())
                }
                // Without a yield torque it stays where it was put.
                "joint.set bent on a straight weld" => {
                    assert!(
                        s.unwrap().bent == -0.4
                            && (tf(app, b.rod).rot + 0.4).abs() < 1e-3
                            && said.borrow().is_empty()
                            && broke.borrow().is_empty(),
                        "{rig:?} {name}"
                    )
                }
                // Straightened, and still over its yield torque: it sags again, and says so again.
                "joint.set bent: 0 on a sagging weld" => {
                    assert!(
                        was.unwrap() < -0.2 && said.borrow()[0].0 == t0 + 1 && !alive(app, b.weld),
                        "{rig:?} {name}: {was:?} {:?}",
                        said.borrow().first()
                    )
                }
                "joint.set bent and limits at once" => {
                    assert!(s.unwrap().bent == 0.1 && (tf(app, b.rod).rot - 0.1).abs() < 1e-3 && said.borrow().is_empty(), "{rig:?} {name}")
                }
                // No Stress: nothing bends it any more, and the rod stays where it sagged to.
                _ => assert!(
                    s.is_none() && bending(app, b.weld).is_none() && (tf(app, b.rod).rot - was.unwrap()).abs() < 1e-3 && alive(app, b.weld),
                    "{rig:?} {name}"
                ),
            }
        }
    }
}

/// What the methods refuse, each with a hint and the state as it was: a yield torque for a
/// kind that does not bend, a rate or a `max_bend` without a yield torque, numbers out of
/// their ranges, `bent` on what does not bend, without a Stress, at or past `max_bend`, out of
/// a turn, and with `stress: null`.
#[test]
fn the_methods_refuse_what_does_not_bend_with_a_hint() {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    // (Its post lets the rod through: `bent` 1.5 turns the rod up into where the post is.)
    let b = free_beam(app, rig, 0.1, json!({"stress": {"yield_torque": 1.0, "max_bend": 0.5}}));
    let bare = beam(app, rig, 0.3, json!({}));
    let hung = spawn_turned(app, "rod_11", [0.3, 0.25], 1, -std::f32::consts::FRAC_PI_2);
    let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3], "strength": 1.0}));
    let weight = spawn(app, "weight", [0.5, 0.1], 1);
    let spring = make(
        app,
        json!({"kind": "spring", "a": weight, "at": [0.5, 0.106], "at_b": [0.5, 0.2], "stiffness": 20.0, "damping": 0.2, "strength": 1.0}),
    );
    let rail = spawn(app, "rod_11", [0.0, 0.5], 1);
    let slide =
        make(app, json!({"kind": "slide", "a": rail, "at": [0.0, 0.5], "axis": [1.0, 0.0], "travel": [-0.02, 0.02], "strength": 1.0}));
    // A yield torque for what does not bend, and `bent` for it.
    for (j, kind) in [(pin, "hinge"), (spring, "spring"), (slide, "slide")] {
        let err = refused(app, "joint.set", json!({"joint": j, "stress": {"yield_torque": 0.1}}), codes::INVALID_PARAMS);
        assert!(
            err.message.contains(&format!("yield_torque is refused for a {kind}")) && err.data["hint"].as_str().unwrap().contains("weld"),
            "{err:?}"
        );
        let err = refused(app, "joint.set", json!({"joint": j, "bent": 0.0}), codes::BAD_STATE);
        assert!(err.message.contains(&format!("a {kind} does not bend")), "{err:?}");
    }
    let err = refused(
        app,
        "joint.make",
        json!({"kind": "spring", "a": weight, "at": [0.5, 0.094], "at_b": [0.5, 0.0], "stiffness": 20.0, "stress": {"yield_torque": 0.1}}),
        codes::INVALID_PARAMS,
    );
    assert!(err.message.contains("yield_torque is refused for a spring"), "{err:?}");
    // A rate or a max_bend without a yield torque; numbers out of their ranges.
    for (limits, says) in [
        (json!({"bend_rate": 1.0}), "bend_rate without yield_torque"),
        (json!({"max_bend": 0.5}), "max_bend without yield_torque"),
        (json!({"break_torque": 1.0, "max_bend": 0.5}), "max_bend without yield_torque"),
        (json!({"yield_torque": 0.0}), "yield_torque"),
        (json!({"yield_torque": -1.0}), "yield_torque"),
        (json!({"yield_torque": 1e7}), "yield_torque"),
        (json!({"yield_torque": 1e39}), "yield_torque"),
        (json!({"yield_torque": 1.0, "bend_rate": 0.0}), "bend_rate"),
        (json!({"yield_torque": 1.0, "bend_rate": -1.0}), "bend_rate"),
        (json!({"yield_torque": 1.0, "bend_rate": 30.5}), "bend_rate"),
        (json!({"yield_torque": 1.0, "max_bend": 0.0}), "max_bend"),
        (json!({"yield_torque": 1.0, "max_bend": 6.3}), "max_bend"),
        (json!({"yield_torque": 1.0, "max_bend": -0.5}), "max_bend"),
    ] {
        let err = refused(app, "joint.set", json!({"joint": bare.weld, "stress": limits}), codes::INVALID_PARAMS);
        assert!(err.message.contains(says), "{limits}: {err:?}");
        let err = refused(
            app,
            "joint.make",
            json!({"kind": "weld", "a": bare.post, "b": bare.rod, "at": seam(0.3), "stress": limits}),
            codes::INVALID_PARAMS,
        );
        assert!(err.message.contains(says), "{limits}: {err:?}");
    }
    // What is no number, and a field nobody knows: refused by the parameters' own types.
    for p in [
        json!({"joint": b.weld, "bent": "straight"}),
        json!({"joint": b.weld, "bent": 0.0, "straight": true}),
        json!({"joint": b.weld, "stress": {"yield_torque": "soft"}}),
        json!({"joint": b.weld, "stress": {"yield_torque": 1.0, "bend": 1.0}}),
    ] {
        let before = app.state_hash_hex();
        let err = app.call("joint.set", p.clone()).expect_err("refused");
        assert_eq!((err.code, app.state_hash_hex()), (codes::INVALID_PARAMS, before), "{p}: {err:?}");
    }
    // `bent`: out of a turn, at or past max_bend, without a Stress, with the Stress taken away.
    for (to, code, says) in [
        (json!(7.0), codes::INVALID_PARAMS, "bent must be"),
        (json!(-7.0), codes::INVALID_PARAMS, "bent must be"),
        (json!(0.5), codes::BAD_STATE, "at or past its max_bend"),
        (json!(-0.6), codes::BAD_STATE, "at or past its max_bend"),
    ] {
        let err = refused(app, "joint.set", json!({"joint": b.weld, "bent": to}), code);
        assert!(err.message.contains(says), "{to}: {err:?}");
    }
    let err = refused(app, "joint.set", json!({"joint": bare.weld, "bent": 0.1}), codes::BAD_STATE);
    assert!(err.message.contains("has no Stress") && err.data["hint"].as_str().unwrap().contains("stress {}"), "{err:?}");
    let err = refused(app, "joint.set", json!({"joint": b.weld, "bent": 0.1, "stress": null}), codes::INVALID_PARAMS);
    assert!(err.message.contains("`bent` is kept in it"), "{err:?}");
    // Under max_bend it is taken, either way; and limits given in the same call are the ones
    // it is judged by.
    for to in [0.49f32, -0.49, 0.0] {
        assert_eq!(f(&call(app, "joint.set", json!({"joint": b.weld, "bent": to}))["stress"]["bent"]), to);
    }
    let r = call(app, "joint.set", json!({"joint": b.weld, "bent": 1.5, "stress": {"yield_torque": 1.0, "max_bend": 2.0}}));
    assert_eq!(f(&r["stress"]["bent"]), 1.5, "{r}");
    // Limits under which what it has bent already breaks it: a `max_bend` at or under 1.5
    // stated alone, and the `max_bend` of 0.5 rad a weld's `strength` gives. Refused, the
    // state as it was; with the bend taken out in the same call, taken.
    for limits in [
        json!({"stress": {"yield_torque": 1.0, "max_bend": 1.0}}),
        json!({"stress": {"yield_torque": 1.0, "max_bend": 1.5}}),
        json!({"strength": 1.0}),
    ] {
        let mut p = limits.clone();
        p["joint"] = json!(b.weld);
        let err = refused(app, "joint.set", p, codes::BAD_STATE);
        assert!(err.message.contains("has bent 1.5") && err.data["hint"].as_str().unwrap().contains("bent: 0"), "{limits}: {err:?}");
        let mut p = limits.clone();
        p["joint"] = json!(b.weld);
        p["bent"] = json!(0.0);
        let r = call(app, "joint.set", p);
        assert_eq!(f(&r["stress"]["bent"]), 0.0, "{limits}: {r}");
        call(app, "joint.set", json!({"joint": b.weld, "bent": 1.5, "stress": {"yield_torque": 1.0, "max_bend": 2.0}}));
    }
    step(app, 5);
    assert!(alive(app, b.weld) && alive(app, pin) && alive(app, spring) && alive(app, slide));
}

/// Hostile numbers never panic and never leave a number that is none. The fastest rate with
/// the smallest yield torque turns the rod by a twelfth of a radian a tick, round to straight
/// down and no further (a load bends downhill only), and the beam stays a beam: its two parts still meet at the weld
/// (its post lets the rod through, so nothing stops a turn). `bent` stays within a turn: a
/// weld bent to the brim bends no further, and with the largest `max_bend` it breaks there.
/// The smallest `max_bend` breaks at the first step; the slowest rate adds up steps of
/// 1.7e-8 rad. `joint.Bending` is checked like the Stress beside it, and one that nothing
/// bends is taken away.
#[test]
fn the_ends_of_the_ranges_bend_and_break_and_leave_numbers() {
    for rig in RIGS {
        // (name, limits, the bend it is put at before the first tick)
        let cases: [(&str, Value, Option<f32>); 5] = [
            ("the fastest", json!({"yield_torque": 1e-9, "bend_rate": MAX_BEND_RATE}), None),
            ("the fastest, at the brim", json!({"yield_torque": 1e-9, "bend_rate": MAX_BEND_RATE}), Some(-6.2)),
            ("the fastest, a turn", json!({"yield_torque": 1e-9, "bend_rate": MAX_BEND_RATE, "max_bend": TAU}), Some(-6.2)),
            ("the smallest bend", json!({"yield_torque": 1e-9, "bend_rate": MAX_BEND_RATE, "max_bend": 1e-6}), None),
            ("the slowest", json!({"yield_torque": 1e-9, "bend_rate": 1e-6}), None),
        ];
        for (name, limits, put) in cases {
            let mut e = engine(rig);
            let app = &mut e.app;
            let broke = ear(app);
            let b = free_beam(app, rig, 0.1, json!({"stress": limits}));
            keep_awake(app, b.rod);
            if let Some(to) = put {
                call(app, "joint.set", json!({"joint": b.weld, "bent": to}));
            }
            let (mut gone, mut furthest) = (None, 0.0f32);
            for _ in 0..240 {
                step(app, 1);
                // (A rod that broke off falls out of the workshop and is gone with it.)
                let Some(t) = app.world.get_cloned::<gv_core::Transform2D>(b.rod) else { continue };
                assert!(t.pos[0].is_finite() && t.pos[1].is_finite() && t.rot.is_finite(), "{rig:?} {name}: tick {}", app.world.tick);
                match stress_of(app, b.weld) {
                    Some(s) => {
                        assert!(
                            s.bent.abs() <= MAX_BENT && s.load.torque.is_finite() && fixed(app, b.weld).4.is_finite(),
                            "{rig:?} {name}: {s:?}"
                        );
                        // Held by its weld, wherever that points: the two parts meet there.
                        let (ja, jb, on_a, on_b, _) = fixed(app, b.weld);
                        let apart = dist(in_world(app, ja, on_a), in_world(app, jb, on_b));
                        assert!(
                            apart < 1e-4 && dist(t.pos, seam(0.1)) < HALF + 1e-3,
                            "{rig:?} {name}: the weld points {apart} m apart, the rod's middle at {:?}",
                            t.pos
                        );
                        furthest = furthest.max(s.bent.abs());
                    }
                    None => gone = gone.or(Some(app.world.tick)),
                }
            }
            match name {
                // A twelfth of a radian a tick, down to straight down and no further: a load
                // bends downhill only (bend.rs, `to_the_bottom`).
                "the fastest" => {
                    let down = std::f32::consts::FRAC_PI_2;
                    assert!(gone.is_none() && (furthest - down).abs() <= 1e-5, "{rig:?} {name}: bent {furthest} at most")
                }
                // A turn and no further.
                "the fastest, at the brim" => {
                    assert!(gone.is_none() && bent(app, b.weld) == -MAX_BENT, "{rig:?} {name}: bent {}", bent(app, b.weld))
                }
                "the fastest, a turn" => {
                    let h = broke.borrow();
                    assert!(
                        gone == Some(FIRST) && h[0].2["why"] == "bent" && f(&h[0].2["bent"]) == -MAX_BENT,
                        "{rig:?} {name}: {gone:?} {:?}",
                        h.first()
                    )
                }
                "the smallest bend" => assert_eq!((gone, &broke.borrow()[0].2["why"]), (Some(FIRST), &json!("bent")), "{rig:?} {name}"),
                // 1e-6 rad/s: 236 steps of 1.7e-8 rad.
                _ => assert!(
                    gone.is_none() && bent(app, b.weld) < -3e-6 && bent(app, b.weld) > -5e-6,
                    "{rig:?} {name}: bent {}",
                    bent(app, b.weld)
                ),
            }
        }
    }
    // `joint.Bending` by hand.
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let said = hear_bent(app);
    let b = yielding(app, rig, 0.1, 1.1, 1.0, None);
    keep_awake(app, b.rod);
    step(app, 10);
    for value in [json!({"still": 31}), json!({"still": -1}), json!({"still": 1.5}), json!({"still": 1, "moving": true}), json!("yes")] {
        let before = app.state_hash_hex();
        let p = json!({"entity": b.weld, "components": {"joint.Bending": value}});
        let err = app.call("entity.set", p.clone()).expect_err("refused");
        assert_eq!((err.code, app.state_hash_hex()), (codes::INVALID_PARAMS, before), "{p}: {err:?}");
    }
    // One that says a weld is bending which is not: it counts its pause and goes.
    call(app, "entity.set", json!({"entity": b.weld, "components": {"joint.Bending": {"still": 0}}}));
    assert_eq!(info(app, b.weld)["stress"]["bending"], true);
    step(app, 1);
    assert_eq!((bending(app, b.weld), &info(app, b.weld)["stress"]["bending"]), (Some(Bending { still: 1 }), &json!(false)));
    step(app, BEND_PAUSE as u64);
    assert!(bending(app, b.weld).is_none());
    // On what has no Stress, and on what is no connector: taken away by the next tick.
    let bare = beam(app, rig, 0.3, json!({}));
    for on in [bare.weld, bare.rod, b.post] {
        call(app, "entity.set", json!({"entity": on, "components": {"joint.Bending": {"still": 3}}}));
    }
    step(app, 1);
    assert!([bare.weld, bare.rod, b.post].iter().all(|e| app.world.get::<Bending>(*e).is_none()));
    // With no Stress in the world at all.
    call(app, "joint.set", json!({"joint": b.weld, "stress": null}));
    call(app, "entity.set", json!({"entity": bare.weld, "components": {"joint.Bending": {"still": 0}}}));
    assert!(app.world.store::<Stress>().is_empty());
    step(app, 1);
    assert!(app.world.store::<Bending>().is_empty() && said.borrow().is_empty() && alive(app, b.weld) && alive(app, bare.weld));
    // `bent` written by hand is a number in the record: the weld does not move by it
    // (`joint.set {bent}` moves it).
    call(app, "joint.set", json!({"joint": bare.weld, "stress": {}}));
    call(app, "entity.patch", json!({"entity": bare.weld, "component": "joint.Stress", "pointer": "/bent", "value": -1.0}));
    step(app, 5);
    assert!(bent(app, bare.weld) == -1.0 && tf(app, bare.rod).rot.abs() < 1e-3);
}

// ------------------------------------------------------------------------------------ scripts

/// On a body: counts what it is told of a weld that bends and breaks.
const LISTENER: &str = r#"
function on_joint_bent(self, data)
	self.vars.bent = (self.vars.bent or 0) + 1
	self.vars.bent_tick = gv.tick()
	self.vars.first = data
end
function on_joint_broke(self, data)
	self.vars.broke = (self.vars.broke or 0) + 1
	self.vars.broke_tick = gv.tick()
	self.vars.last = data
end
"#;

/// A script on a body hears `joint_bent` once, in the tick the bend starts, and `joint_broke`
/// with why it broke.
#[test]
fn a_script_on_a_body_hears_its_weld_bend_and_break() {
    for rig in RIGS {
        let root = tmp(&format!("bends_{rig:?}"));
        package(&root, "bendtest", &[("scripts/listener.lua", LISTENER.into())]);
        let mut e = engine_over(rig, &[&root]);
        let app = &mut e.app;
        let b = yielding(app, rig, 0.1, 0.5, 1.0, Some(0.3));
        for body in [b.post, b.rod] {
            call(app, "entity.set", json!({"entity": body, "components": {"script.Script": {"src": "bendtest:/scripts/listener.lua"}}}));
        }
        step(app, 60);
        assert!(!alive(app, b.weld));
        for body in [b.post, b.rod] {
            let s = component(app, body, "script.Script");
            assert_eq!((&s["enabled"], &s["error"]), (&json!(true), &Value::Null), "the script of {body} failed: {s}");
            let v = &s["vars"];
            assert_eq!((&v["bent"], &v["broke"], u(&v["bent_tick"]) + 1), (&json!(1), &json!(1), FIRST), "{rig:?}: {v}");
            assert_eq!(
                (&v["first"]["joint"], &v["first"]["kind"], &v["last"]["why"]),
                (&json!(b.weld), &json!("weld"), &json!("bent")),
                "{v}"
            );
            assert!(f(&v["first"]["bent"]) < 0.0 && f(&v["first"]["torque"]) > 0.0 && f(&v["last"]["bent"]) <= -0.3, "{v}");
        }
    }
}

// ------------------------------------------------------------------------------------ cost

/// 500 blocks hanging on 500 welds under five fixed bars, with the workshop's settings and
/// the gravity turned sideways: each block pulls its weld round with m·g·12 mm. The welds
/// yield at `c` of that and bend at 0.01 rad/s at most. Returns the engine and the welds.
fn five_hundred(c: f32) -> (Engine, Vec<Entity>) {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    gravity(app, [rig.g(), 0.0]);
    let moment = 0.006 * rig.g() * 0.01225;
    let mut welds = Vec::new();
    for row in 0..5 {
        let y = 1.0 - 0.1 * row as f32;
        let bar = json!({
            "core.Transform2D": {"pos": [0.0, y + 0.005]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.6, 0.005]}}, "friction": 0.8},
        });
        let bar = ent(&call(app, "entity.spawn", json!({"name": "bar", "components": bar}))["entity"]);
        for col in 0..100 {
            let x = -1.485 + 0.03 * col as f32;
            let block = spawn(app, "block", [x, y - 0.0005 - 0.012], 1);
            let limits = json!({"yield_torque": c * moment, "bend_rate": 0.01});
            welds.push(make(app, json!({"kind": "weld", "a": bar, "b": block, "at": [x, y - 0.00025], "stress": limits})));
            keep_awake(app, block);
        }
    }
    (e, welds)
}

/// What bending costs a tick (the test profile, the per-system clock of tests/perf.rs): 500
/// welds that all bend in every tick against the same 500 held under their yield torque.
/// Bending is paid twice: in `joint.stress`, which steps 500 rest angles, and in the physics,
/// which takes 500 changed joints over. The numbers are printed (docs/systems/joint.md has
/// them); the bounds asserted are several times what was measured, so that a loaded machine
/// passes and a rule that walks the world for every weld does not.
#[test]
fn bending_costs_a_small_part_of_the_tick() {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let mut line = String::new();
    let mut measured = Vec::new();
    for (name, c) in [("held", 2.0f32), ("bending", 0.5)] {
        let (mut e, welds) = five_hundred(c);
        step(&mut e.app, 60);
        let before: Vec<f32> = welds.iter().map(|w| bent(&e.app, *w)).collect();
        call(&mut e.app, "sim.resume", json!({}));
        let t0 = e.app.world.tick;
        let (mut own, mut all) = (f64::MAX, f64::MAX);
        for _ in 0..3 {
            let (mut o, mut a) = (Vec::new(), Vec::new());
            for _ in 0..60 {
                frame(&mut e);
                o.push(e.app.perf.systems.get("joint.stress").map_or(0.0, |p| p.last_ms));
                a.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
            }
            (own, all) = (own.min(median(o)), all.min(median(a)));
        }
        let ticks = e.app.world.tick - t0;
        let bent_on = welds.iter().zip(&before).filter(|(w, was)| bent(&e.app, **w) != **was).count();
        let now_bending = welds.iter().filter(|w| bending(&e.app, **w).is_some()).count();
        assert_eq!((bent_on, now_bending), if c < 1.0 { (500, 500) } else { (0, 0) }, "{name}");
        assert!(welds.iter().all(|w| alive(&e.app, *w)), "{name}: nothing broke");
        line += &format!(" {name}: {own:.4} ms of a tick of {all:.3} ms ({ticks} ticks);");
        measured.push((own, all));
    }
    eprintln!("COST bending, 500 welds:{line}");
    let (held, bends) = (measured[0], measured[1]);
    assert!(held.0 < 1.0, "500 welds held: {:.4} ms a tick", held.0);
    // 12 ms: about five times the 2.42 ms (native) and 2.79 ms (wasm) measured on a quiet
    // machine. It was 3.0 ms, which `cargo xtask check` failed at load averages of 24 to 120
    // with joint.stress unchanged (stage 6: 3.87 and 4.34 ms native, 3.34 ms wasm; the share of
    // the tick stayed at 27 %): agent-friction #142. The share is the bound that does not move
    // with the load.
    assert!(bends.0 < 12.0 && bends.0 < 0.3 * bends.1, "500 welds bending: {:.4} ms of a tick of {:.3} ms", bends.0, bends.1);
    assert!(bends.1 < 3.0 * held.1 + 5.0, "a tick with 500 welds bending: {:.3} ms, held: {:.3} ms", bends.1, held.1);
}
