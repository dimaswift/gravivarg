//! Depth layers (`physics.DepthLayer`): bodies touch only within a layer, bodies without the
//! component are on every layer, joints connect across layers, and `physics.snap_layer` moves a
//! body between layers unless something blocks it there. Native and `cargo wtest -p gv_physics`.
mod common;
use common::*;
use gv_core::{ApiError, App, Entity, Value, codes, json};

/// Fixed slab on every layer, top surface at y = 0.
fn ground(app: &mut App) -> Entity {
    spawn(
        app,
        "ground",
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [50.0, 0.5]}}}}),
    )
}

/// Fixed shelf (2 wide, 0.2 thick) centred at (x, y) on `layer`.
fn shelf(app: &mut App, name: &str, x: f32, y: f32, layer: i32) -> Entity {
    spawn(
        app,
        name,
        json!({"core.Transform2D": {"pos": [x, y]}, "physics.DepthLayer": {"index": layer},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.1]}}}}),
    )
}

/// Dynamic ball (r = 0.25) on `layer` (None: no component, on every layer).
fn ball(app: &mut App, name: &str, x: f32, y: f32, layer: Option<i32>) -> Entity {
    let mut comps = json!({"core.Transform2D": {"pos": [x, y]}, "physics.RigidBody": {},
        "physics.Collider": {"shape": {"circle": {"radius": 0.25}}}});
    if let Some(l) = layer {
        comps["physics.DepthLayer"] = json!({"index": l});
    }
    spawn(app, name, comps)
}

fn body(app: &mut App, e: Entity) -> Value {
    app.call("physics.body", json!({"entity": e})).unwrap_or_else(|err| panic!("physics.body {e}: {err}"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn hit_ents(r: &Value) -> Vec<Entity> {
    r["hits"].as_array().unwrap_or_else(|| panic!("no hits: {r}")).iter().map(|h| ent(&h["entity"])).collect()
}

fn snap(app: &mut App, params: Value) -> Value {
    app.call("physics.snap_layer", params.clone()).unwrap_or_else(|e| panic!("physics.snap_layer {params}: {e}"))
}

/// The call must fail with `code` and carry a non-empty hint.
fn fails(app: &mut App, method: &str, params: Value, code: i32) -> ApiError {
    let e = app.call(method, params.clone()).expect_err(&format!("{method} {params} should fail"));
    assert_eq!(e.code, code, "{method} {params}: {e}");
    let hint = e.data.get("hint").and_then(Value::as_str).unwrap_or("");
    assert!(!hint.is_empty(), "{method} {params}: error without hint: {e}");
    e
}

// ------------------------------------------------------------------------------------ collisions

#[test]
fn bodies_collide_only_within_their_depth_layer() {
    let mut app = app();
    let g = ground(&mut app);
    let s0 = shelf(&mut app, "shelf0", 0.0, 2.0, 0);
    let same = ball(&mut app, "same", -0.5, 3.0, Some(0));
    let other = ball(&mut app, "other", 0.5, 3.0, Some(1));
    let far = ball(&mut app, "far", 0.0, 4.0, Some(-7));
    run(&mut app, 180);
    assert!((pos(&app, same)[1] - 2.35).abs() < 0.02, "layer 0 ball rests on the layer 0 shelf: {:?}", pos(&app, same));
    assert!((pos(&app, other)[1] - 0.25).abs() < 0.02, "layer 1 ball fell through to the ground: {:?}", pos(&app, other));
    assert!((pos(&app, far)[1] - 0.25).abs() < 0.02, "layer -7 ball fell through both: {:?}", pos(&app, far));
    // `other` and `far` share x-range near the ground but are on different layers: no contact.
    let log = signals(&app);
    assert_eq!(log.count(s0, "contact_begin"), 1, "the shelf only ever touched `same`: {:?}", log.by_entity);
    assert_eq!(log.count(g, "contact_begin"), 2, "{:?}", log.by_entity);
    let r = app.call("physics.contacts", json!({"entity": other})).unwrap();
    let touching: Vec<Entity> = r["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| ent(&c["b"]))
        .chain(r["contacts"].as_array().unwrap().iter().map(|c| ent(&c["a"])))
        .collect();
    assert!(touching.contains(&g) && !touching.contains(&far) && !touching.contains(&s0), "{r}");
}

#[test]
fn two_dynamic_bodies_on_different_layers_pass_through_each_other() {
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let mk = |app: &mut App, name: &str, x: f32, vx: f32, layer: i32| {
        spawn(
            app,
            name,
            json!({"core.Transform2D": {"pos": [x, 0.0]}, "physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {"linvel": [vx, 0.0]},
                   "physics.DepthLayer": {"index": layer}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.3, 0.3]}}}}),
        )
    };
    let a = mk(&mut app, "a", -2.0, 2.0, 0);
    let b = mk(&mut app, "b", 2.0, -2.0, 1);
    let c = mk(&mut app, "c", -2.0, 2.0, 5);
    let d = mk(&mut app, "d", 2.0, -2.0, 5);
    run(&mut app, 120);
    // 2 s at 2 m/s: a and b swapped sides untouched; c and d (same layer) collided head-on.
    assert!((pos(&app, a)[0] - 2.0).abs() < 0.01 && (pos(&app, b)[0] + 2.0).abs() < 0.01, "{:?} {:?}", pos(&app, a), pos(&app, b));
    assert!(
        pos(&app, c)[0] < -0.2 && pos(&app, d)[0] > 0.2,
        "same layer: they hit and stopped or bounced: {:?} {:?}",
        pos(&app, c),
        pos(&app, d)
    );
    let log = signals(&app);
    assert_eq!(log.count(a, "contact_begin"), 0, "{:?}", log.by_entity);
    assert_eq!(log.count(c, "contact_begin"), 1, "{:?}", log.by_entity);
}

#[test]
fn bodies_without_a_layer_touch_every_layer() {
    let mut app = app();
    ground(&mut app);
    shelf(&mut app, "low", 0.0, 1.0, 3);
    shelf(&mut app, "high", 4.0, 2.0, -2);
    let a = ball(&mut app, "a", 0.0, 2.0, None);
    let b = ball(&mut app, "b", 4.0, 3.0, None);
    // An omnipresent dynamic body also carries layered bodies.
    let plank = spawn(
        &mut app,
        "plank",
        json!({"core.Transform2D": {"pos": [8.0, 0.2]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.2]}}}}),
    );
    let rider = ball(&mut app, "rider", 8.0, 1.0, Some(4));
    run(&mut app, 180);
    assert!((pos(&app, a)[1] - 1.35).abs() < 0.02, "{:?}", pos(&app, a));
    assert!((pos(&app, b)[1] - 2.35).abs() < 0.02, "{:?}", pos(&app, b));
    assert!(
        (pos(&app, plank)[1] - 0.2).abs() < 0.02 && (pos(&app, rider)[1] - 0.65).abs() < 0.02,
        "{:?} {:?}",
        pos(&app, plank),
        pos(&app, rider)
    );
    assert_eq!(body(&mut app, a)["depth_layer"], Value::Null);
    assert_eq!(body(&mut app, rider)["depth_layer"], json!(4));
}

