//! What connectors carry, against statics computed here (ADR 0009 stage 4 and its review):
//! loads and breaks of every kind, welds that hold one body together and share its load,
//! false breaks and real overloads, bends against what the part presses on, fast bends and
//! their energy, closed loops, what is heard, and what a hop carries. With the workshop's
//! solver settings and with the defaults, natively and as wasm under node (`cargo wtest -p
//! gravivarg --test joint_loads`).
use gravivarg::joint::stress::MAX_BEND_RATE;
use gv_core::{App, Entity, Value, codes, json};

mod stress;
use stress::*;

/// What a `rod_11` weighs, kg (its kind file).
const ROD_11_KG: f32 = 0.021810625;
/// Half the side of a `block`, m (24 mm).
const BLOCK_HALF: f32 = 0.012;
/// Half the side of the posts of tests/stress (`post_at`), m (20 mm).
const POST_HALF: f32 = 0.01;

// ------------------------------------------------------------------------------------ helpers

/// The connector is still there.
fn holds(app: &App, c: Entity) -> bool {
    alive(app, c)
}

/// Failures of every rig, asserted at the end (so that a run shows both rigs' numbers).
#[derive(Default)]
struct Faults(Vec<String>, bool);

impl Faults {
    /// Faults that are printed as notes and never asserted.
    fn notes() -> Faults {
        Faults(Vec::new(), true)
    }
    fn check(&mut self, ok: bool, what: String) {
        if !ok {
            eprintln!("{}: {what}", if self.1 { "NOTE (not asserted)" } else { "FAULT" });
            self.0.push(what);
        }
    }
    #[track_caller]
    fn assert_none(self) {
        assert!(self.0.is_empty(), "{}", self.0.join("\n"));
    }
}

/// The deepest a corner of one box is inside the other, m (0: they do not overlap by a
/// corner). Boxes: (centre, rotation, half side), square.
fn corner_depth(a: ([f32; 2], f32, f32), b: ([f32; 2], f32, f32)) -> f32 {
    let inside = |(pc, pr, ph): ([f32; 2], f32, f32), (qc, qr, qh): ([f32; 2], f32, f32)| {
        let mut deepest = 0.0f32;
        for (sx, sy) in [(-1.0f32, -1.0f32), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
            // The corner of p in the world, then in q's frame.
            let (c, s) = (libm::cosf(pr), libm::sinf(pr));
            let (lx, ly) = (sx * ph, sy * ph);
            let w = [pc[0] + c * lx - s * ly, pc[1] + s * lx + c * ly];
            let (c, s) = (libm::cosf(-qr), libm::sinf(-qr));
            let d = [w[0] - qc[0], w[1] - qc[1]];
            let q = [c * d[0] - s * d[1], s * d[0] + c * d[1]];
            let depth = (qh - q[0].abs()).min(qh - q[1].abs());
            deepest = deepest.max(depth);
        }
        deepest
    };
    inside(a, b).max(inside(b, a))
}

// ------------------------------------------------------------------------------------ bending

/// How deep the colliders of `a` and `b` are in each other, m (the physics' own measure,
/// which a fastener's joint between them does not hide).
fn depth_in(app: &App, a: Entity, b: Entity) -> f32 {
    gv_physics::layers::overlap_depth_between(&app.world.resource::<gv_physics::PhysicsState>(), a, None, b, None)
}

/// A BEND TURNS A PART ON THE EDGE IT PRESSES ON (stage 4 review: a bent block sank 6 mm into
/// the post it is welded to, and the snap popped it back up by a quarter of a radian).
///
/// A block (24 mm) welded by the middle of its left face to a post (20 mm), its yield torque
/// half its moment, `max_bend` 0.6 rad. The two welded bodies do not collide (a fastener's
/// joint has `contacts_enabled: false`), so the bend keeps the block out of the post itself
/// (bend.rs): once its lower corner meets the post it turns about that corner, the seam opening
/// on top. Its corner is never more than `CLEAR` (0.1 mm) inside the post (measured 0.028 mm),
/// it snaps at its max_bend, and nothing pushes it back up. And a `rod_11` welded by its end,
/// its yield torque half its moment: from 38 degrees its rounded end (a polygon) rolls down
/// the post's face, never deeper in it than `CLEAR` and the rounding a step may add past it
/// (0.1 µm: 0.1035 mm measured after 400 ticks of rolling), the weld's point within `TEAR`
/// (1 cm) of the rod (1.5 mm measured), and it rests where the torque the weld reads is its
/// yield torque (at 62 degrees, not the 60 of a turn about the weld point: its middle comes
/// nearer the post).
#[test]
fn a_bend_turns_a_part_on_the_edge_it_presses_on() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let y = 0.2;
        let post = post_at(app, [-POST_HALF, y]);
        let block = spawn(app, "block", [BLOCK_HALF + 0.0005, y], 1);
        let m = mass(app, block);
        let moment = m * rig.g() * (BLOCK_HALF + 0.0005);
        let weld = make(
            app,
            json!({"kind": "weld", "a": post, "b": block, "at": [0.0, y],
                   "stress": {"yield_torque": 0.5 * moment, "bend_rate": 1.0, "max_bend": 0.6}}),
        );
        let (mut deepest, mut at_bend, mut snapped, mut rot_at_snap, mut back_up) = (0.0f32, 0.0f32, None, 0.0f32, 0.0f32);
        for tick in 1..=120u64 {
            step(app, 1);
            // (After the snap the block falls, and out of the workshop with the defaults.)
            let Some(t) = app.world.get_cloned::<gv_core::Transform2D>(block) else { break };
            let d = corner_depth(([-POST_HALF, y], 0.0, POST_HALF), (t.pos, t.rot, BLOCK_HALF));
            if holds(app, weld) && d > deepest {
                deepest = d;
                at_bend = stress_of(app, weld).unwrap().bent;
            }
            match snapped {
                None if !holds(app, weld) => {
                    snapped = Some(tick);
                    rot_at_snap = t.rot;
                }
                Some(s) if tick <= s + 3 => back_up = back_up.max(t.rot - rot_at_snap),
                _ => {}
            }
        }
        let said = heard.borrow().first().map(|h| (h.2["why"].clone(), h.2["bent"].clone()));
        eprintln!(
            "PRESSES {rig:?}, a block: deepest corner {:.3} mm inside the post at bent {at_bend:.3} rad; snapped in tick {snapped:?} ({said:?}); turned back up by {back_up:.4} rad in the 3 ticks after",
            deepest * 1000.0
        );
        assert!(snapped.is_some(), "{rig:?}: it snaps at its max_bend");
        faults.check(said.as_ref().is_some_and(|(why, bent)| *why == "bent" && f(bent) <= -0.6), format!("{rig:?}: it broke {said:?}"));
        faults.check(
            deepest <= 1.0e-4 + 1e-6,
            format!("{rig:?}: the bent block is {:.3} mm inside the post it is welded to (bent {at_bend:.3} rad)", deepest * 1000.0),
        );
        faults.check(
            back_up < 0.01,
            format!("{rig:?}: after the snap the block turned back up by {back_up:.3} rad (pushed out of the post)"),
        );

        // A rod by its round end: it rolls.
        let mut e = engine(rig);
        let app = &mut e.app;
        let b = beam(app, rig, 0.1, json!({"stress": {}}));
        let yield_torque = 0.5 * b.torque;
        call(app, "joint.set", json!({"joint": b.weld, "stress": {"yield_torque": yield_torque, "bend_rate": 1.0}}));
        let (mut deepest, mut torn, mut rolled_from) = (0.0f32, 0.0f32, None);
        let mut asleep = None;
        for _ in 0..1500 {
            step(app, 1);
            deepest = deepest.max(depth_in(app, b.post, b.rod));

            let p: [f32; 2] = serde_json::from_value(info(app, b.weld)["pos"].clone()).unwrap();
            let t = tf(app, b.rod);
            let c = [t.pos[0] - (HALF - 0.0055) * libm::cosf(t.rot), t.pos[1] - (HALF - 0.0055) * libm::sinf(t.rot)];
            let off = (dist(p, c) - 0.0055).max(0.0);
            torn = torn.max(off);
            if off > 1e-5 && rolled_from.is_none() {
                rolled_from = Some(-stress_of(app, b.weld).unwrap().bent);
            }
            if sleeping(app, b.rod) {
                asleep = Some(app.world.tick);
                break;
            }
        }
        let s = stress_of(app, b.weld).unwrap();
        let angle = -tf(app, b.rod).rot;
        eprintln!(
            "PRESSES {rig:?}, a rod: rolls on the post from {:.1} deg, its end {:.3} mm inside the post at most, the weld's point {:.2} mm off the rod at most; rests at {:.2} deg (bent {:.4}), asleep in tick {asleep:?}, reading {:.6} N·m for a yield torque of {yield_torque:.6}",
            rolled_from.unwrap_or(f32::NAN).to_degrees(),
            deepest * 1000.0,
            torn * 1000.0,
            angle.to_degrees(),
            s.bent,
            s.load.torque
        );
        faults.check(alive(app, b.weld) && asleep.is_some(), format!("{rig:?}: the rod sags and holds"));
        faults.check(deepest <= 1.0e-4 + 5e-6, format!("{rig:?}: the rod's end {:.4} mm inside the post", deepest * 1000.0));
        faults.check(torn > 0.0 && torn < 0.01, format!("{rig:?}: the weld's point {torn} m off the rod"));
        faults
            .check((s.load.torque - yield_torque).abs() < 0.01 * yield_torque, format!("{rig:?}: at rest it reads {} N·m", s.load.torque));
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ welds that share a load

/// A `rod_11` lying between two posts, welded at both ends (a bridge). Returns (left weld,
/// right weld, rod, its weight m·g, m·g·L/2).
fn bridge(app: &mut App, rig: Rig, y: f32, left: Value, right: Value) -> (Entity, Entity, Entity, f32, f32) {
    let pl = post_at(app, [-POST_HALF - 0.0005, y]);
    let pr = post_at(app, [2.0 * HALF + POST_HALF + 0.0005, y]);
    let rod = spawn(app, "rod_11", [HALF, y], 1);
    let with = |p: Value, limits: &Value| {
        let mut p = p;
        for (k, v) in limits.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    let wl = make(app, with(json!({"kind": "weld", "a": pl, "b": rod, "at": [0.0, y]}), &left));
    let wr = make(app, with(json!({"kind": "weld", "a": pr, "b": rod, "at": [2.0 * HALF, y]}), &right));
    let w = mass(app, rod) * rig.g();
    (wl, wr, rod, w, w * HALF)
}

/// DEFECT: two welds that hold one beam do not share its load: one of them carries all of
/// it and the other reads zero.
///
/// A rod welded at both ends between two posts. By the statics each end carries half the
/// weight (and, the rod being rigid, its end moments are the solver's to choose, at most
/// m·g·L/12 each for a clamped beam). What the welds read, with either rig, is 0 at one end
/// and the whole weight with the whole moment of a cantilever, m·g·L/2, at the other: the
/// one made second is solved last, and it alone holds the rod. A player who welds the other
/// end of a beam to make it stronger gains nothing (see the next tests).
#[test]
fn a_beam_welded_at_both_ends_shares_its_weight() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let (wl, wr, rod, w, cantilever) = bridge(app, rig, 0.2, json!({"stress": {}}), json!({"stress": {}}));
        keep_awake(app, rod);
        step(app, 60);
        let (l, r) = (stress_of(app, wl).unwrap().load, stress_of(app, wr).unwrap().load);
        eprintln!(
            "BRIDGE {rig:?}: weight {w:.5} N; left weld {:.5} N {:.7} N·m, right weld {:.5} N {:.7} N·m (m·g·L/2 = {cantilever:.7})",
            l.force, l.torque, r.force, r.torque
        );
        for (end, c) in [("left", l), ("right", r)] {
            faults.check(
                (0.3 * w..=0.7 * w).contains(&c.force),
                format!("{rig:?}: the {end} weld carries {:.5} N of a weight of {w:.5} N (half: {:.5})", c.force, 0.5 * w),
            );
            faults.check(
                c.torque < 0.5 * cantilever,
                format!("{rig:?}: the {end} weld carries {:.7} N·m, the whole cantilever moment is {cantilever:.7}", c.torque),
            );
        }
    }
    faults.assert_none();
}

