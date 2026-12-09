//! World boxes: `physics.body` → `collider.aabb` and `gv_physics::collider_box`, the box of a
//! collider that is not in the physics world yet (docs/systems/physics.md, "World boxes").
//!
//! Both are tight for every shape kind at every rotation: the box of a compound is the union
//! of its parts' boxes and the box of a polyline holds its corners, not the turned local box
//! parry gives for them. Runs natively and as wasm (`cargo wtest -p gv_physics`).
mod common;
use common::*;
use gv_assets::{Assets, Collider2D};
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_physics::{Collider, NoBox, collider_box};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<[f32; 2]> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
}

/// A shape, and the points and the padding around them that bound it in its own frame.
struct Case {
    name: &'static str,
    shape: Value,
    points: Vec<[f32; 2]>,
    pad: f32,
}

/// One case per shape kind (an asset twice: as cooked and with its holes filled).
fn cases(app: &mut App) -> Vec<Case> {
    let angle = vec![rect(-0.8, -0.8, 0.8, -0.5), rect(-0.8, -0.5, -0.5, 0.8)];
    let two = vec![vec![[-1.0, -0.2], [-0.1, -0.2], [-0.4, 0.5]], vec![[0.2, 0.0], [1.2, 0.3], [0.3, 0.9]]];
    // A square plate with a square hole: four cooked pieces around the hole, the outer loop
    // counter-clockwise and the hole clockwise.
    let plate = Collider2D {
        convex_parts: vec![rect(-0.6, -0.6, 0.6, -0.2), rect(-0.6, 0.2, 0.6, 0.6), rect(-0.6, -0.2, -0.2, 0.2), rect(0.2, -0.2, 0.6, 0.2)],
        outlines: vec![rect(-0.6, -0.6, 0.6, 0.6), vec![[-0.2, -0.2], [-0.2, 0.2], [0.2, 0.2], [0.2, -0.2]]],
        ..Default::default()
    };
    {
        let mut assets = app.world.runtime_mut::<Assets>().expect("assets");
        assets.insert_collider("test:/two.gvcol", Collider2D { convex_parts: two.clone(), ..Default::default() }).expect("insert");
        assets.insert_collider("test:/plate.gvcol", plate).expect("insert");
    }
    let polygon = vec![[-0.5, -0.2], [0.7, -0.3], [0.9, 0.4], [-0.1, 0.6], [0.2, 0.1]];
    let chain = vec![[-1.0, 0.0], [-0.3, 0.4], [0.2, -0.1], [1.1, 0.3]];
    vec![
        Case { name: "circle", shape: json!({"circle": {"radius": 0.4}}), points: vec![[0.0, 0.0]], pad: 0.4 },
        Case { name: "cuboid", shape: json!({"cuboid": {"half_extents": [0.8, 0.2]}}), points: rect(-0.8, -0.2, 0.8, 0.2), pad: 0.0 },
        Case {
            name: "capsule",
            shape: json!({"capsule": {"half_height": 0.6, "radius": 0.15}}),
            points: vec![[0.0, -0.6], [0.0, 0.6]],
            pad: 0.15,
        },
        Case { name: "polygon", shape: json!({"polygon": {"points": polygon}}), points: polygon.clone(), pad: 0.0 },
        Case { name: "convex_parts", shape: json!({"convex_parts": {"parts": angle}}), points: angle.concat(), pad: 0.0 },
        Case {
            name: "segment",
            shape: json!({"segment": {"a": [-1.0, -0.2], "b": [0.7, 0.5]}}),
            points: vec![[-1.0, -0.2], [0.7, 0.5]],
            pad: 0.0,
        },
        Case { name: "polyline", shape: json!({"polyline": {"points": chain}}), points: chain.clone(), pad: 0.0 },
        Case { name: "asset", shape: json!({"asset": {"path": "test:/two.gvcol"}}), points: two.concat(), pad: 0.0 },
        Case {
            name: "solid asset",
            shape: json!({"asset": {"path": "test:/plate.gvcol", "solid": true}}),
            points: rect(-0.6, -0.6, 0.6, 0.6),
            pad: 0.0,
        },
    ]
}

/// Body angles: none, small, the diagonals (where a turned box is loosest), a quarter and a
/// half turn, negative, more than a turn.
const ANGLES: [f32; 9] = [0.0, 0.3, FRAC_PI_4, FRAC_PI_2, 3.0 * FRAC_PI_4, PI, -1.1, -2.6, 7.0];

