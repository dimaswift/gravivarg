//! A weld bends under work, not only downhill (ADR 0009 §3, stage 7 part C; joint.md, "How it
//! moves"): a step of a bend lowers the energy of what pushes its side (its weight, the springs
//! on it, the hands that press on it) by at least the work of bending, so a hand or a spring
//! bends a weld up, and nothing else lifts a side (the stage-4 pump stays shut). Every scene
//! runs with the workshop's solver settings and with the defaults (tests/stress/mod.rs).
use gravivarg::hand::{HAND_INERTIA, HAND_MASS};
use gv_core::{App, Entity, Stage, json};
use gv_physics::{Joint, JointKind, PhysicsState, Velocity};
use std::cell::RefCell;
use std::rc::Rc;

mod stress;
use stress::*;

fn bending(app: &App, weld: Entity) -> Option<gravivarg::joint::stress::Bending> {
    app.world.get_cloned::<gravivarg::joint::stress::Bending>(weld)
}

fn bent(app: &App, w: Entity) -> f32 {
    stress_of(app, w).map_or(f32::NAN, |s| s.bent)
}

fn com(app: &mut App, e: Entity) -> [f32; 2] {
    let b = call(app, "physics.body", json!({"entity": e}));
    [f(&b["center_of_mass"][0]), f(&b["center_of_mass"][1])]
}

/// Motion of a body as physics has it, J.
fn kinetic(app: &App, e: Entity) -> f64 {
    let st = app.world.resource::<PhysicsState>();
    st.body_handle(e).and_then(|h| st.world.bodies.get(h)).map_or(0.0, |b| b.kinetic_energy() as f64)
}

/// Height and motion of `bodies`, J.
fn energy_of(app: &mut App, bodies: &[Entity], g: f32) -> f64 {
    bodies.iter().map(|b| kinetic(app, *b) + (mass(app, *b) * g) as f64 * com(app, *b)[1] as f64).sum()
}

/// What the solver's give holds in weld `j` (tests/joint_loads.rs, `give_energy`), J.
fn give_energy(app: &App, j: Entity) -> f64 {
    let Some(joint) = app.world.get_cloned::<Joint>(j) else { return 0.0 };
    let JointKind::Fixed { anchor_a, anchor_b, angle } = joint.kind else { return 0.0 };
    let (ta, tb) = (tf(app, joint.a), tf(app, joint.b));
    let (pa, pb) = (gravivarg::build::to_world(&ta, anchor_a), gravivarg::build::to_world(&tb, anchor_b));
    let gap = ((pb[0] - pa[0]) as f64).hypot((pb[1] - pa[1]) as f64);
    let turn = (tb.rot - ta.rot - angle) as f64;
    let Some(l) = app.world.resource::<PhysicsState>().joint_load(j) else { return 0.0 };
    0.5 * ((l.force[0] as f64).hypot(l.force[1] as f64) * gap + (l.torque as f64).abs() * turn.abs())
}

/// What spring `j` holds, J: ½·k·(length − rest)².
fn spring_energy(app: &App, j: Entity) -> f64 {
    let joint = app.world.get_cloned::<Joint>(j).expect("a spring");
    let JointKind::Spring { anchor_a, anchor_b, rest_length, stiffness, .. } = joint.kind else { panic!("{j} is no spring") };
    let (pa, pb) = (gravivarg::build::to_world(&tf(app, joint.a), anchor_a), gravivarg::build::to_world(&tf(app, joint.b), anchor_b));
    let s = ((pb[0] - pa[0]) as f64).hypot((pb[1] - pa[1]) as f64) - rest_length as f64;
    0.5 * stiffness as f64 * s * s
}

/// Motion of the hand from its `physics.Velocity`, J.
fn hand_kinetic(app: &App, hand: Entity) -> f64 {
    app.world.get::<Velocity>(hand).map_or(0.0, |v| {
        let (m, i) = (HAND_MASS as f64, HAND_INERTIA as f64);
        0.5 * m * ((v.linvel[0] as f64).powi(2) + (v.linvel[1] as f64).powi(2)) + 0.5 * i * (v.angvel as f64).powi(2)
    })
}