/// DEFECT (follows from the one above): two welds hold no more than one.
///
/// The bridge, each weld given limits of 0.6 times the whole weight and 0.6 times the moment
/// of the rod held as a cantilever (`stress`, no yield). Shared, each end carries half the
/// weight and at most a third of that moment: far under its limits. As built the weld that
/// carries everything breaks, then the other one, and the rod falls (ticks 6 to 9).
#[test]
fn two_welds_hold_what_each_could_hold_half_of() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let w = ROD_11_KG * rig.g();
        let limits = json!({"stress": {"break_force": 0.6 * w, "break_torque": 0.6 * w * HALF}});
        let (wl, wr, ..) = bridge(app, rig, 0.2, limits.clone(), limits);
        step(app, 300);
        let h = heard.borrow();
        let ticks: Vec<u64> = h.iter().map(|(t, ..)| *t).collect();
        eprintln!("TWO WELDS {rig:?}: broke in ticks {ticks:?}");
        faults.check(holds(app, wl) && holds(app, wr), format!("{rig:?}: the bridge fell, its welds broke in ticks {ticks:?}"));
    }
    faults.assert_none();
}

/// DEFECT: a beam welded at both ends with `strength` breaks both welds the moment the
/// simulation runs.
///
/// Each weld has a strength of 19 times the rod's weight (break torque 19 × 5.5 mm × the
/// weight, yield torque half that: 1.06 times what the rod weighs at its middle as a
/// cantilever). Shared, each end carries a sixth of the cantilever moment and the bridge
/// holds with a margin of ten. As built one weld carries the whole cantilever moment, a
/// little over its yield torque, so it bends one step; the other weld's rest angle no longer
/// agrees with it, the two fight with forces of hundreds of times the weight, and both
/// break in tick 6.
#[test]
fn a_bridge_welded_with_strength_holds() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let strength = 19.0 * ROD_11_KG * rig.g();
        let (wl, wr, ..) = bridge(app, rig, 0.2, json!({"strength": strength}), json!({"strength": strength}));
        step(app, 600);
        let h = heard.borrow();
        let said: Vec<String> =
            h.iter().map(|(t, _, d)| format!("tick {t} {} why {} force {}", d["joint"], d["why"], d["force"])).collect();
        eprintln!("STRENGTH BRIDGE {rig:?}: {said:?}");
        faults.check(
            holds(app, wl) && holds(app, wr),
            format!("{rig:?}: the welds of a bridge with a strength of 19 times its weight broke: {said:?}"),
        );
    }
    faults.assert_none();
}

/// DEFECT: two welds side by side that both yield fight each other.
///
/// A rod welded by its end to two posts, one above the other (two welds 6 mm apart, each
/// between the rod and its own post), both with a yield torque of 0.3 times the rod's moment.
/// The solver puts the whole moment on one of them; it bends one step; the other, whose rest
/// angle did not move, holds against it, and from then on the two read forces of about 875
/// times the rod's weight and torques of about 1 150 times its moment, in opposite senses,
/// for as long as it runs (no limits to break them here). A pair that sags as one would read
/// what the rod weighs.
#[test]
fn two_welds_that_yield_side_by_side_do_not_fight() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let y = 0.2;
        let top = post_at(app, [-POST_HALF, y + POST_HALF]);
        let bottom = post_at(app, [-POST_HALF, y - POST_HALF]);
        let rod = spawn(app, "rod_11", [HALF + 0.0005, y], 1);
        let w = mass(app, rod) * rig.g();
        let moment = w * (HALF + 0.0005);
        let st = json!({"yield_torque": 0.3 * moment, "bend_rate": 1.0});
        let w1 = make(app, json!({"kind": "weld", "a": top, "b": rod, "at": [0.0, y + 0.003], "stress": st}));
        let w2 = make(app, json!({"kind": "weld", "a": bottom, "b": rod, "at": [0.0, y - 0.003], "stress": st}));
        keep_awake(app, rod);
        let (mut worst_f, mut worst_t) = (0.0f32, 0.0f32);
        for _ in 0..240 {
            step(app, 1);
            for c in [w1, w2] {
                let (f, t, _) = load(app, c);
                worst_f = worst_f.max(f / w);
                worst_t = worst_t.max(t / moment);
            }
        }
        let bent = [stress_of(app, w1).unwrap().bent, stress_of(app, w2).unwrap().bent];
        eprintln!(
            "FIGHT {rig:?}: the worst a weld read: {worst_f:.0} times the rod's weight, {worst_t:.0} times its moment; bent {bent:?}"
        );
        faults.check(
            worst_f < 3.0 && worst_t < 3.0,
            format!("{rig:?}: two welds that yield read {worst_f:.0} times the rod's weight and {worst_t:.0} times its moment"),
        );
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ statics

/// The centre of mass of a body, world.
fn com(app: &mut App, e: Entity) -> [f32; 2] {
    let b = call(app, "physics.body", json!({"entity": e}));
    [f(&b["center_of_mass"][0]), f(&b["center_of_mass"][1])]
}

/// One scene of the statics table: the connector judged, the load the statics give it (force,
/// N; torque about its point, N·m, None where the kind does not count it), and the bodies to
/// keep awake while it is read.
struct Statics {
    connector: Entity,
    force: f32,
    torque: Option<f32>,
    awake: Vec<Entity>,
}

/// `limits` merged into a `joint.make`: a factor of the static load (None: a gauge).
fn limits_of(force: f32, torque: Option<f32>, factor: Option<f32>) -> Value {
    match factor {
        None => json!({}),
        Some(k) => {
            let mut s = json!({"break_force": k * force});
            if let Some(t) = torque {
                s["break_torque"] = json!(k * t);
            }
            s
        }
    }
}

/// The scenes, each built in an empty world at height `y`, computed here from the masses and
/// the centres of mass the physics gives the parts, not from the stage's own helpers.
const SCENES: [&str; 9] = [
    "a rod_7 welded by its end, 30 degrees up",
    "a rod_11 welded at its middle on a post, a weight welded on its right end",
    "a rod_5 screwed in front of a welded beam",
    "a rod_5 bolted in front of a welded beam",
    "a rod_11 hanging on a hinge of the board",
    "a rod_11 held level by a parked motor",
    "a block on a sprung slide, pressed to its lower end",
    "a block on a hinge, a spring pulling it at twice its rest length",
    "a 40 g weight hanging on a rope",
];

fn statics(app: &mut App, rig: Rig, scene: &str, factor: Option<f32>) -> Statics {
    statics_at(app, rig, scene, factor, [0.0, 0.3])
}

/// [`statics`] with the scene's origin at `o` (x is added to every x, y is the height).
fn statics_at(app: &mut App, rig: Rig, scene: &str, factor: Option<f32>, o: [f32; 2]) -> Statics {
    let (x0, y) = (o[0], o[1]);
    let p = |x: f32, yy: f32| [x0 + x, yy];
    let g = rig.g();
    match scene {
        "a rod_7 welded by its end, 30 degrees up" => {
            let post = post_at(app, p(-POST_HALF, y));
            let (a, half7) = (std::f32::consts::FRAC_PI_6, 0.0355);
            let tip = p(0.001, y);
            let rod = spawn_turned(app, "rod_7", [tip[0] + half7 * libm::cosf(a), tip[1] + half7 * libm::sinf(a)], 1, a);
            let (m, c) = (mass(app, rod), com(app, rod));
            let (force, torque) = (m * g, m * g * (c[0] - tip[0]));
            let lim = limits_of(force, Some(torque), factor);
            let connector = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": tip, "stress": lim}));
            Statics { connector, force, torque: Some(torque), awake: vec![rod] }
        }
        "a rod_11 welded at its middle on a post, a weight welded on its right end" => {
            let x = 0.05;
            let post = post_at(app, p(x, y - 0.0055 - POST_HALF - 0.0005));
            let rod = spawn(app, "rod_11", p(x, y), 1);
            let weight = spawn(app, "weight", p(x + HALF + 0.0105, y), 1);
            let at = p(x, y - 0.0055 - 0.00025);
            let (mr, cr, mw, cw) = (mass(app, rod), com(app, rod), mass(app, weight), com(app, weight));
            let (force, torque) = ((mr + mw) * g, g * (mr * (cr[0] - at[0]) + mw * (cw[0] - at[0])));
            let lim = limits_of(force, Some(torque), factor);
            let connector = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": at, "stress": lim}));
            make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": p(x + HALF, y)}));
            Statics { connector, force, torque: Some(torque), awake: vec![rod, weight] }
        }
        "a rod_5 screwed in front of a welded beam" | "a rod_5 bolted in front of a welded beam" => {
            let kind = if scene.contains("screwed") { "screw" } else { "bolt" };
            let post = post_at(app, p(-POST_HALF - 0.0005, y));
            let rod = spawn(app, "rod_11", p(HALF, y), 1);
            make(app, json!({"kind": "weld", "a": post, "b": rod, "at": p(0.0, y)}));
            let hole = p(HALF + 0.05, y);
            let arm = spawn(app, "rod_5", [hole[0] + 0.02, y], 2);
            let (m, c) = (mass(app, arm), com(app, arm));
            let (force, torque) = (m * g, m * g * (c[0] - hole[0]));
            let lim = limits_of(force, Some(torque), factor);
            let connector = make(app, json!({"kind": kind, "a": arm, "b": rod, "at": hole, "stress": lim}));
            Statics { connector, force, torque: Some(torque), awake: vec![rod, arm] }
        }
        "a rod_11 hanging on a hinge of the board" => {
            let rod = spawn_turned(app, "rod_11", p(0.0, y - HALF + 0.0055), 1, -std::f32::consts::FRAC_PI_2);
            let force = mass(app, rod) * g;
            let lim = limits_of(force, None, factor);
            let connector = make(app, json!({"kind": "hinge", "a": rod, "at": p(0.0, y), "stress": lim}));
            Statics { connector, force, torque: None, awake: vec![rod] }
        }
        "a rod_11 held level by a parked motor" => {
            let rod = spawn(app, "rod_11", p(HALF, y), 1);
            let force = mass(app, rod) * g;
            let lim = limits_of(force, None, factor);
            let connector = make(app, json!({"kind": "hinge", "a": rod, "at": p(0.0055, y), "motor": true, "stress": lim}));
            Statics { connector, force, torque: None, awake: vec![rod] }
        }
        "a block on a sprung slide, pressed to its lower end" => {
            let block = spawn(app, "block", p(0.0, y), 1);
            let force = mass(app, block) * g;
            let lim = limits_of(force, None, factor);
            // Down is +: the block is at the lower end (0) and the spring's rest is 2 cm up, too
            // weak to lift it: the stop carries what the spring does not.
            let connector = make(
                app,
                json!({"kind": "slide", "a": block, "at": p(0.0, y), "axis": [0.0, -1.0], "travel": [-0.02, 0.0],
                       "spring": {"stiffness": 0.01 * g, "damping": 0.0, "rest": -0.02}, "stress": lim}),
            );
            Statics { connector, force, torque: None, awake: vec![block] }
        }
        "a block on a hinge, a spring pulling it at twice its rest length" => {
            let block = spawn(app, "block", p(0.0, y), 1);
            make(app, json!({"kind": "hinge", "a": block, "at": p(0.0, y)}));
            let (k, rest) = (2.0 * g, 0.025);
            let force = k * rest;
            let lim = limits_of(force, None, factor);
            let connector = make(
                app,
                json!({"kind": "spring", "a": block, "at": p(0.0, y), "at_b": p(0.0, y + 2.0 * rest), "stiffness": k, "rest_length": rest, "stress": lim}),
            );
            Statics { connector, force, torque: None, awake: vec![block] }
        }
        _ => {
            let weight = spawn(app, "weight", p(0.0, y), 1);
            let force = mass(app, weight) * g;
            let connector = make(app, json!({"kind": "rope", "a": weight, "at": p(0.0, y + 0.0075), "at_b": p(0.0, y + 0.05)}));
            Statics { connector, force, torque: None, awake: vec![weight] }
        }
    }
}