/// Where the collider sits on its entity: at its origin, and moved and turned.
const PLACEMENTS: [([f32; 2], f32); 2] = [([0.0, 0.0], 0.0), ([0.35, -0.2], 0.4)];

/// The bounds of a case's points (and padding) with the collider placed at `offset`, turned by
/// `turn`, on an entity at `at`: worked out in f64 from the definition of the shape.
fn expected_box(case: &Case, offset: [f32; 2], turn: f32, at: &Transform2D) -> [[f64; 2]; 2] {
    let rot = |p: [f64; 2], a: f64| [p[0] * a.cos() - p[1] * a.sin(), p[0] * a.sin() + p[1] * a.cos()];
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in &case.points {
        let local = rot([p[0] as f64, p[1] as f64], turn as f64);
        let on_entity = [local[0] + offset[0] as f64, local[1] + offset[1] as f64];
        let w = rot(on_entity, at.rot as f64);
        let w = [w[0] + at.pos[0] as f64, w[1] + at.pos[1] as f64];
        for k in 0..2 {
            lo[k] = lo[k].min(w[k] - case.pad as f64);
            hi[k] = hi[k].max(w[k] + case.pad as f64);
        }
    }
    [lo, hi]
}

fn collider(case: &Case, offset: [f32; 2], turn: f32) -> (Value, Collider) {
    let v = json!({"shape": case.shape, "offset": offset, "rotation": turn});
    let c = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{}: {e}", case.name));
    (v, c)
}

/// `collider.aabb` of `physics.body`, as f32 (JSON numbers hold an f32 exactly).
fn body_box(app: &mut App, e: Entity) -> [[f32; 2]; 2] {
    let b = call(app, "physics.body", json!({"entity": e}));
    let a = &b["collider"]["aabb"];
    let p = |v: &Value| [v[0].as_f64().expect("number") as f32, v[1].as_f64().expect("number") as f32];
    assert!(a.is_object(), "no collider box: {b}");
    [p(&a["min"]), p(&a["max"])]
}

#[track_caller]
fn assert_tight(what: &str, got: [[f32; 2]; 2], expected: [[f64; 2]; 2]) {
    for (g, e) in got.iter().flatten().zip(expected.iter().flatten()) {
        assert!((*g as f64 - e).abs() <= 2e-5, "{what}: box {got:?}, the shape spans {expected:?}");
    }
}

/// For every shape kind, turned every way: the box of the collider before it exists
/// (`collider_box`) is bit for bit the box `physics.body` reports for the body spawned there,
/// and both are the bounds of the shape itself.
#[test]
fn collider_box_is_the_tight_box_of_the_spawned_body() {
    let mut app = app();
    let cases = cases(&mut app);
    let before = app.state_hash();
    let mut planned = Vec::new();
    for (ci, case) in cases.iter().enumerate() {
        for (ai, angle) in ANGLES.iter().enumerate() {
            for (offset, turn) in PLACEMENTS {
                let at = Transform2D { pos: [10.0 * ci as f32 - 3.25, 10.0 * ai as f32 + 1.5], rot: *angle };
                let (json, col) = collider(case, offset, turn);
                let what = format!("{} at {} rad, collider at {offset:?} turned {turn}", case.name, angle);
                let predicted = collider_box(&app.world, &col, &at).unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_tight(&what, predicted, expected_box(case, offset, turn, &at));
                planned.push((what, json, at, predicted));
            }
        }
    }
    assert_eq!(app.state_hash(), before, "collider_box changes no state");
    assert_eq!(planned.len(), 9 * 9 * 2);
    // Now the bodies (fixed ones: a collider alone), all in one world.
    let spawned: Vec<Entity> =
        planned.iter().map(|(what, col, at, _)| spawn(&mut app, what, json!({"core.Transform2D": at, "physics.Collider": col}))).collect();
    run(&mut app, 2);
    for ((what, _, _, predicted), e) in planned.iter().zip(spawned) {
        let live = body_box(&mut app, e);
        assert_eq!(
            live.map(|p| p.map(f32::to_bits)),
            predicted.map(|p| p.map(f32::to_bits)),
            "{what}: physics.body {live:?}, collider_box {predicted:?}"
        );
    }
}

