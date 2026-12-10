//! What a bent weld looks like (docs/systems/joint.md, "Bending", "What was looked at"): a
//! picture from the real path, the API, ticks, a frame, the renderer. On headless Metal
//! (macOS only, like tests/effect_look.rs and crates/gv_gfx/tests/golden.rs; nothing here runs
//! elsewhere).
//!
//! - `golden_a_weld_bent_under_its_load`: a steel rod welded by its end to a fixed wooden
//!   block, a 40 g weight screwed to its other end. The weld yields at 0.8 of the moment it
//!   carries, sags until its moment has fallen to that (acos 0.8: 36.9 degrees) and rests
//!   there. Pinned at the workshop's own camera (`tests/golden/weld_bent_workshop.png`, cut out
//!   of the game's 1280 x 720 around the scene): the rod turned stiffly about its weld, the
//!   weld's copper bead on the seam where the rod's end still meets the block, the weight on
//!   its screw. Compared by the rules of the gv_gfx goldens (per channel 8, at most 1 % of the
//!   pixels). A mismatch writes `target/golden-out/<name>.actual.png` and `.diff.png`;
//!   `GV_UPDATE_GOLDEN=1` rewrites the golden (look at it before committing).
#![cfg(target_os = "macos")]

use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_gfx::Image;
use std::path::PathBuf;

const DT: f64 = 1.0 / 60.0;
/// Per-channel tolerance and allowed fraction of differing pixels (crates/gv_gfx/tests/golden.rs).
const TOLERANCE: u8 = 8;
const MAX_MISMATCH: f64 = 0.01;

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {p}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

/// A paused headless engine (headless Metal) with the workshop loaded and settled, as the
/// game sets it up.
fn workshop() -> Engine {
    let args: Vec<String> = ["--mode=headless", "--audio=off", "--paused", "--log=off", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    e.start_headless_gpu();
    assert!(e.gfx.is_some(), "headless Metal");
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0);
    step(&mut e.app, 120);
    e
}

/// A frame of the paused engine (the picture of the world as its last tick left it), drawn.
fn picture(e: &mut Engine, width: u32, height: u32) -> Image {
    // Twice: the first draw of a mesh uploads it.
    for _ in 0..2 {
        assert_eq!(e.frame(DT), Step::Continue);
        let _ = e.gfx.as_mut().unwrap().render_offscreen(&mut e.app, width, height);
    }
    assert_eq!(e.frame(DT), Step::Continue);
    e.gfx.as_mut().unwrap().render_offscreen(&mut e.app, width, height).unwrap_or_else(|why| panic!("render: {why}"))
}

fn crop(img: &Image, x0: u32, y0: u32, w: u32, h: u32) -> Image {
    let mut out = Image::new(w, h, [0, 0, 0, 255]);
    for y in 0..h {
        for x in 0..w {
            if let Some(p) = img.pixel(x0 + x, y0 + y) {
                let d = ((y * w + x) * 4) as usize;
                out.rgba[d..d + 4].copy_from_slice(&p);
            }
        }
    }
    out
}

/// The workshop's own camera: it looks 5 degrees down at the depth layers.
fn look_as_the_workshop(app: &mut App) {
    let cam = app.world.find_by_name("camera")[0];
    let mut c = call(app, "entity.get", json!({"entity": cam}))["components"]["render.Camera"].clone();
    c["position"] = json!([0.0, 0.17, 0.52]);
    c["target"] = json!([0.0, 0.125, 0.0]);
    call(app, "entity.set", json!({"entity": cam, "components": {"render.Camera": c}}));
}