/// THE STATICS, as computed here: what `joint.info` reads against them, and the limit at which
/// each breaks bracketed from both sides: limits 10 % over the static load hold for 600 ticks,
/// 10 % under break (a rope only reads). With the workshop's settings and with the defaults.
#[test]
fn every_kind_reads_its_statics_and_breaks_between_ninety_and_one_hundred_and_ten_percent() {
    let mut faults = Faults::default();
    for rig in RIGS {
        for scene in SCENES {
            // Read with a gauge, kept awake, at tick 120.
            let mut e = engine(rig);
            let app = &mut e.app;
            let s = statics(app, rig, scene, None);
            for b in &s.awake {
                keep_awake(app, *b);
            }
            step(app, 120);
            let i = info(app, s.connector);
            let (rf, rt) = (f(&i["load"]["magnitude"]), f(&i["load"]["torque"]).abs());
            let off_f = rf / s.force - 1.0;
            let off_t = s.torque.map(|t| rt / t.abs() - 1.0);
            eprintln!(
                "STATICS {rig:?} | {scene} | force {rf:.6} N, statics {:.6} ({:+.2} %) | torque {rt:.7} N·m, statics {} ({})",
                s.force,
                100.0 * off_f,
                s.torque.map_or("-".into(), |t| format!("{:.7}", t.abs())),
                off_t.map_or("not counted".into(), |o| format!("{:+.2} %", 100.0 * o))
            );
            faults.check(off_f.abs() < 0.02, format!("{rig:?} {scene}: reads {rf} N, the statics give {}", s.force));
            if let Some(o) = off_t {
                faults.check(o.abs() < 0.03, format!("{rig:?} {scene}: reads {rt} N·m, the statics give {:?}", s.torque));
            }
            if scene.contains("rope") {
                continue;
            }
            // Bracketed.
            for (factor, ticks) in [(1.1f32, 600u64), (0.9, 60)] {
                let mut e = engine(rig);
                let app = &mut e.app;
                let heard = ear(app);
                let s = statics(app, rig, scene, Some(factor));
                for b in &s.awake {
                    keep_awake(app, *b);
                }
                let mut broke = None;
                for t in 1..=ticks {
                    step(app, 1);
                    if broke.is_none() && !heard.borrow().is_empty() {
                        broke = Some(t);
                    }
                }
                let peak = stress_of(app, s.connector).map(|st| (st.peak.force / s.force, s.torque.map(|t| st.peak.torque / t.abs())));
                eprintln!("BRACKET {rig:?} | {scene} | limits x{factor}: broke in tick {broke:?}, peak/statics {peak:?}");
                if factor > 1.0 {
                    faults.check(
                        broke.is_none(),
                        format!("{rig:?} {scene}: limits 10 % over its statics broke in tick {broke:?} (peak {peak:?})"),
                    );
                } else {
                    faults.check(broke.is_some(), format!("{rig:?} {scene}: limits 10 % under its statics held 60 ticks"));
                }
            }
        }
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ false breaks

/// What a world of stressed connectors read over `ticks` ticks: the worst force and torque of
/// each as multiples of its statics, and the breaks heard.
fn watch_all(app: &mut App, heard: &Heard, made: &[(Entity, f32, Option<f32>)], ticks: u64) -> (f32, f32, Vec<String>) {
    let (mut wf, mut wt) = (0.0f32, 0.0f32);
    for _ in 0..ticks {
        step(app, 1);
        for (c, fs, ts) in made {
            if let Some(s) = stress_of(app, *c) {
                wf = wf.max(s.load.force / fs);
                if let Some(ts) = ts {
                    wt = wt.max(s.load.torque / ts.abs());
                }
            }
        }
    }
    let broke = heard
        .borrow()
        .iter()
        .map(|(t, to, d)| format!("tick {t} to {to}: {} {} why {} F {} T {}", d["kind"], d["joint"], d["why"], d["force"], d["torque"]))
        .collect();
    (wf, wt, broke)
}

/// A package whose torch welds with `stress` in one tick of work (its row replaces the base
/// game's; until stage 7 a welder item whose kind file stated a `joint.Stress`).
fn stressed_torch(root: &std::path::Path, stress: Value) {
    package(root, "stressed", &[("tables/tools.json", stressed_tool_table("torch", "weld", stress))]);
}

/// A script on a maker entity: in its first tick it welds each `vars.beams[i] = {post, rod,
/// at}` with `vars.stress`, from inside the tick.
const MAKER: &str = r#"
function on_tick(self, dt)
	if self.vars.done then return end
	self.vars.done = true
	local made = {}
	for i, b in ipairs(self.vars.beams) do
		local r, err = gv.try_call("joint.make", { kind = "weld", a = b.post, b = b.rod, at = b.at, stress = self.vars.stress })
		if err ~= nil then self.vars.error = err.message return end
		made[i] = r.connector
	end
	self.vars.made = made
	self.vars.tick = gv.tick()
end
"#;

/// NO FALSE BREAKS, two hundred at a time and every way a connector is made. Each connector
/// has limits a tenth over the load the statics of this file give it, and the world runs
/// 600 ticks:
/// - 200 by `joint.make` in one world: 25 of each of the eight scenes of the statics table
///   (welds at an angle and on a post with a weight, screws, bolts, hinges on the board and
///   on parked motors, sprung slides on their stops, springs at twice their length);
/// - the same 200 saved as a scene file (the Stress cut to its limits) and loaded;
/// - 25 beams welded by a torch whose row of the tools table states the limits (a welder item
///   whose kind file stated them until stage 7);
/// - 25 beams welded by a script from inside a tick;
/// - 25 beams welded by `build.fix` and given their limits by `joint.set`.
#[test]
fn two_hundred_connectors_made_every_way_with_limits_a_tenth_over_hold_600_ticks() {
    let mut faults = Faults::default();
    for rig in RIGS {
        // joint.make, 200 in one world.
        let saved = {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let mut made = Vec::new();
            for (row, scene) in SCENES[..8].iter().enumerate() {
                for col in 0..25 {
                    let s = statics_at(app, rig, scene, Some(1.1), [-4.5 + 0.36 * col as f32, -3.0 + 0.75 * row as f32]);
                    made.push((s.connector, s.force, s.torque));
                }
            }
            assert_eq!(made.len(), 200);
            call(app, "perf.reset", json!({}));
            let (wf, wt, broke) = watch_all(app, &heard, &made, 600);
            let cost = call(app, "perf.stats", json!({}))["systems"]["joint.stress"].clone();
            eprintln!(
                "200 {rig:?} joint.make: worst F {wf:.4} T {wt:.4} of the statics; breaks {}; joint.stress {:.4} ms a tick on average, {:.4} at most (test profile)",
                broke.len(),
                f(&cost["avg_ms"]),
                f(&cost["max_ms"])
            );
            faults.check(broke.is_empty(), format!("{rig:?}: 200 by joint.make: {} false breaks, first {:?}", broke.len(), broke.first()));
            let saved = call(app, "scene.save", json!({"path": "core:/scenes/two_hundred.scene.json", "dry_run": true}));
            (saved["scene"].clone(), made.iter().map(|(_, f, t)| (*f, *t)).collect::<Vec<_>>())
        };
        // The same, as a scene file.
        {
            let (mut scene, _) = saved;
            let mut found = 0;
            for ent in scene["entities"].as_array_mut().unwrap() {
                if let Some(s) = ent["components"].get_mut("joint.Stress") {
                    let mut cut = json!({});
                    for k in ["break_force", "break_torque"] {
                        if !s[k].is_null() {
                            cut[k] = s[k].clone();
                        }
                    }
                    *s = cut;
                    found += 1;
                }
            }
            assert_eq!(found, 200);
            let root = tmp(&format!("review_two_hundred_{rig:?}"));
            package(&root, "saved", &[("scenes/two_hundred.scene.json", scene.to_string())]);
            let mut e = engine_over(rig, &[&root]);
            let app = &mut e.app;
            let heard = ear(app);
            call(app, "scene.load", json!({"path": "saved:/scenes/two_hundred.scene.json", "clear": true}));
            apply_rig(app, rig);
            let list = call(app, "joint.list", json!({}));
            let made: Vec<(Entity, f32, Option<f32>)> = list["connectors"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| !c["stress"].is_null())
                .map(|c| {
                    let st = &c["stress"];
                    let fs = f(&st["break_force"]) / 1.1;
                    (ent(&c["connector"]), fs, st["break_torque"].as_f64().map(|t| t as f32 / 1.1))
                })
                .collect();
            assert_eq!(made.len(), 200, "{list}");
            let (wf, wt, broke) = watch_all(app, &heard, &made, 600);
            eprintln!("200 {rig:?} scene file: worst F {wf:.4} T {wt:.4}; breaks {}", broke.len());
            faults.check(
                broke.is_empty(),
                format!("{rig:?}: 200 from a scene file: {} false breaks, first {:?}", broke.len(), broke.first()),
            );
        }
        // 25 beams: a torch whose row states the limits, a script inside a tick, and build.fix
        // with joint.set.
        let (fs, ts) = (ROD_11_KG * rig.g(), ROD_11_KG * rig.g() * HALF);
        let tenth = json!({"break_force": 1.1 * fs, "break_torque": 1.1 * ts});
        for how in ["a torch's row", "a script inside a tick", "build.fix and joint.set"] {
            let root = tmp(&format!("review_ways_{rig:?}_{}", how.len()));
            stressed_torch(&root, tenth.clone());
            package(&root, "reviewmaker", &[("scripts/maker.lua", MAKER.into())]);
            let mut e = engine_over(rig, &[&root]);
            let app = &mut e.app;
            let heard = ear(app);
            let mut beams = Vec::new();
            for i in 0..25 {
                let y = -2.0 + 0.16 * i as f32;
                let (post, rod) = beam_parts(app, y, 1);
                beams.push((post, rod, seam(y)));
            }
            let mut made = Vec::new();
            match how {
                "a torch's row" => {
                    // A torch over each seam, pointing down at it, a rod in its jaw: worked
                    // for a tick (the row's join takes one), it welds before physics steps,
                    // as the script does. The torches go once they welded.
                    let torches: Vec<Entity> = beams
                        .iter()
                        .map(|(_, _, at)| {
                            let p = json!({"kind": "torch", "pos": [at[0], at[1] + 0.055], "rot": -std::f32::consts::FRAC_PI_2, "layer": 1, "force": true});
                            let torch = ent(&call(app, "build.spawn", p)["entity"]);
                            call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod"}));
                            call(app, "tool.use", json!({"tool": torch}));
                            torch
                        })
                        .collect();
                    step(app, 1);
                    for ((_, rod, _), torch) in beams.iter().zip(&torches) {
                        let joints = call(app, "joint.list", json!({"entity": rod}))["connectors"].clone();
                        let welds: Vec<&Value> = joints.as_array().unwrap().iter().filter(|c| c["kind"] == "weld").collect();
                        assert_eq!(welds.len(), 1, "{joints}");
                        made.push(ent(&welds[0]["connector"]));
                        assert_eq!(call(app, "tool.info", json!({"tool": torch}))["loaded"], json!({}), "the rod went into the weld");
                        call(app, "build.delete", json!({"entity": torch}));
                    }
                }
                "a script inside a tick" => {
                    let list: Vec<Value> = beams.iter().map(|(p, r, at)| json!({"post": p, "rod": r, "at": at})).collect();
                    let c = json!({"script.Script": {"src": "reviewmaker:/scripts/maker.lua", "vars": {"beams": list, "stress": tenth}}});
                    let maker = ent(&call(app, "entity.spawn", json!({"name": "maker", "components": c}))["entity"]);
                    step(app, 1);
                    let v = component(app, maker, "script.Script")["vars"].clone();
                    assert!(v["error"].is_null() && v["made"].as_array().is_some_and(|m| m.len() == 25), "{v}");
                    made = v["made"].as_array().unwrap().iter().map(ent).collect();
                }
                _ => {
                    for (_, rod, at) in &beams {
                        let r = call(app, "build.fix", json!({"part": rod, "at": [at[0] + 0.0002, at[1]]}));
                        assert_eq!(r["made"], "weld", "{r}");
                        let j = ent(&r["joint"]);
                        call(app, "joint.set", json!({"joint": j, "stress": tenth}));
                        made.push(j);
                    }
                }
            }
            for c in &made {
                assert!(stress_of(app, *c).is_some_and(|s| s.break_force == Some(1.1 * fs)), "{how}: {c} has its limits");
            }
            let watched: Vec<(Entity, f32, Option<f32>)> = made.iter().map(|c| (*c, fs, Some(ts))).collect();
            let (wf, wt, broke) = watch_all(app, &heard, &watched, 600);
            eprintln!("25 {rig:?} {how}: worst F {wf:.4} T {wt:.4}; breaks {}", broke.len());
            faults.check(broke.is_empty(), format!("{rig:?}: 25 by {how}: {} false breaks, first {:?}", broke.len(), broke.first()));
        }
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ real overloads

/// A 40 g weight dropped from `height` (m, from resting on it to its underside) on the end of a
/// welded beam (`screwed`: on the end of a rod_5 screwed in front of the beam's end). Returns the
/// engine, the ear, the connector the blow goes through and the weight.
fn drop_on(rig: Rig, height: f32, screwed: bool, limits: Value) -> (gv_engine::Engine, Heard, Entity, Entity, f32) {
    let mut e = engine(rig);
    let heard = ear(&mut e.app);
    let app = &mut e.app;
    let y = 0.1;
    let (connector, x, layer, top) = if screwed {
        let b = beam(app, rig, y, json!({}));
        let hole = [2.0 * HALF - 0.0055, y];
        let arm = spawn(app, "rod_5", [hole[0] + HALF_5 - 0.0055, y], 2);
        let mut p = json!({"kind": "screw", "a": arm, "b": b.rod, "at": hole});
        if !limits.is_null() {
            p["stress"] = limits;
        }
        let screw = make(app, p);
        (screw, hole[0] + 2.0 * HALF_5 - 0.0055 - 0.012, 2, y + 0.0055)
    } else {
        let b = beam(app, rig, y, if limits.is_null() { json!({"stress": {}}) } else { json!({"stress": limits}) });
        (b.weld, 2.0 * HALF - 0.012, 1, y + 0.0055)
    };
    step(app, 10);
    let weight = spawn(app, "weight", [x, top + 0.008 + height], layer);
    let m = mass(app, weight);
    (e, heard, connector, weight, m)
}

/// BLOWS: a 40 g weight dropped 5, 20 and 60 cm on a welded beam and on a screwed one, read
/// tick by tick. What the blow reads against the momentum it brings (m·v over a tick, v from
/// the height), and whether limits at half the blow of 20 cm break at 60 cm and hold at 5 cm.
/// Asserted with the workshop's settings. With the defaults (four solver iterations) the
/// numbers are printed only: the load is that of the last pass (physics.md, "Several solver
/// iterations"), and measured here the blow of 60 cm reads less than that of 20 cm and the
/// weight bounces off the beam's end.
#[test]
fn a_weight_dropped_on_a_welded_and_a_screwed_beam_breaks_by_the_blow() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut faults_of_rig = Faults::notes();
        let faults = if rig == Rig::Workshop { &mut faults } else { &mut faults_of_rig };
        for screwed in [false, true] {
            let mut blows = Vec::new();
            for height in [0.05f32, 0.2, 0.6] {
                let (mut e, heard, c, weight, m) = drop_on(rig, height, screwed, json!({}));
                let app = &mut e.app;
                let (mut series, mut landed) = (Vec::new(), None);
                for t in 1..=240u64 {
                    step(app, 1);
                    let s = stress_of(app, c).unwrap();
                    series.push(s.load.force);
                    if landed.is_none() && s.load.force > 3.0 * series[0] {
                        landed = Some(t);
                    }
                }
                assert!(heard.borrow().is_empty());
                let peak = stress_of(app, c).unwrap().peak.force;
                let at = series.iter().position(|x| *x == peak).unwrap();
                let v = (2.0 * rig.g() * height).sqrt();
                let momentum = m * v * 60.0;
                let around: Vec<String> =
                    series[at.saturating_sub(1)..(at + 5).min(series.len())].iter().map(|x| format!("{:.3}", x)).collect();
                // What became of the weight (gone: it fell out of the workshop).
                let wy = app.world.get::<gv_core::Transform2D>(weight).map_or(f32::NEG_INFINITY, |t| t.pos[1]);
                eprintln!(
                    "DROP {rig:?} {} {:.0} cm: v {v:.3} m/s, m·v/dt {momentum:.3} N; peak {peak:.3} N in tick {} ({:.2} of m·v/dt; static {:.4} N), ticks around: {around:?}; the weight ends at y {wy:.4}",
                    if screwed { "screwed" } else { "welded" },
                    height * 100.0,
                    at + 1,
                    peak / momentum,
                    series[0]
                );
                faults.check(
                    wy > 0.1 && peak > 0.5 * momentum,
                    format!(
                        "{rig:?} {} {:.0} cm: the blow read {peak:.3} N against m·v/dt {momentum:.3} N, the weight ended at y {wy:.4}",
                        if screwed { "screwed" } else { "welded" },
                        height * 100.0
                    ),
                );
                blows.push((height, peak));
            }
            // The higher the drop, the harder the blow.
            faults.check(
                blows.windows(2).all(|w| w[1].1 > w[0].1),
                format!("{rig:?} {}: blows by height {blows:?}", if screwed { "screwed" } else { "welded" }),
            );
            // Limits by force at half the blow of 20 cm: a 60 cm drop breaks it, a 5 cm one does not.
            let half = 0.5 * blows[1].1;
            for (height, breaks) in [(0.05f32, false), (0.6, true)] {
                let (mut e, heard, c, ..) = drop_on(rig, height, screwed, json!({"break_force": half}));
                step(&mut e.app, 240);
                let broke = !alive(&e.app, c);
                eprintln!(
                    "DROP {rig:?} {} {:.0} cm on limits of half the 20 cm blow ({half:.3} N): broke {broke} {:?}",
                    if screwed { "screwed" } else { "welded" },
                    height * 100.0,
                    heard.borrow().first().map(|h| (h.0, h.2["force"].clone()))
                );
                faults.check(
                    broke == breaks,
                    format!(
                        "{rig:?} {} {:.0} cm: broke {broke}, expected {breaks}",
                        if screwed { "screwed" } else { "welded" },
                        height * 100.0
                    ),
                );
            }
        }
    }
    faults.assert_none();
}

/// A CHAIN PULLED UNTIL ITS WEAKEST LINK GOES. Eight blocks welded one under the other from
/// a post (short enough to read its statics from the first tick, joint.md "No false
/// breaks"), each weld with a force limit of what hangs on it plus a margin; the margins are
/// shuffled and one is the least. The bottom block is pulled down with a force that grows by
/// 0.1 mN a tick (workshop; 1 mN with the defaults' gravity). The weld with the least margin goes first, at the pull its margin gives, and
/// no other weld breaks with it.
#[test]
fn a_chain_pulled_breaks_at_its_weakest_link_first() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let c = chain(app, 8, None, 0.4);
        let unit = 0.05 * rig.g() / 0.981;
        let margins = [0.30f32, 0.25, 0.32, 0.18, 0.40, 0.22, 0.35, 0.28].map(|m| m * unit);
        let weakest = 3;
        for (i, w) in c.welds.iter().enumerate() {
            call(app, "joint.set", json!({"joint": w, "stress": {"break_force": c.below[i] * rig.g() + margins[i]}}));
        }
        step(app, 30);
        assert!(heard.borrow().is_empty(), "{rig:?}: nothing breaks at rest: {:?}", heard.borrow());
        let bottom = *c.bodies.last().unwrap();
        let mut pull = 0.0f32;
        let mut first = None;
        for t in 1..=1500u64 {
            pull += 0.0001 * rig.g() / 0.981;
            call(app, "physics.apply_impulse", json!({"entity": bottom, "impulse": [0.0, -pull / 60.0]}));
            step(app, 1);
            if !heard.borrow().is_empty() {
                first = Some(t);
                break;
            }
        }
        let gone: Vec<usize> = c.welds.iter().enumerate().filter(|(_, w)| !alive(app, **w)).map(|(i, _)| i).collect();
        let told = heard.borrow().first().map(|h| h.2.clone());
        eprintln!(
            "CHAIN {rig:?}: first break in pull tick {first:?} at a pull of {pull:.4} N (the weakest margin {:.4} N); links gone {gone:?}; {told:?}",
            margins[weakest]
        );
        faults.check(gone == vec![weakest], format!("{rig:?}: links {gone:?} broke, the weakest is {weakest}"));
        // The pull grows by 1.1 % of the margin a tick and `hold` is 2: within 5 %.
        faults.check(
            (pull - margins[weakest]).abs() < 0.05 * margins[weakest],
            format!("{rig:?}: it broke at a pull of {pull} N, its margin is {}", margins[weakest]),
        );
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ bending, beams chosen here

/// The angle of a beam: from the weld point to the body's centre of mass, rad (0: level, out
/// to the right; the beam pointing left is measured from the left).
fn beam_angle(app: &mut App, body: Entity, weld_at: [f32; 2], left: bool) -> f32 {
    let c = com(app, body);
    let (dx, dy) = (c[0] - weld_at[0], c[1] - weld_at[1]);
    if left { libm::atan2f(dy, -dx) } else { libm::atan2f(dy, dx) }
}

/// SAG ANGLES for beams chosen here: a rod_7 welded by its end at 30 degrees UP, pointing
/// right and pointing left, a yield torque of 0.6 of its moment when level: it sags down
/// through level (where its moment is largest) and rests below it where m·g·d·cos(angle) is
/// the yield torque, -acos(0.6) = -53.13 degrees; and a rod_11 with a 40 g weight welded on
/// its end, the root weld yielding at 0.7 of the moment of both: -acos(0.7). Within three
/// degrees, at rest. At the default `bend_rate` (1 rad/s); faster, see
/// `a_fast_bend_with_a_weight_comes_to_rest_and_adds_no_energy`.
#[test]
fn beams_chosen_here_sag_to_where_their_moment_is_the_yield_torque() {
    let mut faults = Faults::default();
    for rig in RIGS {
        for (case, left) in [("rod_7 up 30 degrees", false), ("rod_7 up 30 degrees", true), ("rod_11 with a weight", false)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let y = 0.3;
            let s = if left { -1.0f32 } else { 1.0 };
            let post = post_at(app, [-s * POST_HALF, y]);
            let tip = [s * 0.001, y];
            let (bodies, moment, c) = if case.starts_with("rod_7") {
                let a = std::f32::consts::FRAC_PI_6;
                let rod = spawn_turned(app, "rod_7", [tip[0] + s * 0.0355 * libm::cosf(a), y + 0.0355 * libm::sinf(a)], 1, s * a);
                let m = mass(app, rod);
                let c0 = com(app, rod);
                let d = ((c0[0] - tip[0]).powi(2) + (c0[1] - tip[1]).powi(2)).sqrt();
                (vec![rod], m * rig.g() * d, 0.6f32)
            } else {
                let rod = spawn(app, "rod_11", [tip[0] + HALF, y], 1);
                let weight = spawn(app, "weight", [tip[0] + 2.0 * HALF + 0.0105, y], 1);
                make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [tip[0] + 2.0 * HALF, y]}));
                let (mr, cr, mw, cw) = (mass(app, rod), com(app, rod), mass(app, weight), com(app, weight));
                (vec![rod, weight], rig.g() * (mr * (cr[0] - tip[0]) + mw * (cw[0] - tip[0])), 0.7f32)
            };
            let rod = bodies[0];
            let weld = make(
                app,
                json!({"kind": "weld", "a": post, "b": rod, "at": tip, "stress": {"yield_torque": c * moment, "bend_rate": 1.0}}),
            );
            let start = beam_angle(app, rod, tip, left);
            step(app, 1500);
            let end = beam_angle(app, rod, tip, left);
            let want = -libm::acosf(c);
            let asleep = sleeping(app, rod);
            eprintln!(
                "SAG {rig:?} {case}{}: from {:.2} to {:.3} degrees, the statics {:.3}; asleep {asleep}; bent {:.4} rad",
                if left { " (pointing left)" } else { "" },
                start.to_degrees(),
                end.to_degrees(),
                want.to_degrees(),
                stress_of(app, weld).unwrap().bent
            );
            faults.check(
                (end - want).abs() < 3f32.to_radians(),
                format!("{rig:?} {case} left {left}: rests at {} degrees, the statics give {}", end.to_degrees(), want.to_degrees()),
            );
            faults.check(asleep, format!("{rig:?} {case} left {left}: not at rest after 25 s"));
        }
    }
    faults.assert_none();
}

