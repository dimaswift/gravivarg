//! Impacts: `physics.Collider.impact_threshold` / `impact_signal`, the tick-local
//! `gv_physics::Impact` event and the `impact` signal (docs/systems/physics.md, "Impacts").
//!
//! The numbers are worked out by hand: a ball of mass m that lands at speed v and stays gets
//! the impulse m·v plus its weight over the tick, in one physics step of the tick. The scenes
//! run with gv's defaults (metre parts, one step per tick) and with the workshop's settings
//! (centimetre parts, 8 substeps). Runs natively and as wasm (`cargo wtest -p gv_physics`).
mod common;
use common::*;
use gv_core::{App, Entity, JsonSchema, Resource, Signal, Stage, Time, Transform2D, Value, codes, json};
use gv_physics::{Collider, Impact, PhysicsState, Shape, Velocity};
use serde::{Deserialize, Serialize};

/// Gravity of a new physics world, m/s² (downwards).
const G: f32 = 9.81;

/// Solver settings and the size of the parts that go with them.
struct Rig {
    name: &'static str,
    settings: Value,
    /// Size of a part, m.
    s: f32,
    substeps: f32,
}

/// The workshop's `physics.Settings` (packages/core/scenes/workshop.scene.json).
fn workshop() -> Rig {
    let settings = json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4,
                          "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0});
    Rig { name: "workshop", settings, s: 0.03, substeps: 8.0 }
}

/// gv's defaults (rapier's): one physics step per tick.
fn defaults() -> Rig {
    Rig { name: "defaults", settings: json!({}), s: 1.0, substeps: 1.0 }
}