#[test]
fn fast_bodies_with_ccd_respect_layers() {
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let wall = |app: &mut App, name: &str, layer: i32| {
        spawn(
            app,
            name,
            json!({"core.Transform2D": {"pos": [5.0, 0.0]}, "physics.DepthLayer": {"index": layer},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.02, 3.0]}}}}),
        )
    };
    wall(&mut app, "wall1", 1);
    let bullet = |app: &mut App, name: &str, y: f32, layer: i32| {
        spawn(
            app,
            name,
            json!({"core.Transform2D": {"pos": [0.0, y]}, "physics.RigidBody": {"ccd": true, "can_sleep": false},
                   "physics.Velocity": {"linvel": [200.0, 0.0]}, "physics.DepthLayer": {"index": layer},
                   "physics.Collider": {"shape": {"circle": {"radius": 0.05}}}}),
        )
    };
    let through = bullet(&mut app, "through", 1.0, 0);
    let stopped = bullet(&mut app, "stopped", -1.0, 1);
    run(&mut app, 30);
    assert!(pos(&app, through)[0] > 90.0, "layer 0 bullet ignores the layer 1 wall: {:?}", pos(&app, through));
    assert!(pos(&app, stopped)[0] < 5.0, "layer 1 bullet is stopped by it (CCD): {:?}", pos(&app, stopped));
}

// ------------------------------------------------------------------------------------ joints

#[test]
fn joints_connect_bodies_across_layers() {
    let mut app = app();
    ground(&mut app);
    // Pin (revolute): a fixed post on layer 0 carries an arm on layer 1.
    let post = spawn(
        &mut app,
        "post",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.DepthLayer": {"index": 0}, "physics.Collider": {"shape": {"circle": {"radius": 0.2}}}}),
    );
    let arm = spawn(
        &mut app,
        "arm",
        json!({"core.Transform2D": {"pos": [1.0, 3.0]}, "physics.RigidBody": {"can_sleep": false}, "physics.DepthLayer": {"index": 1},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.1]}}}}),
    );
    let pin = spawn(
        &mut app,
        "pin",
        json!({"physics.Joint": {"a": post, "b": arm, "kind": {"revolute": {"anchor_a": [0.0, 0.0], "anchor_b": [-1.0, 0.0]}}}}),
    );
    // Weld (fixed): a part on layer 2 hangs on a part on layer 3 that stands on a layer 3 shelf.
    shelf(&mut app, "shelf3", 6.0, 2.0, 3);
    let base = spawn(
        &mut app,
        "base",
        json!({"core.Transform2D": {"pos": [6.0, 2.4]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 3},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.9, 0.3]}}}}),
    );
    let hanger = spawn(
        &mut app,
        "hanger",
        json!({"core.Transform2D": {"pos": [6.0, 2.4]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 2},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.2, 0.2]}}}}),
    );
    let weld = spawn(&mut app, "weld", json!({"physics.Joint": {"a": base, "b": hanger, "kind": {"fixed": {}}}}));
    // Control: the same hanger without a weld falls through the layer 3 shelf.
    let loose = spawn(
        &mut app,
        "loose",
        json!({"core.Transform2D": {"pos": [6.5, 2.4]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 2},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.2, 0.2]}}}}),
    );
    let mut lowest = f32::MAX;
    for _ in 0..240 {
        run(&mut app, 1);
        let tip = pos(&app, arm);
        assert!((dist(tip, [0.0, 3.0]) - 1.0).abs() < 0.01, "the arm stays pinned to the post: {tip:?}");
        lowest = lowest.min(tip[1]);
    }
    assert!(lowest < 2.1, "and it swings under the post: {lowest}");
    assert!(dist(pos(&app, hanger), pos(&app, base)) < 0.01, "welded across layers: {:?} {:?}", pos(&app, hanger), pos(&app, base));
    assert!((pos(&app, base)[1] - 2.4).abs() < 0.02, "{:?}", pos(&app, base));
    assert!((pos(&app, loose)[1] - 0.2).abs() < 0.02, "no weld: fell to the ground: {:?}", pos(&app, loose));
    for j in [pin, weld] {
        let r = app.call("physics.joint", json!({"joint": j})).unwrap();
        assert_eq!(r["active"], json!(true), "{r}");
    }
    // Break the weld: the hanger drops.
    app.call("entity.despawn", json!({"entity": weld})).unwrap();
    run(&mut app, 120);
    assert!((pos(&app, hanger)[1] - 0.2).abs() < 0.02, "{:?}", pos(&app, hanger));
}

// ------------------------------------------------------------------------------------ snapping

#[test]
fn snap_layer_moves_a_body_between_layers() {
    let mut app = app();
    ground(&mut app);
    shelf(&mut app, "shelf1", 0.0, 2.0, 1);
    let b = ball(&mut app, "b", 0.0, 3.0, Some(0));
    run(&mut app, 10);
    // Above the shelf, on layer 0: snap to layer 1 (free there), land on the shelf.
    let y = pos(&app, b)[1];
    assert!(y > 2.5, "still above the shelf: {y}");
    let r = snap(&mut app, json!({"entity": b, "delta": 1}));
    assert_eq!(r, json!({"entity": b, "from": 0, "to": 1, "moved": true, "blocked_by": []}));
    assert_eq!(body(&mut app, b)["depth_layer"], json!(1));
    assert_eq!(app.call("entity.get", json!({"entity": b})).unwrap()["components"]["physics.DepthLayer"], json!({"index": 1}));
    assert_eq!(pos(&app, b)[1], y, "a snap moves the body between layers only");
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 2.35).abs() < 0.02, "rests on the layer 1 shelf: {:?}", pos(&app, b));
    // Snap back by absolute layer: it falls from the shelf to the ground.
    let r = snap(&mut app, json!({"entity": b, "to": 0}));
    assert_eq!(r["moved"], json!(true), "{r}");
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 0.25).abs() < 0.02, "{:?}", pos(&app, b));
    // Already there: nothing to do.
    let r = snap(&mut app, json!({"entity": b, "to": 0}));
    assert_eq!(r, json!({"entity": b, "from": 0, "to": 0, "moved": false, "blocked_by": []}));
    // A body on every layer gets a layer with `to`.
    let g = ball(&mut app, "g", 5.0, 0.25, None);
    run(&mut app, 1);
    let r = snap(&mut app, json!({"entity": g, "to": -3}));
    assert_eq!(r, json!({"entity": g, "from": null, "to": -3, "moved": true, "blocked_by": []}));
}

#[test]
fn snap_layer_is_blocked_by_bodies_on_the_target_layer() {
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let wall = shelf(&mut app, "wall", 0.0, 0.0, 1);
    let crate1 = spawn(
        &mut app,
        "crate1",
        json!({"core.Transform2D": {"pos": [0.5, 0.2]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 1},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.1, 0.1]}}}}),
    );
    let b = ball(&mut app, "b", 0.4, 0.1, Some(0));
    run(&mut app, 2);
    let before = app.state_hash();
    let r = snap(&mut app, json!({"entity": b, "delta": 1}));
    assert_eq!(r["moved"], json!(false), "{r}");
    assert_eq!(ents(&r["blocked_by"]), vec![wall, crate1], "entity order: {r}");
    assert_eq!(body(&mut app, b)["depth_layer"], json!(0));
    assert_eq!(app.state_hash(), before, "a blocked snap changes nothing");
    // dry_run answers the same without moving, also when it would succeed.
    let r = snap(&mut app, json!({"entity": b, "delta": -1, "dry_run": true}));
    assert_eq!(r, json!({"entity": b, "from": 0, "to": -1, "moved": false, "blocked_by": []}));
    assert_eq!(app.state_hash(), before);
    // Touching is not blocking: a ball resting exactly on the wall's top face may snap.
    let t = ball(&mut app, "t", -0.6, 0.35, Some(0));
    run(&mut app, 1);
    let r = snap(&mut app, json!({"entity": t, "to": 1, "dry_run": true}));
    assert_eq!(r["blocked_by"], json!([]), "{r}");
    // ... but a tolerance of 0 with a real overlap blocks, and a large tolerance lets it pass.
    let r = snap(&mut app, json!({"entity": b, "to": 1, "dry_run": true, "tolerance": 10.0}));
    assert_eq!(r["blocked_by"], json!([]), "{r}");
    // force: moved anyway; the solver separates them.
    let r = snap(&mut app, json!({"entity": b, "delta": 1, "force": true}));
    assert_eq!(r["moved"], json!(true), "{r}");
    assert_eq!(ents(&r["blocked_by"]), vec![wall, crate1]);
    run(&mut app, 60);
    let r = snap(&mut app, json!({"entity": b, "to": 1}));
    assert_eq!(r["moved"], json!(false), "already on 1");
    let p = pos(&app, b);
    assert!(p[1] > 0.3 || p[0].abs() > 1.2, "pushed out of the wall: {p:?}");
}