/// The work the hand's drive (`hand.update`, Tick 200) does, summed from now on, J: the motion
/// it gives the hand in each tick, read just before and just after it.
fn drive_work(app: &mut App, hand: Entity) -> Rc<RefCell<f64>> {
    let sum = Rc::new(RefCell::new(0.0f64));
    let before = Rc::new(RefCell::new(0.0f64));
    let b = before.clone();
    app.add_system(Stage::Tick, "test.before_drive", 199, move |app: &mut App| {
        *b.borrow_mut() = hand_kinetic(app, hand);
    });
    let (s, b) = (sum.clone(), before);
    app.add_system(Stage::Tick, "test.after_drive", 201, move |app: &mut App| {
        *s.borrow_mut() += hand_kinetic(app, hand) - *b.borrow();
    });
    sum
}

fn hand_entity(app: &mut App) -> Entity {
    ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["entity"])
}

/// A HAND PUSHES A WELDED ROD UP: a rod_11 welded by its end to a post at 0.2 m on the hand's
/// layer, yielding at 3 times its moment at 1 rad/s; a solid hand just under it 75 mm out,
/// then its cursor 6 cm above. Returns (rod, weld, hand).
fn pushed_up(app: &mut App, rig: Rig) -> (Entity, Entity, Entity) {
    let y = 0.2;
    let (post, rod) = beam_parts(app, y, 0);
    let moment = mass(app, rod) * rig.g() * HALF;
    let weld =
        make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(y), "stress": {"yield_torque": 3.0 * moment, "bend_rate": 1.0}}));
    step(app, 10);
    let x = 0.075;
    call(app, "hand.move", json!({"player": 1, "to": [x, y - 0.0055 - 0.006 - 0.0005]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    let hand = hand_entity(app);
    (rod, weld, hand)
}

/// (state hash, bent, rod's turn) after the hand of [`pushed_up`] pushed for `ticks`.
fn push_for(rig: Rig, ticks: u64, gravity: bool) -> (String, f32, f32) {
    let mut e = engine(rig);
    let app = &mut e.app;
    if !gravity {
        call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    }
    let (rod, weld, _) = pushed_up(app, rig);
    call(app, "hand.move", json!({"player": 1, "to": [0.075, 0.26]}));
    step(app, ticks);
    (app.state_hash_hex(), bent(app, weld), tf(app, rod).rot)
}

/// The hand of [`pushed_up`] bends the rod up (measured: 0.80 rad, workshop; 0.77 rad,
/// defaults, in four seconds; before this rule 0, and -0.033 rad, down, with the defaults: the
/// hand's first blow) and its drive pays for it: the drive's work (0.93 J; 0.62 J) is more
/// than the height the rod gained (8.5e-4 J; 8.2e-3 J), and in no tick did the rod, the hand
/// and the weld's give hold more than they had at the start plus the drive's work so far
/// (3.4e-2 J; 1.8e-2 J to spare at worst).
#[test]
fn a_hand_that_pushes_a_welded_rod_up_bends_it_up_and_pays_for_it() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let (rod, weld, hand) = pushed_up(app, rig);
        let g = rig.g();
        let work = drive_work(app, hand);
        let system = |app: &mut App| energy_of(app, &[rod], g) + hand_kinetic(app, hand) + give_energy(app, weld);
        let (e0, pe0) = (system(app), (mass(app, rod) * g) as f64 * com(app, rod)[1] as f64);
        call(app, "hand.move", json!({"player": 1, "to": [0.075, 0.26]}));
        let mut worst = f64::MIN;
        for _ in 0..240 {
            step(app, 1);
            // No energy from nothing: what the system has gained, the drive gave it.
            worst = worst.max(system(app) - e0 - *work.borrow());
        }
        let pe = (mass(app, rod) * g) as f64 * com(app, rod)[1] as f64;
        let (b, rot, w) = (bent(app, weld), tf(app, rod).rot, *work.borrow());
        eprintln!(
            "HAND {rig:?}: bent {b:.4} rad, the rod at {rot:.4}; the rod's height rose by {:.3e} J, the drive did {w:.3e} J; \
             gained beyond the drive's work at worst {worst:.3e} J (of {e0:.3e})",
            pe - pe0
        );
        assert!(alive(app, weld) && heard.borrow().is_empty(), "{rig:?}: the weld bends, it does not break");
        assert!(b > 0.3 && rot > 0.3, "{rig:?}: the hand bends the rod up: bent {b}, the rod at {rot}");
        assert!(pe - pe0 > 0.0 && w >= pe - pe0, "{rig:?}: the drive's work {w:.3e} J pays for the height {:.3e} J", pe - pe0);
        assert!(worst < 1e-6, "{rig:?}: the system gained {worst:.3e} J beyond the drive's work");
    }
}