fn rigs() -> [Rig; 2] {
    [defaults(), workshop()]
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

/// One recorded impact. Kept in a serialized resource, so snapshots and the state hash hold
/// what was published so far.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
struct Seen {
    tick: u64,
    a: Entity,
    b: Entity,
    point: [f32; 2],
    normal: [f32; 2],
    force: f32,
    impulse: f32,
}

/// Every `Impact` event and every `impact` signal (receiver, other), in the order they came.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug, PartialEq)]
struct ImpactLog {
    impacts: Vec<Seen>,
    signals: Vec<(u64, Entity, Entity)>,
}
impl Resource for ImpactLog {
    const NAME: &'static str = "test.ImpactLog";
}

/// An app with the rig's settings that records impacts (PostTick, before the queues are cleared).
fn world(rig: &Rig) -> App {
    let mut app = app();
    call(&mut app, "physics.settings", rig.settings.clone());
    assert_eq!(app.world.resource::<PhysicsState>().gravity(), [0.0, -G]);
    app.world.register_resource::<ImpactLog>("test: impacts seen");
    app.add_system(Stage::PostTick, "test.record_impacts", 0, |app| {
        let tick = app.world.tick;
        let got: Vec<Impact> = app.events::<Impact>().to_vec();
        let sigs: Vec<(u64, Entity, Entity)> =
            app.events::<Signal>().iter().filter(|s| s.name == "impact").map(|s| (tick, s.entity, ent(&s.data["other"]))).collect();
        let mut log = app.world.resource_mut::<ImpactLog>();
        log.impacts.extend(got.into_iter().map(|i| Seen {
            tick,
            a: i.a,
            b: i.b,
            point: i.point,
            normal: i.normal,
            force: i.force,
            impulse: i.impulse,
        }));
        log.signals.extend(sigs);
    });
    app
}

fn impacts(app: &App) -> Vec<Seen> {
    app.world.resource::<ImpactLog>().impacts.clone()
}

fn impact_signals(app: &App) -> Vec<(u64, Entity, Entity)> {
    app.world.resource::<ImpactLog>().signals.clone()
}

fn dt(app: &App) -> f32 {
    app.world.resource::<Time>().dt
}

fn vy(app: &App, e: Entity) -> f32 {
    app.world.get::<Velocity>(e).expect("physics.Velocity").linvel[1]
}

/// Fields to add to a collider: its impact threshold (N), if any, and whether it asks for the signal.
fn asks(threshold: Option<f32>, signal: bool) -> Value {
    json!({"impact_threshold": threshold, "impact_signal": signal})
}

fn merged(mut a: Value, b: Value) -> Value {
    a.as_object_mut().expect("object").extend(b.as_object().expect("object").clone());
    a
}

/// A fixed floor whose top is the line y = 0.
fn floor(app: &mut App, rig: &Rig, extra: Value) -> Entity {
    let s = rig.s;
    let col = merged(json!({"shape": {"cuboid": {"half_extents": [20.0 * s, 0.5 * s]}}}), extra);
    spawn(app, "floor", json!({"core.Transform2D": {"pos": [0.0, -0.5 * s]}, "physics.Collider": col}))
}

/// Radius, mass and drop height of the test ball for a rig.
fn ball_numbers(rig: &Rig) -> (f32, f32, f32) {
    (0.25 * rig.s, 2.0 * rig.s * rig.s, rig.s)
}

/// A ball at rest above the point (x, 0), its lowest point `h` above the floor.
fn ball(app: &mut App, rig: &Rig, name: &str, x: f32, extra: Value) -> Entity {
    let (r, m, h) = ball_numbers(rig);
    let col = merged(json!({"shape": {"circle": {"radius": r}}}), extra);
    spawn(
        app,
        name,
        json!({"core.Transform2D": {"pos": [x, r + h]}, "physics.RigidBody": {}, "physics.Velocity": {},
               "physics.MassProps": {"mass": m}, "physics.Collider": col}),
    )
}

/// Run until `ticks` ticks passed; returns the ball's vertical speed before each tick.
fn run_watching(app: &mut App, e: Entity, ticks: u64) -> Vec<f32> {
    let mut before = Vec::new();
    for _ in 0..ticks {
        before.push(vy(app, e));
        run(app, 1);
    }
    before
}

// ------------------------------------------------------------------------------------ landing

/// A ball dropped on a floor: one impact when it lands, none while it lies there (also once it
/// sleeps), one more when it is lifted and dropped again.
///
/// The ball (mass m) comes down with speed v at the start of the tick and lies still after it,
/// so over the tick the floor gave it m·v plus its weight for that tick: `impulse` = m·(v + g·dt).
/// It is stopped within one physics step of length dt/substeps, at a speed between v (the step
/// is the tick's first) and v + g·dt (its last): `force` = that step's impulse / its length.
#[test]
fn a_dropped_ball_gives_one_impact_per_landing() {
    for rig in rigs() {
        let mut app = world(&rig);
        let (r, m, h) = ball_numbers(&rig);
        let threshold = 5.0 * m * G;
        let ground = floor(&mut app, &rig, json!({}));
        let b = ball(&mut app, &rig, "ball", 0.0, asks(Some(threshold), false));
        let step = dt(&app) / rig.substeps;

        let mut landings = Vec::new();
        for round in 0..2 {
            let start = app.world.tick;
            let before = run_watching(&mut app, b, 240);
            let seen = impacts(&app);
            assert_eq!(seen.len(), round + 1, "{}: round {round}: one impact per landing: {seen:?}", rig.name);
            let i = seen[round];
            assert_eq!((i.a, i.b), (ground, b), "{}: {i:?}", rig.name);
            // From the floor up to the ball, at the floor's top under the ball.
            assert!(i.normal[0].abs() < 1e-4 && (i.normal[1] - 1.0).abs() < 1e-4, "{}: normal {:?}", rig.name, i.normal);
            assert!(i.point[0].abs() < 0.01 * rig.s && i.point[1].abs() < 0.01 * rig.s, "{}: point {:?}", rig.name, i.point);

            // Its speed when the tick of the landing began: what a fall from `h` ends at, less
            // what gravity still adds in the tick or two until it touches.
            let v = -before[(i.tick - start) as usize];
            let free_fall = (2.0 * G * h).sqrt();
            let short = 2.0 * G * dt(&app);
            assert!(
                v > free_fall - short && v <= free_fall,
                "{}: it came down at {v} m/s, a fall from {h} m ends at {free_fall}",
                rig.name
            );
            assert_eq!(vy(&app, b), 0.0, "{}: the ball lies still", rig.name);
            let impulse = m * (v + G * dt(&app));
            assert!(
                (i.impulse - impulse).abs() <= 0.01 * m * v,
                "{}: impulse {} N·s, expected {impulse} within 1 % of m·v",
                rig.name,
                i.impulse
            );
            let (lo, hi) = (m * (v + G * step) / step, m * (v + G * dt(&app)) / step);
            assert!(i.force >= 0.99 * lo && i.force <= 1.01 * hi, "{}: force {} N, expected {lo}..={hi}", rig.name, i.force);
            assert!(i.force > threshold, "{}: force {} N is above the threshold {threshold}", rig.name, i.force);
            // The step that stopped it is part of the tick's impulse.
            assert!(
                i.force * step <= i.impulse * 1.0001,
                "{}: force {} N over {step} s is more than the impulse {}",
                rig.name,
                i.force,
                i.impulse
            );
            landings.push(i);

            // At rest the floor carries the weight, far under the threshold: nothing more.
            let asleep = {
                let st = app.world.resource::<PhysicsState>();
                st.world.bodies[st.body_handle(b).expect("body")].is_sleeping()
            };
            assert!(asleep, "{}: the ball fell asleep on the floor", rig.name);
            assert!((pos(&app, b)[1] - r).abs() < 0.01 * rig.s, "{}: it lies on the floor: {:?}", rig.name, pos(&app, b));
            // Lift it and let go again.
            call(
                &mut app,
                "entity.set",
                json!({"entity": b, "components": {"core.Transform2D": {"pos": [0.0, r + h]}, "physics.Velocity": {}}}),
            );
        }
        // The same fall gives the same hit.
        assert!((landings[1].force - landings[0].force).abs() <= 0.01 * landings[0].force, "{}: {landings:?}", rig.name);
        assert!((landings[1].impulse - landings[0].impulse).abs() <= 0.01 * landings[0].impulse, "{}: {landings:?}", rig.name);
    }
}

/// With substeps the force of the same landing reads higher: the same impulse over a shorter
/// step. A threshold in newtons therefore goes with the project's `physics.Settings.substeps`.
#[test]
fn the_force_of_a_hit_grows_with_the_number_of_substeps() {
    let mut forces = Vec::new();
    for substeps in [1u32, 4] {
        let rig = Rig { name: "substeps", settings: json!({"substeps": substeps}), s: 1.0, substeps: substeps as f32 };
        let mut app = world(&rig);
        let (_, m, _) = ball_numbers(&rig);
        floor(&mut app, &rig, json!({}));
        ball(&mut app, &rig, "ball", 0.0, asks(Some(5.0 * m * G), false));
        run(&mut app, 120);
        let seen = impacts(&app);
        assert_eq!(seen.len(), 1, "{substeps} substeps: {seen:?}");
        forces.push(seen[0].force);
    }
    let ratio = forces[1] / forces[0];
    assert!((ratio - 4.0).abs() < 0.2, "4 substeps read {} N, one reads {} N: ratio {ratio}, expected about 4", forces[1], forces[0]);
}

/// A ball that bounces is reported at every landing that is hard enough, and at no other. A
/// bounce turns the ball round within one physics step, so its impulse covers the way down and
/// the way up, m·(v_in + v_out) plus the weight over the tick, and its force is that impulse
/// over the length of one step.
#[test]
fn every_bounce_above_the_threshold_is_an_impact() {
    for rig in rigs() {
        let mut app = world(&rig);
        let (_, m, _) = ball_numbers(&rig);
        // Above the weight even when all of a tick's weight comes in one step.
        let threshold = 10.0 * m * G;
        floor(&mut app, &rig, json!({"restitution": 0.6}));
        let b = ball(&mut app, &rig, "ball", 0.0, merged(asks(Some(threshold), false), json!({"restitution": 0.6})));
        let step = dt(&app) / rig.substeps;
        let before = run_watching(&mut app, b, 300);
        let seen = impacts(&app);
        // Every tick in which the ball turned upwards, and the impulse that took.
        let mut turns = Vec::new();
        for t in 0..before.len() - 1 {
            if before[t] < 0.0 && before[t + 1] > 0.0 {
                turns.push((t as u64, m * (before[t + 1] - before[t] + G * dt(&app))));
            }
        }
        let hard = turns.iter().filter(|(_, impulse)| impulse / step > 1.01 * threshold).count();
        assert!(hard >= 3, "{}: at least three hard bounces: {turns:?}", rig.name);
        for (t, impulse) in &turns {
            let reported = seen.iter().find(|i| i.tick == *t);
            let force = impulse / step;
            if force > 1.01 * threshold {
                let i = reported.unwrap_or_else(|| panic!("{}: the bounce of tick {t} ({force} N) was not reported: {seen:?}", rig.name));
                assert!((i.impulse - impulse).abs() <= 0.01 * impulse, "{}: impulse {} N·s, expected {impulse}", rig.name, i.impulse);
                assert!((i.force - force).abs() <= 0.01 * force, "{}: force {} N, expected {force}", rig.name, i.force);
            } else if force < 0.99 * threshold {
                assert!(
                    reported.is_none(),
                    "{}: the bounce of tick {t} ({force} N) is under the threshold {threshold}: {reported:?}",
                    rig.name
                );
            }
        }
        for i in &seen {
            assert!(turns.iter().any(|(t, _)| *t == i.tick), "{}: no bounce in tick {}: {turns:?}", rig.name, i.tick);
            assert!(i.force > threshold, "{}: {i:?}", rig.name);
        }
    }
}

// ------------------------------------------------------------------------------------ thresholds

/// The pair's threshold is the lower one of its two colliders; a collider without one takes
/// the other's, and a pair without any reports nothing. The landing is the same in every case.
#[test]
fn the_pair_threshold_is_the_lower_of_the_two() {
    for rig in rigs() {
        let hit = |ball_at: Option<f32>, floor_at: Option<f32>| {
            let mut app = world(&rig);
            floor(&mut app, &rig, asks(floor_at, false));
            ball(&mut app, &rig, "ball", 0.0, asks(ball_at, false));
            run(&mut app, 120);
            impacts(&app)
        };
        let (_, m, _) = ball_numbers(&rig);
        let reference = hit(Some(5.0 * m * G), None);
        assert_eq!(reference.len(), 1, "{}: {reference:?}", rig.name);
        let force = reference[0].force;
        let (lo, hi) = (0.7 * force, 1.5 * force);
        assert!(lo > 5.0 * m * G, "{}: both thresholds are above the weight", rig.name);
        for (ball_at, floor_at, fires) in [
            (Some(lo), Some(hi), true),
            (Some(hi), Some(lo), true),
            (Some(lo), Some(lo), true),
            (Some(hi), Some(hi), false),
            (None, Some(lo), true),
            (Some(lo), None, true),
            (None, Some(hi), false),
            (Some(hi), None, false),
            (None, None, false),
        ] {
            let seen = hit(ball_at, floor_at);
            assert_eq!(seen.len(), fires as usize, "{}: ball {ball_at:?}, floor {floor_at:?}, landing force {force}: {seen:?}", rig.name);
            if fires {
                assert_eq!(seen[0], reference[0], "{}: the threshold does not change the landing", rig.name);
            }
        }
    }
}

/// A threshold edited on a live collider applies in place: the collider is not rebuilt (same
/// handle), a resting ball whose weight is now above it reports once, and taking the threshold
/// away stops the reports.
#[test]
fn a_threshold_edit_applies_in_place() {
    for rig in rigs() {
        let mut app = world(&rig);
        let (r, m, _) = ball_numbers(&rig);
        floor(&mut app, &rig, json!({}));
        let b = ball(&mut app, &rig, "ball", 0.0, json!({}));
        call(&mut app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/can_sleep", "value": false}));
        run(&mut app, 200);
        assert_eq!(impacts(&app), vec![], "{}: no threshold, no impact", rig.name);
        let handle = app.world.resource::<PhysicsState>().collider_handle(b);

        // Half the weight: the resting force is above it from the next step on.
        call(
            &mut app,
            "entity.patch",
            json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 0.5 * m * G}),
        );
        run(&mut app, 30);
        assert_eq!(app.world.resource::<PhysicsState>().collider_handle(b), handle, "{}: edited in place", rig.name);
        let seen = impacts(&app);
        assert_eq!(seen.len(), 1, "{}: the weight rose above the new threshold once: {seen:?}", rig.name);
        assert!(
            (seen[0].force - m * G).abs() <= 0.01 * m * G,
            "{}: the resting force {} N is the weight {}",
            rig.name,
            seen[0].force,
            m * G
        );

        // Twice the weight, then none: nothing more, also after a new landing without one.
        call(
            &mut app,
            "entity.patch",
            json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 2.0 * m * G}),
        );
        run(&mut app, 30);
        call(
            &mut app,
            "entity.patch",
            json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_threshold", "value": null}),
        );
        call(
            &mut app,
            "entity.set",
            json!({"entity": b, "components": {"core.Transform2D": {"pos": [0.0, r + rig.s]}, "physics.Velocity": {}}}),
        );
        run(&mut app, 120);
        assert_eq!(app.world.resource::<PhysicsState>().collider_handle(b), handle, "{}: edited in place", rig.name);
        assert_eq!(impacts(&app).len(), 1, "{}: {:?}", rig.name, impacts(&app));
        // With it back, the next landing is reported.
        call(
            &mut app,
            "entity.patch",
            json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_threshold", "value": 5.0 * m * G}),
        );
        call(
            &mut app,
            "entity.set",
            json!({"entity": b, "components": {"core.Transform2D": {"pos": [0.0, r + rig.s]}, "physics.Velocity": {}}}),
        );
        run(&mut app, 120);
        assert_eq!(impacts(&app).len(), 2, "{}: {:?}", rig.name, impacts(&app));
    }
}

