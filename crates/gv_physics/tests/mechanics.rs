//! Joint loads and impacts against mechanics worked out by hand: statics, a free fall, a
//! pendulum, friction, motors, ropes, springs, a ball stopped by a wall (docs/systems/physics.md,
//! "Joint load" and "Impacts"). The scenes are not centred on anything (bodies turned, anchors
//! off the middle, centres of mass off the origins), and they run with four sets of solver
//! settings: the workshop's, gv's defaults, one step of one iteration, and 8 substeps of 4.
//!
//! Every expected value is statics or one line of dynamics written next to the scene. Each
//! scene prints what it measured in a line `TRUTH <scene> ...` (`-- --nocapture`) and hashes
//! the f32 bits: the hash is a golden, so the wasm build (`cargo wtest -p gv_physics --test
//! mechanics`) has to measure the same numbers bit for bit. The scenes are in the module
//! `golden`, which puts them under `cargo xtask golden` (it selects tests by that name).
mod common;

/// Every scene ends in a golden hash of what it measured.
mod golden {
    use super::common::*;
    use gv_core::{App, Entity, Stage, Time, Value, json};
    use gv_physics::{Impact, JointLoad, PhysicsState, Velocity};
    use std::cell::RefCell;
    use std::f32::consts::FRAC_PI_6;

    /// Gravity of a new physics world, m/s² (downwards).
    const G: f32 = 9.81;
    /// Density of every bar, kg/m².
    const DENSITY: f32 = 800.0;
    /// Where the fixed body stands: away from the world origin, so a torque about the wrong point
    /// shows up large.
    const WALL: [f32; 2] = [3.0, 2.0];

    // ------------------------------------------------------------------------------------ helpers

    struct Rig {
        name: &'static str,
        settings: Value,
        /// Size of a part, m.
        s: f32,
        substeps: f32,
        /// `num_solver_iterations` of the settings.
        iterations: u32,
    }

    /// The workshop's `physics.Settings`: 8 substeps of one solver iteration, centimetre parts.
    fn workshop() -> Rig {
        let settings = json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4,
                              "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0});
        Rig { name: "workshop(8x1)", settings, s: 0.03, substeps: 8.0, iterations: 1 }
    }
    /// gv's defaults: one step of four solver iterations, metre parts.
    fn defaults() -> Rig {
        Rig { name: "defaults(1x4)", settings: json!({}), s: 1.0, substeps: 1.0, iterations: 4 }
    }
    /// One step of one solver iteration.
    fn one_by_one() -> Rig {
        Rig { name: "1x1", settings: json!({"num_solver_iterations": 1}), s: 1.0, substeps: 1.0, iterations: 1 }
    }
    /// Eight substeps of four solver iterations.
    fn eight_by_four() -> Rig {
        Rig { name: "8x4", settings: json!({"substeps": 8}), s: 1.0, substeps: 8.0, iterations: 4 }
    }
    fn rigs() -> Vec<Rig> {
        vec![workshop(), defaults(), one_by_one(), eight_by_four()]
    }

    fn call(app: &mut App, m: &str, p: Value) -> Value {
        app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
    }

    /// A rotation whose sine and cosine are exact numbers or one square root (no platform sin/cos
    /// in the test data).
    #[derive(Clone, Copy)]
    struct Rot {
        c: f32,
        s: f32,
        angle: f32,
    }
    const R0: Rot = Rot { c: 1.0, s: 0.0, angle: 0.0 };
    fn r30() -> Rot {
        Rot { c: 3.0f32.sqrt() / 2.0, s: 0.5, angle: FRAC_PI_6 }
    }
    fn rm30() -> Rot {
        Rot { c: 3.0f32.sqrt() / 2.0, s: -0.5, angle: -FRAC_PI_6 }
    }
    /// The 3-4-5 angle: atan2(0.6, 0.8).
    const R345: Rot = Rot { c: 0.8, s: 0.6, angle: 0.643_501_1 };

