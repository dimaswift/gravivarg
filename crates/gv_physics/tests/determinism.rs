//! Determinism contract of gv_physics. Run natively (`cargo test -p gv_physics`) AND under node
//! (`cargo wtest -p gv_physics`): the golden hash must be identical on both.
mod common;
use common::*;
use gv_core::json;

fn demo_app() -> gv_core::App {
    let mut app = app();
    build_demo(&mut app);
    app
}

/// The demo after DEMO_TICKS: the state hash covers every component, the rapier world (postcard)
/// and the folded signal log.
#[test]
fn golden_state_hash_matches_across_platforms() {
    let mut app = demo_app();
    run(&mut app, DEMO_TICKS);
    let h = app.state_hash_hex();
    let log = signals(&app);
    eprintln!("golden hash = {h} (signals: {}, signal hash {:016x})", log.count, log.hash);
    assert_eq!(h, GOLDEN, "state hash changed: determinism broken or the demo/physics changed (update GOLDEN only if intended)");
}
const GOLDEN: &str = "e74ca1b70d27844d";

/// Two independent runs in one process agree (no hidden global state, HashMap order, time...).
#[test]
fn two_runs_agree() {
    let mut a = demo_app();
    let mut b = demo_app();
    for _ in 0..6 {
        run(&mut a, DEMO_TICKS / 6);
        run(&mut b, DEMO_TICKS / 6);
        assert_eq!(a.state_hash(), b.state_hash(), "diverged by tick {}", a.world.tick);
    }
}

/// Snapshot mid-sim (before the scripted despawn/teleport/joint-break events), keep going, then
/// restore and replay: the continuation is byte-exact. Also restores into a FRESH app (new
/// process / other machine case).
#[test]
fn snapshot_restore_continues_byte_exactly() {
    let mut app = demo_app();
    run(&mut app, 100);
    let snap = app.snapshot().expect("snapshot");
    let at_snap = app.state_hash();
    run(&mut app, DEMO_TICKS - 100);
    let straight_hash = app.state_hash();
    let straight_bytes = app.snapshot().unwrap();

    app.restore(&snap).expect("restore");
    assert_eq!(app.state_hash(), at_snap, "restore did not reproduce the snapshot");
    run(&mut app, DEMO_TICKS - 100);
    assert_eq!(app.state_hash(), straight_hash, "continuation after restore diverged");
    assert_eq!(app.snapshot().unwrap(), straight_bytes, "continuation is not byte-exact");

    // Fresh app: same plugins (+ the demo script), no scene; the snapshot carries everything,
    // including asset-built colliders.
    let mut fresh = app_for_restore();
    fresh.restore(&snap).expect("restore into fresh app");
    assert_eq!(fresh.state_hash(), at_snap);
    run(&mut fresh, DEMO_TICKS - 100);
    assert_eq!(fresh.state_hash(), straight_hash, "fresh-app continuation diverged");
}

fn app_for_restore() -> gv_core::App {
    let mut app = app();
    app.add_plugin(DemoScript);
    app
}

/// Snapshot taken right after a teleport and a velocity write but BEFORE the next tick: pending
/// external edits are part of the snapshot (sync bookkeeping is serialized).
#[test]
fn snapshot_with_pending_external_edits() {
    let mut app = demo_app();
    run(&mut app, 40);
    let ball = named(&app, "ball_slab");
    app.call("entity.patch", json!({"entity": ball, "component": "core.Transform2D", "pointer": "/pos/0", "value": -6.0})).unwrap();
    let wheel = named(&app, "wheel");
    app.call("entity.patch", json!({"entity": wheel, "component": "physics.Velocity", "pointer": "/angvel", "value": -4.0})).unwrap();
    let snap = app.snapshot().unwrap();
    run(&mut app, 80);
    let h = app.state_hash();
    app.restore(&snap).unwrap();
    run(&mut app, 80);
    assert_eq!(app.state_hash(), h);
}

/// snapshot.export {full: true} JSON (physics.World as base64 postcard) → snapshot.import → the
/// continuation equals the straight run.
#[test]
fn full_json_export_import_roundtrip_is_exact() {
    let mut app = demo_app();
    run(&mut app, 120);
    let exported = app.call("snapshot.export", json!({"format": "json", "full": true})).unwrap();
    assert!(exported["resources"]["physics.World"]["postcard_base64"].is_string(), "physics.World must export as base64 postcard");
    run(&mut app, 120);
    let straight = app.state_hash();
    app.call("snapshot.import", json!({"format": "json", "data": exported})).unwrap();
    run(&mut app, 120);
    assert_eq!(app.state_hash(), straight);
}