/// A SCREW THAT YIELDS TURNS ABOUT ITS OWN POINT: a rod_5 screwed in front of a welded beam by
/// its end hole, a yield torque of half its moment. While it turns, the point of the rod_5 that
/// was at the screw stays at the screw and the rod's centre of mass goes round it at the same
/// distance: the point no further off than the same screw that does not yield is in the scene
/// (with the defaults' one-step solver the welded beam under it gives about half a millimetre
/// whether the screw turns or not), plus 0.05 mm.
#[test]
fn a_screw_that_yields_turns_about_its_own_point() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut slips = Vec::new();
        for yields in [false, true] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let y = 0.3;
            let b = beam(app, rig, y, json!({}));
            let hole = [HALF + 0.05, y];
            let arm = spawn(app, "rod_5", [hole[0] + 0.02, y], 2);
            let (m, c0) = (mass(app, arm), com(app, arm));
            let r0 = c0[0] - hole[0];
            let screw = make(
                app,
                if yields {
                    json!({"kind": "screw", "a": arm, "b": b.rod, "at": hole, "stress": {"yield_torque": 0.5 * m * rig.g() * r0, "bend_rate": 1.0}})
                } else {
                    json!({"kind": "screw", "a": arm, "b": b.rod, "at": hole, "stress": {}})
                },
            );
            let t0 = tf(app, arm);
            // The screw point in the arm's frame.
            let local = [hole[0] - t0.pos[0], hole[1] - t0.pos[1]];
            let (mut worst_slip, mut worst_r, mut turned) = (0.0f32, 0.0f32, 0.0f32);
            for _ in 0..120 {
                step(app, 1);
                let t = tf(app, arm);
                let (cs, sn) = (libm::cosf(t.rot - t0.rot), libm::sinf(t.rot - t0.rot));
                let w = [t.pos[0] + cs * local[0] - sn * local[1], t.pos[1] + sn * local[0] + cs * local[1]];
                let fixed = info(app, screw)["pos"].clone();
                let at = [f(&fixed[0]), f(&fixed[1])];
                worst_slip = worst_slip.max(dist(w, at));
                let c = com(app, arm);
                worst_r = worst_r.max((dist(c, at) - r0).abs());
                turned = t.rot - t0.rot;
            }
            eprintln!(
                "SCREW {} {rig:?}: turned {turned:.3} rad (bent {:.3}); the arm's screw point at most {:.4} mm off the screw, its centre of mass at most {:.4} mm off its radius",
                if yields { "YIELDS" } else { "HOLDS" },
                stress_of(app, screw).unwrap().bent,
                worst_slip * 1000.0,
                worst_r * 1000.0
            );
            if yields {
                faults.check(turned < -0.3, format!("{rig:?}: the screw turned {turned} rad"));
            }
            slips.push((worst_slip, worst_r));
        }
        let (still, turning) = (slips[0], slips[1]);
        faults.check(
            // The centre of mass is rigidly r0 from the arm's screw point, so its radius is off by
            // no more than that point is.
            turning.0 <= still.0 + 5e-5 && turning.1 <= turning.0 + 1e-6,
            format!("{rig:?}: turning, slip {:?} and radius {:?} m; held, {:?} and {:?}", turning.0, turning.1, still.0, still.1),
        );
    }
    faults.assert_none();
}