/// A SPRING PULLS A BRACKET UP: a rod_11 welded by its end to a post, yielding at twice its
/// moment, and a spring from the rod's far end to a point of the board 5 cm above it, pulling
/// with 4 times the rod's weight there. Returns (rod, weld, spring).
fn sprung(app: &mut App, rig: Rig) -> (Entity, Entity, Entity) {
    let y = 0.2;
    let (post, rod) = beam_parts(app, y, 1);
    let moment = mass(app, rod) * rig.g() * HALF;
    let weld =
        make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(y), "stress": {"yield_torque": 2.0 * moment, "bend_rate": 1.0}}));
    step(app, 10);
    let tip = [2.0 * HALF - 0.005, y];
    let k = 4.0 * moment / (2.0 * HALF) / 0.05;
    let spring = make(app, json!({"kind": "spring", "a": rod, "at": tip, "at_b": [tip[0], y + 0.05], "rest_length": 0.0, "stiffness": k}));
    (rod, weld, spring)
}

/// The spring of [`sprung`] bends the bracket up (0.0997 rad, workshop; 0.0995 rad, defaults;
/// before this rule 0) to where it rests, and the energy of the rod, the spring and the weld's
/// give falls (5.35e-3 to 5.06e-3 J; ten times that with the defaults) and never rises in a
/// tick by more than 1e-7 of it (measured 9.2e-11 J; 9.2e-10 J: 1.7e-8 of it).
#[test]
fn a_spring_that_pulls_a_bracket_up_bends_its_weld() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let (rod, weld, spring) = sprung(app, rig);
        let g = rig.g();
        let system = |app: &mut App| energy_of(app, &[rod], g) + spring_energy(app, spring) + give_energy(app, weld);
        let e0 = system(app);
        let (mut last, mut rise) = (e0, f64::MIN);
        for _ in 0..300 {
            step(app, 1);
            let now = system(app);
            rise = rise.max(now - last);
            last = now;
        }
        let (b, rot) = (bent(app, weld), tf(app, rod).rot);
        eprintln!(
            "SPRING {rig:?}: bent {b:.4} rad, the rod at {rot:.4}; energy {e0:.4e} → {last:.4e} J, rose in a tick by {rise:.3e} J at most"
        );
        assert!(alive(app, weld) && b > 0.05 && rot > 0.05, "{rig:?}: the spring bends the bracket up: bent {b}, the rod at {rot}");
        assert!(last < e0, "{rig:?}: the bend spends the spring's energy: {e0} → {last}");
        // Measured 9.2e-11 J (workshop) and 9.2e-10 J (defaults): 1.7e-8 of it.
        assert!(rise < 1e-7 * e0, "{rig:?}: energy rose in a tick by {rise:.3e} J");
    }
}