/// Compact JSON (physics.World elided as "<opaque>") imported into an engine whose physics world
/// is a different one imports as a default world (never the importer's own); physics rebuilds
/// every body from the components at the next sync and keeps simulating (not bit-exact, but
/// sane), and the import reply says so. Re-importing into the unchanged exporter stays exact.
#[test]
fn compact_json_import_rebuilds_from_components() {
    let mut src = demo_app();
    run(&mut src, 60);
    let compact = src.call("snapshot.export", json!({"format": "json"})).unwrap();
    assert_eq!(compact["resources"]["physics.World"], json!("<opaque>"));
    let h = src.state_hash();
    src.call("snapshot.import", json!({"format": "json", "data": compact.clone()})).unwrap();
    assert_eq!(src.state_hash(), h, "same engine, unchanged physics world: exact");

    let top = named(&src, "stack_5");
    let before = pos(&src, top);
    let mut app = demo_app();
    let r = app.call("snapshot.import", json!({"format": "json", "data": compact})).unwrap();
    assert!(r["notes"].to_string().contains("rebuilt from components"), "{r}");
    run(&mut app, 30);
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert!(stats["bodies"].as_u64().unwrap() > 20, "bodies were not rebuilt: {stats}");
    assert!(stats["joints"].as_u64().unwrap() >= 6, "joints were not rebuilt: {stats}");
    let after = pos(&app, top);
    assert!(dist(before, after) < 0.5, "stack top jumped: {before:?} -> {after:?}");
}

/// What the demo is supposed to show actually happens.
#[test]
fn demo_behaves() {
    let mut app = demo_app();
    run(&mut app, 60);
    // Gear A is driven at +2 rad/s; gear B is driven through the teeth in the opposite direction.
    let gear_a = named(&app, "gear_a");
    let gear_b = named(&app, "gear_b");
    let rot_a0 = tf(&app, gear_a).rot;
    let rot_b0 = tf(&app, gear_b).rot;
    run(&mut app, 60);
    let da = tf(&app, gear_a).rot - rot_a0;
    let db = tf(&app, gear_b).rot - rot_b0;
    assert!(da > 1.5, "gear A should turn ~2 rad in 1 s, turned {da}");
    assert!(db < -0.5, "gear B should counter-rotate via the teeth, turned {db}");

    run(&mut app, DEMO_TICKS - 120);
    let log = signals(&app);
    // Washer: ball_hole fell THROUGH the hole (and through the sensor) onto the ground.
    let ball_hole = named(&app, "ball_hole");
    let sensor = named(&app, "sensor");
    let ground = named(&app, "ground");
    assert!(pos(&app, ball_hole)[1] < 1.0, "ball over the hole should fall through: {:?}", pos(&app, ball_hole));
    assert!(log.count(ball_hole, "sensor_enter") >= 1 && log.count(ball_hole, "sensor_exit") >= 1, "{:?}", log.by_entity);
    assert!(log.count(sensor, "sensor_enter") >= 2, "sensor saw both balls: {:?}", log.by_entity);
    assert!(log.count(ground, "contact_begin") >= 1);
    // The teleported ball_slab also fell through after the teleport at tick 150.
    let ball_slab = named(&app, "ball_slab");
    assert!(pos(&app, ball_slab)[1] < 1.0, "teleported ball should fall through the hole: {:?}", pos(&app, ball_slab));
    let begin = log.last(ball_slab, "contact_begin").expect("ball_slab touched something");
    for k in ["other", "point", "normal", "impulse"] {
        assert!(begin.get(k).is_some(), "contact data lacks {k}: {begin}");
    }
    // Captive ball stays inside the closed ring's hole.
    let ring = pos(&app, named(&app, "ring"));
    let captive = pos(&app, named(&app, "captive"));
    assert!(dist(ring, captive) < 1.0, "captive ball escaped the ring: ring {ring:?} ball {captive:?}");
    // Elevator: servo target 5 m, limit 2 m → platform at anchor 1 + 2 = 3 (y).
    let platform = pos(&app, named(&app, "platform"));
    assert!((platform[1] - 3.0).abs() < 0.05 && (platform[0] - 16.0).abs() < 0.01, "platform at {platform:?}");
    // Rider was lifted.
    assert!(pos(&app, named(&app, "rider"))[1] > 3.0);
    // Crank wheel keeps turning: continuous rotation (> 2 pi accumulated, no wrap).
    let wheel = named(&app, "wheel");
    assert!(tf(&app, wheel).rot > 10.0, "wheel rot {}", tf(&app, wheel).rot);
    // stack_2 was despawned at tick 90: everything above fell; its body is gone.
    assert!(app.world.find_by_name("stack_2").is_empty());
    let top = pos(&app, named(&app, "stack_5"));
    assert!(top[1] < 5.0, "boxes above the removed one should have dropped: {top:?}");
    // rod_joint despawned → joint gone; the others remain.
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["joints"], json!(6), "{stats}");
    assert_eq!(stats["gravity"], json!([0.5, -6.0]));
    assert!(stats["collider_errors"].as_array().unwrap().is_empty(), "{stats}");
    assert!(stats["joint_errors"].as_array().unwrap().is_empty(), "{stats}");
    // Piston stayed within its prismatic limits [-1.3, 0.1] around x = 11.6.
    let piston = pos(&app, named(&app, "piston"));
    assert!(piston[0] > 11.6 - 1.3 - 0.05 && piston[0] < 11.6 + 0.1 + 0.05, "piston {piston:?}");
}

