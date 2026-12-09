//! Behaviour of the components and every physics.* API method, including error cases (every
//! failure must be a structured ApiError with a hint). Runs natively and under wasm.
mod common;
use common::*;
use gv_core::{ApiError, App, Entity, Transform2D, Value, codes, json};

fn ground(app: &mut App) -> Entity {
    spawn(
        app,
        "ground",
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [50.0, 0.5]}}}}),
    )
}

fn crate_at(app: &mut App, name: &str, x: f32, y: f32) -> Entity {
    spawn(
        app,
        name,
        json!({"core.Transform2D": {"pos": [x, y]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
    )
}

fn body(app: &mut App, e: Entity) -> Value {
    app.call("physics.body", json!({"entity": e})).unwrap_or_else(|err| panic!("physics.body {e}: {err}"))
}

fn zero_g(app: &mut App) {
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn v2(v: &Value) -> [f32; 2] {
    [f(&v[0]), f(&v[1])]
}

/// The call must fail with `code` and carry a non-empty hint.
fn fails(app: &mut App, method: &str, params: Value, code: i32) -> ApiError {
    let e = app.call(method, params.clone()).expect_err(&format!("{method} {params} should fail"));
    assert_eq!(e.code, code, "{method} {params}: {e}");
    let hint = e.data.get("hint").and_then(Value::as_str).unwrap_or("");
    assert!(!hint.is_empty(), "{method} {params}: error without hint: {e}");
    e
}

// ------------------------------------------------------------------------------------ components

#[test]
fn minimal_json_gets_documented_defaults() {
    let mut app = app();
    let e = spawn(&mut app, "ball", json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}));
    let c = app.call("entity.get", json!({"entity": e})).unwrap();
    let col = &c["components"]["physics.Collider"];
    assert_eq!(col["density"], json!(1.0));
    assert_eq!(col["friction"], json!(0.5));
    assert_eq!(col["restitution"], json!(0.0));
    assert_eq!(col["sensor"], json!(false));
    assert_eq!(col["layer"], json!(1));
    assert_eq!(col["mask"], json!(u32::MAX));
    assert_eq!(col["signals"], json!(true));
    assert_eq!(col["impact_threshold"], json!(null), "no impacts unless asked for");
    assert_eq!(col["impact_signal"], json!(false));
    let rb = &c["components"]["physics.RigidBody"];
    assert_eq!(rb["kind"], json!("dynamic"));
    assert_eq!(rb["gravity_scale"], json!(1.0));
    assert_eq!(rb["can_sleep"], json!(true));
    run(&mut app, 1);
    // core.Transform2D is added at the origin when missing.
    assert!(app.world.has::<Transform2D>(e));
    let b = body(&mut app, e);
    assert!((f(&b["mass"]) - std::f32::consts::PI * 0.25).abs() < 1e-4, "{b}");
    assert_eq!(b["collider"]["status"], json!("ready"));
}

#[test]
fn component_values_are_validated() {
    let mut app = app();
    let bad = [
        json!({"physics.Collider": {"shape": {"circle": {"radius": -1.0}}}}),
        json!({"physics.Collider": {"shape": {"circle": {"radiuss": 1.0}}}}),
        json!({"physics.Collider": {"shape": {"hexagon": {"radius": 1.0}}}}),
        json!({"physics.Collider": {"shape": {"polygon": {"points": [[0.0, 0.0], [1.0, 0.0]]}}}}),
        json!({"physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.0]}}}}),
        json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "friction": -0.1}}),
        json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "colour": "red"}}),
        json!({"physics.RigidBody": {"kind": "floating"}}),
        json!({"physics.RigidBody": {"linear_damping": -1.0}}),
        json!({"physics.MassProps": {"mass": 0.0}}),
        json!({"physics.Joint": {"a": "0v0", "b": "1v0", "kind": {"revolute": {"limits": [1.0, -1.0]}}}}),
        json!({"physics.Joint": {"a": "0v0", "b": "1v0", "kind": {"revolute": {"motor": {"max_force": 0.0}}}}}),
    ];
    for comps in bad {
        let e = app.call("entity.spawn", json!({"components": comps.clone()})).expect_err(&format!("{comps} should be rejected"));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{comps}: {e}");
    }
    // All-or-nothing: nothing was spawned.
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["bodies"], json!(0));
}

#[test]
fn box_falls_rests_and_sleeps() {
    let mut app = app();
    ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 3.0);
    run(&mut app, 240);
    let p = pos(&app, b);
    assert!((p[1] - 0.5).abs() < 0.02 && p[0].abs() < 0.01, "box at {p:?}");
    run(&mut app, 240);
    let info = body(&mut app, b);
    assert_eq!(info["sleeping"], json!(true), "{info}");
    let v = app.world.get_cloned::<gv_physics::Velocity>(b);
    assert!(v.is_none(), "Velocity is optional and not added implicitly");
}

#[test]
fn teleport_through_entity_patch() {
    let mut app = app();
    ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 0.5);
    run(&mut app, 120);
    app.call("entity.patch", json!({"entity": b, "component": "core.Transform2D", "pointer": "/pos", "value": [3.0, 6.0]})).unwrap();
    app.call("entity.patch", json!({"entity": b, "component": "core.Transform2D", "pointer": "/rot", "value": 0.5})).unwrap();
    run(&mut app, 1);
    let t = tf(&app, b);
    assert!((t.pos[0] - 3.0).abs() < 1e-3 && t.pos[1] > 5.9 && t.pos[1] < 6.0, "teleported to {t:?}");
    assert!((t.rot - 0.5).abs() < 1e-3);
    // Woken up: it falls again and lands.
    run(&mut app, 180);
    assert!((pos(&app, b)[1] - 0.5).abs() < 0.05, "{:?}", pos(&app, b));
}

#[test]
fn non_finite_transform_is_restored_not_propagated() {
    let mut app = app();
    ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 0.5);
    run(&mut app, 10);
    let before = tf(&app, b);
    app.world.insert(b, Transform2D { pos: [f32::NAN, 1.0], rot: 0.0 });
    run(&mut app, 1);
    let after = tf(&app, b);
    assert!(after.pos[0].is_finite() && after.pos[1].is_finite());
    assert!(dist(before.pos, after.pos) < 0.05);
}

#[test]
fn velocity_component_reads_and_writes() {
    let mut app = app();
    zero_g(&mut app);
    let e = spawn(
        &mut app,
        "puck",
        json!({"physics.RigidBody": {}, "physics.Velocity": {"linvel": [1.0, 0.0]}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    run(&mut app, 60);
    assert!((pos(&app, e)[0] - 1.0).abs() < 1e-3, "initial velocity used: {:?}", pos(&app, e));
    // External write = new velocity.
    app.call("entity.patch", json!({"entity": e, "component": "physics.Velocity", "pointer": "/linvel", "value": [0.0, -2.0]})).unwrap();
    run(&mut app, 30);
    let p = pos(&app, e);
    assert!((p[0] - 1.0).abs() < 1e-3 && (p[1] + 1.0).abs() < 1e-3, "{p:?}");
    let v = app.world.get_cloned::<gv_physics::Velocity>(e).unwrap();
    assert_eq!(v.linvel, [0.0, -2.0]);
}

#[test]
fn mass_props_replace_and_add() {
    let mut app = app();
    zero_g(&mut app);
    let a = spawn(
        &mut app,
        "a",
        json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}, "physics.MassProps": {"mass": 5.0}}),
    );
    let b = spawn(
        &mut app,
        "b",
        json!({"core.Transform2D": {"pos": [5.0, 0.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}},
               "physics.MassProps": {"mass": 2.0, "mode": "add", "inertia": 1.0}}),
    );
    run(&mut app, 1);
    let ia = body(&mut app, a);
    assert!((f(&ia["mass"]) - 5.0).abs() < 1e-4, "{ia}");
    // Unit square inertia (1/6 per kg) scaled to 5 kg.
    assert!((f(&ia["inertia"]) - 5.0 / 6.0).abs() < 1e-3, "{ia}");
    let ib = body(&mut app, b);
    assert!((f(&ib["mass"]) - 3.0).abs() < 1e-4, "density mass 1 + added 2: {ib}");
    assert!((f(&ib["inertia"]) - (1.0 / 6.0 + 1.0)).abs() < 1e-3, "{ib}");
    // Centre of mass override shifts the world COM.
    app.call("entity.patch", json!({"entity": a, "component": "physics.MassProps", "pointer": "/center", "value": [0.25, 0.0]})).unwrap();
    run(&mut app, 1);
    let ia = body(&mut app, a);
    assert!((v2(&ia["local_center_of_mass"])[0] - 0.25).abs() < 1e-5, "{ia}");
    // Removing MassProps returns to density-derived mass.
    app.call("entity.remove", json!({"entity": a, "components": ["physics.MassProps"]})).unwrap();
    run(&mut app, 1);
    assert!((f(&body(&mut app, a)["mass"]) - 1.0).abs() < 1e-4);
}

#[test]
fn collider_edits_rebuild_and_recompute_mass() {
    let mut app = app();
    zero_g(&mut app);
    let e = spawn(&mut app, "ball", json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}));
    run(&mut app, 1);
    app.call("entity.patch", json!({"entity": e, "component": "physics.Collider", "pointer": "/shape/circle/radius", "value": 1.0}))
        .unwrap();
    run(&mut app, 1);
    let b = body(&mut app, e);
    assert!((f(&b["mass"]) - std::f32::consts::PI).abs() < 1e-3, "{b}");
    app.call("entity.patch", json!({"entity": e, "component": "physics.Collider", "pointer": "/density", "value": 2.0})).unwrap();
    run(&mut app, 1);
    assert!((f(&body(&mut app, e)["mass"]) - 2.0 * std::f32::consts::PI).abs() < 1e-3);
    app.call("entity.patch", json!({"entity": e, "component": "physics.Collider", "pointer": "/sensor", "value": true})).unwrap();
    run(&mut app, 1);
    assert_eq!(body(&mut app, e)["collider"]["sensor"], json!(true));
}