// ------------------------------------------------------------------------------------ neutral

/// A busy scene: a floor, balls, boxes, a capsule, a polygon, a compound and a stack, some
/// bouncy. `with`: every collider gets a threshold and asks for the signal.
fn busy_scene(app: &mut App, rig: &Rig, with: bool) -> Vec<Entity> {
    let s = rig.s;
    let weight = |area: f32| 400.0 * area * s * s * G;
    let extra = |area: f32, k: f32| if with { asks(Some(k * weight(area)), true) } else { json!({}) };
    let mut ents = vec![floor(app, rig, extra(1.0, 0.5))];
    let mut body = |name: &str, pos: [f32; 2], rot: f32, shape: Value, area: f32, k: f32, more: Value| {
        let col = merged(merged(json!({"shape": shape, "density": 400.0}), extra(area, k)), more);
        ents.push(spawn(
            app,
            name,
            json!({"core.Transform2D": {"pos": [pos[0] * s, pos[1] * s], "rot": rot}, "physics.RigidBody": {}, "physics.Velocity": {},
                   "physics.Collider": col}),
        ));
    };
    let h = 0.5 * s;
    body("ball", [-3.0, 3.0], 0.0, json!({"circle": {"radius": 0.4 * s}}), 0.5, 3.0, json!({"restitution": 0.7}));
    body("quiet", [-1.5, 2.0], 0.3, json!({"cuboid": {"half_extents": [h, 0.6 * h]}}), 0.6, 0.5, json!({"signals": false}));
    body("capsule", [0.0, 4.0], 1.2, json!({"capsule": {"half_height": 0.4 * s, "radius": 0.2 * s}}), 0.45, 2.0, json!({}));
    body("wedge", [1.5, 2.5], -0.4, json!({"polygon": {"points": [[-h, -h], [h, -h], [-h, h]]}}), 0.5, 4.0, json!({"friction": 0.2}));
    let part = |x0: f32, y0: f32, x1: f32, y1: f32| json!([[x0 * s, y0 * s], [x1 * s, y0 * s], [x1 * s, y1 * s], [x0 * s, y1 * s]]);
    body(
        "angle",
        [3.0, 3.5],
        0.8,
        json!({"convex_parts": {"parts": [part(-0.6, -0.6, 0.6, -0.3), part(-0.6, -0.3, -0.3, 0.6)]}}),
        0.63,
        1.5,
        json!({}),
    );
    for i in 0..3 {
        body(&format!("stack_{i}"), [5.0, 0.5 + i as f32 * 1.1], 0.0, json!({"cuboid": {"half_extents": [h, h]}}), 1.0, 0.8, json!({}));
    }
    body("bullet", [5.1, 9.0], 0.0, json!({"circle": {"radius": 0.3 * s}}), 0.28, 10.0, json!({"restitution": 0.4}));
    ents
}