/// A physics.World written by another rapier version / STATE_FORMAT is rebuilt from components
/// at the next sync. The rebuild is reported (physics.stats.rebuild), bodies with
/// physics.Velocity keep their velocity, and exporting again before that sync keeps the foreign
/// envelope (so the next import still rebuilds instead of losing the bodies).
#[test]
fn foreign_physics_world_is_rebuilt_and_reported() {
    let mut app = app();
    app.call("physics.set_gravity", json!({"gravity": [0.0, 0.0]})).unwrap();
    let circle = json!({"circle": {"radius": 0.5}});
    let tracked = spawn(
        &mut app,
        "tracked",
        json!({"physics.RigidBody": {}, "physics.Velocity": {"linvel": [3.0, 0.0], "angvel": 2.0}, "physics.Collider": {"shape": circle}}),
    );
    let plain = spawn(
        &mut app,
        "plain",
        json!({"core.Transform2D": {"pos": [5.0, 0.0]}, "physics.RigidBody": {}, "physics.Collider": {"shape": circle}}),
    );
    run(&mut app, 1);
    app.call("physics.set_velocity", json!({"entity": plain, "linvel": [1.0, 0.0]})).unwrap();
    run(&mut app, 10);
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["rebuilt_from_components"], json!(false));
    assert!(stats["rebuild"].is_null(), "{stats}");

    let mut exported = app.call("snapshot.export", json!({"format": "json", "full": true})).unwrap();
    exported["resources"]["physics.World"]["rapier"] = json!("0.0.0-other");
    app.call("snapshot.import", json!({"format": "json", "data": exported})).unwrap();
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["rebuilt_from_components"], json!(true), "{stats}");
    assert_eq!(stats["rebuild"], json!({"format": gv_physics::STATE_FORMAT, "rapier": "0.0.0-other", "pending": true}));
    // Not rebuilt yet: a re-export still carries the foreign envelope (and so does a re-import).
    let again = app.call("snapshot.export", json!({"format": "json", "full": true})).unwrap();
    assert_eq!(again["resources"]["physics.World"]["rapier"], json!("0.0.0-other"));
    app.call("snapshot.import", json!({"format": "json", "data": again})).unwrap();
    assert_eq!(app.call("physics.stats", json!({})).unwrap()["rebuild"]["pending"], json!(true));

    run(&mut app, 1);
    let stats = app.call("physics.stats", json!({})).unwrap();
    assert_eq!(stats["rebuild"]["pending"], json!(false), "{stats}");
    assert_eq!(stats["bodies"], json!(2), "{stats}");
    let b = app.call("physics.body", json!({"entity": tracked})).unwrap();
    assert_eq!(b["linvel"], json!([3.0, 0.0]), "physics.Velocity survives the rebuild: {b}");
    assert_eq!(b["angvel"], json!(2.0), "{b}");
    // Documented loss: a body without physics.Velocity restarts at rest.
    let b = app.call("physics.body", json!({"entity": plain})).unwrap();
    assert_eq!(b["linvel"], json!([0.0, 0.0]), "{b}");
    // After the rebuild the world is native again: exports carry this build's rapier.
    let native = app.call("snapshot.export", json!({"format": "json", "full": true})).unwrap();
    assert_eq!(native["resources"]["physics.World"]["rapier"], json!(rapier2d::VERSION));
}