#[test]
fn removing_components_and_despawn() {
    let mut app = app();
    ground(&mut app);
    let e = crate_at(&mut app, "box", 0.0, 0.5);
    run(&mut app, 2);
    // Collider only → implicit fixed body.
    app.call("entity.remove", json!({"entity": e, "components": ["physics.RigidBody"]})).unwrap();
    run(&mut app, 1);
    let b = body(&mut app, e);
    assert_eq!(b["kind"], json!("fixed"));
    assert_eq!(b["implicit"], json!(true));
    // No physics components → no body.
    app.call("entity.remove", json!({"entity": e, "components": ["physics.Collider"]})).unwrap();
    run(&mut app, 1);
    fails(&mut app, "physics.body", json!({"entity": e}), codes::BAD_STATE);
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["bodies"], json!(1));
    // Despawn of a body removes it.
    let c = crate_at(&mut app, "c", 2.0, 0.5);
    run(&mut app, 1);
    app.call("entity.despawn", json!({"entity": c})).unwrap();
    run(&mut app, 1);
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["bodies"], json!(1));
    fails(&mut app, "physics.body", json!({"entity": c}), codes::NOT_FOUND);
}

#[test]
fn removed_transform_comes_back_at_the_body_pose() {
    let mut app = app();
    ground(&mut app);
    let b = crate_at(&mut app, "box", 4.0, 0.5);
    run(&mut app, 30);
    let before = pos(&app, b);
    app.call("entity.remove", json!({"entity": b, "components": ["core.Transform2D"]})).unwrap();
    run(&mut app, 1);
    assert!(dist(pos(&app, b), before) < 0.01, "{:?} vs {before:?}", pos(&app, b));
}

#[test]
fn kinematic_and_body_flags() {
    let mut app = app();
    ground(&mut app);
    // kinematic_velocity: moves with its velocity, ignores gravity.
    let kv = spawn(
        &mut app,
        "kv",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {"kind": "kinematic_velocity"},
               "physics.Velocity": {"linvel": [2.0, 0.0]}, "physics.Collider": {"shape": {"circle": {"radius": 0.2}}}}),
    );
    // gravity_scale 0: floats.
    let fl = spawn(
        &mut app,
        "float",
        json!({"core.Transform2D": {"pos": [-5.0, 3.0]}, "physics.RigidBody": {"gravity_scale": 0.0},
               "physics.Collider": {"shape": {"circle": {"radius": 0.2}}}}),
    );
    // lock_rotation: an off-centre impulse does not spin it.
    let lr = spawn(
        &mut app,
        "locked",
        json!({"core.Transform2D": {"pos": [-10.0, 0.5]}, "physics.RigidBody": {"lock_rotation": true},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
    );
    // kinematic_position: driven by Transform2D writes; pushes a dynamic box.
    let kp = spawn(
        &mut app,
        "kp",
        json!({"core.Transform2D": {"pos": [10.0, 0.5]}, "physics.RigidBody": {"kind": "kinematic_position"},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
    );
    let pushed = crate_at(&mut app, "pushed", 11.2, 0.5);
    run(&mut app, 2);
    app.call("physics.apply_impulse", json!({"entity": lr, "impulse": [0.0, 1.0], "point": [-10.5, 1.0]})).unwrap();
    for i in 0..60 {
        let x = 10.0 + 0.02 * (i + 1) as f32;
        app.world.insert(kp, Transform2D { pos: [x, 0.5], rot: 0.0 });
        run(&mut app, 1);
    }
    assert!((pos(&app, kv)[0] - 124.0 / 60.0).abs() < 1e-3 && (pos(&app, kv)[1] - 3.0).abs() < 1e-6, "{:?}", pos(&app, kv));
    assert_eq!(pos(&app, fl), [-5.0, 3.0]);
    assert_eq!(tf(&app, lr).rot, 0.0);
    assert!((pos(&app, kp)[0] - 11.2).abs() < 1e-4, "kinematic follows its transform: {:?}", pos(&app, kp));
    assert!(pos(&app, pushed)[0] > 12.1, "kinematic body pushed the box: {:?}", pos(&app, pushed));
}

#[test]
fn layers_and_masks_filter_collisions() {
    let mut app = app();
    ground(&mut app);
    let ghost = spawn(
        &mut app,
        "ghost",
        json!({"core.Transform2D": {"pos": [0.0, 1.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"circle": {"radius": 0.3}}, "layer": 2, "mask": 2}}),
    );
    let solid = spawn(
        &mut app,
        "solid",
        json!({"core.Transform2D": {"pos": [2.0, 1.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.3}}}}),
    );
    run(&mut app, 60);
    assert!(pos(&app, ghost)[1] < -1.0, "layer 2 ignores the ground: {:?}", pos(&app, ghost));
    assert!((pos(&app, solid)[1] - 0.3).abs() < 0.02);
}

#[test]
fn continuous_rotation_is_written_back() {
    let mut app = app();
    zero_g(&mut app);
    let e = spawn(
        &mut app,
        "spinner",
        json!({"physics.RigidBody": {"can_sleep": false}, "physics.Velocity": {"angvel": 10.0}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    run(&mut app, 120);
    let rot = tf(&app, e).rot;
    assert!((rot - 20.0).abs() < 0.05, "2 s at 10 rad/s = 20 rad (not wrapped): {rot}");
    let b = body(&mut app, e);
    assert!(f(&b["angle"]).abs() <= std::f32::consts::PI);
}

// ------------------------------------------------------------------------------------ signals

#[test]
fn contact_signals_reach_both_entities() {
    let mut app = app();
    let g = ground(&mut app);
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, 2.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    let quiet = spawn(
        &mut app,
        "quiet",
        json!({"core.Transform2D": {"pos": [3.0, 2.0]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"circle": {"radius": 0.5}}, "signals": false}}),
    );
    run(&mut app, 90);
    let log = signals(&app);
    assert_eq!(log.count(ball, "contact_begin"), 1, "{:?}", log.by_entity);
    assert_eq!(log.count(g, "contact_begin"), 2, "ground hears both balls: {:?}", log.by_entity);
    assert_eq!(log.count(quiet, "contact_begin"), 0, "signals: false silences that entity");
    let d = log.last(ball, "contact_begin").unwrap();
    assert_eq!(ent(&d["other"]), g);
    let n = v2(&d["normal"]);
    assert!(n[1] < -0.99, "normal points from the ball to the ground: {d}");
    let p = v2(&d["point"]);
    assert!(p[1].abs() < 0.05 && p[0].abs() < 0.05, "contact point at the ball's bottom: {d}");
    assert!(f(&d["impulse"]) >= 0.0);
    let dg = log.last(g, "contact_begin").unwrap();
    assert!(v2(&dg["normal"])[1] > 0.99, "ground's normal points up to the ball: {dg}");

    // Despawning a touching body sends contact_end (removed: true) to the survivor.
    app.call("entity.despawn", json!({"entity": ball})).unwrap();
    run(&mut app, 1);
    let log = signals(&app);
    assert_eq!(log.count(g, "contact_end"), 1, "{:?}", log.by_entity);
    let end = log.last(g, "contact_end").unwrap();
    assert_eq!(ent(&end["other"]), ball);
    assert_eq!(end["removed"], json!(true));
    assert_eq!(log.count(ball, "contact_end"), 0, "dead entities get no signals");
}

#[test]
fn sensor_signals_enter_and_exit() {
    let mut app = app();
    ground(&mut app);
    let zone = spawn(
        &mut app,
        "zone",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.0, 0.5]}}, "sensor": true}}),
    );
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, 5.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.2}}}}),
    );
    run(&mut app, 120);
    let log = signals(&app);
    for (e, other) in [(zone, ball), (ball, zone)] {
        assert_eq!(log.count(e, "sensor_enter"), 1, "{:?}", log.by_entity);
        assert_eq!(log.count(e, "sensor_exit"), 1, "{:?}", log.by_entity);
        assert_eq!(ent(&log.last(e, "sensor_exit").unwrap()["other"]), other);
    }
    // The sensor never pushed: the ball fell through to the ground.
    assert!((pos(&app, ball)[1] - 0.2).abs() < 0.02);

    // A kinematic body (e.g. a character) walking through a fixed trigger is detected too.
    let walker = spawn(
        &mut app,
        "walker",
        json!({"core.Transform2D": {"pos": [-3.0, 3.0]}, "physics.RigidBody": {"kind": "kinematic_velocity"},
               "physics.Velocity": {"linvel": [3.0, 0.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.3, 0.3]}}}}),
    );
    run(&mut app, 120);
    let log = signals(&app);
    assert_eq!(log.count(walker, "sensor_enter"), 1, "{:?}", log.by_entity);
    assert_eq!(log.count(walker, "sensor_exit"), 1, "{:?}", log.by_entity);
    assert_eq!(log.count(zone, "sensor_enter"), 2);
}

// ------------------------------------------------------------------------------------ queries