#[test]
fn snap_layer_ignores_what_cannot_collide_with_the_body() {
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    // Overlapping the ball on layer 1: a sensor, a collider of another category, a body on every
    // layer (it already overlaps there), and a body joined to it with contacts disabled.
    spawn(
        &mut app,
        "zone",
        json!({"physics.DepthLayer": {"index": 1}, "physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "sensor": true}}),
    );
    spawn(
        &mut app,
        "other_category",
        json!({"physics.DepthLayer": {"index": 1}, "physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "layer": 2, "mask": 2}}),
    );
    spawn(&mut app, "everywhere", json!({"physics.Collider": {"shape": {"circle": {"radius": 0.1}}, "layer": 4, "mask": 4}}));
    let hub = spawn(
        &mut app,
        "hub",
        json!({"physics.RigidBody": {}, "physics.DepthLayer": {"index": 1}, "physics.Collider": {"shape": {"circle": {"radius": 0.4}}}}),
    );
    let b = ball(&mut app, "b", 0.0, 0.0, Some(0));
    let j = spawn(&mut app, "axle", json!({"physics.Joint": {"a": hub, "b": b, "kind": {"revolute": {}}}}));
    run(&mut app, 1);
    let r = snap(&mut app, json!({"entity": b, "to": 1, "dry_run": true}));
    assert_eq!(r["blocked_by"], json!([]), "{r}");
    // With contacts enabled on the joint the hub blocks.
    app.call("entity.despawn", json!({"entity": j})).unwrap();
    spawn(&mut app, "axle2", json!({"physics.Joint": {"a": hub, "b": b, "contacts_enabled": true, "kind": {"revolute": {}}}}));
    run(&mut app, 1);
    let r = snap(&mut app, json!({"entity": b, "to": 1, "dry_run": true}));
    assert_eq!(ents(&r["blocked_by"]), vec![hub], "{r}");
}

/// `layers::overlap` answers for one pair whatever joins it and whatever its layers: for a
/// caller that knows the joint will not outlive the move (a game's pin lock).
#[test]
fn overlap_tests_one_pair_whatever_joins_it() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let hub = spawn(
        &mut app,
        "hub",
        json!({"physics.RigidBody": {}, "physics.DepthLayer": {"index": 1}, "physics.Collider": {"shape": {"circle": {"radius": 0.4}}}}),
    );
    let b = ball(&mut app, "b", 0.0, 0.0, Some(0));
    spawn(&mut app, "axle", json!({"physics.Joint": {"a": hub, "b": b, "kind": {"revolute": {}}}}));
    let far = ball(&mut app, "far", 5.0, 0.0, Some(1));
    let touching = ball(&mut app, "touching", 0.5, 0.0, Some(0));
    let zone = spawn(&mut app, "zone", json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "sensor": true}}));
    let other =
        spawn(&mut app, "other_category", json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "layer": 2, "mask": 2}}));
    let no_body = spawn(&mut app, "no_body", json!({"core.Transform2D": {"pos": [0.0, 0.0]}}));
    run(&mut app, 1);
    let r = snap(&mut app, json!({"entity": b, "to": 1, "dry_run": true}));
    assert_eq!(r["blocked_by"], json!([]), "the joined hub does not block: {r}");
    let before = app.state_hash_hex();
    let st = app.world.resource::<PhysicsState>();
    let tol = layers::default_tolerance(&st);
    assert!(layers::overlap(&st, b, hub, tol) && layers::overlap(&st, hub, b, tol), "joined, on two layers, inside each other");
    for (e, why) in
        [(far, "apart"), (touching, "just touching"), (zone, "a sensor"), (other, "another category"), (no_body, "no body"), (b, "itself")]
    {
        assert!(!layers::overlap(&st, b, e, tol), "{why}");
    } // The `_at` forms try a pose without moving the body: `far` at the hub's place.
    let (there, here) = (gv_core::Transform2D { pos: [0.1, 0.0], rot: 1.0 }, gv_core::Transform2D { pos: [5.0, 0.0], rot: 0.0 });
    assert!(!layers::overlap(&st, far, hub, tol) && layers::blockers(&st, far, 1, tol).is_empty());
    assert!(layers::overlap_at(&st, far, Some(&there), hub, tol) && !layers::overlap_at(&st, far, Some(&here), hub, tol));
    assert_eq!(layers::blockers_at(&st, far, Some(&there), 1, tol), vec![hub]);
    assert_eq!(layers::blockers_at(&st, far, Some(&there), 0, tol), vec![b, touching], "on layer 0 it would be inside these two");
    assert!(layers::blockers_at(&st, far, Some(&here), 1, tol).is_empty() && layers::blockers_at(&st, far, None, 1, tol).is_empty());
    drop(st);
    assert_eq!(app.state_hash_hex(), before, "queries change nothing");
}

/// The room a new box needs: what it would be inside, deeper than a tolerance. A box resting on
/// the ground is not inside it (a circle around the box would be); it turns as asked; the
/// layer, sensor and exclude filters are those of `circle_hits`.
#[test]
fn box_hits_let_a_box_rest_on_what_it_touches() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    let g = ground(&mut app);
    let s = shelf(&mut app, "shelf", 0.0, 1.0, 1);
    let zone = spawn(&mut app, "zone", json!({"physics.Collider": {"shape": {"circle": {"radius": 3.0}}, "sensor": true}}));
    run(&mut app, 1);
    let before = app.state_hash_hex();
    let st = app.world.resource::<PhysicsState>();
    let (h, tol) = ([0.2, 0.2], 0.001);
    let q = |layer| layers::CircleQuery { layer: Some(layer), ..Default::default() };
    assert!(layers::box_hits(&st, [3.0, 0.2], h, 0.0, tol, &q(0)).is_empty(), "resting on the ground");
    assert_eq!(layers::box_hits(&st, [3.0, 0.15], h, 0.0, tol, &q(0)), vec![g], "5 cm into the ground");
    // Turned 45°, its corner reaches 0.283 down: at 0.25 it is 3 cm into the ground.
    assert_eq!(layers::box_hits(&st, [3.0, 0.25], h, std::f32::consts::FRAC_PI_4, tol, &q(0)), vec![g]);
    let circle = layers::circle_hits(&st, [3.0, 0.2], 0.283, &q(0));
    assert_eq!(circle.len(), 1, "a circle around the resting box reaches into the ground");
    // The shelf is on layer 1: only a query on layer 1 meets it; the ground is on every layer.
    assert!(layers::box_hits(&st, [0.0, 1.0], h, 0.0, tol, &q(0)).is_empty());
    assert_eq!(layers::box_hits(&st, [0.0, 1.0], h, 0.0, tol, &q(1)), vec![s]);
    let skip = [s];
    let q1 = layers::CircleQuery { layer: Some(1), exclude: &skip, ..Default::default() };
    assert!(layers::box_hits(&st, [0.0, 1.0], h, 0.0, tol, &q1).is_empty(), "excluded");
    let qs = layers::CircleQuery { layer: Some(0), sensors: true, ..Default::default() };
    assert_eq!(layers::box_hits(&st, [0.0, 2.0], h, 0.0, tol, &qs), vec![zone], "sensors when asked");
    drop(st);
    assert_eq!(app.state_hash_hex(), before, "queries change nothing");
}