/// The same for bodies that move: after it turned and drifted for a while, the box of a
/// dynamic body is the tight box of its shape at its `core.Transform2D`, and `collider_box`
/// asked for that pose agrees (to rounding: the body's angle went through the solver).
#[test]
fn the_box_of_a_moving_body_stays_tight() {
    let mut app = app();
    call(&mut app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let cases = cases(&mut app);
    let mut bodies = Vec::new();
    for (ci, case) in cases.iter().enumerate() {
        let (json, col) = collider(case, [0.35, -0.2], 0.4);
        // Zero-thickness shapes have no area: give every body its mass directly.
        let e = spawn(
            &mut app,
            case.name,
            json!({"core.Transform2D": {"pos": [10.0 * ci as f32, 0.0], "rot": 0.2}, "physics.RigidBody": {"can_sleep": false},
                   "physics.MassProps": {"mass": 1.0, "inertia": 1.0},
                   "physics.Velocity": {"linvel": [0.3, -0.2], "angvel": 1.3 + 0.2 * ci as f32}, "physics.Collider": json}),
        );
        bodies.push((e, col));
    }
    for _ in 0..4 {
        run(&mut app, 37);
        for ((e, col), case) in bodies.iter().zip(&cases) {
            let at = tf(&app, *e);
            assert!(at.rot.abs() > 0.5, "{}: it turned: {at:?}", case.name);
            let live = body_box(&mut app, *e);
            assert_tight(case.name, live, expected_box(case, [0.35, -0.2], 0.4, &at));
            let predicted = collider_box(&app.world, col, &at).expect("box");
            for (a, b) in live.iter().flatten().zip(predicted.iter().flatten()) {
                assert!((a - b).abs() <= 2e-5, "{}: physics.body {live:?}, collider_box {predicted:?}", case.name);
            }
        }
    }
}

/// What was wrong before: the box of a compound (and of a polyline) was its local box turned
/// with the body, up to √2 times too wide. An L-shaped compound of 1.6 m × 1.6 m turned by 45°
/// spans 1.6·√2 across its two arms but only its own corners along them.
#[test]
fn the_box_of_a_turned_compound_is_not_its_turned_local_box() {
    let mut app = app();
    let parts = vec![rect(-0.8, -0.8, 0.8, -0.5), rect(-0.8, -0.5, -0.5, 0.8)];
    let quarter = std::f32::consts::FRAC_PI_4;
    let e = spawn(
        &mut app,
        "angle",
        json!({"core.Transform2D": {"pos": [0.0, 0.0], "rot": quarter}, "physics.Collider": {"shape": {"convex_parts": {"parts": parts}}}}),
    );
    run(&mut app, 1);
    let [lo, hi] = body_box(&mut app, e);
    // Turned by 45° a corner (x, y) lands at ((x − y), (x + y)) / √2. The arms reach from the
    // corner (−0.8, −0.8) to (0.8, −0.8) and to (−0.8, 0.8); the far corner (0.8, 0.8) of the
    // local box, which the L does not reach, would be at y = +1.6/√2 = 1.131.
    let r = 0.5f32.sqrt();
    let expected = [[-1.6 * r, -1.6 * r], [1.6 * r, 0.3 * r]];
    for (g, x) in [lo, hi].iter().flatten().zip(expected.iter().flatten()) {
        assert!((g - x).abs() <= 2e-5, "box {:?}, expected {expected:?}", [lo, hi]);
    }
    assert!(hi[1] < 0.5, "the turned local box would reach y = {}: {:?}", 1.6 * r, [lo, hi]);
}

/// `collider_box` says why it has no box: an asset that cannot be loaded, a shape or a pose
/// that cannot be built. It never panics. (An asset that is still loading: tests/loading.rs.)
#[test]
fn collider_box_says_why_it_has_no_box() {
    let app = app();
    let at = Transform2D { pos: [1.0, 2.0], rot: 0.5 };
    let col = |shape: Value| serde_json::from_value::<Collider>(json!({"shape": shape})).expect("collider");

    let asset = col(json!({"asset": {"path": "test:/nowhere.gvcol"}}));
    let missing = collider_box(&app.world, &asset, &at).expect_err("no such package");
    assert!(matches!(&missing, NoBox::Invalid(m) if m.contains("test:/nowhere.gvcol")), "{missing:?}");
    assert!(missing.to_string().contains("test:/nowhere.gvcol"));
    let tri = Collider2D { convex_parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]], ..Default::default() };
    app.world.runtime_mut::<Assets>().expect("assets").insert_collider("test:/tri.gvcol", tri).expect("insert");
    let inserted = col(json!({"asset": {"path": "test:/tri.gvcol"}}));
    let [lo, hi] = collider_box(&app.world, &inserted, &Transform2D::default()).expect("inserted");
    assert_eq!([lo, hi], [[0.0, 0.0], [1.0, 1.0]]);

    let bad_path = collider_box(&app.world, &col(json!({"asset": {"path": "no scheme"}})), &at).expect_err("bad path");
    assert!(matches!(bad_path, NoBox::Invalid(_)), "{bad_path:?}");
    let point = collider_box(&app.world, &col(json!({"segment": {"a": [1.0, 1.0], "b": [1.0, 1.0]}})), &at).expect_err("no segment");
    assert!(matches!(&point, NoBox::Invalid(m) if m.contains("segment")), "{point:?}");
    let short = collider_box(&app.world, &col(json!({"polyline": {"points": [[0.0, 0.0]]}})), &at).expect_err("one point");
    assert!(matches!(short, NoBox::Invalid(_)), "{short:?}");

    let ball = col(json!({"circle": {"radius": 0.5}}));
    for pose in [
        Transform2D { pos: [f32::NAN, 0.0], rot: 0.0 },
        Transform2D { pos: [0.0, f32::INFINITY], rot: 0.0 },
        Transform2D { pos: [0.0, 0.0], rot: f32::NAN },
    ] {
        let e = collider_box(&app.world, &ball, &pose).expect_err("pose");
        assert!(matches!(&e, NoBox::Invalid(m) if m.contains("not finite")), "{pose:?}: {e:?}");
    }
    // Values no API call lets through, written from Rust.
    let far = collider_box(&app.world, &ball, &Transform2D { pos: [3.0e38, 0.0], rot: 0.0 });
    assert!(matches!(far, Ok(_) | Err(NoBox::Invalid(_))), "{far:?}");
    for hostile in [
        Collider { offset: [f32::NAN, 0.0], ..ball.clone() },
        Collider { rotation: f32::INFINITY, ..ball.clone() },
        Collider { shape: gv_physics::Shape::Circle { radius: f32::NAN }, ..ball.clone() },
        Collider { shape: gv_physics::Shape::Polygon { points: vec![[0.0, 0.0]; 3] }, ..ball.clone() },
        Collider { shape: gv_physics::Shape::ConvexParts { parts: vec![] }, ..ball.clone() },
    ] {
        let e = collider_box(&app.world, &hostile, &at).expect_err("hostile collider");
        assert!(matches!(e, NoBox::Invalid(_)), "{hostile:?}: {e:?}");
    }
    // A box of a huge but valid shape is finite or refused, never a NaN.
    let huge = Collider { shape: gv_physics::Shape::Circle { radius: 3.0e38 }, ..ball };
    match collider_box(&app.world, &huge, &at) {
        Ok(b) => assert!(b.iter().flatten().all(|x| x.is_finite()), "{b:?}"),
        Err(e) => assert!(matches!(e, NoBox::Invalid(_)), "{e:?}"),
    }
}