#[test]
fn raycast_query_point_and_aabb() {
    let mut app = app();
    let g = ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 0.5);
    let s = spawn(
        &mut app,
        "zone",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}, "sensor": true, "layer": 4}}),
    );
    run(&mut app, 1);
    let r = app.call("physics.raycast", json!({"origin": [0.0, 10.0], "dir": [0.0, -2.0]})).unwrap();
    let hit = &r["hit"];
    assert_eq!(ent(&hit["entity"]), b, "{r}");
    assert!((v2(&hit["point"])[1] - 1.0).abs() < 1e-3 && (f(&hit["distance"]) - 9.0).abs() < 1e-3, "{r}");
    let n = v2(&hit["normal"]);
    assert!(n[0].abs() < 1e-6 && (n[1] - 1.0).abs() < 1e-6, "{r}");
    assert!(r.get("hits").is_none());
    // exclude + all + sensors.
    let r = app
        .call("physics.raycast", json!({"origin": [0.0, 10.0], "dir": [0.0, -1.0], "exclude": [b], "all": true, "include_sensors": true}))
        .unwrap();
    let hits: Vec<Entity> = r["hits"].as_array().unwrap().iter().map(|h| ent(&h["entity"])).collect();
    assert_eq!(hits, vec![s, g], "{r}");
    assert_eq!(r["hits"][0]["sensor"], json!(true));
    // mask: only layer 4 (the sensor), sensors excluded by default → nothing.
    let r = app.call("physics.raycast", json!({"origin": [0.0, 10.0], "dir": [0.0, -1.0], "mask": 4})).unwrap();
    assert!(r["hit"].is_null(), "{r}");
    // max_dist too short.
    let r = app.call("physics.raycast", json!({"origin": [0.0, 10.0], "dir": [0.0, -1.0], "max_dist": 5.0})).unwrap();
    assert!(r["hit"].is_null());

    let r = app.call("physics.query_point", json!({"point": [0.1, 0.5]})).unwrap();
    assert_eq!(r["count"], json!(1));
    assert_eq!(ent(&r["hits"][0]["entity"]), b);
    let r = app.call("physics.query_point", json!({"point": [0.0, 3.0]})).unwrap();
    assert_eq!(ent(&r["hits"][0]["entity"]), s, "sensors included by default for point queries");
    let r = app.call("physics.query_point", json!({"point": [0.0, 3.0], "include_sensors": false})).unwrap();
    assert_eq!(r["count"], json!(0));

    let r = app.call("physics.query_aabb", json!({"min": [-0.2, 0.9], "max": [0.2, 2.6]})).unwrap();
    let es: Vec<Entity> = r["hits"].as_array().unwrap().iter().map(|h| ent(&h["entity"])).collect();
    assert_eq!(es, vec![b, s], "{r}");
    // Exact vs bounding box: box corner region outside the circle but inside its AABB.
    let r = app.call("physics.query_aabb", json!({"min": [0.42, 3.42], "max": [0.5, 3.5], "include_sensors": true})).unwrap();
    assert_eq!(r["count"], json!(0), "{r}");
    let r = app.call("physics.query_aabb", json!({"min": [0.42, 3.42], "max": [0.5, 3.5], "exact": false})).unwrap();
    assert_eq!(r["count"], json!(1), "{r}");
}

#[test]
fn queries_use_current_body_poses() {
    let mut app = app();
    let b = crate_at(&mut app, "box", 0.0, 0.0);
    zero_g(&mut app);
    run(&mut app, 1);
    app.call("physics.set_velocity", json!({"entity": b, "linvel": [60.0, 0.0]})).unwrap();
    run(&mut app, 1);
    // After one step the box is at x = 1; the query must see it there.
    let r = app.call("physics.query_point", json!({"point": [1.0, 0.0]})).unwrap();
    assert_eq!(r["count"], json!(1), "{r}");
    let r = app.call("physics.query_point", json!({"point": [-0.4, 0.0]})).unwrap();
    assert_eq!(r["count"], json!(0), "{r}");
}

// ------------------------------------------------------------------------------------ mutations

#[test]
fn apply_impulse_set_velocity_set_gravity() {
    let mut app = app();
    zero_g(&mut app);
    let b = spawn(
        &mut app,
        "box",
        json!({"physics.RigidBody": {}, "physics.Velocity": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
    );
    // Works on an entity spawned this tick (the method syncs first).
    let r = app.call("physics.apply_impulse", json!({"entity": b, "impulse": [2.0, 0.0]})).unwrap();
    assert_eq!(v2(&r["linvel"]), [2.0, 0.0], "1 kg box: dv = impulse: {r}");
    assert_eq!(app.world.get_cloned::<gv_physics::Velocity>(b).unwrap().linvel, [2.0, 0.0], "Velocity mirrored");
    run(&mut app, 30);
    assert!((pos(&app, b)[0] - 1.0).abs() < 1e-3, "{:?}", pos(&app, b));
    // Off-centre impulse spins it; angular impulse alone too.
    // Box centre at x = 1: an upward impulse 0.5 m to its right spins it CCW (+0.5 / (1/6) = 3).
    let r = app.call("physics.apply_impulse", json!({"entity": b, "impulse": [0.0, 1.0], "point": [1.5, 0.0]})).unwrap();
    assert!((f(&r["angvel"]) - 3.0).abs() < 1e-3, "{r}");
    let r = app.call("physics.apply_impulse", json!({"entity": b, "angular_impulse": 1.0})).unwrap();
    assert!((f(&r["angvel"]) - 9.0).abs() < 1e-3, "angular impulse 1 adds 6 rad/s: {r}");
    let r = app.call("physics.set_velocity", json!({"entity": b, "linvel": [0.0, 0.0], "angvel": 0.0})).unwrap();
    assert_eq!(v2(&r["linvel"]), [0.0, 0.0]);
    run(&mut app, 10);
    let p = pos(&app, b);
    let r = app.call("physics.set_gravity", json!({"gravity": [0.0, -9.81]})).unwrap();
    assert_eq!(v2(&r["previous"]), [0.0, 0.0]);
    run(&mut app, 30);
    assert!(pos(&app, b)[1] < p[1] - 1.0, "gravity applies");
}

/// An impulse that is a finite number can still overflow the velocity of a light body
/// (3e38 N·s on 0.25 kg is 1.2e39 m/s, more than an f32 holds). It is refused, with a hint,
/// before anything is written: the body, `physics.Velocity` and the state hash are as they
/// were, and a snapshot taken afterwards restores. The largest impulse that fits is taken.
#[test]
fn apply_impulse_refuses_an_impulse_that_overflows_the_velocity() {
    let mut app = app();
    zero_g(&mut app);
    // π·0.01²·800 = 0.251 kg.
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, 1.0]}, "physics.RigidBody": {}, "physics.Velocity": {"linvel": [1.0, 2.0], "angvel": 0.5},
               "physics.Collider": {"shape": {"circle": {"radius": 0.01}}, "density": 800.0}}),
    );
    run(&mut app, 1);
    let before = app.state_hash();
    let velocity = app.world.get_cloned::<gv_physics::Velocity>(ball).unwrap();
    for params in [
        json!({"entity": ball, "impulse": [0.0, -3e38]}),
        json!({"entity": ball, "impulse": [3e38, 3e38]}),
        json!({"entity": ball, "impulse": [1.0, 0.0], "angular_impulse": 3e38}),
        json!({"entity": ball, "angular_impulse": -3e38}),
        json!({"entity": ball, "impulse": [0.0, 3e38], "point": [0.005, 1.0]}),
    ] {
        let e = fails(&mut app, "physics.apply_impulse", params.clone(), codes::INVALID_PARAMS);
        assert!(e.message.contains("not a finite number") && e.message.contains("kg"), "{params}: {e}");
        assert_eq!(app.state_hash(), before, "{params}: a refused impulse changes nothing");
        assert_eq!(app.world.get_cloned::<gv_physics::Velocity>(ball).unwrap(), velocity, "{params}");
    }
    // Neither does one refused for the kind of the body.
    let wall = spawn(&mut app, "wall", json!({"core.Transform2D": {"pos": [5.0, 1.0]}, "physics.RigidBody": {"kind": "fixed"}}));
    run(&mut app, 1);
    let before = app.state_hash();
    fails(&mut app, "physics.apply_impulse", json!({"entity": wall, "impulse": [1.0, 0.0]}), codes::BAD_STATE);
    assert_eq!(app.state_hash(), before, "a refused impulse changes nothing");
    fails(&mut app, "physics.set_velocity", json!({"entity": wall, "linvel": [1.0, 0.0]}), codes::BAD_STATE);
    assert_eq!(app.state_hash(), before, "a refused velocity changes nothing");
    let snap = app.snapshot().expect("snapshot");
    let mut fresh = self::app();
    fresh.restore(&snap).expect("the snapshot taken after the refused calls restores");
    // A huge impulse that fits: 2e37 N·s on 0.251 kg is 8e37 m/s.
    let r = app.call("physics.apply_impulse", json!({"entity": ball, "impulse": [2e37, 0.0]})).unwrap();
    let v = v2(&r["linvel"]);
    assert!(v[0].is_finite() && v[0] > 7e37 && v[1] == 2.0, "{r}");
}

#[test]
fn set_gravity_wakes_sleeping_bodies() {
    let mut app = app();
    ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 0.5);
    run(&mut app, 300);
    assert_eq!(body(&mut app, b)["sleeping"], json!(true));
    app.call("physics.set_gravity", json!({"gravity": [0.0, 9.81]})).unwrap();
    run(&mut app, 30);
    assert!(pos(&app, b)[1] > 1.0, "{:?}", pos(&app, b));
}