/// A box is never let millimetres into a body. The overlap depth the contact query gives is
/// not always the depth: for a box whose corner comes down inside the faceted round end of a
/// strip it can be under the tolerance while the corner is 2 mm inside (the room check let a
/// block into a rod at 314 of 114 549 such places). `box_hits` also counts a collider that
/// reaches deeper than the tolerance into the box, so every such place is taken, and a box
/// that only rests on the strip (0.1 mm in it) is still let be.
#[test]
fn box_hits_never_let_a_box_millimetres_into_a_faceted_round_end() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    // A strip 60 mm between its end centres, 5 mm to its rim, its ends half circles of 16 facets,
    // at [0, -0.06] turned 0.4 on layer 1.
    let (reach, rim, facets) = (0.03f32, 0.005f32, 16);
    let mut outline: Vec<[f32; 2]> = Vec::new();
    for (cx, from) in [(reach, -std::f32::consts::FRAC_PI_2), (-reach, std::f32::consts::FRAC_PI_2)] {
        for i in 0..=facets {
            let a = from + std::f32::consts::PI * i as f32 / facets as f32;
            outline.push([cx + rim * a.cos(), rim * a.sin()]);
        }
    }
    let (at, turn) = ([0.0f32, -0.06], 0.4f32);
    let strip = spawn(
        &mut app,
        "strip",
        json!({"core.Transform2D": {"pos": at, "rot": turn}, "physics.DepthLayer": {"index": 1},
               "physics.Collider": {"shape": {"polygon": {"points": outline}}}}),
    );
    run(&mut app, 1);
    let st = app.world.resource::<PhysicsState>();
    let q = layers::CircleQuery { layer: Some(1), ..Default::default() };
    let (half, tol) = ([0.012f32, 0.012], 0.0002f32);
    let turned = |p: [f32; 2], a: f32| [p[0] * a.cos() - p[1] * a.sin(), p[0] * a.sin() + p[1] * a.cos()];
    // The strip's centre line, every millimetre.
    let line: Vec<[f32; 2]> = (0..=60)
        .map(|i| {
            let p = turned([-reach + 0.001 * i as f32, 0.0], turn);
            [at[0] + p[0], at[1] + p[1]]
        })
        .collect();
    // How far the centre line is from the box shrunk by `inset`, the box at `pos` turned `rot`.
    let from_box = |pos: [f32; 2], rot: f32, inset: f32| {
        line.iter()
            .map(|a| {
                let l = turned([a[0] - pos[0], a[1] - pos[1]], -rot);
                let (dx, dy) = ((l[0].abs() - (half[0] - inset)).max(0.0), (l[1].abs() - (half[1] - inset)).max(0.0));
                (dx * dx + dy * dy).sqrt()
            })
            .fold(f32::MAX, f32::min)
    };
    // Every half millimetre around the strip at twelve turns, and every hundredth of a millimetre
    // where the box's corner comes down by the strip's end, turned 0.5.
    let coarse = (0..12).flat_map(|r| {
        (0..140).flat_map(move |iy| (0..160).map(move |ix| ([-0.02 + 0.0005 * ix as f32, -0.09 + 0.0005 * iy as f32], 0.13 * r as f32)))
    });
    let fine = (0..121).flat_map(|iy| (0..121).map(move |ix| ([0.0228 + 0.00001 * ix as f32, -0.0667 + 0.00001 * iy as f32], 0.5f32)));
    let (mut deep, mut clear, mut let_in, mut refused) = (0usize, 0usize, Vec::new(), Vec::new());
    for (pos, rot) in coarse.chain(fine) {
        let hits = layers::box_hits(&st, pos, half, rot, tol, &q);
        if from_box(pos, rot, 0.001) <= rim - 0.002 {
            // A point 1 mm inside the box is 2 mm inside the strip.
            deep += 1;
            if hits != [strip] {
                let_in.push((pos, rot));
            }
        } else if from_box(pos, rot, 0.0) >= rim - 0.0001 {
            // The box comes no nearer the centre line than 0.1 mm inside the rim (the facets'
            // corners are on the rim, their sides up to 0.024 mm inside it).
            clear += 1;
            if !hits.is_empty() {
                refused.push((pos, rot));
            }
        }
    }
    assert!(deep > 100_000 && clear > 100_000, "{deep} deep places, {clear} clear ones");
    assert!(
        let_in.is_empty(),
        "a box was let 2 mm into the strip at {} of {deep} places, e.g. {:?}",
        let_in.len(),
        &let_in[..let_in.len().min(5)]
    );
    assert!(
        refused.is_empty(),
        "a box that at most rests on the strip was refused at {} of {clear} places, e.g. {:?}",
        refused.len(),
        &refused[..refused.len().min(5)]
    );
}