/// Colliders without the two fields report nothing, and the fields change nothing in the
/// simulation: the same scene with a threshold and the signal on every collider moves bit
/// for bit the same, tick by tick, and sends the same contact signals.
#[test]
fn impacts_do_not_change_the_simulation() {
    for rig in rigs() {
        let (mut plain, mut with) = (world(&rig), world(&rig));
        let ents = busy_scene(&mut plain, &rig, false);
        assert_eq!(busy_scene(&mut with, &rig, true), ents);
        for tick in 1..=400 {
            run(&mut plain, 1);
            run(&mut with, 1);
            for e in &ents {
                let bits = |app: &App| {
                    let (t, v) = (tf(app, *e), app.world.get::<Velocity>(*e).map(|v| *v).unwrap_or_default());
                    [t.pos[0], t.pos[1], t.rot, v.linvel[0], v.linvel[1], v.angvel].map(f32::to_bits)
                };
                assert_eq!(bits(&plain), bits(&with), "{}: entity {e} differs in tick {tick}", rig.name);
            }
        }
        assert_eq!(impacts(&plain), vec![], "{}: no thresholds, no impacts", rig.name);
        assert_eq!(impact_signals(&plain), vec![], "{}", rig.name);
        let (a, b) = (signals(&plain), signals(&with));
        assert!(!a.by_entity.keys().any(|k| k.ends_with(" impact")), "{}: {:?}", rig.name, a.by_entity);
        let contacts = |log: &SignalLog| {
            log.by_entity.iter().filter(|(k, _)| !k.ends_with(" impact")).map(|(k, n)| (k.clone(), *n)).collect::<Vec<_>>()
        };
        assert_eq!(contacts(&a), contacts(&b), "{}: the contact signals are the same", rig.name);
        assert!(a.count > 10, "{}: the scene has contacts: {}", rig.name, a.count);

        // What the scene with thresholds reported is well formed.
        let seen = impacts(&with);
        assert!(seen.len() >= 8, "{}: only {} impacts", rig.name, seen.len());
        for i in &seen {
            assert!(i.a < i.b, "{}: {i:?}", rig.name);
            let len = (i.normal[0] * i.normal[0] + i.normal[1] * i.normal[1]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "{}: {i:?}", rig.name);
            let numbers =
                i.point.iter().all(|x| x.is_finite()) && i.force > 0.0 && i.force.is_finite() && i.impulse > 0.0 && i.impulse.is_finite();
            assert!(numbers, "{}: {i:?}", rig.name);
        }
        for w in seen.windows(2) {
            assert!(
                (w[0].tick, w[0].a, w[0].b) < (w[1].tick, w[1].a, w[1].b),
                "{}: by tick, then by entity pair, a pair once a tick: {w:?}",
                rig.name
            );
        }
        // Every collider asked for the signal: two signals per impact, first to `a`.
        let expected: Vec<(u64, Entity, Entity)> = seen.iter().flat_map(|i| [(i.tick, i.a, i.b), (i.tick, i.b, i.a)]).collect();
        assert_eq!(impact_signals(&with), expected, "{}", rig.name);
    }
}