#[test]
fn joints_motors_and_limits() {
    let mut app = app();
    let g = ground(&mut app);
    let wheel = spawn(
        &mut app,
        "wheel",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    let axle = spawn(&mut app, "axle", json!({"physics.Joint": {"a": g, "b": wheel, "kind": {"revolute": {"anchor_a": [0.0, 3.5]}}}}));
    let slider = spawn(
        &mut app,
        "slider",
        json!({"core.Transform2D": {"pos": [5.0, 2.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.3, 0.3]}}}}),
    );
    let rail = spawn(
        &mut app,
        "rail",
        json!({"physics.Joint": {"a": g, "b": slider, "kind": {"prismatic": {"axis": [1.0, 0.0], "anchor_a": [5.0, 2.5], "limits": [0.0, 1.0]}}}}),
    );
    run(&mut app, 30);
    // Revolute: the wheel hangs on its axle (does not fall).
    assert!(dist(pos(&app, wheel), [0.0, 3.0]) < 1e-3);
    let j = app.call("physics.joint", json!({"joint": axle})).unwrap();
    assert_eq!(j["active"], json!(true), "{j}");
    assert!(j["motor"].is_null());
    let m = app.call("physics.joint_motor", json!({"joint": axle, "target_vel": 3.0})).unwrap();
    assert_eq!(m["motor"]["target_vel"], json!(3.0));
    assert_eq!(m["motor"]["damping"], json!(gv_physics::DEFAULT_MOTOR_DAMPING));
    // The component was edited (it is the source of truth).
    let comp: gv_physics::Joint = app.world.get_cloned(axle).unwrap();
    assert_eq!(comp.motor().unwrap().target_vel, 3.0);
    run(&mut app, 60);
    let j = app.call("physics.joint", json!({"joint": axle})).unwrap();
    assert!((f(&j["velocity"]) - 3.0).abs() < 0.05, "{j}");
    // Servo to an angle.
    app.call("physics.joint_motor", json!({"joint": axle, "target_vel": 0.0, "target_pos": 1.0, "stiffness": 200.0, "damping": 30.0}))
        .unwrap();
    run(&mut app, 180);
    let j = app.call("physics.joint", json!({"joint": axle})).unwrap();
    assert!((f(&j["position"]) - 1.0).abs() < 0.05, "servo reached 1 rad: {j}");
    // Remove the motor.
    let r = app.call("physics.joint_motor", json!({"joint": axle, "remove": true})).unwrap();
    assert!(r["motor"].is_null());

    // Prismatic: driven past its upper limit, it stops at 1 m.
    app.call("physics.joint_motor", json!({"joint": rail, "target_vel": 2.0, "max_force": 100.0})).unwrap();
    run(&mut app, 120);
    let j = app.call("physics.joint", json!({"joint": rail})).unwrap();
    assert!((f(&j["position"]) - 1.0).abs() < 0.02, "{j}");
    assert!((pos(&app, slider)[0] - 6.0).abs() < 0.02 && (pos(&app, slider)[1] - 2.0).abs() < 0.01, "{:?}", pos(&app, slider));
    assert_eq!(j["limits"], json!([0.0, 1.0]));
    assert_eq!(j["kind"], json!("prismatic"));
    // Breaking the joint: despawn its entity; the slider falls.
    app.call("entity.despawn", json!({"entity": rail})).unwrap();
    run(&mut app, 60);
    assert!(pos(&app, slider)[1] < 0.5);
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["joints"], json!(1));
}

#[test]
fn a_rope_holds_at_its_length_goes_slack_closer_and_winds_in() {
    let mut app = app();
    let g = ground(&mut app);
    // A 2 kg block hangs from a point 4 m up on a 1.5 m rope, started 1 m below the point.
    let load = spawn(
        &mut app,
        "load",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.1, 0.1]}}, "density": 50.0}}),
    );
    let rope = spawn(
        &mut app,
        "rope",
        json!({"physics.Joint": {"a": g, "b": load, "kind": {"rope": {"anchor_a": [0.0, 4.5], "anchor_b": [0.0, 0.1], "length": 1.5}}}}),
    );
    // Slack at first: it falls freely for half a metre, then hangs at the rope's length.
    run(&mut app, 12);
    assert!(pos(&app, load)[1] < 2.95, "slack: it falls {:?}", pos(&app, load));
    run(&mut app, 240);
    let j = app.call("physics.joint", json!({"joint": rope})).unwrap();
    assert_eq!(j["kind"], json!("rope"));
    assert_eq!(j["active"], json!(true), "{j}");
    assert_eq!(j["limits"], json!([0.0, 1.5]));
    assert!(j["motor"].is_null());
    assert!((f(&j["position"]) - 1.5).abs() < 0.01, "hangs at its length, no stretch: {j}");
    assert!(dist(pos(&app, load), [0.0, 4.0 - 1.5 - 0.1]) < 0.02, "{:?}", pos(&app, load));
    // Swing it: it stays on the circle and the bodies turn freely.
    app.call("physics.set_velocity", json!({"entity": load, "linvel": [3.0, 0.0]})).unwrap();
    for _ in 0..12 {
        run(&mut app, 5);
        let j = app.call("physics.joint", json!({"joint": rope})).unwrap();
        assert!(f(&j["position"]) < 1.5 + 0.02, "never longer than the rope: {j}");
    }
    assert!(pos(&app, load)[0].abs() > 0.2, "it swings {:?}", pos(&app, load));
    // Wind it in: a shorter length lifts the load.
    let mut spec: gv_physics::Joint = app.world.get_cloned(rope).unwrap();
    spec.kind = gv_physics::JointKind::Rope { anchor_a: [0.0, 4.5], anchor_b: [0.0, 0.1], length: 0.5 };
    app.call("entity.set", json!({"entity": rope, "components": {"physics.Joint": spec}})).unwrap();
    run(&mut app, 300);
    let j = app.call("physics.joint", json!({"joint": rope})).unwrap();
    assert!(f(&j["position"]) < 0.52, "{j}");
    assert!(pos(&app, load)[1] > 3.3, "lifted {:?}", pos(&app, load));
    // A rope has no motor axis; a length of zero or less is refused.
    fails(&mut app, "physics.joint_motor", json!({"joint": rope, "target_vel": 1.0}), codes::UNSUPPORTED);
    let bad = json!({"a": g, "b": load, "kind": {"rope": {"length": 0.0}}});
    let e = app.call("entity.set", json!({"entity": rope, "components": {"physics.Joint": bad}})).unwrap_err();
    assert!(e.message.contains("> 0"), "{e}");
}

#[test]
fn joint_errors_are_reported_and_heal() {
    let mut app = app();
    let g = ground(&mut app);
    let thing = spawn(&mut app, "thing", json!({"core.Transform2D": {"pos": [0.0, 2.0]}}));
    let j = spawn(&mut app, "j", json!({"physics.Joint": {"a": g, "b": thing, "kind": {"fixed": {"anchor_a": [0.0, 2.5]}}}}));
    let same = spawn(&mut app, "same", json!({"physics.Joint": {"a": g, "b": g, "kind": {"fixed": {}}}}));
    let zero_axis =
        spawn(&mut app, "zero_axis", json!({"physics.Joint": {"a": g, "b": thing, "kind": {"prismatic": {"axis": [0.0, 0.0]}}}}));
    run(&mut app, 1);
    let info = app.call("physics.joint", json!({"joint": j})).unwrap();
    assert_eq!(info["active"], json!(false));
    assert!(info["error"].as_str().unwrap().contains("no physics body"), "{info}");
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["joint_errors"].as_array().unwrap().len(), 3, "{stats}");
    assert!(app.call("physics.joint", json!({"joint": same})).unwrap()["error"].as_str().unwrap().contains("same entity"));
    // Give `thing` a body: the joints become active (the zero axis one still errors).
    app.call(
        "entity.set",
        json!({"entity": thing, "components": {"physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.3}}}}}),
    )
    .unwrap();
    run(&mut app, 30);
    assert_eq!(app.call("physics.joint", json!({"joint": j})).unwrap()["active"], json!(true));
    let z = app.call("physics.joint", json!({"joint": zero_axis})).unwrap();
    assert!(z["error"].as_str().unwrap().contains("axis"), "{z}");
    // Fixed joint holds it in place.
    assert!(dist(pos(&app, thing), [0.0, 2.0]) < 1e-2, "{:?}", pos(&app, thing));
}

#[test]
fn asset_colliders_error_then_heal() {
    let mut app = app();
    zero_g(&mut app);
    let e = spawn(
        &mut app,
        "part",
        json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"asset": {"path": "test:/missing.gvcol"}}}}),
    );
    run(&mut app, 1);
    let b = body(&mut app, e);
    assert_eq!(b["collider"]["status"], json!("error"), "{b}");
    assert!(b["collider"]["message"].as_str().unwrap().contains("missing.gvcol"), "{b}");
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["collider_errors"].as_array().unwrap().len(), 1);
    // The asset appears (late insert / hot load): the collider is built at the next sync.
    app.world
        .runtime_mut::<gv_assets::Assets>()
        .unwrap()
        .insert_collider("test:/missing.gvcol", gv_assets::Collider2D { convex_parts: ring_parts(1.0, 1.4), ..Default::default() })
        .unwrap();
    run(&mut app, 1);
    let b = body(&mut app, e);
    assert_eq!(b["collider"]["status"], json!("ready"), "{b}");
    // Ring area = 8 trapezoids between r=1 and r=1.4 octagons: 2*sqrt(2)*(1.96-1).
    let area = 2.0 * 2f32.sqrt() * (1.96 - 1.0);
    assert!((f(&b["mass"]) - area).abs() < 1e-3, "{b}");
    // The hole is real: the ring's centre is empty.
    let r = app.call("physics.query_point", json!({"point": [0.0, 0.0]})).unwrap();
    assert_eq!(r["count"], json!(0));
    let r = app.call("physics.query_point", json!({"point": [1.2, 0.0]})).unwrap();
    assert_eq!(r["count"], json!(1));
}