#[test]
fn box_blockers_use_bounding_outlines_that_turn_with_their_bodies() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    // a ring of a gear: its box is the square around it, the shape is the circle
    let wheel = ball(&mut app, "wheel", 0.0, 0.0, Some(0));
    let corner = ball(&mut app, "corner", 0.43, 0.43, Some(0)); // circles 0.11 apart, boxes overlap
    let bar = spawn(
        &mut app,
        "bar",
        json!({"core.Transform2D": {"pos": [3.0, 0.0], "rot": std::f32::consts::FRAC_PI_4}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 0},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.05]}}}}),
    );
    let floor = spawn(
        &mut app,
        "floor",
        json!({"core.Transform2D": {"pos": [0.0, -5.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [10.0, 0.5]}}}}),
    );
    let other_layer = ball(&mut app, "other_layer", 0.0, 0.0, Some(1));
    // an octagon made of two halves (a compound, like a gear): its own world box is its turned
    // local box; its outline is cut to the halves' upright boxes
    let (r, d) = (0.5f32, 0.5f32 * std::f32::consts::FRAC_1_SQRT_2);
    let halves = json!([[[r, 0.0], [d, d], [0.0, r], [-d, d], [-r, 0.0]], [[-r, 0.0], [-d, -d], [0.0, -r], [d, -d], [r, 0.0]]]);
    let octagon = spawn(
        &mut app,
        "octagon",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 2},
               "physics.Collider": {"shape": {"convex_parts": {"parts": halves}}}}),
    );
    run(&mut app, 1);
    let before = app.state_hash_hex();
    let st = app.world.resource::<PhysicsState>();
    let eighth = gv_core::Transform2D { pos: [0.0, 3.0], rot: std::f32::consts::FRAC_PI_4 };
    let o = layers::box_outline_at(&st, octagon, Some(&eighth)).unwrap();
    assert_eq!(o.len(), 8, "{o:?}");
    assert!(o.iter().all(|p| p[0].abs() <= r + 1e-4 && (p[1] - 3.0).abs() <= r + 1e-4), "no wider than upright: {o:?}");
    let c = layers::box_outline_at(&st, bar, None).unwrap();
    let half_diag = (1.0f32 * 1.0 + 0.05 * 0.05).sqrt();
    assert_eq!(c.len(), 4, "a turned bar's outline is its turned box: {c:?}");
    for p in &c {
        let d = ((p[0] - 3.0).powi(2) + p[1].powi(2)).sqrt();
        assert!((d - half_diag).abs() < 1e-4, "corners turned with the bar: {c:?}");
    }
    // a round part's outline never grows as it turns: its turned box cut to its upright box
    let turned = gv_core::Transform2D { pos: [0.0, 0.0], rot: std::f32::consts::FRAC_PI_4 };
    let o = layers::box_outline_at(&st, wheel, Some(&turned)).unwrap();
    assert_eq!(o.len(), 8, "an octagon: {o:?}");
    assert!(o.iter().all(|p| p[0].abs() <= 0.2501 && p[1].abs() <= 0.2501), "{o:?}");
    assert!(layers::blocker_depths_at(&st, wheel, None, 0, 0.0).is_empty(), "the shapes are apart");
    let boxes = layers::box_blocker_depths_at(&st, wheel, None, 0, 0.0);
    assert_eq!(boxes.iter().map(|b| b.0).collect::<Vec<_>>(), vec![corner], "the boxes are not: {boxes:?}");
    // on the bar's diagonal the bar's turned box is clear where its upright box would not be
    let near_bar = gv_core::Transform2D { pos: [2.3, 0.55], rot: 0.0 };
    assert!(layers::box_blocker_depths_at(&st, wheel, Some(&near_bar), 0, 0.0).is_empty(), "{:?}", layers::box_outline_at(&st, bar, None));
    // turned 45°, the wheel's outline clears the corner ball's (they overlap upright)
    assert!(layers::box_blocker_depths_at(&st, wheel, Some(&turned), 0, 0.0).is_empty(), "{o:?}");
    let on_bar = gv_core::Transform2D { pos: [3.0, 0.0], rot: 0.0 };
    let hit = layers::box_blocker_depths_at(&st, wheel, Some(&on_bar), 0, 0.0);
    assert_eq!(hit.iter().map(|b| b.0).collect::<Vec<_>>(), vec![bar]);
    // bodies on every layer count at a pose to try; other layers never
    let low = gv_core::Transform2D { pos: [0.0, -4.4], rot: 0.0 };
    assert_eq!(layers::box_blocker_depths_at(&st, wheel, Some(&low), 0, 0.0).iter().map(|b| b.0).collect::<Vec<_>>(), vec![floor]);
    assert!(layers::box_blocker_depths_at(&st, other_layer, None, 1, 0.0).is_empty());
    // the tolerance: depths at or under it do not count
    let d = boxes[0].1;
    assert!(layers::box_blocker_depths_at(&st, wheel, None, 0, d).is_empty() && d > 0.0);
    drop(st);
    assert_eq!(app.state_hash_hex(), before, "queries change nothing");
}

#[test]
fn snap_layer_tests_compound_shapes_part_by_part() {
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    // A ring on layer 1: a small ball inside its hole is free to snap in, one on its rim is not.
    let ring = spawn(
        &mut app,
        "ring",
        json!({"physics.DepthLayer": {"index": 1}, "physics.Collider": {"shape": {"convex_parts": {"parts": ring_parts(1.0, 1.5)}}}}),
    );
    let inside = ball(&mut app, "inside", 0.0, 0.0, Some(0));
    let on_rim = ball(&mut app, "on_rim", 1.25, 0.0, Some(0));
    run(&mut app, 1);
    let r = snap(&mut app, json!({"entity": inside, "to": 1, "dry_run": true}));
    assert_eq!(r["blocked_by"], json!([]), "the hole is empty: {r}");
    let r = snap(&mut app, json!({"entity": on_rim, "to": 1, "dry_run": true}));
    assert_eq!(ents(&r["blocked_by"]), vec![ring], "{r}");
    // And the other way round: the ring snapping onto the balls' layer.
    let r = snap(&mut app, json!({"entity": ring, "to": 0, "dry_run": true}));
    assert_eq!(ents(&r["blocked_by"]), vec![on_rim], "{r}");
}

#[test]
fn snap_layer_errors_have_hints() {
    let mut app = app();
    let b = ball(&mut app, "b", 0.0, 0.0, Some(0));
    let free = ball(&mut app, "free", 3.0, 0.0, None);
    let bare = spawn(&mut app, "bare", json!({}));
    run(&mut app, 1);
    fails(&mut app, "physics.snap_layer", json!({"entity": b}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.snap_layer", json!({"entity": b, "to": 1, "delta": 1}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.snap_layer", json!({"entity": free, "delta": 1}), codes::BAD_STATE);
    fails(&mut app, "physics.snap_layer", json!({"entity": bare, "to": 1}), codes::BAD_STATE);
    fails(&mut app, "physics.snap_layer", json!({"entity": "999v0", "to": 1}), codes::NOT_FOUND);
    snap(&mut app, json!({"entity": b, "to": i32::MAX}));
    fails(&mut app, "physics.snap_layer", json!({"entity": b, "delta": 1}), codes::INVALID_PARAMS);
    assert!(app.call("physics.snap_layer", json!({"entity": b, "to": 1, "tolerance": -1.0})).is_err());
    assert!(app.call("physics.snap_layer", json!({"entity": b, "to": 1.5})).is_err());
    fails(&mut app, "physics.query_circle", json!({"center": [0.0, 0.0], "radius": 1.0, "layered_only": true}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.query_circle", json!({"center": [0.0, 0.0], "radius": 1.0, "mask": 0}), codes::INVALID_PARAMS);
}

// ------------------------------------------------------------------------------------ waking

#[test]
fn bodies_wake_when_their_support_leaves_the_layer() {
    let mut app = app();
    ground(&mut app);
    let s = shelf(&mut app, "shelf", 0.0, 2.0, 0);
    let b = ball(&mut app, "b", 0.0, 2.5, Some(0));
    run(&mut app, 300);
    assert_eq!(body(&mut app, b)["sleeping"], json!(true), "asleep on the shelf");
    // The shelf leaves layer 0: the sleeping ball must wake and fall.
    let r = snap(&mut app, json!({"entity": s, "to": 1}));
    assert_eq!(r["moved"], json!(true), "{r}");
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 0.25).abs() < 0.02, "fell to the ground: {:?}", pos(&app, b));
    let log = signals(&app);
    assert_eq!(log.count(b, "contact_end"), 1, "left the shelf: {:?}", log.by_entity);
    assert_eq!(log.count(s, "contact_end"), 1, "{:?}", log.by_entity);
}

#[test]
fn a_sleeping_body_wakes_when_its_own_layer_changes() {
    let mut app = app();
    ground(&mut app);
    shelf(&mut app, "shelf", 0.0, 2.0, 0);
    let b = ball(&mut app, "b", 0.0, 2.5, Some(0));
    run(&mut app, 300);
    assert_eq!(body(&mut app, b)["sleeping"], json!(true));
    // Through the component this time (what scenes, scripts and entity.set do).
    app.call("entity.set", json!({"entity": b, "components": {"physics.DepthLayer": {"index": 9}}})).unwrap();
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 0.25).abs() < 0.02, "{:?}", pos(&app, b));
    assert_eq!(body(&mut app, b)["depth_layer"], json!(9));
}