    fn turn(r: Rot, v: [f32; 2]) -> [f32; 2] {
        [r.c * v[0] - r.s * v[1], r.s * v[0] + r.c * v[1]]
    }
    fn unturn(r: Rot, v: [f32; 2]) -> [f32; 2] {
        [r.c * v[0] + r.s * v[1], -r.s * v[0] + r.c * v[1]]
    }
    fn add(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
        [a[0] + b[0], a[1] + b[1]]
    }
    fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
        [a[0] - b[0], a[1] - b[1]]
    }

    /// A body as the test placed it.
    #[derive(Clone, Copy)]
    struct Part {
        e: Entity,
        pos: [f32; 2],
        rot: Rot,
        /// Mass, kg (0 for the fixed wall).
        m: f32,
        /// Centre of mass, world.
        com: [f32; 2],
    }
    impl Part {
        /// A world point in this body's frame (a joint anchor).
        fn local(&self, world: [f32; 2]) -> [f32; 2] {
            unturn(self.rot, sub(world, self.pos))
        }
    }

    fn world(rig: &Rig) -> App {
        let mut app = app();
        call(&mut app, "physics.settings", rig.settings.clone());
        assert_eq!(app.world.resource::<PhysicsState>().gravity(), [0.0, -G]);
        app
    }

    fn wall(app: &mut App, rot: Rot) -> Part {
        let e = spawn(app, "wall", json!({"core.Transform2D": {"pos": WALL, "rot": rot.angle}, "physics.RigidBody": {"kind": "fixed"}}));
        Part { e, pos: WALL, rot, m: 0.0, com: WALL }
    }

    /// A dynamic cuboid that touches nothing: `half` extents, its shape shifted by `offset` in the
    /// body's frame (so the centre of mass is NOT the body's origin), never asleep.
    fn part(app: &mut App, name: &str, pos: [f32; 2], rot: Rot, half: [f32; 2], offset: [f32; 2], body: Value) -> Part {
        let e = spawn(
            app,
            name,
            json!({"core.Transform2D": {"pos": pos, "rot": rot.angle}, "physics.RigidBody": body, "physics.Velocity": {},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": half}}, "offset": offset, "density": DENSITY, "mask": 0}}),
        );
        Part { e, pos, rot, m: DENSITY * 4.0 * half[0] * half[1], com: add(pos, turn(rot, offset)) }
    }

    fn awake() -> Value {
        json!({"can_sleep": false})
    }

    fn joint(app: &mut App, name: &str, a: Entity, b: Entity, kind: Value) -> Entity {
        spawn(app, name, json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}))
    }

    /// Weld `inner` to `outer` at the world point `at`. `outer_is_b`: the outer body is the joint's
    /// second body.
    fn weld(app: &mut App, name: &str, inner: &Part, outer: &Part, at: [f32; 2], outer_is_b: bool) -> Entity {
        let (a, b) = if outer_is_b { (inner, outer) } else { (outer, inner) };
        joint(app, name, a.e, b.e, json!({"fixed": {"anchor_a": a.local(at), "anchor_b": b.local(at), "angle": b.rot.angle - a.rot.angle}}))
    }

    fn load(app: &App, joint: Entity) -> JointLoad {
        app.world.resource::<PhysicsState>().joint_load(joint).unwrap_or_else(|| panic!("joint {joint} has no load"))
    }

    /// The mass and the world centre of mass rapier has for the body, against the test's numbers.
    #[track_caller]
    fn check_part(app: &App, p: &Part, scale: f32) {
        let st = app.world.resource::<PhysicsState>();
        let b = &st.world.bodies[st.body_handle(p.e).expect("body")];
        assert!((b.mass() - p.m).abs() <= 1e-4 * p.m, "mass {}, expected {}", b.mass(), p.m);
        let c = b.center_of_mass();
        assert!(dist([c.x, c.y], p.com) <= 2e-3 * scale, "centre of mass {c:?}, expected {:?}", p.com);
    }

    fn vel(app: &App, e: Entity) -> Velocity {
        *app.world.get::<Velocity>(e).expect("physics.Velocity")
    }

    fn dt(app: &App) -> f32 {
        app.world.resource::<Time>().dt
    }

    /// What a scene measured: readable numbers for the failure messages and their bits for the
    /// native-against-wasm comparison.
    #[derive(Default)]
    struct Truth {
        lines: Vec<String>,
        bits: Vec<u32>,
        failures: Vec<String>,
    }
    impl Truth {
        /// One joint reading against statics: each force component within `f_tol` × `f_scale`, the
        /// torque within `t_tol` × `t_scale`.
        #[allow(clippy::too_many_arguments)]
        fn check(&mut self, what: &str, got: JointLoad, force: [f32; 2], torque: f32, f_scale: f32, t_scale: f32, f_tol: f32, t_tol: f32) {
            let ef = [(got.force[0] - force[0]) / f_scale, (got.force[1] - force[1]) / f_scale];
            let et = (got.torque - torque) / t_scale;
            self.bits.extend([got.force[0].to_bits(), got.force[1].to_bits(), got.torque.to_bits()]);
            let line = format!(
                "{what}: force [{:.6}, {:.6}] want [{:.6}, {:.6}] (off {:+.3} %, {:+.3} % of {:.6}); torque {:.6} want {:.6} (off {:+.3} % of {:.6}); solved {}",
                got.force[0],
                got.force[1],
                force[0],
                force[1],
                100.0 * ef[0],
                100.0 * ef[1],
                f_scale,
                got.torque,
                torque,
                100.0 * et,
                t_scale,
                got.solved
            );
            if !(got.solved && ef[0].abs() <= f_tol && ef[1].abs() <= f_tol && et.abs() <= t_tol) {
                self.failures.push(line.clone());
            }
            self.lines.push(line);
        }
        /// Like `check`, without a line of its own unless it fails.
        #[allow(clippy::too_many_arguments)]
        fn check_quiet(
            &mut self,
            what: &str,
            got: JointLoad,
            force: [f32; 2],
            torque: f32,
            f_scale: f32,
            t_scale: f32,
            f_tol: f32,
            t_tol: f32,
        ) {
            let before = self.failures.len();
            self.check(what, got, force, torque, f_scale, t_scale, f_tol, t_tol);
            if self.failures.len() == before {
                self.lines.pop();
            }
        }
        fn note(&mut self, what: String, values: &[f32]) {
            self.bits.extend(values.iter().map(|v| v.to_bits()));
            self.lines.push(what);
        }
        fn fail(&mut self, what: String) {
            self.failures.push(what.clone());
            self.lines.push(format!("FAIL {what}"));
        }
        /// Print everything (`--nocapture` shows it) with one hash of all the measured bits, fail if
        /// a check failed, then compare the hash with `golden`: the value of a native run on
        /// aarch64, which the wasm build must reproduce bit for bit. `None`: only printed.
        #[track_caller]
        fn finish(self, scene: &str, golden: Option<&str>) {
            let h = self.bits.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
            let h = format!("{h:016x}");
            let mut out = String::new();
            for l in &self.lines {
                out.push_str(&format!("  {scene} | {l}\n"));
            }
            eprintln!("{out}TRUTH {scene} values={} bits={h}", self.bits.len());
            assert!(self.failures.is_empty(), "{scene}: {} readings are off:\n{}", self.failures.len(), self.failures.join("\n"));
            if let Some(g) = golden {
                assert_eq!(
                    h, g,
                    "{scene}: the measured numbers are not bit-equal to the recorded native run (native and wasm must agree; update only if the physics changed on purpose)"
                );
            }
        }
    }

    // ------------------------------------------------------------------------------------ welds

    /// A beam at 30° welded to a fixed body that is itself turned (3-4-5 angle) and stands away from
    /// the origin. Nothing is centred: the weld point is off the middle of both bodies, off the
    /// beam's axis, and the beam's centre of mass is not its origin (the shape is shifted).
    ///
    /// Statics: the beam is at rest, so the weld gives it its weight, F = (0, m·g), and the moment
    /// that keeps it from turning about the weld point: the weight acts at the centre of mass, a
    /// horizontal distance rx from the weld, and turns the beam clockwise with m·g·rx; the weld
    /// answers with +m·g·rx. With the wall as `b` the wrench is the opposite one, about the same point.
    #[test]
    fn a_weld_at_an_angle_off_centre_carries_weight_and_moment() {
        let mut t = Truth::default();
        for rig in rigs() {
            // `stated`: the mass and its centre come from physics.MassProps instead of the shape.
            for (beam_is_b, stated) in [(true, false), (false, false), (true, true), (false, true)] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R345);
                let at = add(WALL, turn(R345, [0.5 * s, -0.25 * s]));
                let anchor_beam = [-0.6 * s, 0.05 * s];
                let pos = sub(at, turn(r30(), anchor_beam));
                let centre = [0.4 * s, 0.1 * s];
                let beam = if stated {
                    let m = 3.0 * DENSITY * s * s;
                    let e = spawn(
                        &mut app,
                        "beam",
                        json!({"core.Transform2D": {"pos": pos, "rot": r30().angle}, "physics.RigidBody": awake(), "physics.Velocity": {},
                               "physics.MassProps": {"mass": m, "center": centre, "inertia": m * s * s / 3.0},
                               "physics.Collider": {"shape": {"cuboid": {"half_extents": [s, 0.1 * s]}}, "mask": 0}}),
                    );
                    Part { e, pos, rot: r30(), m, com: add(pos, turn(r30(), centre)) }
                } else {
                    part(&mut app, "beam", pos, r30(), [s, 0.1 * s], centre, awake())
                };
                let j = weld(&mut app, "weld", &w, &beam, at, beam_is_b);
                // By hand: the centre of mass is (0.4 s, 0.1 s) - (-0.6 s, 0.05 s) = (s, 0.05 s) from
                // the weld in the beam's frame; at 30° that is s·(√3/2 - 0.025) to the right.
                let rx = s * (3.0f32.sqrt() / 2.0 - 0.025);
                assert!((beam.com[0] - at[0] - rx).abs() < 1e-5 * s);
                let sign = if beam_is_b { 1.0 } else { -1.0 };
                let (weight, moment) = (beam.m * G, beam.m * G * rx);
                for tick in 1..=120 {
                    run(&mut app, 1);
                    let what = format!("{}, beam is b: {beam_is_b}, stated mass: {stated}, tick {tick}", rig.name);
                    if matches!(tick, 1 | 120) {
                        t.check(&what, load(&app, j), [0.0, sign * weight], sign * moment, weight, moment, 0.01, 0.02);
                    } else {
                        t.check_quiet(&what, load(&app, j), [0.0, sign * weight], sign * moment, weight, moment, 0.01, 0.02);
                    }
                }
                check_part(&app, &beam, s);
            }
        }
        t.finish("weld_angle", Some(GOLDEN_WELD_ANGLE));
    }
    const GOLDEN_WELD_ANGLE: &str = "102f83cd9cc9425f";

    /// Three bars welded in a row, kinked (30°, 0°, -30°), on a turned wall. Each weld carries what
    /// hangs beyond it: the weights of the bars further out, and their moments about the weld point,
    /// g·Σ mᵢ·(xᵢ - x_weld). Every weld point is off the bars' axes. Both body orders.
    #[test]
    fn each_weld_of_a_chain_carries_what_hangs_beyond_it() {
        let mut t = Truth::default();
        for rig in rigs() {
            for order in [[true, true, true], [false, false, false], [false, true, false]] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R345);
                let (l1, l2, l3, th) = (2.0 * s, 1.5 * s, s, 0.2 * s);
                let p0 = add(WALL, turn(R345, [0.5 * s, 0.0]));
                let p1 = add(p0, turn(r30(), [l1, 0.0]));
                let p2 = add(p1, [l2, 0.0]);
                let b1 = part(&mut app, "b1", add(p0, turn(r30(), [l1 / 2.0, 0.0])), r30(), [l1 / 2.0, th / 2.0], [0.0, 0.0], awake());
                let b2 = part(&mut app, "b2", add(p1, [l2 / 2.0, 0.0]), R0, [l2 / 2.0, th / 2.0], [0.0, 0.0], awake());
                let b3 = part(&mut app, "b3", add(p2, turn(rm30(), [l3 / 2.0, 0.0])), rm30(), [l3 / 2.0, th / 2.0], [0.0, 0.0], awake());
                let at = [add(p0, [0.02 * s, -0.03 * s]), add(p1, [-0.1 * s, 0.05 * s]), add(p2, [0.05 * s, 0.04 * s])];
                let welds = [
                    weld(&mut app, "w0", &w, &b1, at[0], order[0]),
                    weld(&mut app, "w1", &b1, &b2, at[1], order[1]),
                    weld(&mut app, "w2", &b2, &b3, at[2], order[2]),
                ];
                let bars = [b1, b2, b3];
                run(&mut app, 240);
                for tick in 241..=300 {
                    run(&mut app, 1);
                    if tick % 20 != 0 {
                        continue;
                    }
                    // A weak solver lets the chain sag a little before it holds: the statics are
                    // worked out on the bars where they are now (their centres are their origins).
                    let now: Vec<[f32; 2]> = bars.iter().map(|b| pos(&app, b.e)).collect();
                    for k in 0..3 {
                        let info = call(&mut app, "physics.joint", json!({"joint": welds[k]}));
                        let anchor_x = info["anchors_world"][1][0].as_f64().expect("anchor") as f32;
                        let weight: f32 = bars[k..].iter().map(|b| b.m * G).sum();
                        let moment: f32 = (k..3).map(|i| bars[i].m * G * (now[i][0] - anchor_x)).sum();
                        let sign = if order[k] { 1.0 } else { -1.0 };
                        let what = format!("{}, order {order:?}, weld {k}, tick {tick}", rig.name);
                        t.check(&what, load(&app, welds[k]), [0.0, sign * weight], sign * moment, weight, moment.abs(), 0.01, 0.02);
                    }
                }
                // At rest (so that statics apply), and not far from where it was built.
                let mut sag = 0.0f32;
                for b in &bars {
                    let v = vel(&app, b.e);
                    assert!(
                        v.linvel[0].abs() + v.linvel[1].abs() < 1e-3 * s && v.angvel.abs() < 1e-3,
                        "{}: a bar still moves: {v:?}",
                        rig.name
                    );
                    sag = sag.max(dist(pos(&app, b.e), b.pos) / s);
                }
                t.note(format!("{}, order {order:?}: the chain sagged by at most {:.4} of a part's size", rig.name, sag), &[sag]);
                assert!(sag < 0.1, "{}: the chain sagged by {sag} s", rig.name);
            }
        }
        t.finish("chain", Some(GOLDEN_CHAIN));
    }
    const GOLDEN_CHAIN: &str = "d2de3e379a207d2f";

    // ------------------------------------------------------------------------------------ free fall

    /// Two bodies joined to each other and to nothing else, falling freely from rest: both fall
    /// with g whatever their masses, so the joint between them has nothing to carry: force 0 and
    /// torque 0, for every kind of joint. The scale of the check is the lighter body's weight.
    #[test]
    fn a_joint_between_two_falling_bodies_carries_nothing() {
        let mut t = Truth::default();
        for rig in rigs() {
            for kind in ["fixed", "revolute", "prismatic", "rope", "spring"] {
                let mut app = world(&rig);
                let s = rig.s;
                let a = part(&mut app, "a", WALL, r30(), [s, 0.1 * s], [0.3 * s, 0.0], awake());
                // A slider keeps its two bodies at one angle (it has no rest angle of its own).
                let rot_b = if kind == "prismatic" { r30() } else { R0 };
                let b = part(&mut app, "b", add(WALL, [1.5 * s, -0.4 * s]), rot_b, [0.25 * s, 0.25 * s], [0.0, 0.1 * s], awake());
                let (pa, pb) = (add(WALL, [1.0 * s, 0.2 * s]), add(WALL, [1.4 * s, -0.1 * s]));
                let gap = dist(pa, pb);
                let j = match kind {
                    "fixed" => weld(&mut app, "j", &a, &b, pa, true),
                    "revolute" => joint(&mut app, "j", a.e, b.e, json!({"revolute": {"anchor_a": a.local(pa), "anchor_b": b.local(pa)}})),
                    "prismatic" => joint(
                        &mut app,
                        "j",
                        a.e,
                        b.e,
                        json!({"prismatic": {"axis": [1.0, 0.0], "anchor_a": a.local(pa), "anchor_b": b.local(pa)}}),
                    ),
                    "rope" => {
                        joint(&mut app, "j", a.e, b.e, json!({"rope": {"anchor_a": a.local(pa), "anchor_b": b.local(pb), "length": gap}}))
                    }
                    _ => joint(
                        &mut app,
                        "j",
                        a.e,
                        b.e,
                        json!({"spring": {"anchor_a": a.local(pa), "anchor_b": b.local(pb), "rest_length": gap, "stiffness": 50.0 * b.m * G / s, "damping": 1.0}}),
                    ),
                };
                let (weight, moment) = (b.m * G, b.m * G * s);
                let mut worst = JointLoad::default();
                for _ in 0..30 {
                    run(&mut app, 1);
                    let l = load(&app, j);
                    assert!(l.solved, "{}, {kind}: {l:?}", rig.name);
                    for k in 0..2 {
                        if l.force[k].abs() > worst.force[k].abs() {
                            worst.force[k] = l.force[k];
                        }
                    }
                    if l.torque.abs() > worst.torque.abs() {
                        worst.torque = l.torque;
                    }
                }
                worst.solved = true;
                // They did fall: 30 ticks of free fall are g·t²/2 = 1.23 m.
                let fell = WALL[1] - pos(&app, a.e)[1];
                assert!((fell - 0.5 * G * 0.25).abs() < 0.05, "{}, {kind}: fell {fell} m", rig.name);
                t.check(&format!("{}, {kind}, worst of 30 ticks", rig.name), worst, [0.0, 0.0], 0.0, weight, moment, 0.001, 0.001);
            }
        }
        t.finish("free_fall", Some(GOLDEN_FREE_FALL));
    }
    const GOLDEN_FREE_FALL: &str = "4c70e39a086bf9a4";

    // ------------------------------------------------------------------------------------ pendulum

    /// A weight on a hinge, its centre of mass r from the pivot, let go from the horizontal.
    ///
    /// Two readings of the same truth:
    /// - Momentum. The hinge and gravity are all that act on the weight, so over any tick the mean
    ///   hinge force is exactly m·(v₁ - v₀)/dt + m·g·ŷ, with v₀ and v₁ the velocity of its centre
    ///   before and after the tick. No model of the motion is needed.
    /// - The textbook. Going through the bottom the weight moves on a circle at speed v with no
    ///   acceleration along the path: the hinge carries m·g + m·v²/r, straight up.
    ///
    /// The hinge is free: no torque about it.
    #[test]
    fn a_pendulum_through_the_bottom_carries_weight_plus_centripetal_force() {
        let mut t = Truth::default();
        for rig in rigs() {
            for weight_is_b in [true, false] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R345);
                // Long enough that the weight turns about 0.1 rad a tick at the bottom.
                let r = if s < 1.0 { 10.0 * s } else { 2.0 * s };
                let bob = part(&mut app, "bob", add(WALL, [r, 0.0]), R0, [0.5 * s, 0.5 * s], [0.0, 0.0], awake());
                let (a, b) = if weight_is_b { (&w, &bob) } else { (&bob, &w) };
                let hinge = joint(&mut app, "hinge", a.e, b.e, json!({"revolute": {"anchor_a": a.local(WALL), "anchor_b": b.local(WALL)}}));
                let m = bob.m;
                let sign = if weight_is_b { 1.0 } else { -1.0 };
                let step = dt(&app);
                // With one solver iteration every pass of the solver is measured and the mean is
                // exact. With four, only the last quarter of each step is (documented): a force
                // that turns with the weight is then read 3/8 of a step late, at most
                // 3/8 × 0.1 rad × its size off across its direction.
                let lag = if rig.iterations == 1 { 0.001 } else { 0.04 };
                let mut before = (pos(&app, bob.e), vel(&app, bob.e).linvel);
                let mut bottoms = 0;
                let (mut worst_f, mut worst_t) = (0.0f32, 0.0f32);
                for tick in 1..=100 {
                    run(&mut app, 1);
                    let after = (pos(&app, bob.e), vel(&app, bob.e).linvel);
                    let l = load(&app, hinge);
                    assert!(l.solved);
                    let want = [sign * m * (after.1[0] - before.1[0]) / step, sign * (m * (after.1[1] - before.1[1]) / step + m * G)];
                    let size = (want[0] * want[0] + want[1] * want[1]).sqrt().max(m * G);
                    worst_f = worst_f.max(((l.force[0] - want[0]).abs()).max((l.force[1] - want[1]).abs()) / size);
                    worst_t = worst_t.max(l.torque.abs() / (size * r));
                    let crossed = (before.0[0] - WALL[0]) * (after.0[0] - WALL[0]) <= 0.0;
                    if crossed && bottoms < 2 {
                        bottoms += 1;
                        let speed = |v: [f32; 2]| (v[0] * v[0] + v[1] * v[1]).sqrt();
                        let v = 0.5 * (speed(before.1) + speed(after.1));
                        let textbook = m * G + m * v * v / r;
                        let what = format!("{}, weight is b: {weight_is_b}, tick {tick} through the bottom at {v:.4} m/s, r {r}", rig.name);
                        // The size of the force: within the tick the weight is up to 0.1 rad off the bottom.
                        let size_now = (l.force[0] * l.force[0] + l.force[1] * l.force[1]).sqrt();
                        let up = JointLoad { force: [0.0, sign * size_now], ..l };
                        t.check(
                            &format!("{what}, size against m·g + m·v²/r"),
                            up,
                            [0.0, sign * textbook],
                            0.0,
                            textbook,
                            textbook * r,
                            0.01,
                            0.02,
                        );
                        t.check(&format!("{what}, against m·Δv/dt + m·g"), l, want, 0.0, size, size * r, lag, 0.02);
                    }
                    before = after;
                }
                assert!(bottoms >= 1, "{}: the pendulum never went through the bottom", rig.name);
                let what = format!(
                    "{}, weight is b: {weight_is_b}: over 100 ticks of the swing the force is at worst {:.3} % off m·Δv/dt + m·g, the torque about the pivot at worst {:.3} % of force × r",
                    rig.name,
                    100.0 * worst_f,
                    100.0 * worst_t
                );
                if worst_f > lag || worst_t > 0.02 {
                    t.fail(what);
                } else {
                    t.note(what, &[worst_f, worst_t]);
                }
            }
        }
        t.finish("pendulum", Some(GOLDEN_PENDULUM));
    }
    const GOLDEN_PENDULUM: &str = "2ce0bf94da7af8c2";

    // ------------------------------------------------------------------------------------ wide rows

    /// `n` cantilevers of two bars at 30°, each on the same fixed body: bar 1 welded to the wall
    /// with the WALL as the joint's second body, bar 2 welded to bar 1 (two dynamic bodies). With
    /// n ≥ 64 rapier solves both sets on its 4-wide rows (each set is one colour of n joints).
    /// The loads must be those of the statics whatever n is.
    #[test]
    fn many_welds_between_moving_bodies_read_like_one() {
        let mut t = Truth::default();
        for rig in [workshop(), defaults()] {
            let mut multipliers = Vec::new();
            for n in [60usize, 70] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R0);
                let (l1, l2, th) = (2.0 * s, s, 0.2 * s);
                let mut sets = Vec::new();
                for i in 0..n {
                    let p0 = add(WALL, [0.0, 3.0 * s * i as f32]);
                    let p1 = add(p0, turn(r30(), [l1, 0.0]));
                    let b1 = part(
                        &mut app,
                        &format!("b1_{i}"),
                        add(p0, turn(r30(), [l1 / 2.0, 0.0])),
                        r30(),
                        [l1 / 2.0, th / 2.0],
                        [0.0, 0.0],
                        awake(),
                    );
                    let b2 = part(
                        &mut app,
                        &format!("b2_{i}"),
                        add(p1, turn(r30(), [l2 / 2.0, 0.0])),
                        r30(),
                        [l2 / 2.0, th / 2.0],
                        [0.0, 0.0],
                        awake(),
                    );
                    let at = [add(p0, [0.02 * s, 0.03 * s]), add(p1, [-0.05 * s, 0.04 * s])];
                    let root = weld(&mut app, &format!("root{i}"), &w, &b1, at[0], false);
                    let mid = weld(&mut app, &format!("mid{i}"), &b1, &b2, at[1], true);
                    sets.push((b1, b2, at, root, mid));
                }
                run(&mut app, 240);
                for tick in [241, 300] {
                    run(&mut app, if tick == 241 { 1 } else { 59 });
                    for (i, (b1, b2, at, root, mid)) in sets.iter().enumerate() {
                        let (w_all, t_all) = ((b1.m + b2.m) * G, b1.m * G * (b1.com[0] - at[0][0]) + b2.m * G * (b2.com[0] - at[0][0]));
                        let (w2, t2) = (b2.m * G, b2.m * G * (b2.com[0] - at[1][0]));
                        let what = format!("{}, n {n}, set {i}, tick {tick}", rig.name);
                        let (lr, lm) = (load(&app, *root), load(&app, *mid));
                        if i == 0 || i == n - 1 || i == n / 2 {
                            t.check(&format!("{what}, root weld (wall is b)"), lr, [0.0, -w_all], -t_all, w_all, t_all, 0.01, 0.02);
                            t.check(&format!("{what}, weld between the bars"), lm, [0.0, w2], t2, w2, t2, 0.01, 0.02);
                        } else {
                            t.check_quiet(&format!("{what}, root weld (wall is b)"), lr, [0.0, -w_all], -t_all, w_all, t_all, 0.01, 0.02);
                            t.check_quiet(&format!("{what}, weld between the bars"), lm, [0.0, w2], t2, w2, t2, 0.01, 0.02);
                        }
                    }
                }
                let st = app.world.resource::<PhysicsState>();
                let raw = |j: Entity| st.world.impulse_joints.get(st.joint_handle(j).expect("joint")).expect("rapier joint").impulses;
                multipliers.push((raw(sets[0].3), raw(sets[0].4)));
            }
            // rapier's own row multipliers of the same welds differ between the two scenes: the
            // rows were built another way (wide), while the loads above read the same.
            t.note(
                format!("{}: rapier multipliers of set 0 with 60 sets {:?}, with 70 sets {:?}", rig.name, multipliers[0], multipliers[1]),
                &[],
            );
            let differ = |a: f32, b: f32| (a - b).abs() > 0.05 * a.abs().max(b.abs());
            assert!(
                differ(multipliers[0].0.z, multipliers[1].0.z) && differ(multipliers[0].1.z, multipliers[1].1.z),
                "{}: 70 sets were expected on rapier's wide rows, with other row multipliers than 60 sets: {multipliers:?}",
                rig.name
            );
        }
        t.finish("wide_dynamic", Some(GOLDEN_WIDE));
    }
    const GOLDEN_WIDE: &str = "56d3b20a50abdf5b";

    // ------------------------------------------------------------------------------------ slider on its stop

    /// A weight on a slider whose axis rises at 30°, slid down onto the slider's stop. At rest the
    /// joint (its guide rows and its limit together) gives the weight exactly its weight, (0, m·g),
    /// and the moment m·g·(x_com - x_anchor) about the joint's anchor on `b`. With the weight as `a`
    /// the stop is the other limit and the anchor on `b` is a point of the wall.
    #[test]
    fn a_slider_pressed_on_its_stop_carries_the_weight() {
        let mut t = Truth::default();
        for rig in rigs() {
            for weight_is_b in [true, false] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R0);
                // The weight's centre is 0.4 s beside the slider's anchor on it.
                let start = add(WALL, [0.4 * s, 0.0]);
                let weight = part(&mut app, "weight", start, R0, [0.5 * s, 0.5 * s], [0.0, 0.0], awake());
                let axis = turn(r30(), [1.0, 0.0]);
                let kind = if weight_is_b {
                    json!({"prismatic": {"axis": axis, "anchor_a": w.local(WALL), "anchor_b": weight.local(WALL), "limits": [-0.5 * s, 0.5 * s]}})
                } else {
                    json!({"prismatic": {"axis": axis, "anchor_a": weight.local(WALL), "anchor_b": w.local(WALL), "limits": [-0.5 * s, 0.5 * s]}})
                };
                let (a, b) = if weight_is_b { (w.e, weight.e) } else { (weight.e, w.e) };
                let j = joint(&mut app, "slider", a, b, kind);
                run(&mut app, 300);
                // It slid 0.5 s down the axis and stands on the stop.
                let slid = sub(pos(&app, weight.e), start);
                assert!(dist(slid, [-0.5 * s * axis[0], -0.5 * s * axis[1]]) < 0.01 * s, "{}: slid by {slid:?}", rig.name);
                let com = pos(&app, weight.e);
                // The anchor on b: on the weight it moved with it; on the wall it stayed.
                let anchor_b = if weight_is_b { add(WALL, slid) } else { WALL };
                let sign = if weight_is_b { 1.0 } else { -1.0 };
                let (wt, moment) = (weight.m * G, weight.m * G * (com[0] - anchor_b[0]));
                for tick in [301, 360] {
                    run(&mut app, if tick == 301 { 1 } else { 59 });
                    let what = format!("{}, weight is b: {weight_is_b}, tick {tick}", rig.name);
                    t.check(&what, load(&app, j), [0.0, sign * wt], sign * moment, wt, wt * 0.4 * s, 0.01, 0.02);
                }
            }
        }
        t.finish("slider_stop", Some(GOLDEN_SLIDER_STOP));
    }
    const GOLDEN_SLIDER_STOP: &str = "f1a09a2f0ea1af6f";

    /// A weight on a level slider, driven into the slider's stop by its motor (force limit 3·m·g).
    /// The motor pushes it along the axis and the stop pushes back just as hard: at rest the joint
    /// as a whole gives the weight only its weight, (0, m·g), nothing along the axis.
    #[test]
    fn a_motor_pressing_a_slider_on_its_stop_adds_no_net_force() {
        let mut t = Truth::default();
        for rig in rigs() {
            let mut app = world(&rig);
            let s = rig.s;
            let w = wall(&mut app, R0);
            let weight = part(&mut app, "weight", WALL, R0, [0.5 * s, 0.5 * s], [0.0, 0.0], awake());
            let wt = weight.m * G;
            let motor = json!({"target_vel": 2.0 * s, "damping": 1000.0, "max_force": 3.0 * wt});
            let j = joint(
                &mut app,
                "slider",
                w.e,
                weight.e,
                json!({"prismatic": {"axis": [1.0, 0.0], "anchor_a": [0.0, 0.0], "anchor_b": [0.0, 0.0], "limits": [-0.5 * s, 0.5 * s], "motor": motor}}),
            );
            run(&mut app, 300);
            assert!(
                (pos(&app, weight.e)[0] - WALL[0] - 0.5 * s).abs() < 0.01 * s,
                "{}: the weight is at {:?}",
                rig.name,
                pos(&app, weight.e)
            );
            for tick in [301, 360] {
                run(&mut app, if tick == 301 { 1 } else { 59 });
                t.check(&format!("{}, tick {tick}", rig.name), load(&app, j), [0.0, wt], 0.0, wt, wt * 0.5 * s, 0.01, 0.02);
            }
        }
        t.finish("slider_motor_stop", Some(GOLDEN_SLIDER_MOTOR));
    }
    const GOLDEN_SLIDER_MOTOR: &str = "f2a570aaadd76859";

    // ------------------------------------------------------------------------------------ ropes

    /// A weight hanging on two ropes that pull along (-0.6, 0.8) and (0.8, 0.6) (a 3-4-5 triangle,
    /// the ropes at right angles). Statics: T₁·(-0.6, 0.8) + T₂·(0.8, 0.6) = (0, m·g) gives
    /// T₁ = 0.8·m·g and T₂ = 0.6·m·g. The second rope has the weight as its first body, so it
    /// reads the pull on the wall: the opposite force.
    #[test]
    fn two_ropes_at_an_angle_share_the_weight_as_statics_says() {
        let mut t = Truth::default();
        for rig in rigs() {
            let mut app = world(&rig);
            let s = rig.s;
            let w = wall(&mut app, R345);
            let u = 0.5 * s;
            let c = add(WALL, [0.0, -4.0 * s]);
            let weight = part(&mut app, "weight", c, R0, [0.25 * s, 0.25 * s], [0.0, 0.0], awake());
            let (h1, h2) = (add(c, [-3.0 * u, 4.0 * u]), add(c, [4.0 * u, 3.0 * u]));
            let rope1 = joint(
                &mut app,
                "rope1",
                w.e,
                weight.e,
                json!({"rope": {"anchor_a": w.local(h1), "anchor_b": [0.0, 0.0], "length": 5.0 * u}}),
            );
            let rope2 = joint(
                &mut app,
                "rope2",
                weight.e,
                w.e,
                json!({"rope": {"anchor_a": [0.0, 0.0], "anchor_b": w.local(h2), "length": 5.0 * u}}),
            );
            let wt = weight.m * G;
            run(&mut app, 300);
            assert!(dist(pos(&app, weight.e), c) < 0.01 * s, "{}: the weight hangs at {:?}, expected {c:?}", rig.name, pos(&app, weight.e));
            let mut worst = 0.0f32;
            for tick in 301..=360 {
                run(&mut app, 1);
                let (l1, l2) = (load(&app, rope1), load(&app, rope2));
                for (l, want) in [(l1, [-0.48 * wt, 0.64 * wt]), (l2, [-0.48 * wt, -0.36 * wt])] {
                    worst = worst.max((l.force[0] - want[0]).abs() / wt).max((l.force[1] - want[1]).abs() / wt);
                }
                let what = format!("{}, tick {tick}", rig.name);
                if tick == 301 || tick == 360 {
                    t.check(&format!("{what}, rope 1 (on the weight)"), l1, [-0.48 * wt, 0.64 * wt], 0.0, wt, wt * s, 0.01, 0.02);
                    t.check(&format!("{what}, rope 2 (on the wall)"), l2, [-0.48 * wt, -0.36 * wt], 0.0, wt, wt * s, 0.01, 0.02);
                } else {
                    t.check_quiet(&format!("{what}, rope 1 (on the weight)"), l1, [-0.48 * wt, 0.64 * wt], 0.0, wt, wt * s, 0.01, 0.02);
                    t.check_quiet(&format!("{what}, rope 2 (on the wall)"), l2, [-0.48 * wt, -0.36 * wt], 0.0, wt, wt * s, 0.01, 0.02);
                }
            }
            t.note(format!("{}: over 60 ticks a rope's force is at worst {:.3} % of the weight off", rig.name, 100.0 * worst), &[worst]);
        }
        t.finish("ropes_angle", Some(GOLDEN_ROPES_ANGLE));
    }
    const GOLDEN_ROPES_ANGLE: &str = "c45e39b034ff5275";

    /// A slack rope pulls nothing: a weight falling on a rope longer than the way it has fallen
    /// reads exactly 0, in every tick until the rope is taut. The tick in which the rope catches
    /// it, the rope takes its whole momentum: over any tick the mean pull is m·(v₁ - v₀)/dt + m·g
    /// (momentum; exact when every solver pass is measured, which is with one solver iteration).
    /// Then, hanging at rest, it carries the weight.
    #[test]
    fn a_slack_rope_reads_zero_and_a_taut_one_the_weight() {
        let mut t = Truth::default();
        for rig in rigs() {
            for weight_is_b in [true, false] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R0);
                let weight = part(&mut app, "weight", add(WALL, [0.0, -s]), R0, [0.25 * s, 0.25 * s], [0.0, 0.0], awake());
                // Anchors s apart, rope 3 s long: 2 s of slack.
                let (a, b) = if weight_is_b { (w.e, weight.e) } else { (weight.e, w.e) };
                let rope = joint(&mut app, "rope", a, b, json!({"rope": {"length": 3.0 * s}}));
                let wt = weight.m * G;
                let sign = if weight_is_b { 1.0 } else { -1.0 };
                let step = dt(&app);
                let (mut slack_ticks, mut catch) = (0, None);
                let mut worst = 0.0f32;
                let mut v0 = vel(&app, weight.e).linvel[1];
                for tick in 1..=900 {
                    run(&mut app, 1);
                    let v1 = vel(&app, weight.e).linvel[1];
                    let l = load(&app, rope);
                    assert!(l.solved, "{}: {l:?}", rig.name);
                    let fallen = WALL[1] - s - pos(&app, weight.e)[1];
                    // Clearly slack: the rope has 2 s of slack, and its limit only acts at its length.
                    if catch.is_none() && fallen < 1.5 * s {
                        slack_ticks += 1;
                        if !(l.force == [0.0, 0.0] && l.torque == 0.0) {
                            t.fail(format!("{}, weight is b: {weight_is_b}: slack rope reads {l:?} after falling {fallen} m", rig.name));
                        }
                    }
                    // The pull on the weight by momentum, as the joint reports it (on `b`).
                    let pull = wt + weight.m * (v1 - v0) / step;
                    if catch.is_none() && pull > 2.0 * wt {
                        catch = Some(tick);
                        let what =
                            format!("{}, weight is b: {weight_is_b}, tick {tick}: the rope catches the weight at {v0:.4} m/s", rig.name);
                        if rig.iterations == 1 {
                            t.check(&what, l, [0.0, sign * pull], 0.0, pull, pull * s, 0.01, 0.02);
                        } else {
                            // Documented: a blow that an earlier solver pass took is not seen.
                            t.note(
                                format!(
                                    "{what}: momentum says {pull:.4} N, the load reads {:.4} N ({:.1} %)",
                                    sign * l.force[1],
                                    100.0 * sign * l.force[1] / pull
                                ),
                                &[l.force[1]],
                            );
                        }
                    } else if rig.iterations == 1 {
                        worst = worst.max((sign * l.force[1] - pull).abs() / pull.abs().max(wt)).max(l.force[0].abs() / wt);
                    }
                    v0 = v1;
                }
                assert!(slack_ticks >= 2 && catch.is_some(), "{}: {slack_ticks} slack ticks, catch {catch:?}", rig.name);
                if rig.iterations == 1 {
                    t.note(
                        format!(
                            "{}, weight is b: {weight_is_b}: over 900 ticks the pull is at worst {:.4} % off m·Δv/dt + m·g",
                            rig.name,
                            100.0 * worst
                        ),
                        &[worst],
                    );
                    if worst > 0.01 {
                        t.fail(format!(
                            "{}, weight is b: {weight_is_b}: the pull is {:.2} % off the momentum balance in some tick",
                            rig.name,
                            100.0 * worst
                        ));
                    }
                }
                let what = format!("{}, weight is b: {weight_is_b}, at rest after {slack_ticks} slack ticks", rig.name);
                t.check(&what, load(&app, rope), [0.0, sign * wt], 0.0, wt, wt * s, 0.01, 0.02);
            }
        }
        t.finish("rope_slack", Some(GOLDEN_ROPE_SLACK));
    }
    const GOLDEN_ROPE_SLACK: &str = "641d720c19134cbf";

    // ------------------------------------------------------------------------------------ motor against friction

    /// A wheel on a motor hinge, slowed by the body's own angular damping c (a viscous brake: it
    /// takes c·ω of the spin per second, a torque I·c·ω). A force-model velocity motor with gain d
    /// gives d·(ω₀ - ω). At steady speed the two are equal: ω = ω₀·d/(d + I·c), and the hinge reads
    /// the motor's torque I·c·ω on the wheel (and the wheel's weight, which it also carries).
    /// Here d = 9·I·c, so the wheel turns at 0.9·ω₀. c·dt is 1/300: the damping's discrete step
    /// changes the torque by about that much per solver pass (1.1 % measured with the defaults).
    /// One wheel, and 70 wheels at once (rapier's wide rows), with the wheel as either body.
    #[test]
    fn a_motor_at_steady_speed_reads_the_friction_torque() {
        let mut t = Truth::default();
        for rig in rigs() {
            for (wheel_is_b, n) in [(true, 1usize), (false, 1), (true, 70), (false, 70)] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R0);
                let radius = 0.5 * s;
                let m = DENSITY * std::f32::consts::PI * radius * radius;
                let inertia = 0.5 * m * radius * radius;
                let (c, omega0) = (0.2f32, 5.0f32);
                let d = 9.0 * inertia * c;
                // The motor turns `b` against `a`: with the wheel as `a` the target is the other way.
                let sign = if wheel_is_b { 1.0 } else { -1.0 };
                let mut wheels = Vec::new();
                for i in 0..n {
                    let at = add(WALL, [0.0, 1.5 * s * i as f32]);
                    let wheel = spawn(
                        &mut app,
                        &format!("wheel{i}"),
                        json!({"core.Transform2D": {"pos": at}, "physics.RigidBody": {"can_sleep": false, "angular_damping": c}, "physics.Velocity": {},
                               "physics.Collider": {"shape": {"circle": {"radius": radius}}, "density": DENSITY, "mask": 0}}),
                    );
                    let motor = json!({"target_vel": sign * omega0, "damping": d, "model": "force"});
                    let (anchor_wall, zero) = (w.local(at), [0.0f32, 0.0]);
                    let hinge = if wheel_is_b {
                        joint(
                            &mut app,
                            &format!("hinge{i}"),
                            w.e,
                            wheel,
                            json!({"revolute": {"anchor_a": anchor_wall, "anchor_b": zero, "motor": motor}}),
                        )
                    } else {
                        joint(
                            &mut app,
                            &format!("hinge{i}"),
                            wheel,
                            w.e,
                            json!({"revolute": {"anchor_a": zero, "anchor_b": anchor_wall, "motor": motor}}),
                        )
                    };
                    wheels.push((wheel, hinge));
                }
                run(&mut app, 600);
                for (i, (wheel, hinge)) in wheels.iter().enumerate() {
                    let omega = vel(&app, *wheel).angvel;
                    assert!(
                        (omega - 0.9 * omega0).abs() < 0.01 * omega0,
                        "{}: wheel {i} turns at {omega} rad/s, expected {}",
                        rig.name,
                        0.9 * omega0
                    );
                    let torque = inertia * c * omega;
                    let what = format!("{}, wheel is b: {wheel_is_b}, wheel {i} of {n}, ω {omega:.5} rad/s", rig.name);
                    if i == 0 || i == n - 1 {
                        t.check(&what, load(&app, *hinge), [0.0, sign * m * G], sign * torque, m * G, torque, 0.01, 0.02);
                    } else {
                        t.check_quiet(&what, load(&app, *hinge), [0.0, sign * m * G], sign * torque, m * G, torque, 0.01, 0.02);
                    }
                }
                let st = app.world.resource::<PhysicsState>();
                let got = st.world.bodies[st.body_handle(wheels[0].0).expect("body")].mass();
                assert!((got - m).abs() < 1e-3 * m, "wheel mass {got}, expected {m}");
            }
        }
        t.finish("motor_viscous", Some(GOLDEN_MOTOR_VISCOUS));
    }
    const GOLDEN_MOTOR_VISCOUS: &str = "530a40bcefc44a59";

    /// A block dragged over a floor at steady speed by a carriage on a motor slider, through a level
    /// rope. Coulomb friction: the floor holds the block back with μ·m·g (μ = 0.5, both colliders),
    /// so the rope pulls the block with μ·m·g, and the slider's motor has to push the weightless-in-
    /// the-test carriage (gravity scale 0) forward with the same μ·m·g. Neither transmits a torque
    /// (the rope pulls at the carriage's centre). Means over 100 ticks, since a sliding contact is
    /// not perfectly even.
    #[test]
    fn a_motor_dragging_a_block_reads_the_sliding_friction() {
        let mut t = Truth::default();
        for rig in rigs() {
            let mut app = world(&rig);
            let s = rig.s;
            let origin = [0.0f32, 0.0f32];
            spawn(
                &mut app,
                "floor",
                json!({"core.Transform2D": {"pos": [20.0 * s, -0.5 * s]},
                       "physics.Collider": {"shape": {"cuboid": {"half_extents": [40.0 * s, 0.5 * s]}}, "friction": 0.5}}),
            );
            let anchor = spawn(&mut app, "anchor", json!({"core.Transform2D": {"pos": origin}, "physics.RigidBody": {"kind": "fixed"}}));
            let m = DENSITY * 2.0 * s * s;
            let block = spawn(
                &mut app,
                "block",
                json!({"core.Transform2D": {"pos": [0.0, 0.5 * s]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
                       "physics.Collider": {"shape": {"cuboid": {"half_extents": [s, 0.5 * s]}}, "density": DENSITY, "friction": 0.5}}),
            );
            let carriage = spawn(
                &mut app,
                "carriage",
                json!({"core.Transform2D": {"pos": [3.0 * s, 0.5 * s]}, "physics.RigidBody": {"can_sleep": false, "gravity_scale": 0.0}, "physics.Velocity": {},
                       "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.2 * s, 0.2 * s]}}, "density": DENSITY, "mask": 0}}),
            );
            let v0 = 2.0 * s;
            let slider = joint(
                &mut app,
                "slider",
                anchor,
                carriage,
                json!({"prismatic": {"axis": [1.0, 0.0], "anchor_a": [3.0 * s, 0.5 * s], "anchor_b": [0.0, 0.0],
                                     "motor": {"target_vel": v0, "damping": 50000.0}}}),
            );
            let rope = joint(
                &mut app,
                "rope",
                carriage,
                block,
                json!({"rope": {"anchor_a": [0.0, 0.0], "anchor_b": [s, 0.0], "length": 2.0 * s}}),
            );
            run(&mut app, 200);
            let (mut fs, mut fr, mut ts, mut tr) = ([0.0f64; 2], [0.0f64; 2], 0.0f64, 0.0f64);
            let n = 100;
            for _ in 0..n {
                run(&mut app, 1);
                let (ls, lr) = (load(&app, slider), load(&app, rope));
                assert!(ls.solved && lr.solved);
                for k in 0..2 {
                    fs[k] += ls.force[k] as f64 / n as f64;
                    fr[k] += lr.force[k] as f64 / n as f64;
                }
                ts += ls.torque as f64 / n as f64;
                tr += lr.torque as f64 / n as f64;
            }
            let vb = vel(&app, block).linvel;
            assert!((vb[0] - v0).abs() < 0.05 * v0, "{}: the block moves at {vb:?}, expected {v0} m/s", rig.name);
            let friction = 0.5 * m * G;
            let mean = |f: [f64; 2], tq: f64| JointLoad { force: [f[0] as f32, f[1] as f32], torque: tq as f32, solved: true };
            t.check(
                &format!("{}, slider on the carriage, mean of {n} ticks", rig.name),
                mean(fs, ts),
                [friction, 0.0],
                0.0,
                friction,
                friction * s,
                0.03,
                0.03,
            );
            t.check(
                &format!("{}, rope on the block, mean of {n} ticks", rig.name),
                mean(fr, tr),
                [friction, 0.0],
                0.0,
                friction,
                friction * s,
                0.03,
                0.03,
            );
        }
        t.finish("motor_coulomb", Some(GOLDEN_MOTOR_COULOMB));
    }
    const GOLDEN_MOTOR_COULOMB: &str = "b8eae9247fcf1f0e";

    // ------------------------------------------------------------------------------------ a motor between free bodies

    /// Newton's second law for a joint between two bodies that both move: a motor hinge between
    /// two free bodies (no gravity), its torque at the limit τ. The hinge pin passes only a force
    /// through the anchor, so the torque about the anchor A on `b` is the motor's: exactly τ. And
    /// over a tick the hinge's mean force on `b` is m_b·Δv_b/dt, and b's spin grows by the torque
    /// about its centre c_b: I_b·Δω_b/dt = τ_A + (A - c_b) × F. The anchor is off the centre of
    /// both bodies, so a torque reported about a centre of mass would break both checks.
    #[test]
    fn a_motor_between_two_free_bodies_obeys_newton() {
        let mut t = Truth::default();
        for rig in rigs() {
            for arm_is_b in [true, false] {
                let mut app = world(&rig);
                let s = rig.s;
                let free = json!({"can_sleep": false, "gravity_scale": 0.0});
                let base = part(&mut app, "base", WALL, R0, [1.5 * s, 0.2 * s], [0.0, 0.0], free.clone());
                let arm = part(&mut app, "arm", add(WALL, [0.5 * s, 0.6 * s]), r30(), [0.5 * s, 0.1 * s], [0.0, 0.0], free);
                let pin = add(arm.pos, turn(r30(), [-0.3 * s, 0.05 * s]));
                let (a, b) = if arm_is_b { (base, arm) } else { (arm, base) };
                let half = if arm_is_b { [0.5 * s, 0.1 * s] } else { [1.5 * s, 0.2 * s] };
                let inertia_b = b.m * (half[0] * half[0] + half[1] * half[1]) / 3.0;
                // About 2 rad/s² on the arm alone.
                let tau = 2.0 * arm.m * (0.25 * s * s + 0.01 * s * s) / 3.0;
                let motor = json!({"target_vel": 50.0, "damping": 100.0 * tau, "max_force": tau, "model": "force"});
                let local_b = b.local(pin);
                let hinge = joint(
                    &mut app,
                    "hinge",
                    a.e,
                    b.e,
                    json!({"revolute": {"anchor_a": a.local(pin), "anchor_b": local_b, "motor": motor}}),
                );
                let step = dt(&app);
                // b's state: centre (its origin), velocity, spin, and where the anchor on it is.
                let state = |app: &App| {
                    let (tf, v) = (tf(app, b.e), vel(app, b.e));
                    let (sin, cos) = tf.rot.sin_cos();
                    let lever = [cos * local_b[0] - sin * local_b[1], sin * local_b[0] + cos * local_b[1]];
                    (v.linvel, v.angvel, lever)
                };
                let tol = if rig.iterations == 1 { 0.002 } else { 0.02 };
                let (mut worst_f, mut worst_t, mut worst_spin) = (0.0f32, 0.0f32, 0.0f32);
                let mut before = state(&app);
                for tick in 1..=30 {
                    run(&mut app, 1);
                    let after = state(&app);
                    let l = load(&app, hinge);
                    assert!(l.solved);
                    t.bits.extend([l.force[0].to_bits(), l.force[1].to_bits(), l.torque.to_bits()]);
                    let force = [b.m * (after.0[0] - before.0[0]) / step, b.m * (after.0[1] - before.0[1]) / step];
                    let lever = [0.5 * (before.2[0] + after.2[0]), 0.5 * (before.2[1] + after.2[1])];
                    let spin = inertia_b * (after.1 - before.1) / step;
                    let f_scale = tau / s;
                    let ef = ((l.force[0] - force[0]).abs()).max((l.force[1] - force[1]).abs()) / f_scale;
                    let et = (l.torque - tau).abs() / tau;
                    let es = (spin - (l.torque + lever[0] * l.force[1] - lever[1] * l.force[0])).abs() / tau;
                    worst_f = worst_f.max(ef);
                    worst_t = worst_t.max(et);
                    worst_spin = worst_spin.max(es);
                    if tick == 1 || tick == 30 {
                        t.note(
                            format!(
                                "{}, arm is b: {arm_is_b}, tick {tick}: force {:?} N against m·Δv/dt {force:?}; torque {:.6} N·m against the motor's {tau:.6}; I·Δω/dt {spin:.6} against τ + lever × F {:.6}",
                                rig.name,
                                l.force,
                                l.torque,
                                l.torque + lever[0] * l.force[1] - lever[1] * l.force[0]
                            ),
                            &[],
                        );
                    }
                    before = after;
                }
                let what = format!(
                    "{}, arm is b: {arm_is_b}: over 30 ticks at worst force {:.4} % of τ/s off m·Δv/dt, torque {:.4} % off τ, spin {:.4} % of τ off τ + lever × F",
                    rig.name,
                    100.0 * worst_f,
                    100.0 * worst_t,
                    100.0 * worst_spin
                );
                if worst_f > tol || worst_t > tol || worst_spin > tol {
                    t.fail(what);
                } else {
                    t.note(what, &[]);
                }
            }
        }
        t.finish("motor_free", Some(GOLDEN_MOTOR_FREE));
    }
    const GOLDEN_MOTOR_FREE: &str = "e6ddfc2870e6b5b6";

    // ------------------------------------------------------------------------------------ spring

    /// A weight hanging on a spring from a bar that is welded to a turned wall: the spring joins
    /// two dynamic bodies. At rest it pulls the weight up with its weight (and is stretched by
    /// m·g/k), and the weld carries the bar, the weight, and their moments about the weld point.
    #[test]
    fn a_spring_between_two_bodies_carries_what_hangs_on_it() {
        let mut t = Truth::default();
        let mut stretches = Vec::new();
        for rig in rigs() {
            for weight_is_b in [true, false] {
                let mut app = world(&rig);
                let s = rig.s;
                let w = wall(&mut app, R345);
                let bar = part(&mut app, "bar", add(WALL, [s, 0.0]), R0, [s, 0.1 * s], [0.0, 0.0], awake());
                let root = weld(&mut app, "root", &w, &bar, add(WALL, [0.1 * s, 0.02 * s]), true);
                // The spring hangs from a point 0.7 s right of the bar's centre.
                let top = add(bar.pos, [0.7 * s, 0.0]);
                let weight = part(&mut app, "weight", add(top, [0.0, -1.5 * s]), R0, [0.25 * s, 0.25 * s], [0.0, 0.0], awake());
                let wt = weight.m * G;
                // Rest length s, anchor 0.3 s above the weight's centre: at the start the spring is
                // 1.2 s long, stretched by 0.2 s, which is m·g/k.
                let k = wt / (0.2 * s);
                let damping = 2.0 * (k * weight.m).sqrt();
                let (a, b, la, lb) = if weight_is_b {
                    (bar.e, weight.e, bar.local(top), [0.0, 0.3 * s])
                } else {
                    (weight.e, bar.e, [0.0, 0.3 * s], bar.local(top))
                };
                let spring = joint(
                    &mut app,
                    "spring",
                    a,
                    b,
                    json!({"spring": {"anchor_a": la, "anchor_b": lb, "rest_length": s, "stiffness": k, "damping": damping}}),
                );
                run(&mut app, 600);
                let sign = if weight_is_b { 1.0 } else { -1.0 };
                let what = format!("{}, weight is b: {weight_is_b}", rig.name);
                t.check(&format!("{what}, spring"), load(&app, spring), [0.0, sign * wt], 0.0, wt, wt * s, 0.01, 0.02);
                let at = add(WALL, [0.1 * s, 0.02 * s]);
                let (w_all, t_all) = (bar.m * G + wt, bar.m * G * (bar.com[0] - at[0]) + wt * (top[0] - at[0]));
                t.check(&format!("{what}, weld of the bar"), load(&app, root), [0.0, w_all], t_all, w_all, t_all, 0.01, 0.02);
                // The spring is stretched by m·g/k = 0.2 s.
                let length = call(&mut app, "physics.joint", json!({"joint": spring}))["position"].as_f64().expect("position") as f32;
                let stretch = (length - s) / (0.2 * s);
                t.note(format!("{what}: the spring is stretched by {stretch:.5} of m·g/k"), &[stretch]);
                stretches.push((rig.name, stretch));
            }
        }
        // The spring's own law, stretch = m·g/k. It holds where the solver converges; with a single
        // solver pass of a single sweep per tick ("1x1") the bar the spring hangs from is solved
        // before the spring pulls on it, and the spring ends up longer (see the printed numbers).
        for (rig, stretch) in &stretches {
            if *rig != "1x1" {
                assert!((stretch - 1.0).abs() < 0.02, "{rig}: the spring is stretched by {stretch} of m·g/k");
            }
        }
        t.finish("spring_chain", Some(GOLDEN_SPRING_CHAIN));
    }
    const GOLDEN_SPRING_CHAIN: &str = "fe3990856f4bba6a";

    // ------------------------------------------------------------------------------------ impacts

    thread_local! {
        /// Every impact of the scene that runs on this thread: (tick, impact).
        static IMPACTS: RefCell<Vec<(u64, Impact)>> = const { RefCell::new(Vec::new()) };
    }

    /// A world that records the tick's impacts (PostTick, before the queues are cleared).
    fn impact_world(rig: &Rig) -> App {
        IMPACTS.with(|l| l.borrow_mut().clear());
        let mut app = world(rig);
        app.add_system(Stage::PostTick, "mechanics.record_impacts", 0, |app| {
            let tick = app.world.tick;
            let got: Vec<Impact> = app.events::<Impact>().to_vec();
            IMPACTS.with(|l| l.borrow_mut().extend(got.into_iter().map(|i| (tick, i))));
        });
        app
    }

    fn impacts() -> Vec<(u64, Impact)> {
        IMPACTS.with(|l| l.borrow().clone())
    }

    /// What a hit reported, and the momentum it took.
    struct Hit {
        reports: Vec<(u64, Impact)>,
        /// m × (speed towards the wall before - speed after the hit is over), N·s.
        momentum: f32,
        /// The wall and the ball.
        pair: (Entity, Entity),
    }

    /// A ball of mass `m` flying at `v` straight at a fixed wall whose face is the line x = 0, from
    /// `gap` away. No gravity. The threshold is 2 % of the force the whole hit has when one physics
    /// step takes it.
    fn wall_hit(rig: &Rig, m: f32, v: f32, gap: f32, restitution: f32) -> Hit {
        let mut app = impact_world(rig);
        let s = rig.s;
        let radius = 0.25 * s;
        let wall = spawn(
            &mut app,
            "wall",
            json!({"core.Transform2D": {"pos": [0.5 * s, 0.0]},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5 * s, 5.0 * s]}}, "restitution": restitution}}),
        );
        let step = dt(&app) / rig.substeps;
        let threshold = 0.02 * m * v / step;
        let ball = spawn(
            &mut app,
            "ball",
            json!({"core.Transform2D": {"pos": [-(radius + gap), 0.0]}, "physics.RigidBody": {"gravity_scale": 0.0, "can_sleep": false},
                   "physics.Velocity": {"linvel": [v, 0.0]}, "physics.MassProps": {"mass": m},
                   "physics.Collider": {"shape": {"circle": {"radius": radius}}, "restitution": restitution, "impact_threshold": threshold}}),
        );
        let ticks = ((gap / v) / dt(&app)) as u64 + 12;
        run(&mut app, ticks);
        let after = vel(&app, ball).linvel[0];
        Hit { reports: impacts(), momentum: m * (v - after), pair: (wall, ball) }
    }

    /// The impulse of an impact against the momentum the hit took, m × change of velocity: a ball
    /// flying straight at a fixed wall, no gravity. Without bounce it ends at rest and the hit took
    /// m·v; with restitution e it comes back at e·v and the hit took m·v·(1 + e). Four masses, three
    /// speeds, eight starting distances per speed (the hit lands at eight moments of a tick).
    /// The force is that of the one physics step that took the hit: impulse / (dt / substeps).
    /// The normal points from the wall (the lower entity) to the ball, the point is on the wall's face.
    #[test]
    fn impact_impulse_is_mass_times_change_of_velocity() {
        let mut t = Truth::default();
        for rig in [defaults(), workshop()] {
            let s = rig.s;
            let speeds: [f32; 3] = if rig.s == 1.0 { [1.0, 3.0, 10.0] } else { [0.2, 0.8, 2.0] };
            let step = 1.0 / 60.0 / rig.substeps;
            for restitution in [0.0f32, 0.5] {
                for m in [0.1f32, 1.0, 10.0, 100.0] {
                    let m = m * s * s;
                    for v in speeds {
                        let (mut lo, mut hi) = (f32::MAX, 0.0f32);
                        for phase in 0..8 {
                            // Start 3 ticks of flight away, plus an eighth of a tick's flight per phase.
                            let gap = v / 60.0 * (3.0 + phase as f32 / 8.0);
                            let hit = wall_hit(&rig, m, v, gap, restitution);
                            let what = format!("{}, m {m} kg, v {v} m/s, e {restitution}, phase {phase}", rig.name);
                            let by_hand = m * v * (1.0 + restitution);
                            if (hit.momentum - by_hand).abs() > 0.01 * by_hand {
                                t.fail(format!("{what}: the hit took {} N·s, m·v·(1 + e) is {by_hand}", hit.momentum));
                            }
                            if hit.reports.len() != 1 {
                                t.fail(format!("{what}: {} impacts: {:?}", hit.reports.len(), hit.reports));
                                continue;
                            }
                            let i = hit.reports[0].1;
                            t.bits.extend([
                                i.impulse.to_bits(),
                                i.force.to_bits(),
                                i.normal[0].to_bits(),
                                i.normal[1].to_bits(),
                                i.point[0].to_bits(),
                            ]);
                            let ratio = i.impulse / by_hand;
                            lo = lo.min(ratio);
                            hi = hi.max(ratio);
                            if (i.a, i.b) != hit.pair || (i.normal[0] + 1.0).abs() > 1e-4 || i.normal[1].abs() > 1e-4 {
                                t.fail(format!("{what}: from the wall to the ball the normal is (-1, 0): {i:?}"));
                            }
                            if i.point[0].abs() > 0.05 * s || i.point[1].abs() > 0.01 * s {
                                t.fail(format!("{what}: the hit is at the wall's face, (0, 0): {:?}", i.point));
                            }
                            if (i.force * step - i.impulse).abs() > 0.01 * i.impulse {
                                t.fail(format!("{what}: force {} N over one step of {step} s is not the impulse {}", i.force, i.impulse));
                            }
                        }
                        let what = format!(
                            "{}, m {m} kg, v {v} m/s, e {restitution}: impulse / (m·v·(1 + e)) over 8 phases: {lo:.5} ..= {hi:.5}",
                            rig.name
                        );
                        if lo < 0.99 || hi > 1.01 {
                            t.fail(what);
                        } else {
                            t.note(what, &[]);
                        }
                    }
                }
            }
        }
        t.finish("impact_wall", Some(GOLDEN_IMPACT_WALL));
    }
    const GOLDEN_IMPACT_WALL: &str = "12cc38eba7a034bc";

    /// Two balls, no gravity: m₁ at speed v hits m₂ at rest, head on. Momentum is kept and the
    /// closing speed v becomes a parting speed e·v, so each ball's momentum changes by
    /// μ·v·(1 + e) with μ = m₁·m₂/(m₁ + m₂): that is the impulse of the impact.
    #[test]
    fn impact_between_two_moving_bodies_is_reduced_mass_times_closing_speed() {
        let mut t = Truth::default();
        for rig in [defaults(), workshop()] {
            let s = rig.s;
            for (m1, m2) in [(1.0f32, 1.0f32), (1.0, 5.0), (5.0, 1.0), (0.2, 20.0)] {
                for v in [1.0f32, 4.0] {
                    for e in [0.0f32, 0.5] {
                        let (v, m1, m2) = (v * s, m1 * s * s, m2 * s * s);
                        // Faster than the slow hits of `a_slow_hit_reports_the_momentum_it_took`.
                        let v = if s < 1.0 { v * 10.0 } else { v };
                        let mut app = impact_world(&rig);
                        let r = 0.25 * s;
                        let step = dt(&app) / rig.substeps;
                        let by_hand = m1 * m2 / (m1 + m2) * v * (1.0 + e);
                        let ball = |app: &mut App, name: &str, x: f32, vx: f32, m: f32| {
                            spawn(
                                app,
                                name,
                                json!({"core.Transform2D": {"pos": [x, 0.0]}, "physics.RigidBody": {"gravity_scale": 0.0, "can_sleep": false},
                                       "physics.Velocity": {"linvel": [vx, 0.0]}, "physics.MassProps": {"mass": m},
                                       "physics.Collider": {"shape": {"circle": {"radius": r}}, "restitution": e, "friction": 0.0,
                                                            "impact_threshold": 0.02 * by_hand / step}}),
                            )
                        };
                        let a = ball(&mut app, "a", -(2.0 * r + v / 60.0 * 3.3), v, m1);
                        let b = ball(&mut app, "b", 0.0, 0.0, m2);
                        run(&mut app, 14);
                        let (va, vb) = (vel(&app, a).linvel[0], vel(&app, b).linvel[0]);
                        let what = format!("{}, m1 {m1} kg at {v} m/s on m2 {m2} kg, e {e}", rig.name);
                        // The hit itself, by momentum: what a lost is what b got.
                        assert!(
                            (m1 * (v - va) - m2 * vb).abs() < 1e-3 * by_hand && (m2 * vb - by_hand).abs() < 0.01 * by_hand,
                            "{what}: after the hit {va} and {vb} m/s"
                        );
                        let seen = impacts();
                        if seen.len() != 1 {
                            t.fail(format!("{what}: {} impacts: {seen:?}", seen.len()));
                            continue;
                        }
                        let i = seen[0].1;
                        t.bits.extend([i.impulse.to_bits(), i.force.to_bits()]);
                        let line = format!(
                            "{what}: impulse {:.7} N·s, μ·v·(1 + e) = {by_hand:.7} ({:+.4} %); balls leave at {va:.4} and {vb:.4} m/s",
                            i.impulse,
                            100.0 * (i.impulse / by_hand - 1.0)
                        );
                        if (i.impulse - by_hand).abs() > 0.01 * by_hand || (i.a, i.b) != (a, b) || (i.normal[0] - 1.0).abs() > 1e-4 {
                            t.fail(format!("{line}; {i:?}"));
                        } else {
                            t.note(line, &[]);
                        }
                    }
                }
            }
        }
        t.finish("impact_balls", Some(GOLDEN_IMPACT_BALLS));
    }
    const GOLDEN_IMPACT_BALLS: &str = "f980f7d5d5861e97";

    /// A hit at an angle, and hits on more than one point.
    /// - A ball that meets the wall at 45° (velocity (v, v)): only the speed into the wall is
    ///   stopped, so the normal impulse of the tick of the hit is m × the change of that speed in
    ///   that tick, with and without friction (friction is not part of a normal impulse).
    ///   (Whether that tick holds the whole stop is `a_slow_hit_reports_the_momentum_it_took`.)
    /// - A box that lands flat on a floor touches it in two points of one pair: one impact of
    ///   m·Δv + m·g·dt (it is stopped, and carried for the tick).
    /// - The same box landing across two posts makes two pairs, four contact points. How four
    ///   points share a load is not fixed by statics; their sum is: the two impacts add up to
    ///   m·Δv + m·g·dt.
    #[test]
    fn impact_impulse_counts_the_normal_part_over_all_contact_points() {
        let mut t = Truth::default();
        for rig in [defaults(), workshop()] {
            let s = rig.s;
            let v = if s == 1.0 { 3.0f32 } else { 0.8 };
            let step = 1.0 / 60.0 / rig.substeps;
            for friction in [0.0f32, 0.8] {
                let mut app = impact_world(&rig);
                let (r, m) = (0.25 * s, 2.0 * s * s);
                spawn(
                    &mut app,
                    "wall",
                    json!({"core.Transform2D": {"pos": [0.5 * s, 0.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5 * s, 50.0 * s]}}, "friction": friction}}),
                );
                let ball = spawn(
                    &mut app,
                    "ball",
                    json!({"core.Transform2D": {"pos": [-(r + v / 60.0 * 3.3), 0.0]}, "physics.RigidBody": {"gravity_scale": 0.0, "can_sleep": false},
                           "physics.Velocity": {"linvel": [v, v]}, "physics.MassProps": {"mass": m},
                           "physics.Collider": {"shape": {"circle": {"radius": r}}, "friction": friction, "impact_threshold": 0.02 * m * v / step}}),
                );
                let mut vx = vec![v];
                for _ in 0..8 {
                    run(&mut app, 1);
                    vx.push(vel(&app, ball).linvel[0]);
                }
                let after = vel(&app, ball);
                let seen = impacts();
                let what = format!("{}, a ball at 45°, friction {friction}", rig.name);
                assert!(after.linvel[0].abs() < 1e-3 * v, "{what}: it still moves into the wall: {after:?}");
                if friction == 0.0 {
                    assert!(
                        (after.linvel[1] - v).abs() < 1e-3 * v,
                        "{what}: without friction it keeps its speed along the wall: {after:?}"
                    );
                }
                if seen.len() != 1 {
                    t.fail(format!("{what}: {} impacts: {seen:?}", seen.len()));
                    continue;
                }
                let (tick, i) = (seen[0].0 as usize, seen[0].1);
                t.bits.extend([i.impulse.to_bits(), i.force.to_bits()]);
                let took = m * (vx[tick] - vx[tick + 1]);
                let line = format!(
                    "{what}: impulse {:.6} N·s, m × the speed into the wall lost in its tick {took:.6} ({:.2} % of m·v = {:.6}); it leaves at {:?} m/s",
                    i.impulse,
                    100.0 * i.impulse / (m * v),
                    m * v,
                    after.linvel
                );
                if (i.impulse - took).abs() > 0.01 * took {
                    t.fail(line);
                } else {
                    t.note(line, &[]);
                }
            }
            for posts in [false, true] {
                let mut app = impact_world(&rig);
                let m = DENSITY * 0.5 * s * s;
                let supports = if posts {
                    let post = |app: &mut App, name: &str, x: f32| {
                        spawn(
                            app,
                            name,
                            json!({"core.Transform2D": {"pos": [x, -0.5 * s]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.1 * s, 0.5 * s]}}}}),
                        )
                    };
                    vec![post(&mut app, "left", -0.4 * s), post(&mut app, "right", 0.4 * s)]
                } else {
                    vec![spawn(
                        &mut app,
                        "floor",
                        json!({"core.Transform2D": {"pos": [0.0, -0.5 * s]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [20.0 * s, 0.5 * s]}}}}),
                    )]
                };
                let b = spawn(
                    &mut app,
                    "box",
                    json!({"core.Transform2D": {"pos": [0.0, 0.25 * s + s]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {},
                           "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5 * s, 0.25 * s]}}, "density": DENSITY, "impact_threshold": 2.0 * m * G}}),
                );
                let mut vy = vec![0.0f32];
                for _ in 0..90 {
                    run(&mut app, 1);
                    vy.push(vel(&app, b).linvel[1]);
                }
                let seen = impacts();
                let what = format!("{}, a box landing flat on {}", rig.name, if posts { "two posts" } else { "a floor" });
                if seen.len() != supports.len() {
                    t.fail(format!("{what}: {} impacts, expected {}: {seen:?}", seen.len(), supports.len()));
                    continue;
                }
                // The tick of the landing: the box comes down at vy[k] and is stopped in it.
                let k = seen[0].0 as usize;
                let total = m * (vy[k + 1] - vy[k]) + m * G * dt(&app);
                let sum: f32 = seen.iter().map(|(_, i)| i.impulse).sum();
                for (tick, i) in &seen {
                    t.bits.extend([i.impulse.to_bits(), i.force.to_bits()]);
                    if *tick as usize != k || i.b != b || (i.normal[1] - 1.0).abs() > 1e-3 {
                        t.fail(format!("{what}: an impact of another tick, body or direction: tick {tick}, {i:?}"));
                    }
                }
                let shares: Vec<String> = seen.iter().map(|(_, i)| format!("{:.6}", i.impulse)).collect();
                let line = format!(
                    "{what}: tick {k}: impulses {} N·s, together {sum:.6}; m·Δv + m·g·dt = {total:.6} ({:+.4} %); it came down at {:.4} m/s, then {:.4}",
                    shares.join(" + "),
                    100.0 * (sum / total - 1.0),
                    vy[k],
                    vy[k + 1]
                );
                if (sum - total).abs() > 0.01 * total {
                    t.fail(line);
                } else {
                    t.note(line, &[]);
                }
            }
        }
        t.finish("impact_points", Some(GOLDEN_IMPACT_POINTS));
    }
    const GOLDEN_IMPACT_POINTS: &str = "cb3b1579b4f0a2df";

    /// `Impact::impulse` is the pair's normal impulse in the tick of the impact. That is the whole
    /// hit when the ball is stopped within the tick, and less when it is not.
    ///
    /// The scene of `impact_impulse_is_mass_times_change_of_velocity` from 32 starting distances:
    /// at speed (1 m/s with the defaults, 0.5 m/s with the workshop's settings), slowly (0.3 m/s
    /// and 0.05 m/s), and against a wall with friction 0.8 at 45° (3 m/s and 0.8 m/s). The ball
    /// is stopped in every case (the test checks it), so the hit took m × its speed into the wall.
    /// A fast ball is stopped in one physics step: its impact holds m·v. A slow one that a step
    /// finds just short of the wall is braked in that step and stopped in the next; when the tick
    /// ends between the two (with one step a tick it does), the impact holds what the first tick
    /// took, and the rest gives no second impact. Always: one impact per hit, and its impulse is
    /// m × the speed into the wall that the ball lost in the tick of the impact.
    #[test]
    fn an_impact_holds_the_impulse_of_its_tick() {
        let mut t = Truth::default();
        let cases = [
            (defaults(), 1.0f32, false, true),
            (workshop(), 0.5, false, true),
            (defaults(), 0.3, false, false),
            (workshop(), 0.05, false, false),
            (defaults(), 3.0, true, false),
            (workshop(), 0.8, true, false),
        ];
        for (rig, v, oblique, whole) in cases {
            let s = rig.s;
            let m = s * s;
            let r = 0.25 * s;
            let (mut lo, mut short) = (f32::MAX, 0);
            let mut ratios = Vec::new();
            for phase in 0..32 {
                let gap = v / 60.0 * (3.0 + phase as f32 / 32.0);
                let mut app = impact_world(&rig);
                let step = dt(&app) / rig.substeps;
                let (friction, up) = if oblique { (0.8, v) } else { (0.5, 0.0) };
                spawn(
                    &mut app,
                    "wall",
                    json!({"core.Transform2D": {"pos": [0.5 * s, 0.0]},
                           "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5 * s, 50.0 * s]}}, "friction": friction}}),
                );
                let ball = spawn(
                    &mut app,
                    "ball",
                    json!({"core.Transform2D": {"pos": [-(r + gap), 0.0]}, "physics.RigidBody": {"gravity_scale": 0.0, "can_sleep": false},
                           "physics.Velocity": {"linvel": [v, up]}, "physics.MassProps": {"mass": m},
                           "physics.Collider": {"shape": {"circle": {"radius": r}}, "friction": friction, "impact_threshold": 0.02 * m * v / step}}),
                );
                // The momentum into the wall that each tick took, and the impact of that tick.
                let what = format!("{}, {v} m/s{}, from {gap} m", rig.name, if oblique { " at 45°" } else { "" });
                let mut in_its_tick = None;
                let mut before = v;
                for _ in 0..16 {
                    let known = impacts().len();
                    run(&mut app, 1);
                    let after = vel(&app, ball).linvel[0];
                    let new = impacts().split_off(known);
                    assert!(new.len() <= 1, "{what}: {new:?}");
                    if let Some((_, hit)) = new.first() {
                        assert!(in_its_tick.is_none(), "{what}: a second impact for one hit: {hit:?}");
                        in_its_tick = Some((hit.impulse, m * (before - after)));
                    }
                    before = after;
                }
                assert!(before.abs() < 1e-3 * v, "{what}: the ball was not stopped: {before} m/s");
                let (impulse, taken) = in_its_tick.unwrap_or_else(|| panic!("{what}: no impact"));
                assert!((impulse - taken).abs() <= 0.01 * m * v, "{what}: impulse {impulse} N·s, the tick took {taken} of {}", m * v);
                let ratio = impulse / (m * v);
                assert!(ratio <= 1.01, "{what}: more than the hit took: {ratio}");
                t.bits.push(ratio.to_bits());
                ratios.push(format!("{ratio:.3}"));
                lo = lo.min(ratio);
                if ratio < 0.98 {
                    short += 1;
                }
            }
            let line = format!(
                "{}, m {m} kg, {} at {v} m/s into the wall: {short} of 32 impacts hold less than 98 % of m·Δv, the least {:.1} %; impulse / (m·Δv) by starting distance: {}",
                rig.name,
                if oblique { "at 45° with friction 0.8," } else { "straight," },
                100.0 * lo,
                ratios.join(" ")
            );
            if whole && short > 0 {
                t.fail(line);
            } else {
                t.note(line, &[]);
            }
        }
        t.finish("impact_tick", Some(GOLDEN_IMPACT_TICK));
    }
    const GOLDEN_IMPACT_TICK: &str = "81f72e18873c8622";
}