/// A collider with a threshold and `signals: false` still gets no contact signals (rapier
/// reports the contacts of such a collider to physics either way), and its impacts are found
/// again after a contact that ended while the force was above the threshold: here the ball
/// rests with its weight above the threshold, is lifted off inside a frame it never leaves
/// (the pair of colliders stays) and lands again.
#[test]
fn quiet_colliders_report_impacts_and_get_no_contact_signals() {
    for rig in rigs() {
        for quiet in [true, false] {
            let mut app = world(&rig);
            let s = rig.s;
            let (r, m, _) = ball_numbers(&rig);
            let wall = |x0: f32, y0: f32, x1: f32, y1: f32| json!([[x0 * s, y0 * s], [x1 * s, y0 * s], [x1 * s, y1 * s], [x0 * s, y1 * s]]);
            let parts =
                json!([wall(-2.2, -0.2, 2.2, 0.0), wall(-2.2, 4.0, 2.2, 4.2), wall(-2.2, 0.0, -2.0, 4.0), wall(2.0, 0.0, 2.2, 4.0)]);
            let frame =
                spawn(&mut app, "frame", json!({"physics.Collider": {"shape": {"convex_parts": {"parts": parts}}, "signals": !quiet}}));
            let b = ball(&mut app, &rig, "ball", 0.0, merged(asks(Some(0.5 * m * G), true), json!({"signals": !quiet})));
            for landing in 1..=3 {
                run(&mut app, 200);
                let seen = impacts(&app);
                assert_eq!(seen.len(), landing, "{}: quiet {quiet}: landing {landing}: {seen:?}", rig.name);
                assert_eq!(impact_signals(&app).len(), landing, "{}: quiet {quiet}", rig.name);
                call(
                    &mut app,
                    "entity.set",
                    json!({"entity": b, "components": {"core.Transform2D": {"pos": [0.0, r + s]}, "physics.Velocity": {}}}),
                );
            }
            let log = signals(&app);
            let contact_signals = log.count(b, "contact_begin")
                + log.count(b, "contact_end")
                + log.count(frame, "contact_begin")
                + log.count(frame, "contact_end");
            if quiet {
                assert_eq!(contact_signals, 0, "{}: signals: false sends no contact signals: {:?}", rig.name, log.by_entity);
            } else {
                assert!(log.count(b, "contact_begin") >= 3 && log.count(frame, "contact_begin") >= 3, "{}: {:?}", rig.name, log.by_entity);
            }
        }
    }
}