#[test]
fn a_body_snapped_onto_a_sleeping_body_lands_on_it() {
    let mut app = app();
    ground(&mut app);
    let base = spawn(
        &mut app,
        "base",
        json!({"core.Transform2D": {"pos": [0.0, 0.5]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 0},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.5]}}}}),
    );
    // Held above the base on layer 1 by a layer 1 shelf. The pair (ball, base) has overlapping
    // bounding boxes the whole time, so rapier already tracks it: the filter must be re-run.
    shelf(&mut app, "shelf1", 0.0, 1.15, 1);
    let b = ball(&mut app, "b", 0.0, 1.6, Some(1));
    run(&mut app, 300);
    assert_eq!(body(&mut app, base)["sleeping"], json!(true));
    assert_eq!(body(&mut app, b)["sleeping"], json!(true));
    assert!((pos(&app, b)[1] - 1.5).abs() < 0.02, "{:?}", pos(&app, b));
    let r = snap(&mut app, json!({"entity": b, "to": 0}));
    assert_eq!(r["moved"], json!(true), "{r}");
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 1.25).abs() < 0.02, "rests on the base now: {:?}", pos(&app, b));
    let log = signals(&app);
    assert_eq!(log.count(base, "contact_begin"), 2, "ground, then the ball: {:?}", log.by_entity);
}

// ------------------------------------------------------------------------------------ component

#[test]
fn the_component_can_be_added_changed_and_removed() {
    let mut app = app();
    ground(&mut app);
    shelf(&mut app, "shelf", 0.0, 2.0, 0);
    // No layer: lands on the shelf. Given layer 1: falls through. Layer removed again while
    // on the ground: back on every layer.
    let b = ball(&mut app, "b", 0.0, 3.0, None);
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 2.35).abs() < 0.02);
    app.call("entity.set", json!({"entity": b, "components": {"physics.DepthLayer": {"index": 1}}})).unwrap();
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 0.25).abs() < 0.02, "{:?}", pos(&app, b));
    app.call("entity.remove", json!({"entity": b, "components": ["physics.DepthLayer"]})).unwrap();
    app.call("entity.set", json!({"entity": b, "components": {"core.Transform2D": {"pos": [0.0, 3.0]}}})).unwrap();
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 2.35).abs() < 0.02, "on every layer again: {:?}", pos(&app, b));
    assert_eq!(body(&mut app, b)["depth_layer"], Value::Null);
    // Validation: the index is an integer; unknown fields are refused.
    assert!(app.call("entity.set", json!({"entity": b, "components": {"physics.DepthLayer": {"index": 0.5}}})).is_err());
    assert!(app.call("entity.set", json!({"entity": b, "components": {"physics.DepthLayer": {"index": 0, "z": 1}}})).is_err());
    // A rebuilt collider keeps the layer.
    app.call("entity.set", json!({"entity": b, "components": {"physics.DepthLayer": {"index": 1}}})).unwrap();
    app.call("entity.set", json!({"entity": b, "components": {"physics.Collider": {"shape": {"circle": {"radius": 0.3}}}}})).unwrap();
    run(&mut app, 120);
    assert!((pos(&app, b)[1] - 0.3).abs() < 0.02, "new collider is on layer 1 too: {:?}", pos(&app, b));
}

#[test]
fn asset_colliders_are_built_on_their_layer() {
    let mut app = app();
    ground(&mut app);
    shelf(&mut app, "shelf", 0.0, 2.0, 0);
    // The collider asset arrives after the entity: the collider must be created on layer 1.
    let late = spawn(
        &mut app,
        "late",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {}, "physics.DepthLayer": {"index": 1},
               "physics.MassProps": {"mass": 1.0, "inertia": 0.1},
               "physics.Collider": {"shape": {"asset": {"path": "test:/late.gvcol"}}}}),
    );
    run(&mut app, 5);
    assert_ne!(body(&mut app, late)["collider"]["status"], json!("ready"));
    // Meanwhile its layer changes (no collider yet: only recorded).
    app.call("entity.set", json!({"entity": late, "components": {"physics.DepthLayer": {"index": 2}}})).unwrap();
    run(&mut app, 1);
    {
        let mut assets = app.world.runtime_mut::<gv_assets::Assets>().expect("Assets runtime");
        let square = vec![vec![[-0.25, -0.25], [0.25, -0.25], [0.25, 0.25], [-0.25, 0.25]]];
        assets.insert_collider("test:/late.gvcol", gv_assets::Collider2D { convex_parts: square, ..Default::default() }).unwrap();
    }
    app.call("entity.set", json!({"entity": late, "components": {"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.Velocity": {}}}))
        .unwrap();
    run(&mut app, 180);
    assert_eq!(body(&mut app, late)["collider"]["status"], json!("ready"));
    assert_eq!(body(&mut app, late)["depth_layer"], json!(2));
    assert!((pos(&app, late)[1] - 0.25).abs() < 0.03, "fell through the layer 0 shelf: {:?}", pos(&app, late));
}

// ------------------------------------------------------------------------------------ sensors

#[test]
fn sensors_respect_depth_layers() {
    let mut app = app();
    ground(&mut app);
    let zone = spawn(
        &mut app,
        "zone",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.DepthLayer": {"index": 0},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [2.0, 0.5]}}, "sensor": true}}),
    );
    let seen = ball(&mut app, "seen", -1.0, 5.0, Some(0));
    let unseen = ball(&mut app, "unseen", 1.0, 5.0, Some(1));
    let any = ball(&mut app, "any", 0.0, 5.0, None);
    run(&mut app, 150);
    let log = signals(&app);
    assert_eq!(log.count(seen, "sensor_enter"), 1, "{:?}", log.by_entity);
    assert_eq!(log.count(any, "sensor_enter"), 1, "{:?}", log.by_entity);
    assert_eq!(log.count(unseen, "sensor_enter"), 0, "{:?}", log.by_entity);
    assert_eq!(log.count(zone, "sensor_enter"), 2, "{:?}", log.by_entity);
    assert_eq!(log.count(zone, "sensor_exit"), 2, "{:?}", log.by_entity);
    // A body snapped into a sensor's layer while inside it enters; snapped out, it exits.
    let inside = spawn(
        &mut app,
        "inside",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {"gravity_scale": 0.0, "can_sleep": false},
               "physics.DepthLayer": {"index": 1}, "physics.Collider": {"shape": {"circle": {"radius": 0.1}}}}),
    );
    run(&mut app, 5);
    assert_eq!(signals(&app).count(inside, "sensor_enter"), 0);
    snap(&mut app, json!({"entity": inside, "to": 0}));
    run(&mut app, 2);
    assert_eq!(signals(&app).count(inside, "sensor_enter"), 1, "{:?}", signals(&app).by_entity);
    snap(&mut app, json!({"entity": inside, "to": 1}));
    run(&mut app, 2);
    assert_eq!(signals(&app).count(inside, "sensor_exit"), 1, "{:?}", signals(&app).by_entity);
}

// ------------------------------------------------------------------------------------ queries