/// A MOTOR LIFTS AN ARM THROUGH A WELD: a rod_11 on a motor pin at its left end turning at
/// 3 rad/s (at 1 rad/s a motor pin of the defaults' solver does not hold up even the hub: it
/// sinks to -0.21 rad in a second whatever its torque limit), and a second rod_11 welded on
/// its right end, yielding at half the arm's moment. The arm's weight bends the weld downhill
/// as the motor lifts it, as before this rule; what is new is that nothing gained more energy
/// than the motor can give (its torque limit times the angle it turned).
#[test]
fn a_motor_lifting_an_arm_through_a_weld_bends_it() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let y = 0.3;
        let hub = spawn(app, "rod_11", [HALF, y], 1);
        let arm = spawn(app, "rod_11", [3.0 * HALF + 0.0005, y], 1);
        let moment = mass(app, arm) * rig.g() * HALF;
        let weld = make(
            app,
            json!({"kind": "weld", "a": hub, "b": arm, "at": [2.0 * HALF + 0.00025, y], "stress": {"yield_torque": 0.5 * moment, "bend_rate": 1.0, "quiet": 0}}),
        );
        let max_torque = 0.5f64;
        make(app, json!({"kind": "hinge", "a": hub, "at": [0.0055, y], "motor": true, "speed": 3.0, "max_torque": max_torque}));
        keep_awake(app, hub);
        keep_awake(app, arm);
        let g = rig.g();
        let system = |app: &mut App| energy_of(app, &[hub, arm], g) + give_energy(app, weld);
        let (e0, h0) = (system(app), com(app, arm)[1]);
        let (mut turned, mut last_rot, mut worst, mut highest) = (0.0f64, tf(app, hub).rot, f64::MIN, h0);
        for _ in 0..180 {
            step(app, 1);
            let rot = tf(app, hub).rot;
            turned += (rot - last_rot).abs() as f64;
            last_rot = rot;
            highest = highest.max(com(app, arm)[1]);
            // The motor gives at most its torque times the angle it turns.
            worst = worst.max(system(app) - e0 - max_torque * turned);
        }
        let b = bent(app, weld);
        eprintln!(
            "MOTOR {rig:?}: the hub turned {:.3} rad, the arm rose by {:.4} m at most, the weld bent {b:.4} rad; gained beyond the motor's most at worst {worst:.3e} J",
            tf(app, hub).rot,
            highest - h0
        );
        assert!(tf(app, hub).rot > 3.0 && highest - h0 > 0.1, "{rig:?}: the motor lifts the arm");
        assert!(b < -0.1 && alive(app, weld), "{rig:?}: the arm sags on its weld as it is lifted: bent {b}");
        assert!(worst < 1e-6, "{rig:?}: gained {worst:.3e} J beyond what the motor can give");
    }
}

/// (state hash, bent, rod's turn) after the spring of [`sprung`] pulled for `ticks`.
fn pull_for(rig: Rig, ticks: u64, gravity: bool) -> (String, f32, f32) {
    let mut e = engine(rig);
    let app = &mut e.app;
    if !gravity {
        call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    }
    let (rod, weld, _) = sprung(app, rig);
    step(app, ticks);
    (app.state_hash_hex(), bent(app, weld), tf(app, rod).rot)
}

/// The state hashes the rule before this one (downhill only, stage 4) gave the scenes of
/// [`nothing_but_a_weight_lifts_nothing_and_without_gravity_all_is_as_before`]: the pump case
/// of stage 4 after 600 ticks, a free welded structure in flight, and without gravity
/// the hand of [`pushed_up`] after 240 ticks and the spring of [`sprung`] after 300; workshop,
/// then defaults. Recorded with the stage-6 bend.rs, stress.rs and hand.rs.
const BEFORE: [[&str; 4]; 2] = [
    ["bf7b525c4f7ee98b", "d0f12b0967ce8b9c", "01e81d3124739c76", "b7a7b7bf671c2482"],
    ["f6a83035c4bbaf97", "4c2e25afad38c93c", "4fe8022dc440a95a", "ed790dc840789434"],
];

/// THE STAGE-4 PUMP CASE: a rod_11 welded by its end to a post the rod passes through, a 40 g
/// weight welded on its other end, the root weld yielding at 0.003 of their moment at
/// 5 rad/s (tests/joint_loads.rs, `loaded_beam`): it sags to straight down. Returns (rod,
/// weight, weld).
fn pump_case(app: &mut App, rig: Rig) -> (Entity, Entity, Entity) {
    let y = 0.3;
    let post = post_at(app, [-0.01, y]);
    call(app, "entity.patch", json!({"entity": post, "component": "physics.Collider", "pointer": "/mask", "value": 0}));
    let tip = [0.001, y];
    let rod = spawn(app, "rod_11", [tip[0] + HALF, y], 1);
    let weight = spawn(app, "weight", [tip[0] + 2.0 * HALF + 0.0105, y], 1);
    make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [tip[0] + 2.0 * HALF, y]}));
    let (mr, cr, mw, cw) = (mass(app, rod), com(app, rod), mass(app, weight), com(app, weight));
    let moment = rig.g() * (mr * (cr[0] - tip[0]) + mw * (cw[0] - tip[0]));
    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": tip, "stress": {}}));
    step(app, 60);
    call(app, "joint.set", json!({"joint": weld, "stress": {"yield_torque": 0.003 * moment, "bend_rate": 5.0, "quiet": 0}}));
    (rod, weight, weld)
}