// ------------------------------------------------------------------------------------ signals

/// The `impact` signal goes to the entities whose collider asked for it and to no other; the
/// event is published either way. The signal carries the event's numbers, with the normal
/// pointing from the receiver to the other entity.
#[test]
fn the_signal_reaches_only_colliders_that_asked() {
    for rig in rigs() {
        let (_, m, _) = ball_numbers(&rig);
        for (ball_asks, floor_asks) in [(true, false), (false, true), (true, true), (false, false)] {
            let mut app = world(&rig);
            let ground = floor(&mut app, &rig, asks(None, floor_asks));
            let b = ball(&mut app, &rig, "ball", 0.0, asks(Some(5.0 * m * G), ball_asks));
            run(&mut app, 120);
            let seen = impacts(&app);
            assert_eq!(seen.len(), 1, "{}: the event does not depend on who asks: {seen:?}", rig.name);
            let i = seen[0];
            let log = signals(&app);
            for (me, other, asked, normal) in [(b, ground, ball_asks, [-i.normal[0], -i.normal[1]]), (ground, b, floor_asks, i.normal)] {
                assert_eq!(
                    log.count(me, "impact"),
                    asked as u64,
                    "{}: ball asks {ball_asks}, floor asks {floor_asks}: {:?}",
                    rig.name,
                    log.by_entity
                );
                if asked {
                    let data = log.last(me, "impact").expect("data");
                    let expected = json!({"other": other, "point": i.point, "normal": normal, "force": i.force, "impulse": i.impulse});
                    assert_eq!(data, expected, "{}: signal to {me}", rig.name);
                }
            }
            // To the ball the floor is below.
            if ball_asks {
                let n = log.last(b, "impact").expect("data")["normal"].clone();
                assert!((n[1].as_f64().expect("number") + 1.0).abs() < 1e-4, "{}: {n}", rig.name);
            }
        }
        // Asking without a threshold on either side gives nothing.
        let mut app = world(&rig);
        floor(&mut app, &rig, asks(None, true));
        ball(&mut app, &rig, "ball", 0.0, asks(None, true));
        run(&mut app, 120);
        assert_eq!((impacts(&app), impact_signals(&app)), (vec![], vec![]), "{}", rig.name);
    }
}

/// Nothing waits between ticks: the queue of `Impact` events is empty after every tick, also
/// the one of the landing, and calls between ticks queue nothing.
#[test]
fn impacts_are_tick_local() {
    let rig = defaults();
    let mut app = world(&rig);
    let (_, m, _) = ball_numbers(&rig);
    floor(&mut app, &rig, json!({}));
    ball(&mut app, &rig, "ball", 0.0, asks(Some(5.0 * m * G), true));
    for _ in 0..120 {
        run(&mut app, 1);
        assert_eq!(app.events::<Impact>().len(), 0, "tick {}: the queue is cleared at the end of the tick", app.world.tick);
        assert!(!app.events::<Signal>().iter().any(|s| s.name == "impact"), "tick {}", app.world.tick);
    }
    assert_eq!(impacts(&app).len(), 1);
    // Calls between ticks that sync the physics world queue nothing either.
    call(&mut app, "physics.stats", json!({}));
    call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, -20.0]}));
    assert_eq!(app.events::<Impact>().len(), 0);
}

// ------------------------------------------------------------------------------------ order