/// A size under zero never gives a box. JSON refuses such a collider; a `Collider` value made
/// in Rust has passed no validator, and parry would build its shape (a ball of radius -0.5
/// has a box whose min is over its max, which every "is there room" test passes). It is
/// refused with the field's name, by `collider_box` and by the sync (collider status `error`).
#[test]
fn a_shape_with_a_negative_size_has_no_box_and_no_collider() {
    use gv_physics::Shape;
    let mut app = app();
    for shape in [
        json!({"circle": {"radius": -0.5}}),
        json!({"cuboid": {"half_extents": [-0.5, 1.0]}}),
        json!({"capsule": {"half_height": 0.5, "radius": -0.5}}),
    ] {
        let e = app.call("entity.spawn", json!({"components": {"physics.Collider": {"shape": shape}}})).expect_err("a negative size");
        assert_eq!(e.code, gv_core::codes::INVALID_PARAMS, "{e}");
    }
    let at = Transform2D { pos: [1.0, 2.0], rot: 0.0 };
    for (shape, field) in [
        (Shape::Circle { radius: -0.5 }, "radius"),
        (Shape::Circle { radius: 0.0 }, "radius"),
        (Shape::Cuboid { half_extents: [-0.5, 1.0] }, "half_extents[0]"),
        (Shape::Cuboid { half_extents: [0.5, -1.0] }, "half_extents[1]"),
        (Shape::Cuboid { half_extents: [0.5, f32::INFINITY] }, "half_extents[1]"),
        (Shape::Capsule { half_height: 0.5, radius: -0.5 }, "radius"),
        (Shape::Capsule { half_height: -0.5, radius: 0.5 }, "half_height"),
    ] {
        let collider = Collider::new(shape.clone());
        let e = collider_box(&app.world, &collider, &at).expect_err("no box");
        assert!(matches!(&e, NoBox::Invalid(m) if m.contains(field) && m.contains("must be")), "{shape:?}: {e:?}");
        // The same value as a component, written from Rust: no collider is built from it.
        let body = spawn(&mut app, "bad", json!({"core.Transform2D": {"pos": [1.0, 2.0]}, "physics.RigidBody": {}}));
        app.world.insert(body, collider);
        run(&mut app, 1);
        let info = call(&mut app, "physics.body", json!({"entity": body}));
        assert_eq!(info["collider"]["status"], json!("error"), "{shape:?}: {info}");
        assert!(info["collider"]["message"].as_str().is_some_and(|m| m.contains(field)), "{shape:?}: {info}");
        assert!(info["collider"]["aabb"].is_null(), "{shape:?}: {info}");
    }
    // The sizes the validators allow: a capsule without a middle part is a ball.
    let ball = Collider::new(Shape::Capsule { half_height: 0.0, radius: 0.5 });
    assert_eq!(collider_box(&app.world, &ball, &at).expect("a box"), [[0.5, 1.5], [1.5, 2.5]]);
}