#[test]
fn queries_filter_by_depth_layer() {
    let mut app = app();
    let g = ground(&mut app);
    let s0 = shelf(&mut app, "s0", 0.0, 2.0, 0);
    let s1 = shelf(&mut app, "s1", 0.0, 4.0, 1);
    run(&mut app, 1);
    let down = |app: &mut App, extra: Value| {
        let mut p = json!({"origin": [0.0, 10.0], "dir": [0.0, -1.0], "all": true});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let r = app.call("physics.raycast", p).unwrap();
        ents(&Value::Array(r["hits"].as_array().unwrap().iter().map(|h| h["entity"].clone()).collect()))
    };
    assert_eq!(down(&mut app, json!({})), vec![s1, s0, g], "no depth filter: everything");
    assert_eq!(down(&mut app, json!({"depth_layer": 0})), vec![s0, g]);
    assert_eq!(down(&mut app, json!({"depth_layer": 1})), vec![s1, g]);
    assert_eq!(down(&mut app, json!({"depth_layer": 2})), vec![g], "only what is on every layer");

    let r = app.call("physics.query_point", json!({"point": [0.0, 2.0]})).unwrap();
    assert_eq!(r["hits"], json!([{"entity": s0, "sensor": false, "depth_layer": 0}]));
    let r = app.call("physics.query_point", json!({"point": [0.0, 2.0], "depth_layer": 1})).unwrap();
    assert_eq!(r["count"], json!(0));
    let r = app.call("physics.query_point", json!({"point": [0.0, -0.2], "depth_layer": 1})).unwrap();
    assert_eq!(r["hits"], json!([{"entity": g, "sensor": false}]), "no depth_layer field for bodies on every layer");

    let r = app.call("physics.query_aabb", json!({"min": [-0.1, -0.1], "max": [0.1, 5.0]})).unwrap();
    assert_eq!(hit_ents(&r), vec![g, s0, s1]);
    let r = app.call("physics.query_aabb", json!({"min": [-0.1, -0.1], "max": [0.1, 5.0], "depth_layer": 1})).unwrap();
    assert_eq!(hit_ents(&r), vec![g, s1]);

    // query_circle: nearest first, with distances.
    let r = app.call("physics.query_circle", json!({"center": [0.0, 2.6], "radius": 3.0})).unwrap();
    assert_eq!(hit_ents(&r), vec![s0, s1, g], "{r}");
    assert!((f(&r["hits"][0]["distance"]) - 0.5).abs() < 1e-4 && (f(&r["hits"][1]["distance"]) - 1.3).abs() < 1e-4, "{r}");
    assert!((f(&r["hits"][2]["distance"]) - 2.6).abs() < 1e-4, "{r}");
    assert_eq!(r["hits"][0]["depth_layer"], json!(0));
    assert!(r["hits"][2].get("depth_layer").is_none(), "{r}");
    let r = app.call("physics.query_circle", json!({"center": [0.0, 2.6], "radius": 3.0, "depth_layer": 1})).unwrap();
    assert_eq!(hit_ents(&r), vec![s1, g]);
    let r = app.call("physics.query_circle", json!({"center": [0.0, 2.6], "radius": 3.0, "depth_layer": 1, "layered_only": true})).unwrap();
    assert_eq!(hit_ents(&r), vec![s1]);
    let r = app.call("physics.query_circle", json!({"center": [0.0, 2.6], "radius": 3.0, "exclude": [s0, g]})).unwrap();
    assert_eq!(hit_ents(&r), vec![s1]);
    // Inside a shape: distance 0. Radius 0: a point test. Just out of reach: nothing.
    let r = app.call("physics.query_circle", json!({"center": [0.5, 2.05], "radius": 0.0})).unwrap();
    assert_eq!(r["hits"], json!([{"entity": s0, "distance": 0.0, "sensor": false, "depth_layer": 0}]));
    let r = app.call("physics.query_circle", json!({"center": [0.0, 2.6], "radius": 0.49})).unwrap();
    assert_eq!(r["count"], json!(0), "{r}");
    // Corner distance (not the bounding-box one): shelf corner at (1, 2.1).
    let r =
        app.call("physics.query_circle", json!({"center": [1.3, 2.5], "radius": 0.51, "depth_layer": 0, "layered_only": true})).unwrap();
    assert_eq!(hit_ents(&r), vec![s0]);
    assert!((f(&r["hits"][0]["distance"]) - 0.5).abs() < 1e-4, "{r}");
    let r =
        app.call("physics.query_circle", json!({"center": [1.3, 2.5], "radius": 0.49, "depth_layer": 0, "layered_only": true})).unwrap();
    assert_eq!(r["count"], json!(0), "{r}");
}

// ------------------------------------------------------------------------------------ determinism

fn layered_scene(app: &mut App) {
    ground(app);
    for l in 0..3 {
        shelf(app, &format!("shelf{l}"), l as f32 * 0.5, 1.5 + l as f32, l);
        for i in 0..4 {
            ball(app, &format!("ball{l}_{i}"), l as f32 * 0.5 - 0.6 + i as f32 * 0.4, 5.0 + i as f32 * 0.6, Some(i % 3));
        }
    }
    ball(app, "free", 0.3, 9.0, None);
}

/// Scripted layer changes (through the API, like a game would) on fixed ticks.
fn drive(app: &mut App, ticks: u64) {
    for _ in 0..ticks {
        let t = app.world.tick;
        if t % 40 == 20 {
            let name = format!("ball{}_{}", (t / 40) % 3, (t / 120) % 4);
            let e = named(app, &name);
            let cur = body(app, e)["depth_layer"].as_i64().unwrap();
            snap(app, json!({"entity": e, "to": (cur + 1) % 3}));
        }
        run(app, 1);
    }
}

#[test]
fn layers_survive_snapshot_restore_and_replay_identically() {
    let mut app = app();
    layered_scene(&mut app);
    drive(&mut app, 150);
    let snap_bytes = app.snapshot().expect("snapshot");
    let at_snap = app.state_hash();
    drive(&mut app, 300);
    let straight = app.state_hash();

    app.restore(&snap_bytes).expect("restore");
    assert_eq!(app.state_hash(), at_snap);
    drive(&mut app, 300);
    assert_eq!(app.state_hash(), straight, "continuation after restore diverged");

    let mut fresh = common::app();
    fresh.restore(&snap_bytes).expect("restore into a fresh app");
    assert_eq!(fresh.state_hash(), at_snap);
    drive(&mut fresh, 300);
    assert_eq!(fresh.state_hash(), straight, "fresh-app continuation diverged");

    // A second run from scratch gives the same hash (no hidden state).
    let mut again = common::app();
    layered_scene(&mut again);
    drive(&mut again, 450);
    assert_eq!(again.state_hash(), straight);
}

/// A compact export has no rapier world: the importer rebuilds it from the components, so the
/// layers must come back from `physics.DepthLayer` alone.
#[test]
fn layers_are_rebuilt_from_components_on_compact_import() {
    let mut src = app();
    ground(&mut src);
    shelf(&mut src, "shelf", 0.0, 2.0, 0);
    let b = ball(&mut src, "b", 0.0, 3.0, Some(1));
    run(&mut src, 10);
    let compact = src.call("snapshot.export", json!({"format": "json"})).unwrap();
    let mut dst = app();
    dst.call("snapshot.import", json!({"format": "json", "data": compact})).unwrap();
    run(&mut dst, 180);
    let b2 = named(&dst, "b");
    assert_eq!(b2, b);
    assert_eq!(body(&mut dst, b2)["depth_layer"], json!(1));
    assert!((pos(&dst, b2)[1] - 0.25).abs() < 0.02, "still falls through the layer 0 shelf: {:?}", pos(&dst, b2));
}