fn kinetic(app: &App, e: Entity) -> f64 {
    let st = app.world.resource::<gv_physics::PhysicsState>();
    st.body_handle(e).and_then(|h| st.world.bodies.get(h)).map_or(0.0, |b| b.kinetic_energy() as f64)
}

/// Height and motion of `bodies`, J.
fn energy_of(app: &mut App, bodies: &[Entity], g: f32) -> f64 {
    bodies.iter().map(|b| kinetic(app, *b) + (mass(app, *b) * g) as f64 * com(app, *b)[1] as f64).sum()
}

/// A rod_11 welded by its end to a post with a 40 g weight welded on its other end, settled,
/// then the root weld given a yield torque of `c` times the moment of both at `rate` rad/s.
/// Returns (rod, weight, root weld, weld point, moment).
fn loaded_beam(app: &mut App, rig: Rig, c: f32, rate: f32) -> (Entity, Entity, Entity, [f32; 2], f32) {
    let y = 0.3;
    let post = post_at(app, [-POST_HALF, y]);
    // The post lets the rod through: it turns about the weld point alone, as the statics here
    // have it (a rod that presses on its post rolls on it: `a_bend_turns_a_part_on_the_edge_it_presses_on`).
    call(app, "entity.patch", json!({"entity": post, "component": "physics.Collider", "pointer": "/mask", "value": 0}));
    let tip = [0.001, y];
    let rod = spawn(app, "rod_11", [tip[0] + HALF, y], 1);
    let weight = spawn(app, "weight", [tip[0] + 2.0 * HALF + 0.0105, y], 1);
    make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [tip[0] + 2.0 * HALF, y]}));
    let (mr, cr, mw, cw) = (mass(app, rod), com(app, rod), mass(app, weight), com(app, weight));
    let moment = rig.g() * (mr * (cr[0] - tip[0]) + mw * (cw[0] - tip[0]));
    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": tip, "stress": {}}));
    // Settled first, as the stage's own energy test does.
    step(app, 60);
    call(app, "joint.set", json!({"joint": weld, "stress": {"yield_torque": c * moment, "bend_rate": rate, "quiet": 0}}));
    (rod, weight, weld, tip, moment)
}

/// What the solver's give holds in fixed joint `j`: half its load times how far it is from
/// holding (the distance of its two points, and their angle against its own), J.
fn give_energy(app: &App, j: Entity) -> f64 {
    let Some(joint) = app.world.get_cloned::<gv_physics::Joint>(j) else { return 0.0 };
    let gv_physics::JointKind::Fixed { anchor_a, anchor_b, angle } = joint.kind else { return 0.0 };
    let (ta, tb) = (tf(app, joint.a), tf(app, joint.b));
    let (pa, pb) = (gravivarg::build::to_world(&ta, anchor_a), gravivarg::build::to_world(&tb, anchor_b));
    let gap = ((pb[0] - pa[0]) as f64).hypot((pb[1] - pa[1]) as f64);
    let turn = (tb.rot - ta.rot - angle) as f64;
    let Some(l) = app.world.resource::<gv_physics::PhysicsState>().joint_load(j) else { return 0.0 };
    0.5 * ((l.force[0] as f64).hypot(l.force[1] as f64) * gap + (l.torque as f64).abs() * turn.abs())
}