/// Compare with `tests/golden/<name>.png` by the rules of the gv_gfx goldens. A missing golden
/// fails unless `GV_UPDATE_GOLDEN=1` (which writes it).
fn check_golden(name: &str, img: &Image) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/golden-out");
    let golden = dir.join(format!("{name}.png"));
    std::fs::create_dir_all(&out).unwrap();
    let actual = out.join(format!("{name}.actual.png"));
    if std::env::var("GV_UPDATE_GOLDEN").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(&dir).unwrap();
        img.save_png(&golden).unwrap();
        eprintln!("golden {name}: wrote {}", golden.display());
        return;
    }
    if !golden.exists() {
        img.save_png(&actual).unwrap();
        panic!(
            "golden {name} is missing: {} does not exist (this render was saved to {}). Create it with \
             `GV_UPDATE_GOLDEN=1 cargo test -p gravivarg --test joint_look golden_`, look at it, then commit it",
            golden.display(),
            actual.display()
        );
    }
    let expected = Image::load_png(&golden).unwrap();
    let d = img.compare(&expected, TOLERANCE).unwrap();
    eprintln!("golden {name}: {d:?}");
    if d.mismatch_ratio() > MAX_MISMATCH {
        let diff = out.join(format!("{name}.diff.png"));
        img.save_png(&actual).unwrap();
        img.diff_image(&expected, TOLERANCE).save_png(&diff).unwrap();
        panic!(
            "golden {name} differs: {:.2}% pixels > {TOLERANCE} (max delta {}); see {} and {} (GV_UPDATE_GOLDEN=1 to accept)",
            d.mismatch_ratio() * 100.0,
            d.max_delta,
            actual.display(),
            diff.display()
        );
    }
}

/// The yield torque of the weld, as a part of the moment it carries level.
const YIELD: f32 = 0.8;

/// A rod welded to a block with a weight screwed to its end sags under a yield torque of 0.8 of
/// its moment to acos(0.8) and rests there; the picture of it at rest is the pinned one.
#[test]
fn golden_a_weld_bent_under_its_load() {
    let mut e = workshop();
    let app = &mut e.app;
    // A wooden block made fixed: the post.
    let post = ent(&call(app, "build.spawn", json!({"kind": "block", "pos": [-0.08, 0.17], "layer": 1}))["entity"]);
    call(app, "entity.patch", json!({"entity": post, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    // A rod_11 (111 mm) whose end stands half a millimetre off the block's face, and a 40 g
    // weight on the layer in front, screwed to the rod's other end.
    let rod = ent(&call(app, "build.spawn", json!({"kind": "rod_11", "pos": [-0.012, 0.17], "layer": 1}))["entity"]);
    let weight = ent(&call(app, "build.spawn", json!({"kind": "weight", "pos": [0.04, 0.17], "layer": 2}))["entity"]);
    call(app, "joint.make", json!({"kind": "screw", "a": weight, "b": rod, "at": [0.038, 0.17]}));
    let weld =
        ent(&call(app, "joint.make", json!({"kind": "weld", "a": post, "b": rod, "at": [-0.0675, 0.17], "stress": {}}))["connector"]);
    step(app, 10);
    // The moment the weld carries level, read by its gauge; then it yields at 0.8 of it.
    let moment = call(app, "joint.info", json!({"joint": weld}))["stress"]["load"]["torque"].as_f64().unwrap() as f32;
    assert!(moment > 0.005 && moment < 0.006, "the moment at the weld: {moment} N·m");
    call(app, "joint.set", json!({"joint": weld, "stress": {"yield_torque": YIELD * moment, "bend_rate": 3.0}}));
    let asleep = |app: &App| {
        let st = app.world.resource::<gv_physics::PhysicsState>();
        st.body_handle(rod).and_then(|h| st.world.bodies.get(h)).is_some_and(|b| b.is_sleeping())
    };
    let mut ticks = 0;
    while !asleep(app) {
        step(app, 10);
        ticks += 10;
        assert!(ticks < 3000, "the rod has not come to rest after {ticks} ticks");
    }
    let s = call(app, "joint.info", json!({"joint": weld}))["stress"].clone();
    let bent = s["bent"].as_f64().unwrap() as f32;
    assert!((-bent - YIELD.acos()).abs() < 0.01, "it rests at {} rad, the statics say {}", -bent, YIELD.acos());
    assert_eq!(s["bending"], false, "{s}");
    eprintln!("a weld bent under its load: at rest after {ticks} ticks, bent {:.4} rad ({:.2} deg)", -bent, (-bent).to_degrees());
    look_as_the_workshop(app);
    // The block, the rod and the weight, out of the middle of what the workshop's camera sees.
    let shop = crop(&picture(&mut e, 1280, 720), 400, 170, 440, 300);
    check_golden("weld_bent_workshop", &shop);
}