/// A FREE WELDED STRUCTURE: two rod_11 welded in an L, 1 m up, thrown spinning at 6 rad/s with
/// nothing to push it (no floor; a rod_11 has no drag), the weld yielding at a thousandth of the hanging rod's
/// moment at 5 rad/s. Returns (the two rods, the weld).
fn thrown_l(app: &mut App, rig: Rig) -> ([Entity; 2], Entity) {
    let y = 1.0;
    let a = spawn(app, "rod_11", [HALF, y], 1);
    let b = spawn_turned(app, "rod_11", [2.0 * HALF + 0.0055, y - HALF + 0.0055], 1, std::f32::consts::FRAC_PI_2);
    let moment = mass(app, b) * rig.g() * HALF;
    let weld = make(
        app,
        json!({"kind": "weld", "a": a, "b": b, "at": [2.0 * HALF, y], "stress": {"yield_torque": 0.001 * moment, "bend_rate": 5.0, "quiet": 0}}),
    );
    let (ca, cb) = (com(app, a), com(app, b));
    let (ma, mb) = (mass(app, a), mass(app, b));
    let c = [(ma * ca[0] + mb * cb[0]) / (ma + mb), (ma * ca[1] + mb * cb[1]) / (ma + mb)];
    let w = 6.0f32;
    for (e, p) in [(a, ca), (b, cb)] {
        let v = [0.3 - w * (p[1] - c[1]), 0.5 + w * (p[0] - c[0])];
        call(app, "physics.set_velocity", json!({"entity": e, "linvel": v, "angvel": w}));
    }
    ([a, b], weld)
}

/// NOTHING BUT A WEIGHT LIFTS NOTHING; WITHOUT GRAVITY ALL IS AS BEFORE. The stage-4 pump case
/// (the rod sagged a step past straight down and the following steps lifted it, 2.1e-4 J a
/// tick at 5 rad/s, before a load bent downhill only) gains no energy in 600 ticks: its height,
/// motion and the give of its welds ([`give_energy`]) never rise in a tick by more than 2e-6 of
/// the bodies' energy, and end lower. A welded L thrown spinning, nothing to push it, gains
/// none while it flies (5 s at the workshop's gravity, 2/3 s at the defaults'). Neither has anything that pays for a lift (no spring, no hand), and
/// without gravity a step is made whole: these four scenes come out of the new rule as they
/// came out of the old one, bit for bit ([`BEFORE`]).
#[test]
fn nothing_but_a_weight_lifts_nothing_and_without_gravity_all_is_as_before() {
    let mut hashes = Vec::new();
    for rig in RIGS {
        let g = rig.g();
        // The pump case.
        let mut e = engine(rig);
        let app = &mut e.app;
        let (rod, weight, weld) = pump_case(app, rig);
        let joints: Vec<Entity> = app.world.store::<Joint>().iter().map(|(j, _)| j).collect();
        let system = |app: &mut App| energy_of(app, &[rod, weight], g) + joints.iter().map(|j| give_energy(app, *j)).sum::<f64>();
        let e0 = system(app);
        let scale = energy_of(app, &[rod, weight], g).abs();
        let (mut last, mut rise) = (e0, f64::MIN);
        for _ in 0..600 {
            step(app, 1);
            let now = system(app);
            rise = rise.max(now - last);
            last = now;
        }
        let pump = (app.state_hash_hex(), bent(app, weld));
        eprintln!(
            "PUMP {rig:?}: bent {:.4} rad; energy {e0:.6e} → {last:.6e} J, rose in a tick by {rise:.3e} J at most ({:.2e} of it)",
            pump.1,
            rise / scale
        );
        assert!(pump.1 < -1.0, "{rig:?}: the beam sags: bent {}", pump.1);
        assert!(rise < 2e-6 * scale && last < e0, "{rig:?}: the pump case gains energy: rose by {rise:.3e} J in a tick, {e0} → {last}");
        // A free structure.
        let mut e = engine(rig);
        let app = &mut e.app;
        let (rods, weld) = thrown_l(app, rig);
        step(app, 1);
        let system = |app: &mut App| energy_of(app, &rods, g) + give_energy(app, weld);
        let e0 = system(app);
        let scale = rods.iter().map(|r| kinetic(app, *r)).sum::<f64>();
        let (mut last, mut rise) = (e0, f64::MIN);
        // 5 s at the workshop's gravity, 2/3 s at the defaults': inside the workshop's bounds
        // (10 m), and slower than the 8.2 m/s a body of the defaults' solver falls at most
        // (from 0.9 s on; measured), where the energy of a fall stops adding up.
        let ticks = if rig == Rig::Workshop { 300 } else { 40 };
        for _ in 1..ticks {
            step(app, 1);
            let now = system(app);
            rise = rise.max(now - last);
            last = now;
        }
        let free = (app.state_hash_hex(), bent(app, weld));
        eprintln!(
            "FREE {rig:?}: bent {:.4} rad; energy {e0:.6e} → {last:.6e} J, rose in a tick by {rise:.3e} J at most ({:.2e} of its motion at the start)",
            free.1,
            rise / scale
        );
        assert!(free.1.abs() > 0.01, "{rig:?}: the spinning L bends: bent {}", free.1);
        assert!(
            rise < 2e-6 * scale && last < e0 + 2e-6 * scale,
            "{rig:?}: the free L gains energy: rose by {rise:.3e} J in a tick, {e0} → {last}"
        );
        // Without gravity.
        let (hand, hb, _) = push_for(rig, 240, false);
        let (spring, sb, _) = pull_for(rig, 300, false);
        eprintln!("NO GRAVITY {rig:?}: the hand bent {hb:.4} rad, the spring {sb:.4} rad");
        assert!(hb > 0.3 && sb > 0.05, "{rig:?}: without gravity a push bends a weld whole: {hb}, {sb}");
        hashes.push([pump.0, free.0, hand, spring]);
    }
    eprintln!("BEFORE {hashes:?}");
    assert_eq!(hashes, BEFORE.map(|r| r.map(String::from)), "as before");
}