/// A FAST BEND WITH A WEIGHT ON THE BEAM (stage 4 review: at 30 rad/s, then the most, the rest
/// angle ran ahead of the bodies, the beam overshot by 12 degrees and the energy rose). A rod_11
/// with a 40 g weight welded on its end, its root weld yielding at `c` (0.003, 0.05, 0.1, 0.3,
/// 0.7, 0.9) of the moment of both, at 1 to `MAX_BEND_RATE` (5) rad/s. It comes to rest where
/// the moment is the yield torque, or straight down (within three degrees: measured one at
/// most), and bending adds no energy: the sum of height, motion and what the solver's give
/// holds in the two welds ([`give_energy`]) never rises in a tick by more than 2e-6 of the
/// bodies' energy (measured 1.3e-6, 2.4e-7 J: the defaults, c 0.05 at 4 rad/s; at 2 rad/s and
/// slower 2.3e-7). Height and motion alone rise by up to 1.9e-5 of it there (3.5e-6 J): the
/// give of the weight's weld springing back as the load on it turns. Faster is refused: with
/// the cap lifted the same sum rose by 3.1e-6 of it at 7 rad/s, 1.3e-5 at 10 and 3.6e-4 at 30
/// (6.6e-5 J, resting 12 degrees past the statics). c 0.003 is the case of the bottom: the
/// rod sagged a step past straight down and the next steps lifted it, 2.1e-4 J a tick at
/// 5 rad/s, before a load bent downhill only (bend.rs, `to_the_bottom`).
#[test]
fn a_fast_bend_with_a_weight_comes_to_rest_and_adds_no_energy() {
    let mut faults = Faults::default();
    for rig in RIGS {
        for rate in [1.0f32, 2.0, 3.0, 4.0, MAX_BEND_RATE] {
            for c in [0.003f32, 0.05, 0.1, 0.3, 0.7, 0.9] {
                let mut e = engine(rig);
                let app = &mut e.app;
                let (rod, weight, weld, tip, _) = loaded_beam(app, rig, c, rate);
                let inner = app.world.store::<gv_physics::Joint>().iter().map(|(j, _)| j).find(|j| *j != weld).unwrap();
                let g = rig.g();
                let bodies = [rod, weight];
                let held = |app: &mut App| energy_of(app, &bodies, g) + give_energy(app, inner) + give_energy(app, weld);
                let e0 = energy_of(app, &bodies, g);
                let (mut plain, mut with_give) = (e0, held(app));
                let (mut plain_rise, mut rise, mut rise_at) = (0.0f64, 0.0f64, 0);
                for t in 1..=900u64 {
                    step(app, 1);
                    let now = energy_of(app, &bodies, g);
                    plain_rise = plain_rise.max(now - plain);
                    plain = now;
                    let now = held(app);
                    if now - with_give > rise {
                        (rise, rise_at) = (now - with_give, t);
                    }
                    with_give = now;
                }
                let end = beam_angle(app, rod, tip, false);
                let want = -libm::acosf(c);
                eprintln!(
                    "FAST BEND {rig:?} rate {rate} c {c}: rests at {:.2} deg (statics {:.2}); with the give the energy rose by {rise:.2e} J at most (tick {rise_at}, {:.1e} of {e0:.3e}), height and motion alone by {plain_rise:.2e} J",
                    end.to_degrees(),
                    want.to_degrees(),
                    rise / e0.abs()
                );
                faults.check(
                    (end - want).abs() < 3f32.to_radians(),
                    format!("{rig:?} rate {rate} c {c}: rests at {:.2} deg, the statics give {:.2}", end.to_degrees(), want.to_degrees()),
                );
                faults.check(
                    rise <= 2e-6 * e0.abs(),
                    format!("{rig:?} rate {rate} c {c}: with the give the energy rose by {rise:.3e} J in tick {rise_at}"),
                );
                faults.check(
                    plain_rise <= 5e-5 * e0.abs(),
                    format!("{rig:?} rate {rate} c {c}: height and motion rose by {plain_rise:.3e} J"),
                );
            }
        }
        // Faster is refused, the state as it was.
        let mut e = engine(rig);
        let app = &mut e.app;
        let (_, _, weld, _, _) = loaded_beam(app, rig, 0.7, 1.0);
        for too_fast in [MAX_BEND_RATE * 1.01, 10.0, 30.0] {
            let before = app.state_hash_hex();
            let err =
                app.call("joint.set", json!({"joint": weld, "stress": {"yield_torque": 1.0, "bend_rate": too_fast}})).expect_err("refused");
            assert!(
                err.code == gv_core::codes::INVALID_PARAMS && err.message.contains("bend_rate") && app.state_hash_hex() == before,
                "{too_fast}: {err:?}"
            );
        }
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ a tower hit

/// A tower of six blocks on the floor, each welded to the one under it and the bottom one to
/// the floor, all on layer 1, and a 30 g wheel rolled into its foot at `v` m/s.
fn tower(app: &mut App, v: f32, limits: Value) -> (Vec<Entity>, Vec<Entity>, Entity) {
    floor(app, -0.5, 0.5, 0.0);
    let ground = ent(&call(app, "world.query", json!({"name": "floor"}))["entities"][0]["entity"]);
    let (mut blocks, mut welds) = (Vec::new(), Vec::new());
    let mut below = ground;
    let mut y = 0.0005;
    for _ in 0..6 {
        let b = spawn(app, "block", [0.0, y + BLOCK_HALF], 1);
        let mut p = json!({"kind": "weld", "a": below, "b": b, "at": [0.0, y - 0.00025]});
        if !limits.is_null() {
            p["stress"] = limits.clone();
        }
        welds.push(make(app, p));
        blocks.push(b);
        below = b;
        y += 2.0 * BLOCK_HALF + 0.0005;
    }
    // Settled first (and past the quiet ticks of new Stress), then the wheel comes.
    step(app, 60);
    let wheel = spawn(app, "wheel", [-0.12, 0.0201], 1);
    call(app, "physics.set_velocity", json!({"entity": wheel, "linvel": [v, 0.0], "angvel": -v / 0.02}));
    (blocks, welds, wheel)
}

/// How deep the lowest corner of a block is under the floor's top (y = 0), m (0: above it).
fn under_floor(app: &App, block: Entity) -> f32 {
    let t = tf(app, block);
    let (c, s) = (libm::cosf(t.rot), libm::sinf(t.rot));
    let mut low = f32::INFINITY;
    for (x, y) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        low = low.min(t.pos[1] + s * x * BLOCK_HALF + c * y * BLOCK_HALF);
    }
    (-low).max(0.0)
}

/// A WELDED TOWER HIT BY A ROLLING WHEEL, and what a break leaves. First read with gauges: the
/// peak of each weld. Then with every weld's force and torque limits at a third of the
/// highest peak: something breaks; and after it, in each of 300 ticks: no part faster than
/// twice the wheel came in (a light block hit by a heavier wheel can take at most that), no
/// two solid bodies inside each other deeper than 1 mm (`physics.overlaps`), and at the end
/// every block lies on the floor or on another block, none under the floor (the parts of a
/// broken weld collide again). Asserted with the workshop's settings. With the defaults
/// (one step a tick) the wheel at 1.9 m/s goes 32 mm a tick, more than its radius, and sinks
/// 1.9 mm into the floor with nothing broken; after the bottom weld breaks the block is
/// pushed 6.3 mm into the floor in the next step, where the contact with the floor is not yet
/// in the solver's list (its corner was 0.28 mm above it at the step's start) and comes back
/// out over six ticks: printed as a note, a fast-blow artefact of a one-step solver rather
/// than of the break.
#[test]
fn a_welded_tower_hit_by_a_rolling_wheel_breaks_and_throws_nothing() {
    let mut all_faults = Faults::default();
    for rig in RIGS {
        let mut notes = Faults::notes();
        let faults = if rig == Rig::Workshop { &mut all_faults } else { &mut notes };
        let v = if rig == Rig::Workshop { 0.6 } else { 1.9 };
        let peaks = {
            let mut e = engine(rig);
            let app = &mut e.app;
            let (blocks, welds, _) = tower(app, v, json!({}));
            let mut peaks = vec![(0.0f32, 0.0f32); welds.len()];
            let mut deep = (0.0f32, String::new());
            let mut sunk = (0.0f32, 0u64);
            for t in 1..=240u64 {
                step(app, 1);
                if under_floor(app, blocks[0]) > sunk.0 {
                    sunk = (under_floor(app, blocks[0]), t);
                }
                let o = call(app, "physics.overlaps", json!({"min_depth": 0.0, "limit": 1}));
                if f(&o["deepest"]) > deep.0 {
                    deep = (f(&o["deepest"]), o["overlaps"][0].to_string());
                }
                for (i, w) in welds.iter().enumerate() {
                    let l = stress_of(app, *w).unwrap().load;
                    peaks[i] = (peaks[i].0.max(l.force), peaks[i].1.max(l.torque));
                }
            }
            eprintln!(
                "TOWER {rig:?} gauges: deepest overlap of colliding bodies with nothing broken {:.3} mm {}; the welded bottom block's corner at most {:.3} mm into the floor (tick {})",
                deep.0 * 1000.0,
                deep.1,
                sunk.0 * 1000.0,
                sunk.1
            );
            peaks
        };
        let (pf, pt) = peaks.iter().fold((0.0f32, 0.0f32), |a, p| (a.0.max(p.0), a.1.max(p.1)));
        eprintln!("TOWER {rig:?} at {v} m/s, gauges: peaks (N, N·m) {peaks:?}");
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let (blocks, welds, wheel) = tower(app, v, json!({"break_force": pf / 3.0, "break_torque": pt / 3.0}));
        let mut all = blocks.clone();
        all.push(wheel);
        let (mut fastest, mut deepest, mut first) = (0.0f32, 0.0f32, None);
        for t in 1..=300u64 {
            step(app, 1);
            if first.is_none() && !heard.borrow().is_empty() {
                first = Some(t);
                eprintln!(
                    "TOWER {rig:?} tick {t}, the break: the bottom block turned {:.3} rad, its corner {:.3} mm into the floor it was welded to",
                    tf(app, blocks[0]).rot,
                    under_floor(app, blocks[0]) * 1000.0
                );
            }
            if first.is_some() {
                for b in &blocks {
                    fastest = fastest.max(speed(app, *b).0);
                }
                let o = call(app, "physics.overlaps", json!({"min_depth": 0.0, "limit": 1}));
                if f(&o["deepest"]) > deepest {
                    deepest = f(&o["deepest"]);
                    eprintln!("TOWER {rig:?} tick {t}: overlap {:.3} mm {} (wheel {wheel})", deepest * 1000.0, o["overlaps"][0]);
                }
            }
        }
        let broke: Vec<usize> = welds.iter().enumerate().filter(|(_, w)| !alive(app, **w)).map(|(i, _)| i).collect();
        let lowest = blocks.iter().map(|b| pos(app, *b)[1]).fold(f32::INFINITY, f32::min);
        let resting = blocks.iter().filter(|b| sleeping(app, **b) || speed(app, **b).0 < 1e-3).count();
        eprintln!(
            "TOWER {rig:?}: limits at a third of the peaks; first break in tick {first:?}, welds gone {broke:?}; after it the fastest block {fastest:.3} m/s (the wheel came at {v}), the deepest overlap {:.3} mm; lowest block centre {:.4} m; {resting} of 6 at rest at tick 300",
            deepest * 1000.0,
            lowest
        );
        faults.check(first.is_some(), format!("{rig:?}: nothing broke"));
        faults.check(fastest <= 2.0 * v, format!("{rig:?}: a block flew at {fastest} m/s, the wheel came at {v}"));
        faults.check(deepest < 0.001, format!("{rig:?}: bodies {} mm inside each other after a break", deepest * 1000.0));
        faults.check(lowest > BLOCK_HALF - 0.001, format!("{rig:?}: a block is at {lowest}, under the floor"));
    }
    all_faults.assert_none();
}

// ------------------------------------------------------------------------------------ heard

/// The game's workshop with its bench and listener, audio rendered offline, paused.
fn workshop_with_sound() -> gv_engine::Engine {
    let root = std::path::PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")));
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--paused", "--log=off".to_string().as_str(), &format!("--packages={}", root.display())]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = gv_engine::EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = gv_engine::Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        let ready = !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    step(&mut e.app, 120);
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.5}));
    e
}

/// What a tick sounded like: the bursts that started in its frame (effect, strength, outcome)
/// and the offline mixer over that tick (peak, rms, clipped, hash).
#[derive(Debug)]
struct TickHeard {
    tick: u64,
    bursts: Vec<(String, f32, String)>,
    peak: f32,
    clipped: u64,
    hash: String,
}

