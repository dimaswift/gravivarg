//! Collider assets and the loading gate, with package files on disk: a corrupt `.gvcol` fails
//! (collider status "error") instead of holding the gate, and a collider asset introduced by the
//! control plane is loaded before the next tick. Native and `cargo wtest -p gv_physics`.
use gv_assets::types::{Collider2D, encode_collider};
use gv_core::{App, Entity, codes, json};
use gv_physics::PhysicsPlugin;
use serde_json::Value;
use std::path::PathBuf;

fn square() -> Vec<u8> {
    let parts = vec![vec![[-0.25, -0.25], [0.25, -0.25], [0.25, 0.25], [-0.25, 0.25]]];
    encode_collider(&Collider2D { convex_parts: parts, ..Default::default() })
}

/// Package `pk` (fresh, under the cargo tmp dir) with a good and a corrupt collider.
fn root(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_physics").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("pk/colliders");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(root.join("pk/package.toml"), "[package]\nid = \"pk\"\nversion = \"1.0.0\"\n").unwrap();
    std::fs::write(d.join("good.gvcol"), square()).unwrap();
    std::fs::write(d.join("bad.gvcol"), b"GVCOL001garbage").unwrap();
    root
}

fn new_app(root: PathBuf) -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(gv_assets::AssetsPlugin { roots: vec![root] });
    app.add_plugin(PhysicsPlugin::default());
    settle(&mut app);
    app.call(
        "entity.spawn",
        json!({"name": "ground", "components": {"core.Transform2D": {"pos": [0.0, -0.5]},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [10.0, 0.5]}}}}}),
    )
    .unwrap();
    app
}

/// Let IO complete (an engine frame between calls).
fn settle(app: &mut App) {
    for _ in 0..10_000 {
        gv_assets::pump(app);
        if gv_assets::sim_pending(app) == 0 {
            return;
        }
        #[cfg(not(target_os = "emscripten"))]
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    panic!("assets did not settle");
}

fn gear(path: &str) -> Value {
    json!({"core.Transform2D": {"pos": [0.0, 0.3]}, "physics.RigidBody": {},
        "physics.Collider": {"shape": {"asset": {"path": path}}}})
}

fn body(app: &mut App, e: Entity) -> Value {
    app.call("physics.body", json!({"entity": e})).unwrap()
}

/// physics-2 / gap1-2 / assets-2: a corrupt collider is an error on its body; the gate stays
/// open and the simulation goes on.
#[test]
fn corrupt_collider_asset_errors_and_never_holds_the_gate() {
    let mut app = new_app(root("corrupt"));
    let r = app.call("entity.spawn", json!({"name": "bad", "components": gear("pk:/colliders/bad.gvcol")})).unwrap();
    let e: Entity = serde_json::from_value(r["entity"].clone()).unwrap();
    for _ in 0..3 {
        let r = app.call("sim.step", json!({"ticks": 10})).unwrap();
        assert_eq!(r["ticks_run"], 10, "{r}");
        assert!(r["stopped"].is_null(), "{r}");
        gv_assets::pump(&mut app);
    }
    let b = body(&mut app, e);
    assert_eq!(b["collider"]["status"], "error", "{b}");
    assert!(b["collider"]["message"].as_str().unwrap().contains("bad.gvcol"), "{b}");
    assert_eq!(gv_assets::sim_pending(&app), 0);
    let failures = app.world.runtime::<gv_assets::Assets>().unwrap().stats().load_failures;
    assert_eq!(failures, 1, "read once at mount, never again");
}

/// physics-3 / determinism-1: `[entity.spawn (asset collider), sim.step]` in one batch
/// simulates the body with its collider from the first tick, whether or not the file was
/// loaded before (a package file is preloaded; a file created later is requested by the step's
/// prefetch and the step waits for it).
#[test]
fn spawn_then_step_in_one_batch_has_the_collider_from_the_first_tick() {
    let dir = root("batch");
    let mut app = new_app(dir.clone());
    let batch = |path: &str| {
        json!({"calls": [
            {"method": "entity.spawn", "params": {"name": "gear", "components": gear(path)}},
            {"method": "sim.step", "params": {"ticks": 30}}
        ]})
    };
    // Preloaded at mount: runs at once.
    let r = app.call("rpc.batch", batch("pk:/colliders/good.gvcol")).unwrap();
    assert!(!r.to_string().contains("BAD_STATE") && !r.to_string().contains("loading_gate"), "{r}");
    let g = app.world.find_by_name("gear")[0];
    let b = body(&mut app, g);
    assert_eq!(b["collider"]["status"], "ready", "{b}");
    assert!(b["pos"][1].as_f64().unwrap() < 0.3, "it fell from the start: {b}");

    // Created after mounting: the step is refused until the file arrived, never run without it.
    let mut fresh = new_app(dir.clone());
    std::fs::write(dir.join("pk/colliders/late.gvcol"), square()).unwrap();
    let e = fresh
        .call(
            "rpc.batch",
            json!({"calls": [
                {"method": "entity.spawn", "params": {"name": "late", "components": gear("pk:/colliders/late.gvcol")}},
                {"method": "sim.step", "params": {"ticks": 30}}
            ]}),
        )
        .map(|r| r.to_string())
        .unwrap_or_else(|e| e.to_string());
    assert!(e.contains("loading") || e.contains(&codes::BAD_STATE.to_string()), "{e}");
    assert_eq!(fresh.world.tick, 0, "no tick without the collider");
    settle(&mut fresh);
    fresh.call("sim.step", json!({"ticks": 1})).unwrap();
    let l = fresh.world.find_by_name("late")[0];
    let b = body(&mut fresh, l);
    assert_eq!(b["collider"]["status"], "ready", "{b}");
}

/// `collider_box` (the box of a collider before it is spawned) of an asset that is not loaded
/// yet: it says so, has requested the file, and gives the box once the file arrived; a corrupt
/// file is an error, not a wait.
#[test]
fn collider_box_waits_for_its_asset() {
    use gv_core::Transform2D;
    use gv_physics::{Collider, NoBox, collider_box};
    let dir = root("box");
    let mut app = new_app(dir.clone());
    std::fs::write(dir.join("pk/colliders/late.gvcol"), square()).unwrap();
    let col = |path: &str| serde_json::from_value::<Collider>(json!({"shape": {"asset": {"path": path}}})).unwrap();
    let at = Transform2D { pos: [2.0, 1.0], rot: 0.0 };
    let before = app.state_hash();

    let waiting = collider_box(&app.world, &col("pk:/colliders/late.gvcol"), &at).expect_err("not loaded yet");
    assert!(matches!(&waiting, NoBox::Loading(m) if m.contains("pk:/colliders/late.gvcol")), "{waiting:?}");
    settle(&mut app);
    let b = collider_box(&app.world, &col("pk:/colliders/late.gvcol"), &at).expect("loaded now");
    assert_eq!(b, [[1.75, 0.75], [2.25, 1.25]]);

    let bad = collider_box(&app.world, &col("pk:/colliders/bad.gvcol"), &at).expect_err("corrupt");
    assert!(matches!(&bad, NoBox::Invalid(m) if m.contains("bad.gvcol")), "{bad:?}");
    assert_eq!(app.state_hash(), before, "asking for a box changes no state");
}