#[test]
fn contacts_and_debug_shapes() {
    let mut app = app();
    let g = ground(&mut app);
    let a = crate_at(&mut app, "a", 0.0, 0.5);
    let pill = spawn(
        &mut app,
        "pill",
        json!({"core.Transform2D": {"pos": [3.0, 1.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"capsule": {"half_height": 0.5, "radius": 0.5}}}}),
    );
    let far = spawn(
        &mut app,
        "far",
        json!({"core.Transform2D": {"pos": [40.0, 0.5]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    let w = spawn(
        &mut app,
        "w",
        json!({"physics.Joint": {"a": a, "b": pill, "kind": {"revolute": {"anchor_a": [1.5, 0.0], "anchor_b": [-1.5, -0.5]}}}}),
    );
    run(&mut app, 30);
    let c = app.call("physics.contacts", json!({})).unwrap();
    let pairs: Vec<(Entity, Entity)> = c["contacts"].as_array().unwrap().iter().map(|p| (ent(&p["a"]), ent(&p["b"]))).collect();
    assert!(pairs.contains(&(g, a)) && pairs.contains(&(g, far)), "{c}");
    let c = app.call("physics.contacts", json!({"entity": a})).unwrap();
    let first = &c["contacts"][0];
    assert_eq!(ent(&first["a"]), a, "the requested entity is always `a`: {c}");
    assert!(v2(&first["normal"])[1] < -0.99, "normal points from a (box) to b (ground): {c}");
    assert!(f(&first["impulse"]) > 0.0);
    let c = app.call("physics.contacts", json!({"limit": 1})).unwrap();
    assert_eq!(c["truncated"], json!(true));

    let d = app.call("physics.debug_shapes", json!({})).unwrap();
    assert_eq!(d["count"], json!(4));
    let shapes = d["shapes"].as_array().unwrap();
    let of = |e: Entity| shapes.iter().find(|s| ent(&s["entity"]) == e).unwrap().clone();
    assert_eq!(of(a)["outlines"][0]["type"], json!("polyline"));
    assert_eq!(of(a)["outlines"][0]["points"].as_array().unwrap().len(), 4);
    assert_eq!(of(far)["outlines"][0]["type"], json!("circle"));
    assert_eq!(of(pill)["outlines"][0]["closed"], json!(true));
    assert_eq!(of(g)["body"], json!("fixed"));
    let joints = d["joints"].as_array().unwrap();
    assert_eq!(joints.len(), 1);
    assert_eq!(ent(&joints[0]["joint"]), w);
    // Region filter.
    let d = app.call("physics.debug_shapes", json!({"min": [35.0, -5.0], "max": [45.0, 5.0]})).unwrap();
    let es: Vec<Entity> = d["shapes"].as_array().unwrap().iter().map(|s| ent(&s["entity"])).collect();
    assert_eq!(es, vec![g, far]);
    assert!(d["joints"].as_array().unwrap().is_empty());
    let d = app.call("physics.debug_shapes", json!({"limit": 2})).unwrap();
    assert_eq!(d["truncated"], json!(true));
}

#[test]
fn stats_and_perf_counters() {
    let mut app = app();
    ground(&mut app);
    crate_at(&mut app, "a", 0.0, 0.5);
    run(&mut app, 10);
    let s = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(s["bodies"], json!(2));
    assert_eq!(s["colliders"], json!(2));
    assert_eq!(s["steps"], json!(10));
    assert_eq!(s["by_kind"]["dynamic"], json!(1));
    assert_eq!(s["by_kind"]["fixed"], json!(1));
    assert_eq!(s["rapier"], json!("0.36.1"));
    assert!(s["timing"]["step_ms"]["avg"].as_f64().unwrap() >= 0.0);
    let perf = app.call("perf.stats", json!({})).unwrap().to_string();
    for k in ["physics.step", "physics.bodies", "physics.awake"] {
        assert!(perf.contains(k), "perf.stats lacks {k}: {perf}");
    }
}

// ------------------------------------------------------------------------------------ settings

/// A 2 cm ball drifting at 3 cm/s in zero gravity: whether it falls asleep depends on
/// `length_unit` (rapier's sleep threshold is 0.05 length units per second, drift-based).
fn drifting_ball(app: &mut App) -> Entity {
    zero_g(app);
    spawn(
        app,
        "drifter",
        json!({"physics.RigidBody": {}, "physics.Velocity": {"linvel": [0.03, 0.0]},
               "physics.Collider": {"shape": {"circle": {"radius": 0.01}}}}),
    )
}

#[test]
fn settings_resource_api_and_effect() {
    // Defaults are rapier's; nothing pending.
    let mut app = app();
    let s = app.call("physics.settings", json!({})).unwrap();
    assert_eq!(
        s["settings"],
        json!({"length_unit": 1.0, "num_solver_iterations": 4, "num_internal_pgs_iterations": 1,
               "num_internal_stabilization_iterations": 1, "max_ccd_substeps": 1, "warmstart_joints": false,
               "contact_recycling": true, "substeps": 1, "contact_frequency": 30.0})
    );
    assert_eq!(s["changed"], json!(false));
    assert_eq!(app.world.resource_json("physics.Settings").unwrap(), s["settings"], "registered by NAME, inspectable");
    let st = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(st["settings"], s["settings"]);
    assert_eq!(st["settings_pending"], json!(false));
    assert!((f(&st["integration"]["derived"]["prediction_distance"]) - 0.02).abs() < 1e-7);

    // Same behaviour as before the resource existed: the slow ball falls asleep at length_unit 1.
    let b = drifting_ball(&mut app);
    run(&mut app, 60);
    assert_eq!(body(&mut app, b)["sleeping"], json!(true), "3 cm/s is 'at rest' for 1 m objects");

    // Set through the API: applied at once (derived tolerances scale), bodies woken.
    let mut app = common::app();
    let r = app.call("physics.settings", json!({"length_unit": 0.05, "num_solver_iterations": 8, "warmstart_joints": true})).unwrap();
    assert_eq!(r["changed"], json!(true));
    assert_eq!(r["previous"]["length_unit"], json!(1.0));
    assert_eq!(r["settings"]["num_solver_iterations"], json!(8));
    assert!((f(&r["derived"]["prediction_distance"]) - 0.001).abs() < 1e-7, "{r:#}");
    assert!((f(&r["derived"]["allowed_linear_error"]) - 0.00025).abs() < 1e-8, "{r:#}");
    let st = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(st["integration"]["applied"], r["settings"]);
    let b = drifting_ball(&mut app);
    run(&mut app, 60);
    assert_eq!(body(&mut app, b)["sleeping"], json!(false), "3 cm/s is real motion for 5 cm objects");
    assert!((pos(&app, b)[0] - 0.03).abs() < 1e-3, "{:?}", pos(&app, b));

    // reset: back to rapier defaults (other given fields still apply).
    let r = app.call("physics.settings", json!({"reset": true, "max_ccd_substeps": 2})).unwrap();
    assert_eq!(r["settings"]["length_unit"], json!(1.0));
    assert_eq!(r["settings"]["max_ccd_substeps"], json!(2));
    assert_eq!(r["settings"]["warmstart_joints"], json!(false));

    // Set by NAME like any resource: pending until the next sync, then applied.
    app.call("world.set_resource", json!({"name": "physics.Settings", "pointer": "/length_unit", "value": 0.1})).unwrap();
    let st = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(st["settings_pending"], json!(true));
    run(&mut app, 1);
    let st = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(st["settings_pending"], json!(false));
    assert!((f(&st["integration"]["applied"]["length_unit"]) - 0.1).abs() < 1e-7);
    // The resource validates on write too (no hint-less garbage reaches rapier).
    for bad in [json!({"length_unit": 0.0}), json!({"length_unit": -1.0}), json!({"num_solver_iterations": 0}), json!({"lenght_unit": 1.0})]
    {
        let e = app.call("world.set_resource", json!({"name": "physics.Settings", "value": bad})).unwrap_err();
        assert_eq!(e.code, codes::INVALID_PARAMS, "{bad}: {e}");
    }
    assert!((f(&app.world.resource_json("physics.Settings").unwrap()["length_unit"]) - 0.1).abs() < 1e-7, "unchanged");

    // Snapshot/restore carries the settings and the rapier world that uses them.
    let snap = app.snapshot().unwrap();
    let h = app.state_hash();
    app.call("physics.settings", json!({"length_unit": 0.5})).unwrap();
    app.restore(&snap).unwrap();
    assert_eq!(app.state_hash(), h);
    let st = app.call("physics.stats", json!({})).unwrap();
    assert!((f(&st["settings"]["length_unit"]) - 0.1).abs() < 1e-7);
    assert_eq!(st["settings_pending"], json!(false));
}

#[test]
fn settings_errors_have_hints() {
    let mut app = app();
    for (params, field) in [
        (json!({"length_unit": 0.0}), "length_unit"),
        (json!({"length_unit": -0.05}), "length_unit"),
        (json!({"num_solver_iterations": 0}), "num_solver_iterations"),
        (json!({"num_solver_iterations": 65}), "num_solver_iterations"),
        (json!({"num_internal_pgs_iterations": 0}), "num_internal_pgs_iterations"),
        (json!({"num_internal_stabilization_iterations": 17}), "num_internal_stabilization_iterations"),
        (json!({"max_ccd_substeps": 99}), "max_ccd_substeps"),
    ] {
        let e = fails(&mut app, "physics.settings", params.clone(), codes::INVALID_PARAMS);
        assert_eq!(e.data["field"], json!(field), "{params}: {e}");
        assert!(e.message.contains(field), "{e}");
        assert_eq!(e.data["current"]["length_unit"], json!(1.0), "the current settings are shown");
    }
    let e = fails(&mut app, "physics.settings", json!({"length_unit": 0.0}), codes::INVALID_PARAMS);
    assert!(e.data["hint"].as_str().unwrap().contains("0.05"), "hint suggests a value: {e}");
    fails(&mut app, "physics.settings", json!({"lenght_unit": 0.05}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.settings", json!({"num_solver_iterations": -1}), codes::INVALID_PARAMS);
    // Nothing was changed by the failures.
    assert_eq!(app.call("physics.settings", json!({})).unwrap()["settings"]["length_unit"], json!(1.0));
}

// ------------------------------------------------------------------------------------ API errors

#[test]
fn api_errors_are_structured_with_hints() {
    let mut app = app();
    let g = ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 0.5);
    let plain = spawn(&mut app, "plain", json!({"core.Transform2D": {"pos": [0.0, 0.0]}}));
    let fixed_joint = spawn(&mut app, "fj", json!({"physics.Joint": {"a": g, "b": b, "kind": {"fixed": {}}}}));
    let dead = spawn(&mut app, "dead", json!({}));
    app.call("entity.despawn", json!({"entity": dead})).unwrap();
    // Read-only methods never sync: a body spawned this tick does not exist yet.
    let e = fails(&mut app, "physics.body", json!({"entity": b}), codes::BAD_STATE);
    assert!(e.data["hint"].as_str().unwrap().contains("sim.step"), "not created yet → step hint: {e}");

    // Params: unknown fields, bad values, missing fields.
    fails(&mut app, "physics.raycast", json!({"origin": [0.0, 0.0], "dir": [0.0, -1.0], "maxdist": 3.0}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.raycast", json!({"origin": [0.0, 0.0]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.raycast", json!({"origin": [0.0, 0.0], "dir": [0.0, 0.0]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.raycast", json!({"origin": [0.0, 0.0], "dir": [0.0, -1.0], "max_dist": -1.0}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.raycast", json!({"origin": [0.0, 0.0], "dir": [0.0, -1.0], "mask": 0}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.query_aabb", json!({"min": [1.0, 0.0], "max": [0.0, 1.0]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.query_point", json!({"point": [0.0]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.debug_shapes", json!({"min": [0.0, 0.0]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.debug_shapes", json!({"limit": 0}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.contacts", json!({"limit": 0}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.set_gravity", json!({}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.stats", json!({"verbose": true}), codes::INVALID_PARAMS);

    // Entities: dead, not physical, wrong kind.
    fails(&mut app, "physics.apply_impulse", json!({"entity": dead, "impulse": [1.0, 0.0]}), codes::NOT_FOUND);
    fails(&mut app, "physics.body", json!({"entity": dead}), codes::NOT_FOUND);
    fails(&mut app, "physics.contacts", json!({"entity": dead}), codes::NOT_FOUND);
    fails(&mut app, "physics.apply_impulse", json!({"entity": plain, "impulse": [1.0, 0.0]}), codes::BAD_STATE);
    fails(&mut app, "physics.apply_impulse", json!({"entity": g, "impulse": [1.0, 0.0]}), codes::BAD_STATE);
    fails(&mut app, "physics.apply_impulse", json!({"entity": b}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.set_velocity", json!({"entity": b}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.set_velocity", json!({"entity": g, "linvel": [1.0, 0.0]}), codes::BAD_STATE);
    fails(&mut app, "physics.body", json!({"entity": plain}), codes::BAD_STATE);
    fails(&mut app, "physics.contacts", json!({"entity": plain}), codes::BAD_STATE);

    // Joints.
    fails(&mut app, "physics.joint", json!({"joint": b}), codes::BAD_STATE);
    fails(&mut app, "physics.joint_motor", json!({"joint": b, "target_vel": 1.0}), codes::BAD_STATE);
    fails(&mut app, "physics.joint_motor", json!({"joint": fixed_joint, "target_vel": 1.0}), codes::UNSUPPORTED);
    fails(&mut app, "physics.joint_motor", json!({"joint": fixed_joint}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.joint_motor", json!({"joint": fixed_joint, "remove": true, "target_vel": 1.0}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.joint_motor", json!({"joint": dead, "target_vel": 1.0}), codes::NOT_FOUND);
    fails(&mut app, "physics.joint_motor", json!({"joint": fixed_joint, "stiffness": -1.0}), codes::INVALID_PARAMS);

    // Nothing above changed the simulation.
    run(&mut app, 1);
    assert!(app.last_panic.is_none());
}

#[test]
fn api_methods_are_registered_with_schemas() {
    let app = app();
    let expect = [
        ("physics.raycast", false),
        ("physics.query_point", false),
        ("physics.query_aabb", false),
        ("physics.apply_impulse", true),
        ("physics.set_velocity", true),
        ("physics.set_gravity", true),
        ("physics.settings", true),
        ("physics.joint_motor", true),
        ("physics.joint", false),
        ("physics.contacts", false),
        ("physics.body", false),
        ("physics.stats", false),
        ("physics.debug_shapes", false),
    ];
    for (name, mutates) in expect {
        let info = app.api.info(name).unwrap_or_else(|| panic!("{name} not registered"));
        assert_eq!(info.mutates, mutates, "{name}");
        // physics.stats reports wall-clock step timings and runtime counters (reset on restore):
        // host diagnostics, refused from script hooks (script.eval and the control plane only).
        let host = name == "physics.stats";
        assert_eq!(info.scriptable, !host, "{name}: callable from Lua hooks unless it is a host diagnostic");
        assert_eq!(info.host, host, "{name}");
        assert!(!info.summary.is_empty());
        let schema = info.params.to_string();
        assert!(schema.contains("\"additionalProperties\":false"), "{name}: params must deny unknown fields: {schema}");
        if let Some(props) = info.params.get("properties").and_then(Value::as_object) {
            for (field, s) in props {
                assert!(
                    s.get("description").is_some() || s.get("$ref").is_some() || s.get("allOf").is_some(),
                    "{name}.{field} lacks a doc comment: {s}"
                );
            }
        }
    }
    // Components and the resource are registered by NAME with docs.
    for n in ["physics.RigidBody", "physics.Velocity", "physics.Collider", "physics.MassProps", "physics.Joint"] {
        let info = app.world.registry().info(n).unwrap_or_else(|| panic!("{n} not registered"));
        assert!(!info.doc.is_empty(), "{n} has no doc");
    }
    assert!(app.world.registry().resource_info("physics.World").is_some());
    let settings = app.world.registry().resource_info("physics.Settings").expect("physics.Settings registered");
    assert!(!settings.doc.is_empty());
    assert!(settings.schema().as_value().to_string().contains("length_unit"));
    let e = app.world.resource_json("physics.World").expect_err("physics.World is opaque");
    assert!(e.to_string().contains("opaque"));
}

// ------------------------------------------------------------------------------------ robustness

/// Degenerate polygons (coincident, nearly coincident or collinear points) used to make parry's
/// convex hull panic inside physics.sync, leaking an untracked rapier body every tick. Component
/// data is rejected up front; a cooked asset part becomes a collider error; no panic, no leak.
#[test]
fn degenerate_polygons_are_rejected_without_panics() {
    let mut app = app();
    let bad = [
        json!({"polygon": {"points": [[1.0, 1.0], [1.0, 1.0], [1.0, 1.0]]}}),
        json!({"polygon": {"points": [[0.0, 0.0], [1e-9, 0.0], [0.0, 1e-9]]}}),
        json!({"polygon": {"points": [[0.0, 0.0], [1.0, 1.0], [2.0, 2.0], [3.0, 3.0]]}}),
        json!({"convex_parts": {"parts": [[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], [[5.0, 5.0], [5.0, 5.0], [5.0, 5.0]]]}}),
    ];
    for shape in bad {
        let e = app
            .call("entity.spawn", json!({"components": {"physics.RigidBody": {}, "physics.Collider": {"shape": shape.clone()}}}))
            .expect_err(&format!("{shape} should be rejected"));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{shape}: {e}");
    }
    // Small but well-formed polygons (cooked CAD parts are millimetre-sized) stay valid.
    let small = spawn(
        &mut app,
        "small",
        json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"polygon": {"points": [[0.0, 0.0], [1e-3, 0.0], [0.0, 1e-3]]}}}}),
    );
    // A cooked collider asset (mods, hot reload, inserted data) with a degenerate part.
    app.world
        .runtime_mut::<gv_assets::Assets>()
        .unwrap()
        .insert_collider("test:/flat.gvcol", gv_assets::Collider2D { convex_parts: vec![vec![[2.0, 2.0]; 3]], ..Default::default() })
        .unwrap();
    let flat = spawn(
        &mut app,
        "flat",
        json!({"core.Transform2D": {"pos": [5.0, 0.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"asset": {"path": "test:/flat.gvcol"}}}}),
    );
    run(&mut app, 3);
    let b = body(&mut app, flat);
    assert_eq!(b["collider"]["status"], json!("error"), "{b}");
    assert!(b["collider"]["message"].as_str().unwrap().contains("coincident"), "{b}");
    assert_eq!(body(&mut app, small)["collider"]["status"], json!("ready"));
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["bodies"], json!(2), "one rapier body per entity: {stats}");
}

/// A rapier body that no entity owns (left behind by an older build's failed sync, e.g. inside a
/// saved snapshot) is removed by the next sync instead of colliding invisibly forever.
#[test]
fn orphan_rapier_bodies_are_swept() {
    let mut app = app();
    ground(&mut app);
    run(&mut app, 1);
    app.world.resource_mut::<gv_physics::PhysicsState>().world.insert_body(rapier2d::prelude::RigidBodyBuilder::dynamic());
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["bodies"], json!(2));
    run(&mut app, 1);
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["bodies"], json!(1));
}

/// Moving the centre of mass of a body that rests in contact acts at once (rapier recycles
/// contacts and treats mass changes as safe for that, keeping the old centre in the solver).
#[test]
fn mass_props_edit_on_a_resting_body_takes_effect() {
    let mut app = app();
    ground(&mut app);
    let b = spawn(
        &mut app,
        "box",
        json!({"core.Transform2D": {"pos": [0.0, 0.5]}, "physics.RigidBody": {"can_sleep": false},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
    );
    run(&mut app, 60);
    assert!(tf(&app, b).rot.abs() < 1e-3);
    app.call("entity.set", json!({"entity": b, "components": {"physics.MassProps": {"mass": 1.0, "center": [3.0, 0.0]}}})).unwrap();
    run(&mut app, 90);
    let rot = tf(&app, b).rot;
    assert!(rot.abs() > 1.0, "centre of mass 3 m outside the support: the box must tip over, rot {rot}");
}

/// Values that make rapier's state non-finite are rejected (components and API).
#[test]
fn extreme_physics_values_are_rejected() {
    let mut app = app();
    let bad = [
        json!({"physics.MassProps": {"mass": 1e-45}}),
        json!({"physics.MassProps": {"mass": 1e30}}),
        json!({"physics.MassProps": {"mass": 1.0, "inertia": 1e-45}}),
        json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "density": 1e38}}),
        json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "density": 1e-45}}),
        json!({"physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "restitution": 2.0}}),
    ];
    for comps in bad {
        let e = app.call("entity.spawn", json!({"components": comps.clone()})).expect_err(&format!("{comps} should be rejected"));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{comps}: {e}");
    }
    // The documented edges stay valid: massless collider, perfectly elastic, explicit zero inertia.
    let ok = spawn(
        &mut app,
        "ok",
        json!({"physics.RigidBody": {}, "physics.MassProps": {"mass": 2.0, "inertia": 0.0},
               "physics.Collider": {"shape": {"circle": {"radius": 1.0}}, "density": 0.0, "restitution": 1.0}}),
    );
    run(&mut app, 1);
    fails(&mut app, "physics.set_gravity", json!({"gravity": [0.0, -3e38]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.set_velocity", json!({"entity": ok, "linvel": [1e30, 0.0]}), codes::INVALID_PARAMS);
    fails(&mut app, "physics.set_velocity", json!({"entity": ok, "angvel": -1e30}), codes::INVALID_PARAMS);
    let g = v2(&app.call("physics.stats", json!({})).unwrap()["gravity"]);
    assert!((g[1] + 9.81).abs() < 1e-5 && g[0] == 0.0, "gravity unchanged: {g:?}");
}

/// rapier disables ("quarantines") a body whose state became non-finite. physics.body and
/// physics.stats report it, and the next external edit of its physics components re-enables it.
#[test]
fn quarantined_bodies_are_reported_and_recover() {
    let mut app = app();
    ground(&mut app);
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, 3.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    run(&mut app, 1);
    // No API call lets a velocity that is not a number through (physics.apply_impulse refuses an
    // impulse that would overflow it): this one is written from Rust, as a system's bug would.
    app.world.insert(ball, gv_physics::Velocity { linvel: [f32::INFINITY, 0.0], angvel: 0.0 });
    run(&mut app, 2);
    let b = body(&mut app, ball);
    assert_eq!(b["quarantined"], json!(true), "{b}");
    assert_eq!(b["enabled"], json!(false), "{b}");
    assert!(b["quarantine_hint"].as_str().unwrap().contains("re-enable"), "{b}");
    let stats = app.call("physics.stats", json!({})).unwrap();
    let q = stats["quarantined"].as_array().unwrap();
    assert_eq!(q.len(), 1, "{stats}");
    assert_eq!(ent(&q[0]["entity"]), ball);
    let p = pos(&app, ball);
    assert!(p[0].is_finite() && p[1].is_finite(), "core.Transform2D keeps the last finite pose: {p:?}");
    // Teleport it: re-enabled and simulated again (it falls onto the ground and rests).
    app.call("entity.patch", json!({"entity": ball, "component": "core.Transform2D", "pointer": "/pos", "value": [0.0, 3.0]})).unwrap();
    run(&mut app, 120);
    let b = body(&mut app, ball);
    assert_eq!(b["quarantined"], json!(false), "{b}");
    assert_eq!(b["enabled"], json!(true), "{b}");
    assert!(b["quarantine_hint"].is_null(), "{b}");
    let p = pos(&app, ball);
    assert!((p[1] - 0.5).abs() < 0.05 && p[0].abs() < 1e-3, "ball should rest on the ground again: {p:?}");
    assert!(app.call("physics.stats", json!({})).unwrap()["quarantined"].as_array().unwrap().is_empty());
}

/// Every `sim.step {...}` that a physics hint or error suggests is a call sim.step accepts.
#[test]
fn suggested_step_calls_are_valid() {
    let mut app = app();
    let g = ground(&mut app);
    let b = crate_at(&mut app, "box", 0.0, 0.5);
    let j = spawn(&mut app, "weld", json!({"physics.Joint": {"a": g, "b": b, "kind": {"fixed": {}}}}));
    let e = fails(&mut app, "physics.body", json!({"entity": b}), codes::BAD_STATE);
    let joint = app.call("physics.joint", json!({"joint": j})).unwrap();
    for text in [e.data["hint"].as_str().unwrap(), joint["error"].as_str().unwrap()] {
        let at = text.find("sim.step {").unwrap_or_else(|| panic!("no sim.step suggestion in {text:?}"));
        let rest = &text[at + "sim.step ".len()..];
        let params: Value = serde_json::from_str(&rest[..=rest.find('}').unwrap()]).unwrap();
        app.call("sim.step", params.clone()).unwrap_or_else(|err| panic!("suggested sim.step {params} is rejected: {err}"));
    }
    assert_eq!(body(&mut app, b)["collider"]["status"], json!("ready"));
    assert!(app.call("physics.joint", json!({"joint": j})).unwrap()["error"].is_null());
}

/// `signals: false` also silences the end events of the entity's own collider when it is rebuilt
/// (a shape edit) or removed; the other entity still hears it go.
#[test]
fn signals_false_also_silences_removal_events() {
    let mut app = app();
    let g = ground(&mut app);
    let quiet = spawn(
        &mut app,
        "quiet",
        json!({"core.Transform2D": {"pos": [0.0, 0.5]}, "physics.RigidBody": {},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}, "signals": false}}),
    );
    run(&mut app, 60);
    let ends = signals(&app).count(g, "contact_end");
    app.call(
        "entity.patch",
        json!({"entity": quiet, "component": "physics.Collider", "pointer": "/shape", "value": {"cuboid": {"half_extents": [0.6, 0.5]}}}),
    )
    .unwrap();
    run(&mut app, 5);
    app.call("entity.remove", json!({"entity": quiet, "components": ["physics.Collider"]})).unwrap();
    run(&mut app, 5);
    let log = signals(&app);
    assert_eq!(log.count(quiet, "contact_end") + log.count(quiet, "contact_begin"), 0, "{:?}", log.by_entity);
    assert_eq!(log.count(g, "contact_end"), ends + 2, "the ground hears both old colliders go: {:?}", log.by_entity);
    assert_eq!(log.last(g, "contact_end").unwrap()["removed"], json!(true));
}

/// physics.Velocity reads zero once the body is fixed (explicitly, or implicitly by removing
/// physics.RigidBody), like the rapier body.
#[test]
fn velocity_component_is_zeroed_when_the_body_becomes_fixed() {
    let mut app = app();
    let comps = json!({"physics.RigidBody": {}, "physics.Velocity": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}});
    let a = spawn(&mut app, "a", comps.clone());
    let b = spawn(&mut app, "b", comps);
    run(&mut app, 20);
    for e in [a, b] {
        assert!(app.world.get_cloned::<gv_physics::Velocity>(e).unwrap().linvel[1] < -1.0);
    }
    app.call("entity.patch", json!({"entity": a, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"})).unwrap();
    app.call("entity.remove", json!({"entity": b, "components": ["physics.RigidBody"]})).unwrap();
    run(&mut app, 10);
    for e in [a, b] {
        assert_eq!(app.world.get_cloned::<gv_physics::Velocity>(e).unwrap(), gv_physics::Velocity::default(), "{e}");
        assert_eq!(v2(&body(&mut app, e)["linvel"]), [0.0, 0.0]);
    }
}

/// agent-friction #12: physics.contacts lags core.Transform2D by one step because rapier finds
/// contacts at the start of its step, from the poses before the step moves the bodies (see
/// physics.md "Contacts are one step behind the poses"). Pinned here with teleports between ticks.
#[test]
fn contacts_are_one_step_behind_the_poses() {
    let mut app = app();
    zero_g(&mut app);
    let g = ground(&mut app); // top face at y = 0
    let ball = spawn(
        &mut app,
        "ball",
        json!({"core.Transform2D": {"pos": [0.0, 0.49]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    let pairs = |app: &mut App| -> Vec<(Entity, Entity)> {
        let c = app.call("physics.contacts", json!({})).unwrap();
        c["contacts"].as_array().unwrap().iter().map(|p| (ent(&p["a"]), ent(&p["b"]))).collect()
    };
    assert!(pairs(&mut app).is_empty(), "no step yet: no narrow phase");
    run(&mut app, 1);
    assert_eq!(pairs(&mut app), vec![(g, ball)], "the first step starts with them touching");
    // teleported far away between ticks: the pose moved, the contact list is from the last step
    app.call("entity.set", json!({"entity": ball, "components": {"core.Transform2D": {"pos": [0.0, 10.0]}}})).unwrap();
    assert_eq!(pairs(&mut app), vec![(g, ball)], "still the pair the last step found");
    run(&mut app, 1);
    assert!(pairs(&mut app).is_empty(), "the next step starts with them apart");
    // and back: listed again only after the next step
    app.call("entity.set", json!({"entity": ball, "components": {"core.Transform2D": {"pos": [3.0, 0.49]}}})).unwrap();
    assert!(pairs(&mut app).is_empty());
    run(&mut app, 1);
    assert_eq!(pairs(&mut app), vec![(g, ball)]);
}

/// physics-8 edge: a non-zero physics.Velocity written to a body that is already fixed used to
/// stay in the component (the body did not move, the component said it did). It is reset to zero
/// at the next sync, with a warning; edits that make the body movable in the same tick apply.
#[test]
fn velocity_written_to_a_fixed_body_is_reset() {
    let mut app = app();
    zero_g(&mut app);
    let e = spawn(
        &mut app,
        "post",
        json!({"core.Transform2D": {"pos": [2.0, 1.0]}, "physics.RigidBody": {"kind": "fixed"}, "physics.Velocity": {},
               "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    let implicit = spawn(
        &mut app,
        "wall",
        json!({"core.Transform2D": {"pos": [-2.0, 1.0]}, "physics.Velocity": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    run(&mut app, 2);
    let cursor = gv_core::log::cursor();
    for x in [e, implicit] {
        app.call("entity.set", json!({"entity": x, "components": {"physics.Velocity": {"linvel": [3.0, 0.0], "angvel": 1.0}}})).unwrap();
    }
    run(&mut app, 5);
    for (x, at) in [(e, [2.0, 1.0]), (implicit, [-2.0, 1.0])] {
        assert_eq!(app.world.get_cloned::<gv_physics::Velocity>(x).unwrap(), gv_physics::Velocity::default(), "{x}");
        assert_eq!(pos(&app, x), at, "a fixed body does not move");
        assert_eq!(v2(&body(&mut app, x)["linvel"]), [0.0, 0.0]);
    }
    let warn = app.call("log.tail", json!({"after": cursor, "level": "warn", "target": "physics", "limit": 1000})).unwrap();
    let msgs: Vec<&str> = warn["records"].as_array().unwrap().iter().filter_map(|r| r["msg"].as_str()).collect();
    for x in [e, implicit] {
        let ours = format!("entity {x}: physics.Velocity");
        assert!(msgs.iter().any(|m| m.starts_with(&ours) && m.contains("fixed body was reset to zero")), "{x}: {msgs:?}");
    }
    // writing zero again is quiet; becoming dynamic in the same tick as the write applies it
    app.call("entity.patch", json!({"entity": e, "component": "physics.RigidBody", "pointer": "/kind", "value": "dynamic"})).unwrap();
    app.call("entity.patch", json!({"entity": e, "component": "physics.Velocity", "pointer": "/linvel", "value": [1.0, 0.0]})).unwrap();
    run(&mut app, 60);
    assert!((pos(&app, e)[0] - 3.0).abs() < 1e-3, "moved 1 m in 1 s: {:?}", pos(&app, e));
    assert_eq!(app.world.get_cloned::<gv_physics::Velocity>(e).unwrap().linvel, [1.0, 0.0]);
}

/// Huge but finite direction vectors are normalized, not turned into zero vectors by an f32
/// overflow of x² + y².
#[test]
fn huge_direction_vectors_are_normalized() {
    fn slide(axis: [f32; 2]) -> [f32; 2] {
        let mut app = app();
        let anchor = spawn(&mut app, "anchor", json!({"physics.RigidBody": {"kind": "fixed"}}));
        let slider =
            spawn(&mut app, "slider", json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.2}}}}));
        let j = spawn(&mut app, "rail", json!({"physics.Joint": {"a": anchor, "b": slider, "kind": {"prismatic": {"axis": axis}}}}));
        run(&mut app, 60);
        let info = app.call("physics.joint", json!({"joint": j})).unwrap();
        assert!(info["error"].is_null(), "axis {axis:?}: {info}");
        pos(&app, slider)
    }
    let unit = slide([1.0, 1.0]);
    assert!(unit[1] < -0.5 && (unit[0] - unit[1]).abs() < 1e-3, "slides down the diagonal rail: {unit:?}");
    assert_eq!(slide([3e38, 3e38]), unit, "a huge axis is the same direction");

    let mut app = app();
    ground(&mut app);
    run(&mut app, 1);
    let r = app.call("physics.raycast", json!({"origin": [0.0, 10.0], "dir": [0.0, -3e38]})).unwrap();
    assert!((f(&r["hit"]["distance"]) - 10.0).abs() < 1e-4, "{r}");
}

/// After a hot reload of a collider asset, existing bodies keep the old shape: physics.body and
/// physics.stats say so (with the generations), and re-adding the collider picks up the new one.
#[test]
fn stale_asset_colliders_are_reported_after_a_reload() {
    let mut app = app();
    zero_g(&mut app);
    let insert = |app: &mut App, outer: f32| {
        let c = gv_assets::Collider2D { convex_parts: ring_parts(1.0, outer), ..Default::default() };
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_collider("test:/part.gvcol", c).unwrap();
    };
    let part = json!({"physics.RigidBody": {}, "physics.Collider": {"shape": {"asset": {"path": "test:/part.gvcol"}}}});
    insert(&mut app, 1.4);
    let old = spawn(&mut app, "old", part.clone());
    run(&mut app, 1);
    let a = body(&mut app, old)["collider"]["asset"].clone();
    assert_eq!(a["stale"], json!(false), "{a}");
    assert_eq!(a["built_generation"], a["current_generation"], "{a}");
    assert!(a["hint"].is_null(), "{a}");

    insert(&mut app, 2.0);
    let new = spawn(&mut app, "new", part.clone());
    run(&mut app, 1);
    let a = body(&mut app, old)["collider"]["asset"].clone();
    assert_eq!(a["stale"], json!(true), "{a}");
    assert!(a["hint"].as_str().unwrap().contains("entity.remove"), "{a}");
    assert_eq!(body(&mut app, new)["collider"]["asset"]["stale"], json!(false));
    let stats = app.call("physics.stats", json!({})).unwrap();
    let stale = stats["stale_colliders"].as_array().unwrap();
    assert_eq!(stale.len(), 1, "{stats}");
    assert_eq!(ent(&stale[0]["entity"]), old);

    // Re-adding the collider (as the hint says) rebuilds it from the new data.
    app.call("entity.remove", json!({"entity": old, "components": ["physics.Collider"]})).unwrap();
    run(&mut app, 1);
    app.call("entity.set", json!({"entity": old, "components": {"physics.Collider": part["physics.Collider"]}})).unwrap();
    run(&mut app, 1);
    let b = body(&mut app, old);
    assert_eq!(b["collider"]["asset"]["stale"], json!(false), "{b}");
    assert_eq!(b["mass"], body(&mut app, new)["mass"]);
    assert!(app.call("physics.stats", json!({})).unwrap()["stale_colliders"].as_array().unwrap().is_empty());
}

/// Inside a tick, what a query sees does not depend on whether an unrelated caller made a
/// mutating physics.* call earlier in the same tick: queries apply pending edits first too.
/// Read-only callers (a script's top-level code, which runs again after a restore) never sync:
/// they see the last synced state and leave the run exactly as without the call.
#[test]
fn in_tick_queries_do_not_depend_on_unrelated_calls() {
    #[derive(Clone, Copy, PartialEq)]
    enum Ray {
        None,
        Normal,
        ReadOnly,
    }
    fn ray_after_teleport(kick: bool, ray: Ray) -> (f32, u64) {
        let mut app = app();
        zero_g(&mut app);
        let target = spawn(
            &mut app,
            "target",
            json!({"core.Transform2D": {"pos": [0.0, 10.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}),
        );
        let ball = spawn(
            &mut app,
            "ball",
            json!({"core.Transform2D": {"pos": [20.0, -20.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
        );
        run(&mut app, 1);
        let seen = std::rc::Rc::new(std::cell::Cell::new(f32::NAN));
        let mut once = [true; 3];
        app.add_system(gv_core::Stage::Tick, "test.teleport", 100, move |app| {
            if std::mem::take(&mut once[0]) {
                app.world.store_mut::<Transform2D>().get_mut(target).unwrap().pos = [-30.0, 10.0];
                // A body spawned in the same tick: an early sync would create it first.
                spawn(app, "late", json!({"core.Transform2D": {"pos": [5.0, -20.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}));
            }
        });
        if kick {
            app.add_system(gv_core::Stage::Tick, "test.unrelated_kick", 101, move |app| {
                if std::mem::take(&mut once[1]) {
                    app.call("physics.apply_impulse", json!({"entity": ball, "impulse": [0.0, 1.0]})).unwrap();
                }
            });
        }
        let out = seen.clone();
        app.add_system(gv_core::Stage::Tick, "test.ray", 102, move |app| {
            if ray != Ray::None && std::mem::take(&mut once[2]) {
                let params = json!({"origin": [-40.0, 10.0], "dir": [1.0, 0.0]});
                let r =
                    if ray == Ray::ReadOnly { app.call_read_only("physics.raycast", params) } else { app.call("physics.raycast", params) };
                out.set(f(&r.unwrap()["hit"]["distance"]));
            }
        });
        run(&mut app, 2);
        (seen.get(), app.state_hash())
    }
    let (alone, _) = ray_after_teleport(false, Ray::Normal);
    assert!((alone - 9.5).abs() < 1e-4, "the raycast sees the box teleported earlier in the tick: {alone}");
    assert_eq!(ray_after_teleport(true, Ray::Normal).0, alone);

    let (stale, hash) = ray_after_teleport(false, Ray::ReadOnly);
    assert!((stale - 39.5).abs() < 1e-4, "a read-only caller sees the last synced pose: {stale}");
    assert_eq!(hash, ray_after_teleport(false, Ray::None).1, "a read-only query leaves no trace in the run");
}