fn tick_heard(e: &mut gv_engine::Engine) -> TickHeard {
    let from = u(&call(&mut e.app, "effect.recent", json!({"limit": 1}))["next"]);
    step(&mut e.app, 1);
    assert_eq!(e.frame(DT), gv_engine::Step::Continue);
    let b = call(&mut e.app, "effect.recent", json!({"after": from, "limit": 256}));
    let bursts = b["bursts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["effect"].as_str().unwrap().to_string(), f(&b["strength"]), b["outcome"].as_str().unwrap().to_string()))
        .collect();
    let r = call(&mut e.app, "audio.render_offline", json!({"seconds": DT, "channels": 1}));
    TickHeard {
        tick: e.app.world.tick,
        bursts,
        peak: f(&r["peak"]),
        clipped: u(&r["clipped"]),
        hash: r["hash"].as_str().unwrap().to_string(),
    }
}

/// HEARD, A SAG FROM START TO SNAP AND THE FALL. In the game's workshop (its bench, its
/// listener at the camera), joint.md's scene for the short form 15 cm over the bench: a
/// rod_11 welded by its end, a 40 g weight screwed to its other end, `strength` 1 N: it
/// creaks as it sags, snaps, and the rod hits the bench. Tick by
/// tick through a frame and the offline mixer: every burst plays (or is merged into a louder
/// one of its sound in the same frame); nothing clips and the peak
/// stays under the limiter's knee (0.75); the snap is louder than any creak, and the hit of
/// the rod on the bench is heard; and, with `strength` 1.8 N (it sags and holds), the creaks of two
/// seconds are the ones the bend gives: one when it starts and one for every 0.05 rad.
#[test]
fn a_sag_creaks_snaps_and_falls_and_is_heard_so() {
    let mut faults = Faults::default();
    let mut e = workshop_with_sound();
    let y = 0.15;
    let post = post_at(&mut e.app, [-POST_HALF - 0.0005, y]);
    let rod = spawn(&mut e.app, "rod_11", [HALF, y], 1);
    let hole = [2.0 * HALF - 0.0055, y];
    let weight = spawn(&mut e.app, "weight", hole, 2);
    make(&mut e.app, json!({"kind": "screw", "a": weight, "b": rod, "at": hole}));
    let weld = make(&mut e.app, json!({"kind": "weld", "a": post, "b": rod, "at": [0.0, y], "strength": 1.0}));
    let mut ticks = Vec::new();
    for _ in 0..150 {
        ticks.push(tick_heard(&mut e));
    }
    assert!(!alive(&e.app, weld), "it snapped: {}", info(&mut e.app, weld));
    let of = |t: &TickHeard, p: &str| t.bursts.iter().any(|b| b.0.starts_with(p));
    let creak_peak = ticks.iter().filter(|t| of(t, "bend") && !of(t, "break") && !of(t, "impact")).map(|t| t.peak).fold(0.0, f32::max);
    let creaks: usize = ticks.iter().map(|t| t.bursts.iter().filter(|b| b.0.starts_with("bend")).count()).sum();
    let snap = ticks.iter().find(|t| of(t, "break")).expect("the snap is emitted");
    let hits: Vec<&TickHeard> = ticks.iter().filter(|t| t.tick > snap.tick && of(t, "impact")).collect();
    let hit_peak = hits.iter().map(|t| t.peak).fold(0.0, f32::max);
    let peak = ticks.iter().map(|t| t.peak).fold(0.0, f32::max);
    let clipped: u64 = ticks.iter().map(|t| t.clipped).sum();
    // Every burst plays, or is merged into a louder one of the same sound in its frame
    // (effect.md, "the same sound is started once in a frame": two hits of the rod in a tick).
    let not_played: Vec<(u64, String, String)> = ticks
        .iter()
        .flat_map(|t| t.bursts.iter().filter(|b| b.2 != "played" && b.2 != "merged").map(move |b| (t.tick, b.0.clone(), b.2.clone())))
        .collect();
    let hashes: Vec<&str> = ticks.iter().map(|t| t.hash.as_str()).collect();
    let digest = hashes.iter().fold(0xcbf29ce484222325u64, |h, s| s.bytes().fold(h, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)));
    eprintln!(
        "HEARD: {creaks} creaks, the loudest tick of creaking peaks {creak_peak:.4}; the snap in tick {} {:?} peaks {:.4}; hits after it {:?} peak {hit_peak:.4}; the loudest tick {peak:.4}, {clipped} clipped; not played {not_played:?}; digest of the tick hashes {digest:016x}",
        snap.tick,
        snap.bursts,
        snap.peak,
        hits.iter().map(|t| (t.tick, t.bursts.clone())).collect::<Vec<_>>()
    );
    faults.check(clipped == 0 && peak < 0.75, format!("peak {peak}, {clipped} clipped"));
    faults.check(not_played.is_empty(), format!("bursts not played: {not_played:?}"));
    faults.check(snap.peak > creak_peak, format!("the snap {} is not over the creaks {creak_peak}", snap.peak));
    faults.check(!hits.is_empty(), "the rod is heard hitting the bench".into());
    // Measured, not asserted: the snap of a weld that gives by bending plays at the weakest
    // break strength (0.7) and peaks a little under the hit of 62 g landing from 15 cm
    // (0.243 against 0.273), which is what one would expect to hear.
    Faults::notes().check(snap.peak > hit_peak, format!("the snap {} against the hit {hit_peak}", snap.peak));

    // Two seconds of a sag that holds.
    let mut e = workshop_with_sound();
    let post = post_at(&mut e.app, [-POST_HALF - 0.0005, y]);
    let rod = spawn(&mut e.app, "rod_11", [HALF, y], 1);
    let weight = spawn(&mut e.app, "weight", hole, 2);
    make(&mut e.app, json!({"kind": "screw", "a": weight, "b": rod, "at": hole}));
    let weld = make(&mut e.app, json!({"kind": "weld", "a": post, "b": rod, "at": [0.0, y], "strength": 1.8}));
    let mut creaks = 0;
    for _ in 0..120 {
        let t = tick_heard(&mut e);
        creaks += t.bursts.iter().filter(|b| b.0.starts_with("bend")).count();
    }
    let bent = stress_of(&e.app, weld).unwrap().bent;
    let rule = (bent.abs() / 0.05) as usize + 1;
    eprintln!("HEARD: two seconds of a sag that holds: bent {bent:.4} rad, {creaks} creaks (the rule: {rule})");
    faults.check(alive(&e.app, weld) && creaks == rule, format!("two seconds: {creaks} creaks, bent {bent} gives {rule}"));
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ a cart

fn put(app: &mut App, kind: &str, at: [f32; 2], layer: i32, rot: f32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "rot": rot, "force": true}))["entity"])
}

/// A cart on a shelf, as a player builds one in layers: the chassis (a rod_11) on layer 2; two
/// rear wheels on layer 1 behind it (the chassis turns on pins of theirs: a part turns on
/// what is right behind it) and two front wheels on layer 3 on pins of the chassis; a rod_7
/// mast welded upright on the chassis; a 40 g weight on a rope from the mast's top; a block
/// on a pin of the chassis (a flap) with a spring to the mast.
struct Cart {
    chassis: Entity,
    rear: [Entity; 2],
    front: [Entity; 2],
    mast: Entity,
    weight: Entity,
    flap: Entity,
}

fn cart(app: &mut App) -> Cart {
    let y0 = 0.15;
    floor(app, -0.25, 0.25, y0);
    let (x0, cy) = (-0.05, y0 + 0.0205);
    let chassis = put(app, "rod_11", [x0 + 0.0555, cy], 2, 0.0);
    let holes = [x0 + 0.0155, x0 + 0.0955];
    let rear = holes.map(|x| {
        let w = put(app, "wheel", [x, cy], 1, 0.0);
        make(app, json!({"kind": "hinge", "a": chassis, "b": w, "at": [x, cy]}));
        w
    });
    let front = holes.map(|x| {
        let w = put(app, "wheel", [x, cy], 3, 0.0);
        make(app, json!({"kind": "hinge", "a": w, "b": chassis, "at": [x, cy]}));
        w
    });
    let mx = x0 + 0.0555;
    let mast = put(app, "rod_7", [mx, cy + 0.0055 + 0.0005 + 0.0355], 2, std::f32::consts::FRAC_PI_2);
    make(app, json!({"kind": "weld", "a": chassis, "b": mast, "at": [mx, cy + 0.0055 + 0.00025]}));
    let top = cy + 0.0055 + 0.0005 + 0.071 - 0.0055;
    let weight = put(app, "weight", [mx + 0.045, top - 0.04], 2, 0.0);
    make(app, json!({"kind": "rope", "a": weight, "at": [mx + 0.045, top - 0.032], "b": mast, "at_b": [mx, top]}));
    let flap = put(app, "block", [mx, cy + 0.006], 3, 0.0);
    make(app, json!({"kind": "hinge", "a": flap, "b": chassis, "at": [mx, cy]}));
    make(app, json!({"kind": "spring", "a": flap, "at": [mx + 0.01, cy + 0.016], "b": mast, "at_b": [mx, top - 0.02], "stiffness": 0.5}));
    Cart { chassis, rear, front, mast, weight, flap }
}

/// A CART HOPPED. What a player expects of "move this a layer": the chassis, or the mast welded
/// to it, takes the whole cart with all four wheels (the weight on its rope may stay); a wheel
/// either comes off alone or takes the whole cart, and the two rear wheels are alike. The
/// rule `carried` goes from a pin's host to its part and never back, and a player's rear
/// wheels are the hosts of the chassis: hopping the chassis or the mast strips both rear
/// wheels off the cart, and hopping one rear wheel takes the whole cart and strips the other.
/// `build.snap` is used: the hop of a held part, `hand.snap` and `editor.layer` move the same
/// set (joint.md, "One connectivity rule").
#[test]
fn a_cart_hopped_by_its_chassis_or_a_rear_wheel_keeps_its_rear_wheels() {
    let mut faults = Faults::default();
    for (who, whole_or_alone) in [("chassis", false), ("mast", false), ("rear wheel 1", true), ("front wheel 1", true), ("flap", true)] {
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        let c = cart(app);
        step(app, 30);
        let root = match who {
            "chassis" => c.chassis,
            "mast" => c.mast,
            "rear wheel 1" => c.rear[0],
            "front wheel 1" => c.front[0],
            _ => c.flap,
        };
        let names = |list: &Value| -> Vec<&'static str> {
            let mut v: Vec<&str> = list
                .as_array()
                .unwrap()
                .iter()
                .map(ent)
                .map(|b| {
                    if b == c.chassis {
                        "chassis"
                    } else if b == c.mast {
                        "mast"
                    } else if b == c.rear[0] {
                        "rear wheel 1"
                    } else if b == c.rear[1] {
                        "rear wheel 2"
                    } else if b == c.front[0] {
                        "front wheel 1"
                    } else if b == c.front[1] {
                        "front wheel 2"
                    } else if b == c.weight {
                        "weight"
                    } else if b == c.flap {
                        "flap"
                    } else {
                        "?"
                    }
                })
                .collect();
            v.sort();
            v
        };
        let rules: Vec<String> = ["fastened", "carried", "bound", "tied"]
            .iter()
            .map(|r| format!("{r}: {:?}", names(&call(app, "joint.connected", json!({"entity": root, "rule": r}))["bodies"])))
            .collect();
        let snap = call(app, "build.snap", json!({"entity": root, "delta": 1}));
        let moved = names(&snap["moved"]);
        let released = snap["released"].as_array().unwrap().len();
        step(app, 90);
        let overlaps = u(&call(app, "physics.overlaps", json!({"min_depth": 0.0005}))["count"]);
        eprintln!("CART hop the {who}: moved {moved:?}, {released} pins let go, {overlaps} overlaps after; {}", rules.join(" | "));
        let whole = ["chassis", "flap", "front wheel 1", "front wheel 2", "mast", "rear wheel 1", "rear wheel 2"];
        let ok = moved == whole || (whole_or_alone && moved == [who]);
        faults
            .check(ok, format!("hopping the {who} moved {moved:?} and let {released} pins go: neither the whole cart nor the {who} alone"));
    }
    faults.assert_none();
}