/// Several impacts in one tick come ordered by their entity pair, each from the lower entity
/// to the higher one. Two balls are older than the floor and two are younger, and the
/// colliders were created in the opposite order of the entities, so neither rapier's order of
/// pairs nor which collider it puts first decides.
#[test]
fn impacts_of_one_tick_are_ordered_by_entity_pair() {
    for rig in rigs() {
        let mut app = world(&rig);
        let s = rig.s;
        let (r, m, h) = ball_numbers(&rig);
        // Entities first, in this order; none has a collider yet.
        let names = ["ball_0", "ball_1", "floor", "ball_3", "ball_4"];
        let ents: Vec<Entity> = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let pos = if *n == "floor" { [0.0, -0.5 * s] } else { [(i as f32 - 2.0) * 2.0 * s, r + h] };
                spawn(&mut app, n, json!({"core.Transform2D": {"pos": pos}}))
            })
            .collect();
        // Colliders last entity first, one tick apart; the balls float until all are there.
        for (i, e) in ents.iter().enumerate().rev() {
            let comps = if names[i] == "floor" {
                json!({"physics.Collider": {"shape": {"cuboid": {"half_extents": [20.0 * s, 0.5 * s]}}, "impact_signal": true}})
            } else {
                json!({"physics.RigidBody": {"gravity_scale": 0.0}, "physics.Velocity": {}, "physics.MassProps": {"mass": m},
                       "physics.Collider": {"shape": {"circle": {"radius": r}}, "impact_threshold": 5.0 * m * G, "impact_signal": true}})
            };
            call(&mut app, "entity.set", json!({"entity": e, "components": comps}));
            run(&mut app, 1);
        }
        {
            let st = app.world.resource::<PhysicsState>();
            let handles: Vec<u32> = ents.iter().map(|e| st.collider_handle(*e).expect("collider").into_raw_parts().0).collect();
            assert!(handles.windows(2).all(|w| w[0] > w[1]), "{}: colliders were made in reverse entity order: {handles:?}", rig.name);
        }
        for (i, e) in ents.iter().enumerate() {
            if names[i] != "floor" {
                call(
                    &mut app,
                    "entity.patch",
                    json!({"entity": e, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 1.0}),
                );
            }
        }
        run(&mut app, 120);
        let seen = impacts(&app);
        let (b0, b1, ground, b3, b4) = (ents[0], ents[1], ents[2], ents[3], ents[4]);
        let pairs: Vec<(Entity, Entity)> = seen.iter().map(|i| (i.a, i.b)).collect();
        assert_eq!(pairs, vec![(b0, ground), (b1, ground), (ground, b3), (ground, b4)], "{}: {seen:?}", rig.name);
        assert!(seen.iter().all(|i| i.tick == seen[0].tick), "{}: all four land in the same tick: {seen:?}", rig.name);
        // From the older balls down to the floor, from the floor up to the younger ones.
        let ny: Vec<f32> = seen.iter().map(|i| i.normal[1]).collect();
        for (n, expected) in ny.iter().zip([-1.0f32, -1.0, 1.0, 1.0]) {
            assert!((n - expected).abs() < 1e-4, "{}: normals {ny:?}", rig.name);
        }
        // Each ball under its own x.
        for (i, e) in [(0usize, b0), (1, b1), (3, b3), (4, b4)] {
            let hit = seen.iter().find(|x| x.a == e || x.b == e).expect("impact");
            assert!((hit.point[0] - (i as f32 - 2.0) * 2.0 * s).abs() < 0.01 * s, "{}: {hit:?}", rig.name);
        }
        // The signals follow the impacts: first to `a`, then to `b`.
        let t = seen[0].tick;
        let expected = vec![
            (t, b0, ground),
            (t, ground, b0),
            (t, b1, ground),
            (t, ground, b1),
            (t, ground, b3),
            (t, b3, ground),
            (t, ground, b4),
            (t, b4, ground),
        ];
        assert_eq!(impact_signals(&app), expected, "{}", rig.name);
    }
}

// ------------------------------------------------------------------------------------ snapshots

/// Save, step == restore, step, across the tick of an impact and from every tick around it
/// (also the ticks in which the force is still above a low threshold): the same state hash,
/// which holds the recorded impacts and signals, and byte-equal snapshots.
#[test]
fn restore_then_step_equals_step_across_an_impact() {
    for rig in rigs() {
        let setup = |app: &mut App| {
            let (_, m, _) = ball_numbers(&rig);
            floor(app, &rig, asks(Some(0.5 * m * G), true));
            ball(app, &rig, "ball", 0.0, merged(asks(Some(5.0 * m * G), true), json!({"restitution": 0.3})));
            ball(app, &rig, "second", 3.0 * rig.s, asks(None, false));
        };
        let mut probe = world(&rig);
        setup(&mut probe);
        run(&mut probe, 120);
        let landing = impacts(&probe).first().expect("an impact").tick;
        assert!(impacts(&probe).len() >= 2, "{}: {:?}", rig.name, impacts(&probe));

        let mut app = world(&rig);
        setup(&mut app);
        run(&mut app, landing - 3);
        for _ in 0..8 {
            let snap = app.snapshot().expect("snapshot");
            let at = app.state_hash();
            let from = app.world.tick;
            run(&mut app, 20);
            let (straight, bytes, log) = (app.state_hash(), app.snapshot().expect("snapshot"), impacts(&app));
            app.restore(&snap).expect("restore");
            assert_eq!(app.state_hash(), at, "{}: restore at tick {from}", rig.name);
            run(&mut app, 20);
            assert_eq!(app.state_hash(), straight, "{}: continuation from tick {from} diverged", rig.name);
            assert_eq!(app.snapshot().expect("snapshot"), bytes, "{}: not byte-exact from tick {from}", rig.name);
            assert_eq!(impacts(&app), log, "{}", rig.name);
            // A fresh app (another process) continues the same way.
            let mut fresh = world(&rig);
            fresh.restore(&snap).expect("restore into a fresh app");
            run(&mut fresh, 20);
            assert_eq!(fresh.state_hash(), straight, "{}: fresh app from tick {from} diverged", rig.name);
            // Next: one tick later.
            app.restore(&snap).expect("restore");
            run(&mut app, 1);
        }
        assert!(app.world.tick > landing, "{}: the saves went across the landing", rig.name);
    }
}