/// THE HAND'S BEND, RESTORED AND REPLAYED: a snapshot taken while the hand bends the rod up
/// (tick 20 of the push) and loaded again replays the push bit for bit (what the rule reads,
/// the hands' pushes and the springs, is the state of the world, nothing kept beside it).
#[test]
fn a_bend_paid_by_work_replays_after_a_restore() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let (_, weld, _) = pushed_up(app, rig);
        call(app, "hand.move", json!({"player": 1, "to": [0.075, 0.26]}));
        step(app, 20);
        let mid = bent(app, weld);
        assert!(mid > 0.05 && bending(app, weld).is_some(), "{rig:?}: bending at the snapshot: {mid}");
        let image = app.snapshot().unwrap();
        let mut hashes = Vec::new();
        for _ in 0..40 {
            step(app, 1);
            hashes.push(app.state_hash_hex());
        }
        app.restore(&image).unwrap();
        for (k, h) in hashes.iter().enumerate() {
            step(app, 1);
            assert_eq!(&app.state_hash_hex(), h, "{rig:?}: tick {k} after the restore");
        }
    }
}

/// AT REST NOTHING IS WRITTEN: once the spring has bent its bracket as far as it pays for, and
/// once the hand has pushed its rod up to its cursor and gone, 600 ticks write no
/// `joint.Stress`, no `joint.Bending` and no `physics.Joint`.
#[test]
fn a_weld_bent_by_work_writes_nothing_at_rest() {
    use gravivarg::joint::stress::{Bending, Stress};
    for rig in RIGS {
        for scene in ["spring", "hand"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let weld = if scene == "spring" {
                sprung(app, rig).1
            } else {
                let (_, weld, _) = pushed_up(app, rig);
                call(app, "hand.move", json!({"player": 1, "to": [0.075, 0.26]}));
                step(app, 240);
                // The hand goes: the rod stays where it was pushed (its weight is under the yield).
                call(app, "hand.move", json!({"player": 1, "to": [0.5, 0.5]}));
                weld
            };
            step(app, 300);
            assert!(bent(app, weld) > 0.05 && bending(app, weld).is_none_or(|b| b.still > 0), "{rig:?} {scene}: bent and still");
            let versions =
                |app: &App| (app.world.store_version::<Stress>(), app.world.store_version::<Bending>(), app.world.store_version::<Joint>());
            let before = (versions(app), bent(app, weld));
            step(app, 600);
            assert_eq!((versions(app), bent(app, weld)), before, "{rig:?} {scene}: a weld at rest writes nothing");
        }
    }
}