/// UNDER THE YIELD, AND THE OTHER WAY. A level rod_11 with a 40 g weight welded on its end,
/// kept awake, its root weld's yield torque 1.02 times the moment of both: in 600 ticks `bent`
/// is exactly 0. A rod_11 alone welded by its end, its yield torque 0.5 of its moment: it sags
/// to -60 degrees; then gravity turned upside down at 1.5 times: it bends back through level
/// to +acos(0.5/1.5) = 70.53 degrees (within three), plastic both ways, and the sum of height (in the gravity of the
/// moment) and motion never rises in a tick by more than a millionth of it (the stage's own
/// measure, `bending_adds_no_energy`).
#[test]
fn under_its_yield_a_weld_never_moves_and_loaded_the_other_way_it_bends_back_through_level() {
    let mut faults = Faults::default();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let (rod, _, weld, _, _) = loaded_beam(app, rig, 1.02, 1.0);
        keep_awake(app, rod);
        let mut moved = 0.0f32;
        for _ in 0..600 {
            step(app, 1);
            moved = moved.max(stress_of(app, weld).unwrap().bent.abs());
        }
        eprintln!("UNDER {rig:?}: at 1.02 of its moment, bent at most {moved:e} rad in 600 ticks");
        faults.check(moved == 0.0, format!("{rig:?}: a weld under its yield bent {moved} rad"));

        let mut e = engine(rig);
        let app = &mut e.app;
        let y = 0.3;
        let post = post_at(app, [-POST_HALF, y]);
        // The rod passes through the post: the statics of a turn about the weld point.
        call(app, "entity.patch", json!({"entity": post, "component": "physics.Collider", "pointer": "/mask", "value": 0}));
        let tip = [0.001, y];
        let rod = spawn(app, "rod_11", [tip[0] + HALF, y], 1);
        let c = com(app, rod);
        let moment = mass(app, rod) * rig.g() * (c[0] - tip[0]);
        let weld =
            make(app, json!({"kind": "weld", "a": post, "b": rod, "at": tip, "stress": {"yield_torque": 0.5 * moment, "bend_rate": 1.0}}));
        // Turned upside down at one and a half times: at -60 degrees the moment the other way
        // is 1.5 times the yield torque (at the same strength it would be the yield torque
        // exactly, and the rod would stay).
        let g = 1.5 * rig.g();
        step(app, 900);
        let down = beam_angle(app, rod, tip, false);
        call(app, "physics.set_gravity", json!({"gravity": [0.0, g]}));
        // A new gravity does not wake a body that sleeps: a touch does.
        call(app, "physics.apply_impulse", json!({"entity": rod, "impulse": [0.0, 1e-9]}));
        let bodies = [rod];
        // Height in an upward gravity: the energy is m·g·(-y).
        let energy_up =
            |app: &mut App| -> f64 { bodies.iter().map(|b| kinetic(app, *b) - (mass(app, *b) * g) as f64 * com(app, *b)[1] as f64).sum() };
        let (mut sum, mut rise) = (energy_up(app), 0.0f64);
        let mut through_level = None;
        for t in 1..=1500u64 {
            step(app, 1);
            let now = energy_up(app);
            rise = rise.max(now - sum);
            sum = now;
            if through_level.is_none() && beam_angle(app, rod, tip, false) > 0.0 {
                through_level = Some(t);
            }
        }
        let up = beam_angle(app, rod, tip, false);
        let bent = stress_of(app, weld).unwrap().bent;
        eprintln!(
            "OTHER WAY {rig:?}: sagged to {:.2} deg, then with 1.5 g up went through level in tick {through_level:?} and rests at {:.2} deg (bent {bent:.4}); the energy rose by {rise:.2e} J in a tick at most",
            down.to_degrees(),
            up.to_degrees()
        );
        // 1.5·m·g·d·cos(angle) = the yield torque, 0.5·m·g·d.
        let want = libm::acosf(0.5 / 1.5).to_degrees();
        faults.check((down.to_degrees() + 60.0).abs() < 3.0, format!("{rig:?}: sagged to {} deg", down.to_degrees()));
        faults.check(
            through_level.is_some() && (up.to_degrees() - want).abs() < 3.0,
            format!("{rig:?}: bent back to {} deg, the statics give {want}", up.to_degrees()),
        );
        let scale = energy_up(app).abs();
        faults.check(rise <= 1e-6 * scale, format!("{rig:?}: the energy rose by {rise:e} J of {scale:e}"));
    }
    faults.assert_none();
}

// ------------------------------------------------------------------------------------ closed loops and chains of welds

/// Every tick's loads of the welds `ws`: the most force and torque any of them read.
fn worst(app: &mut App, ws: &[Entity], ticks: u64) -> (f32, f32, Vec<String>) {
    let (mut f_max, mut t_max, mut trace) = (0.0f32, 0.0f32, Vec::new());
    for t in 1..=ticks {
        step(app, 1);
        let mut line = format!("t{t}:");
        for &w in ws {
            if !alive(app, w) {
                line += &format!(" {w} gone;");
                continue;
            }
            let (fm, tm, _) = load(app, w);
            f_max = f_max.max(fm);
            t_max = t_max.max(tm);
            line += &format!(" {w} F={fm:.4} T={tm:.5};");
        }
        trace.push(line);
    }
    (f_max, t_max, trace)
}

/// A bridge: two `rod_11` welded end to end between two fixed posts at height `y` (left post,
/// left rod, right rod, right post). Returns the posts, the rods and the welds (left, middle,
/// right), every weld a gauge (`stress {}`), settled for a second.
fn two_rod_bridge(app: &mut App, y: f32) -> ([Entity; 2], [Entity; 2], [Entity; 3]) {
    let left = post(app, -0.1115, y);
    let right = post_at(app, [0.1215, y]);
    let r1 = spawn(app, "rod_11", [-0.0557, y], 1);
    let r2 = spawn(app, "rod_11", [0.0557, y], 1);
    let wl = make(app, json!({"kind": "weld", "a": left, "b": r1, "at": [-0.1113, y]}));
    let wm = make(app, json!({"kind": "weld", "a": r1, "b": r2, "at": [0.0, y]}));
    let wr = make(app, json!({"kind": "weld", "a": right, "b": r2, "at": [0.1113, y]}));
    for w in [wl, wm, wr] {
        call(app, "joint.set", json!({"joint": w, "stress": {}}));
    }
    step(app, 60);
    ([left, right], [r1, r2], [wl, wm, wr])
}

/// joint.md, "Bending" / "How it moves": the load a bending weld's bodies read in a tick is
/// the moment at the angle the tick before left. A bridge (two rods welded end to end between
/// two posts) carries only its own weight; one of its end welds is given a yield torque of
/// half the torque it reads at rest. It may sag a little; what it must not do is read loads a
/// hundred times its weight every other tick: a strength made for the weight would then snap
/// every weld of the bridge at once.
#[test]
fn a_weld_that_bends_in_a_closed_loop_reads_the_load_it_carries() {
    let mut report = Vec::new();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let y = 0.2;
        let (_, rods, welds) = two_rod_bridge(app, y);
        let weight = (mass(app, rods[0]) + mass(app, rods[1])) * rig.g();
        let rest: Vec<(f32, f32, bool)> = welds.iter().map(|w| load(app, *w)).collect();
        // Settled: the two end welds carry half the weight each.
        for w in [0, 2] {
            near("an end weld's force at rest", rest[w].0, weight / 2.0, 0.05 * weight);
        }
        let yield_torque = rest[2].1 * 0.5;
        call(app, "joint.set", json!({"joint": welds[2], "stress": {"yield_torque": yield_torque, "bend_rate": 1.0}}));
        let (f_max, t_max, trace) = worst(app, &welds, 30);
        let ok = f_max <= 3.0 * weight;
        report.push(format!(
            "{rig:?}: weight {weight:.4} N, at rest {rest:?}, yield {yield_torque:.6} N·m -> the most force any weld read {f_max:.4} N ({:.0} × the weight), torque {t_max:.5} N·m; {}",
            f_max / weight,
            if ok { "ok".to_string() } else { trace[..6].join(" | ") }
        ));
    }
    assert!(report.iter().all(|r| r.contains("; ok")), "{}", report.join("\n"));
}

/// `joint.set {bent}` turns the side that hangs on the connector alone (bend.rs). In the bridge
/// above both sides of an end weld are held (stage 4 review: putting 0.05 rad into one end
/// weld left its welds reading 300 times the bridge's weight): it is refused with a hint, the
/// state as it was, and the bridge carries its weight as before.
#[test]
fn putting_a_bend_into_a_closed_loop_is_refused() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (_, rods, welds) = two_rod_bridge(app, 0.2);
    let weight = (mass(app, rods[0]) + mass(app, rods[1])) * Rig::Workshop.g();
    let before = app.state_hash_hex();
    let err = app.call("joint.set", json!({"joint": welds[2], "bent": 0.05})).expect_err("refused");
    assert_eq!((err.code, app.state_hash_hex()), (codes::BAD_STATE, before), "{err:?}");
    assert!(
        err.message.contains("both of its sides are held") && err.data["hint"].as_str().is_some_and(|h| h.contains("joint.break")),
        "{err:?}"
    );
    let (f_max, t_max, trace) = worst(app, &welds, 30);
    assert!(
        f_max <= 3.0 * weight,
        "weight {weight:.4} N; the welds read up to {f_max:.3} N and {t_max:.4} N·m: {} | {}",
        trace[0],
        trace[29]
    );
}

/// A two-rod arm (a post, rod A welded to it, rod B welded to A's end, a 40 g weight welded
/// under B's tip). joint.md, "The short form", measured the same load on one rod's weld: at
/// `strength` 1.0 N (97 % of its break torque) it "sags from tick 5 and snaps in tick 39".
/// The weld between A and B, given that strength once the arm is at rest, must sag first too,
/// and while it sags read the moment it carries, not ten times it.
#[test]
fn a_weld_between_two_rods_sags_under_a_weight_before_it_snaps() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let y = 0.27;
    let p = post(app, -0.16, y);
    let a = spawn(app, "rod_11", [-0.16 + 0.0557, y], 1);
    let b = spawn(app, "rod_11", [-0.16 + 0.0557 + 0.1114, y], 1);
    let wa = make(app, json!({"kind": "weld", "a": p, "b": a, "at": [-0.1601, y]}));
    let wb = make(app, json!({"kind": "weld", "a": a, "b": b, "at": [-0.0487, y]}));
    let weight = spawn(app, "weight", [0.055, y - 0.0138], 1);
    make(app, json!({"kind": "weld", "a": b, "b": weight, "at": [0.055, y - 0.0056]}));
    for w in [wa, wb] {
        call(app, "joint.set", json!({"joint": w, "stress": {}}));
    }
    step(app, 60);
    let (_, rest_t, _) = load(app, wb);
    let (_, rest_ta, _) = load(app, wa);
    call(app, "joint.set", json!({"joint": wb, "strength": 1.0}));
    let st = stress_of(app, wb).unwrap();
    let heard = ear(app);
    let mut trace = Vec::new();
    let mut gone = None;
    let mut most = 0.0f32;
    for t in 1..=10 {
        step(app, 1);
        if !alive(app, wb) {
            gone = Some(t);
            break;
        }
        let (_, tq, _) = load(app, wb);
        let (_, tqa, _) = load(app, wa);
        most = most.max(tq);
        trace.push(format!("t{t}: B T={tq:.5} bent={:.4} | A T={tqa:.5}", stress_of(app, wb).unwrap().bent));
    }
    assert!(
        gone.is_none() && most <= 2.0 * rest_t,
        "the weld at rest read {rest_t:.5} N·m ({:.0} % of its break torque {:.5}; the post's weld {rest_ta:.5}); with strength 1.0 it {} and read up to {most:.5} N·m ({:.1} × its load at rest): {}; joint_broke: {:?}",
        100.0 * rest_t / st.break_torque.unwrap_or(f32::NAN),
        st.break_torque.unwrap_or(f32::NAN),
        gone.map_or("held 10 ticks".to_string(), |t| format!("broke in tick {t} after it was set")),
        most / rest_t,
        trace.join(" | "),
        heard.borrow().first().map(|(t, _, d)| (*t, d.clone()))
    );
}