/// `physics.query_aabb {exact: false}` ("bounding boxes only") tests the box that
/// `physics.body` reports as `collider.aabb`, the tight one: a query box beside it finds
/// nothing, also where the collider's turned local box (parry's box of a compound or of a
/// polyline) reaches into it. `physics.debug_shapes` picks its region the same way.
#[test]
fn queries_by_box_use_the_box_physics_body_reports() {
    let mut app = app();
    // An L of two bars and an L-shaped chain, turned by 45°: both reach up to y = 0.212 at
    // most, their turned local boxes up to y = 1.131.
    let bars = json!({"convex_parts": {"parts": [rect(-0.8, -0.8, 0.8, -0.5), rect(-0.8, -0.5, -0.5, 0.8)]}});
    let chain = json!({"polyline": {"points": [[-0.8, 0.8], [-0.8, -0.8], [0.8, -0.8]]}});
    for (name, shape, x) in [("convex_parts", bars, 0.0f32), ("polyline", chain, 10.0)] {
        let e =
            spawn(&mut app, name, json!({"core.Transform2D": {"pos": [x, 0.0], "rot": FRAC_PI_4}, "physics.Collider": {"shape": shape}}));
        run(&mut app, 1);
        let [lo, hi] = body_box(&mut app, e);
        assert!(hi[1] < 0.25 && lo[1] < -1.0, "{name}: the reported box is the tight one: {lo:?} {hi:?}");
        // Above the reported box, inside the turned local box.
        let above = json!({"min": [x - 0.2, 0.5], "max": [x + 0.2, 1.0]});
        // Around the reported box's upper right corner, where the shape has a corner too.
        let across = json!({"min": [hi[0] - 0.3, hi[1] - 0.3], "max": [hi[0] + 0.1, hi[1] + 0.5]});
        for exact in [true, false] {
            let with = |q: &Value| {
                let mut q = q.clone();
                q["exact"] = json!(exact);
                q
            };
            let found = call(&mut app, "physics.query_aabb", with(&above));
            assert_eq!(found["count"], 0, "{name}, exact {exact}: nothing is above the reported box: {found}");
            let found = call(&mut app, "physics.query_aabb", with(&across));
            assert_eq!(found["count"], 1, "{name}, exact {exact}: the query box crosses the collider: {found}");
        }
        let shapes = call(&mut app, "physics.debug_shapes", above.clone());
        assert_eq!(shapes["shapes"].as_array().map(Vec::len), Some(0), "{name}: {shapes}");
        let shapes = call(&mut app, "physics.debug_shapes", across.clone());
        assert_eq!(shapes["shapes"].as_array().map(Vec::len), Some(1), "{name}: {shapes}");
    }
}