/// Workshop review: a pose to try was tested only against bodies of the target layer, so a game
/// "seated" a part inside its bench (a body on every layer). Where the body is, bodies on every
/// layer never block (it meets them there already); at a pose to try they do.
#[test]
fn a_pose_to_try_is_blocked_by_bodies_on_every_layer() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let g = ground(&mut app);
    let b = ball(&mut app, "b", 0.0, 0.25, Some(1));
    let deep = ball(&mut app, "deep", 3.0, 0.1, Some(1));
    // Never in the way: a sensor and a collider of another category, both on every layer.
    spawn(&mut app, "zone", json!({"physics.Collider": {"shape": {"circle": {"radius": 9.0}}, "sensor": true}}));
    spawn(&mut app, "other_category", json!({"physics.Collider": {"shape": {"circle": {"radius": 9.0}}, "layer": 2, "mask": 2}}));
    // No tick: the bodies are tested exactly where they were put.
    gv_physics::sync_world(&mut app.world);
    let before = app.state_hash_hex();
    let st = app.world.resource::<PhysicsState>();
    let tol = layers::default_tolerance(&st);
    let at = |y: f32| gv_core::Transform2D { pos: [0.0, y], rot: 0.0 };
    for layer in [0, 1, 5] {
        assert!(layers::blockers(&st, b, layer, tol).is_empty(), "where it is, it rests on the ground: layer {layer}");
        assert!(layers::blockers_at(&st, b, Some(&at(0.25)), layer, tol).is_empty(), "tried where it is: layer {layer}");
        assert!(layers::blockers_at(&st, b, Some(&at(0.25 - 0.5 * tol)), layer, tol).is_empty(), "within the tolerance: layer {layer}");
        assert_eq!(layers::blockers_at(&st, b, Some(&at(0.2)), layer, tol), vec![g], "5 cm lower it is in the ground: layer {layer}");
        // A body that is inside the ground already is not blocked from changing layer as it is.
        assert!(layers::blockers(&st, deep, layer, tol).is_empty(), "as it is: layer {layer}");
    }
    assert_eq!(layers::blockers_at(&st, deep, Some(&at(0.1)), 1, tol), vec![g, b], "the ground and, on its layer, the ball");
    assert_eq!(layers::blockers_at(&st, deep, Some(&at(0.1)), 0, tol), vec![g]);
    drop(st);
    assert_eq!(app.state_hash_hex(), before, "queries change nothing");
}

/// How deep a body would be in what blocks it at a pose to try: what lets a caller pick the
/// best of several poses (the workshop seats a gear at the turn where its teeth are clear of
/// its neighbour's) instead of the first within the tolerance.
#[test]
fn blockers_come_with_their_depth() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let g = ground(&mut app);
    let b = ball(&mut app, "b", 0.0, 0.25, Some(1));
    let other = ball(&mut app, "other", 0.4, 0.25, Some(1));
    let apart = ball(&mut app, "apart", 0.4, 0.25, Some(2));
    gv_physics::sync_world(&mut app.world);
    let before = app.state_hash_hex();
    let st = app.world.resource::<PhysicsState>();
    let at = |x: f32, y: f32| gv_core::Transform2D { pos: [x, y], rot: 0.0 };
    let depths = |pose: &gv_core::Transform2D, tol: f32| layers::blocker_depths_at(&st, b, Some(pose), 1, tol);
    let near = |x: f32, y: f32| (x - y).abs() < 1e-5;
    // 5 cm into the ground, 9.7 cm into the ball of its layer (two radii less the distance of
    // the centres); the ball of layer 2 is not there.
    let hit = depths(&at(0.0, 0.2), 0.0);
    assert_eq!(hit.iter().map(|(e, _)| *e).collect::<Vec<_>>(), vec![g, other]);
    assert!(near(hit[0].1, 0.05) && near(hit[1].1, 0.5 - (0.4f32 * 0.4 + 0.05 * 0.05).sqrt()), "{hit:?}");
    // Only what is deeper than the tolerance, and the plain list is the same entities.
    assert_eq!(depths(&at(0.0, 0.2), 0.07).iter().map(|(e, _)| *e).collect::<Vec<_>>(), vec![other]);
    assert_eq!(layers::blockers_at(&st, b, Some(&at(0.0, 0.2)), 1, 0.07), vec![other]);
    assert!(depths(&at(-0.2, 0.3), 0.0).is_empty(), "clear of both");
    // Between two bodies, whatever their layers: 0 when apart.
    assert!(near(layers::overlap_depth_at(&st, b, Some(&at(0.0, 0.25)), apart), 0.1));
    assert!(near(layers::overlap_depth_at(&st, b, None, other), 0.1));
    assert_eq!(layers::overlap_depth_at(&st, b, Some(&at(-0.2, 0.25)), other), 0.0);
    assert_eq!(layers::overlap_depth_at(&st, b, None, b), 0.0);
    assert!(layers::overlap_at(&st, b, None, other, 0.09) && !layers::overlap_at(&st, b, None, other, 0.11));
    drop(st);
    assert_eq!(app.state_hash_hex(), before, "queries change nothing");
}

/// What a body presses on (`layers::touching`, stage 7 part C: a hand pushing a welded part):
/// measured on the shapes where the bodies are, within a gap, only what it would collide with
/// (its layer or every layer, no joint with contacts off between them), with the point of the
/// other and the way it pushes it.
#[test]
fn touching_lists_what_a_body_presses_on_within_a_gap() {
    use gv_physics::{PhysicsState, layers};
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let g = ground(&mut app);
    let b = ball(&mut app, "b", 0.0, 0.25, Some(1));
    // 1 mm to its right, on its layer: within a gap of 2 mm, not of half a millimetre.
    let near = ball(&mut app, "near", 0.501, 0.25, Some(1));
    // 1 cm to its left: too far.
    ball(&mut app, "far", -0.51, 0.25, Some(1));
    // Above it, touching, but on layer 2: it passes through.
    ball(&mut app, "behind", 0.0, 0.75, Some(2));
    // Below-right, touching, joined to it (contacts off).
    let joined = ball(&mut app, "joined", 0.354, -0.104, Some(1));
    spawn(&mut app, "pin", json!({"physics.Joint": {"a": b, "b": joined, "kind": {"revolute": {}}}}));
    // A sensor over all of it.
    spawn(&mut app, "zone", json!({"physics.Collider": {"shape": {"circle": {"radius": 9.0}}, "sensor": true}}));
    gv_physics::sync_world(&mut app.world);
    let before = app.state_hash_hex();
    let st = app.world.resource::<PhysicsState>();
    let near_to = |x: [f32; 2], y: [f32; 2]| (x[0] - y[0]).abs() < 1e-4 && (x[1] - y[1]).abs() < 1e-4;
    let t = layers::touching(&st, b, 0.002);
    assert_eq!(t.iter().map(|t| t.other).collect::<Vec<_>>(), vec![g, near], "{t:?}");
    // The ground under it: its top at the ball's lowest point, pushed down.
    assert!(near_to(t[0].point, [0.0, 0.0]) && near_to(t[0].normal, [0.0, -1.0]), "{:?}", t[0]);
    // The ball to its right: its leftmost point, pushed right.
    assert!(near_to(t[1].point, [0.251, 0.25]) && near_to(t[1].normal, [1.0, 0.0]), "{:?}", t[1]);
    assert_eq!(layers::touching(&st, b, 0.0005).iter().map(|t| t.other).collect::<Vec<_>>(), vec![g]);
    assert!(layers::touching(&st, b, -1.0).is_empty() && layers::touching(&st, b, f32::NAN).is_empty(), "no gap, nothing");
    drop(st);
    assert_eq!(app.state_hash_hex(), before, "queries change nothing");
}