/// The scene of [`impacts_do_not_change_the_simulation`] with thresholds, natively and as wasm:
/// one golden hash for both (state, rapier world, recorded impacts and signals).
#[test]
fn golden_impact_hash_matches_across_platforms() {
    let rig = workshop();
    let mut app = world(&rig);
    busy_scene(&mut app, &rig, true);
    run(&mut app, 300);
    let h = app.state_hash_hex();
    eprintln!("golden impact hash = {h} ({} impacts)", impacts(&app).len());
    assert_eq!(h, GOLDEN_IMPACTS, "state hash changed: determinism broken or physics changed (update GOLDEN_IMPACTS only if intended)");
}
const GOLDEN_IMPACTS: &str = "7996a9c857fe29f0";

// ------------------------------------------------------------------------------------ hostile input

/// Bad thresholds are refused when the component is written, with a structured error that
/// names the field, and the component keeps its value; nothing panics, also when a value gets
/// past the API from Rust.
#[test]
fn hostile_thresholds_are_refused() {
    let rig = defaults();
    let mut app = world(&rig);
    floor(&mut app, &rig, json!({}));
    let b = ball(&mut app, &rig, "ball", 0.0, asks(Some(100.0), true));
    let good = app.world.get_json(b, "physics.Collider").expect("collider");
    let shape = json!({"circle": {"radius": 0.25}});
    // 1e39 is infinite as an f32; a NaN cannot be written in JSON (see below).
    for bad in [
        json!(-1.0),
        json!(0.0),
        json!(-0.0),
        json!(1e38),
        json!(3.0e18),
        json!(1e39),
        json!(-1e39),
        json!("high"),
        json!([1.0]),
        json!(true),
    ] {
        let what = format!("impact_threshold {bad}");
        let e = app
            .call("entity.set", json!({"entity": b, "components": {"physics.Collider": {"shape": shape, "impact_threshold": bad}}}))
            .expect_err(&what);
        assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
        assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: no hint: {e}");
        if bad.is_number() {
            assert!(e.to_string().contains("impact_threshold must be a force in newtons"), "{what}: the error says what is allowed: {e}");
        }
        let e = app
            .call("entity.patch", json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_threshold", "value": bad}))
            .expect_err(&what);
        assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
        let e = app
            .call("entity.spawn", json!({"components": {"physics.Collider": {"shape": shape, "impact_threshold": bad}}}))
            .expect_err(&what);
        assert_eq!(e.code, codes::INVALID_PARAMS, "{what}: {e}");
        assert!(app.world.patch_json(b, "physics.Collider", "/impact_threshold", bad.clone()).is_err(), "{what}: World::patch_json");
        assert!(
            app.world.set_json(b, "physics.Collider", json!({"shape": shape, "impact_threshold": bad})).is_err(),
            "{what}: World::set_json"
        );
        assert_eq!(app.world.get_json(b, "physics.Collider").expect("collider"), good, "{what}: the component is unchanged");
    }
    for bad in [json!(1), json!("yes"), json!(null), json!(1.0)] {
        let e = app
            .call("entity.patch", json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_signal", "value": bad}))
            .expect_err("impact_signal must be a boolean");
        assert_eq!(e.code, codes::INVALID_PARAMS, "impact_signal {bad}: {e}");
    }
    // The largest threshold is fine, and so is none (null, which is also what a NaN becomes in JSON).
    for ok in [json!(1e18), json!(1e-30), json!(null), json!(f32::NAN)] {
        call(&mut app, "entity.patch", json!({"entity": b, "component": "physics.Collider", "pointer": "/impact_threshold", "value": ok}));
    }
    assert_eq!(app.world.get::<Collider>(b).expect("collider").impact_threshold, None, "a NaN in JSON is null: no threshold");

    // A NaN in a binary snapshot or a save is refused like any other bad value.
    for bad in [f32::NAN, f32::INFINITY, -5.0, 0.0, 1e38] {
        let c = Collider { impact_threshold: Some(bad), ..Collider::new(Shape::Circle { radius: 0.25 }) };
        let bytes = postcard::to_allocvec(&c).expect("encode");
        let back = postcard::from_bytes::<Collider>(&bytes);
        assert!(back.is_err(), "a collider with impact_threshold {bad} decoded: {back:?}");
    }
    // Written from Rust past every check: physics treats it as no threshold and keeps running.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0, 0.0, 1e38] {
        let c = Collider { impact_threshold: Some(bad), impact_signal: true, ..Collider::new(Shape::Circle { radius: 0.25 }) };
        app.world.insert(b, c);
        app.world.insert(b, Transform2D { pos: [0.0, 1.25], rot: 0.0 });
        let before = impacts(&app).len();
        run(&mut app, 90);
        assert_eq!(impacts(&app).len(), before, "impact_threshold {bad} from Rust reports nothing");
        assert!(pos(&app, b)[1].is_finite() && (pos(&app, b)[1] - 0.25).abs() < 0.01, "the ball landed: {:?}", pos(&app, b));
    }
}