/// `n` × `n` rod_11 welded to posts 25 × 15 cm apart (layer 1), each pulled up by a spring like
/// [`sprung`]'s (with `springs`) or not, their welds yielding at half their moment at
/// 0.01 rad/s: every weld bends in every tick, upward (paid by its spring) or downhill.
fn bracket_field(app: &mut App, rig: Rig, n: usize, springs: bool) -> Vec<Entity> {
    let mut welds = Vec::new();
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (-1.5 + 0.25 * i as f32, 0.5 + 0.15 * j as f32);
            let post = post_at(app, [x - 0.0105, y]);
            let rod = spawn(app, "rod_11", [x + HALF, y], 1);
            let moment = mass(app, rod) * rig.g() * HALF;
            let c = if springs { 2.0 } else { 0.5 };
            welds.push(make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [x, y], "stress": {"yield_torque": c * moment, "bend_rate": 0.01, "quiet": 0}})));
            if springs {
                let tip = [x + 2.0 * HALF - 0.005, y];
                let k = 4.0 * moment / (2.0 * HALF) / 0.05;
                make(app, json!({"kind": "spring", "a": rod, "at": tip, "at_b": [tip[0], y + 0.05], "rest_length": 0.0, "stiffness": k}));
            }
            keep_awake(app, rod);
        }
    }
    welds
}

/// What a bend paid by work costs (the test profile, the per-system clock of tests/perf.rs):
/// 100 brackets pulled up by springs, every weld bending in every tick (each step's lift worked
/// out from the springs on its side), and a solid hand pushing a welded rod up among them
/// (its contacts read in every tick), against the same 100 welds bending downhill with
/// nothing pushing them. The numbers are printed (joint.md, "Cost"); the bounds are shares of
/// the tick, which a busy machine does not move.
#[test]
fn a_bend_paid_by_work_costs_a_small_part_of_the_tick() {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let rig = Rig::Workshop;
    let mut measured = Vec::new();
    for (name, work) in [("downhill", false), ("paid by work", true)] {
        let mut e = engine(rig);
        let welds = bracket_field(&mut e.app, rig, 10, work);
        if work {
            pushed_up(&mut e.app, rig);
            call(&mut e.app, "hand.move", json!({"player": 1, "to": [0.075, 0.26]}));
        }
        step(&mut e.app, 30);
        let before: Vec<f32> = welds.iter().map(|w| bent(&e.app, *w)).collect();
        let (mut own, mut all) = (f64::MAX, f64::MAX);
        for _ in 0..3 {
            let (mut o, mut a) = (Vec::new(), Vec::new());
            for _ in 0..30 {
                step(&mut e.app, 1);
                o.push(e.app.perf.systems.get("joint.stress").map_or(0.0, |p| p.last_ms));
                a.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
            }
            (own, all) = (own.min(median(o)), all.min(median(a)));
        }
        let moved = welds.iter().zip(&before).filter(|(w, was)| bent(&e.app, **w) != **was).count();
        assert_eq!(moved, welds.len(), "{name}: every weld bent");
        let up = welds.iter().filter(|w| bent(&e.app, **w) > 0.0).count();
        assert_eq!(up, if work { welds.len() } else { 0 }, "{name}: which way they bent");
        eprintln!("COST {name}, 100 welds bending: joint.stress {own:.4} ms of a tick of {all:.3} ms ({:.1} %)", 100.0 * own / all);
        measured.push((own, all));
    }
    // Measured (native, a quiet machine): downhill 0.81 ms of 1.69 ms (48 %), paid by work
    // 0.95 ms of 2.24 ms (43 %): 1.2 times the downhill bends. Bending 100 welds in every tick
    // is the costliest thing of such a world either way (stage 4: 500 welds, 27 % of the tick).
    let (down, paid) = (measured[0], measured[1]);
    assert!(paid.0 < 0.7 * paid.1, "100 welds bending paid by work: {:.4} ms of a tick of {:.3} ms", paid.0, paid.1);
    assert!(paid.0 < 3.0 * down.0, "paid by work: {:.4} ms a tick, downhill {:.4} ms", paid.0, down.0);
}
