//! What effects look like (docs/systems/effect.md, "Particles"): pictures from the real path,
//! the table, an emit or a hit, ticks, a frame, the renderer. On headless Metal (macOS only,
//! like crates/gv_gfx/tests/golden.rs; nothing here runs elsewhere).
//!
//! - `golden_what_effects_look_like`: one picture, pinned (`tests/golden/effects_seen.png`): a
//!   marble that hit the bench hard, a glass part just destroyed and an arc burning, at a fixed
//!   tick. Compared by the rules of the gv_gfx goldens (per channel 8, at most 1 % of the
//!   pixels). A mismatch writes `target/golden-out/effects_seen.actual.png` and `.diff.png`;
//!   `GV_UPDATE_GOLDEN=1` rewrites the golden (look at it before committing).
//! - `look_at_every_effect` (ignored: a tool, not a test) writes a sheet for every shipped
//!   effect, three ages across, weak and full strength down, close up and at the workshop's
//!   camera, into `GV_LOOK_DIR`:
//!
//!   ```text
//!   GV_LOOK_DIR=/tmp/look cargo test -p gravivarg --test effect_look look_ -- --ignored --nocapture
//!   ```
#![cfg(target_os = "macos")]

use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_gfx::Image;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// sokol is global, single-threaded state: one GPU test at a time.
static GPU: Mutex<()> = Mutex::new(());

const DT: f64 = 1.0 / 60.0;
/// Per-channel tolerance and allowed fraction of differing pixels (crates/gv_gfx/tests/golden.rs).
const TOLERANCE: u8 = 8;
const MAX_MISMATCH: f64 = 0.01;

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

/// A paused headless engine with the workshop loaded and settled, as the game sets it up.
fn workshop() -> Engine {
    workshop_in(true)
}

/// The same with a renderer (headless Metal) or without one (nogpu).
fn workshop_in(gpu: bool) -> Engine {
    let mode = if gpu { "--mode=headless" } else { "--mode=nogpu" };
    let args: Vec<String> = [mode, "--audio=off", "--paused", "--log=off", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    if gpu {
        e.start_headless_gpu();
        assert!(e.gfx.is_some(), "headless Metal");
    }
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

fn camera(app: &mut App) -> Entity {
    app.world.find_by_name("camera")[0]
}

/// Look straight at `at` (world x, y) on `layer` from `distance` metres.
fn look(app: &mut App, at: [f32; 2], layer: i32, distance: f32) {
    let cam = camera(app);
    let z = gravivarg::build::layer_z(layer);
    let mut c = call(app, "entity.get", json!({"entity": cam}))["components"]["render.Camera"].clone();
    c["position"] = json!([at[0], at[1], z + distance]);
    c["target"] = json!([at[0], at[1], z]);
    call(app, "entity.set", json!({"entity": cam, "components": {"render.Camera": c}}));
}

fn blit(sheet: &mut Image, tile: &Image, x0: u32, y0: u32) {
    for y in 0..tile.height.min(sheet.height.saturating_sub(y0)) {
        for x in 0..tile.width.min(sheet.width.saturating_sub(x0)) {
            let (s, d) = (((y * tile.width + x) * 4) as usize, (((y0 + y) * sheet.width + x0 + x) * 4) as usize);
            sheet.rgba[d..d + 4].copy_from_slice(&tile.rgba[s..s + 4]);
        }
    }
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

// ------------------------------------------------------------------------------------ the golden

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn out_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/golden-out")
}

/// Compare with `tests/golden/<name>.png` by the rules of the gv_gfx goldens. A missing golden
/// fails unless `GV_UPDATE_GOLDEN=1` (which writes it).
fn check_golden(name: &str, img: &Image) {
    let (golden, out) = (golden_dir().join(format!("{name}.png")), out_dir());
    std::fs::create_dir_all(&out).unwrap();
    let actual = out.join(format!("{name}.actual.png"));
    if std::env::var("GV_UPDATE_GOLDEN").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(golden_dir()).unwrap();
        img.save_png(&golden).unwrap();
        eprintln!("golden {name}: wrote {}", golden.display());
        return;
    }
    if !golden.exists() {
        img.save_png(&actual).unwrap();
        panic!(
            "golden {name} is missing: {} does not exist (this render was saved to {}). Create it with \
             `GV_UPDATE_GOLDEN=1 cargo test -p gravivarg --test effect_look golden_`, look at it, then commit it",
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

/// The tick in which the marble of the golden picture hits the bench.
const HIT_TICK: u64 = 152;

/// The scene of the golden picture, at its fixed tick (156): a marble thrown at the bench that
/// hit it 4 ticks ago, a glass marble destroyed 5 ticks ago and an arc that has burnt for 36
/// ticks.
/// Returns the picture (with a renderer), what the effects counted and the state hash.
fn the_scene(gpu: bool) -> (Option<Image>, Value, String) {
    let mut e = workshop_in(gpu);
    let app = &mut e.app;
    // An arc on a small fixed thing above the bench, pointing up and to the left.
    let arc = json!({
        "core.Transform2D": {"pos": [0.06, 0.03], "rot": 0.0},
        "physics.DepthLayer": {"index": 1},
        "effect.Stream": {"effect": "arc", "on": true, "rate": 60.0, "dir": [-0.4, 1.0]},
    });
    call(app, "entity.spawn", json!({"name": "arc", "components": arc}));
    step(app, 31);
    // A glass marble in the air, destroyed.
    let victim = ent(&call(app, "build.spawn", json!({"kind": "marble", "pos": [-0.07, 0.05], "layer": 1}))["entity"]);
    call(app, "body.destroy", json!({"entity": victim}));
    step(app, 1);
    // A marble thrown down at the bench: it hits hard.
    let marble = ent(&call(app, "build.spawn", json!({"kind": "marble", "pos": [0.0, 0.03], "layer": 1}))["entity"]);
    call(app, "entity.set", json!({"entity": marble, "components": {"physics.Velocity": {"linvel": [0.0, -1.6], "angvel": 0.0}}}));
    step(app, 4);
    let bursts = call(app, "effect.recent", json!({"limit": 256}))["bursts"].as_array().unwrap().clone();
    let hit: Vec<&Value> = bursts.iter().filter(|b| b["source"] == "impact" && b["entity"] == json!(marble)).collect();
    assert_eq!(hit.len(), 1, "the marble hits the bench once: {bursts:?}");
    let (tick, strength) = (hit[0]["tick"].as_u64().unwrap(), hit[0]["strength"].as_f64().unwrap());
    assert_eq!(
        (tick, app.world.tick),
        (HIT_TICK, 156),
        "the marble hits the bench in its first tick, 4 ticks before the picture: {}",
        hit[0]
    );
    assert!(strength > 0.5 && hit[0]["particles"].as_u64().unwrap() >= 2, "a hard hit: {}", hit[0]);
    // The camera is an entity: where it looks is state, the same with and without a renderer.
    look(app, [0.0, 0.035], 1, 0.26);
    let img = gpu.then(|| picture(&mut e, 640, 360));
    let stats = call(&mut e.app, "effect.stats", json!({}));
    (img, stats, e.app.state_hash_hex())
}

/// The picture of three effects from the real path is the pinned one, and the same in two runs
/// of the engine: the same sprites, the same pixels.
#[test]
fn golden_what_effects_look_like() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let (first, stats, hash) = the_scene(true);
    let (second, again, hash_again) = the_scene(true);
    assert_eq!((&stats, &hash), (&again, &hash_again), "two runs count the same and leave the same state");
    let (first, second) = (first.unwrap(), second.unwrap());
    let d = first.compare(&second, 0).unwrap();
    assert_eq!(d.mismatched, 0, "two runs draw the same picture: {d:?}");
    // Without a renderer: the same state, and the same counts of everything a tick counts;
    // only what the frames drew differs.
    let (none, blind, blind_hash) = the_scene(false);
    assert!(none.is_none());
    assert_eq!(blind_hash, hash, "the state does not depend on the GPU");
    for key in ["records", "stream_records", "made", "records_made", "records_dropped"] {
        assert_eq!(blind["particles"][key], stats["particles"][key], "{key}");
    }
    assert_eq!(
        (&blind["total"]["emitted"], &blind["total"]["particles"], &blind["streams"]),
        (&stats["total"]["emitted"], &stats["total"]["particles"], &stats["streams"])
    );
    assert_eq!((blind["particles"]["frames"].as_u64(), blind["particles"]["drawn"].as_u64()), (Some(0), Some(0)), "{blind}");
    // What is in it: the sparks and dust of the hit, the shards of the marble, the arc.
    let p = &stats["particles"];
    assert!(p["drawn"].as_u64().unwrap() > 60 && p["thinned"] == 0, "{p}");
    assert!(stats["effects"]["destroy_glass"]["particles"].as_u64().unwrap() >= 41, "{stats}");
    assert_eq!(stats["effects"]["arc"]["streamed"], 36, "{stats}");
    assert_eq!(
        (&stats["effects"]["impact_glass"]["particles"], &stats["effects"]["impact_wood"]["particles"]),
        (&json!(4), &json!(6)),
        "{stats}"
    );
    check_golden("effects_seen", &first);
}

// ------------------------------------------------------------------------------------ the tool

/// One row of a sheet: what is emitted, and how strong.
struct Shot<'a> {
    effect: &'a str,
    strength: f32,
    /// Ticks after the emit (or after the stream was switched on).
    ages: [u64; 3],
    stream: bool,
    dir: [f32; 2],
}

/// Three tiles of one shot: `zoom` true is close up (a part of 3 cm fills a third of the
/// picture), false the workshop's camera at the game's 1280 x 720, cut out around the effect.
fn row(shot: &Shot, zoom: bool) -> Vec<Image> {
    const AT: [f32; 2] = [-0.02, 0.0];
    let mut tiles = Vec::new();
    for age in shot.ages {
        let mut e = workshop();
        let app = &mut e.app;
        // Something to compare with: a marble (16 mm) resting next to the place.
        call(app, "build.spawn", json!({"kind": "marble", "pos": [AT[0] + 0.035, 0.0085], "layer": 1}));
        step(app, 30);
        let at = if shot.stream || shot.effect.starts_with("destroy") { [AT[0], 0.03] } else { AT };
        if shot.stream {
            let c = json!({
                "core.Transform2D": {"pos": at, "rot": 0.0},
                "physics.DepthLayer": {"index": 1},
                "effect.Stream": {"effect": shot.effect, "on": true, "rate": 60.0, "strength": shot.strength, "dir": shot.dir},
            });
            call(app, "entity.spawn", json!({"name": "stream", "components": c}));
        } else {
            call(app, "effect.emit", json!({"effect": shot.effect, "pos": at, "layer": 1, "strength": shot.strength, "dir": shot.dir}));
        }
        step(app, age);
        if zoom {
            look(app, [at[0], at[1] + 0.025], 1, 0.16);
            tiles.push(picture(&mut e, 480, 270));
        } else {
            let full = picture(&mut e, 1280, 720);
            // Where the place is in the picture: found by its colour is overkill; the camera
            // of the workshop looks at (0, 0.125) from 0.52 m: 0.322 m of world down the
            // picture's 720 pixels at z 0.
            let scale = 720.0 / (2.0 * 0.52 * (0.3f32).tan());
            let (cx, cy) = (640.0 + at[0] * scale, 360.0 - (at[1] + 0.02 - 0.125) * scale);
            tiles.push(crop(&full, (cx - 240.0).max(0.0) as u32, (cy - 135.0).max(0.0) as u32, 480, 270));
        }
    }
    tiles
}

fn sheet(effect: &str, ages: [u64; 3], stream: bool, strengths: [f32; 2], dir: [f32; 2], zoom: bool, to: &Path) {
    let mut out = Image::new(3 * 480, 2 * 270, [0, 0, 0, 255]);
    for (r, strength) in strengths.into_iter().enumerate() {
        for (c, tile) in row(&Shot { effect, strength, ages, stream, dir }, zoom).iter().enumerate() {
            blit(&mut out, tile, c as u32 * 480, r as u32 * 270);
        }
    }
    let path = to.join(format!("{effect}_{}.png", if zoom { "close" } else { "shop" }));
    out.save_png(&path).unwrap();
    eprintln!("{} (ages {ages:?} ticks across, strengths {strengths:?} down)", path.display());
}

/// The tool the shipped effects were tuned with: a sheet of every effect (`GV_LOOK=a,b` picks
/// some) into `GV_LOOK_DIR`.
#[test]
#[ignore]
fn look_at_every_effect() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = PathBuf::from(std::env::var("GV_LOOK_DIR").expect("GV_LOOK_DIR: where the sheets go"));
    std::fs::create_dir_all(&dir).unwrap();
    let only: Option<Vec<String>> = std::env::var("GV_LOOK").ok().map(|s| s.split(',').map(str::to_string).collect());
    let names: Vec<String> = {
        let mut e = workshop();
        let list = call(&mut e.app, "effect.list", json!({}));
        list["effects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["particles"].as_u64() != Some(0))
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    };
    for name in names {
        if only.as_ref().is_some_and(|o| !o.contains(&name)) {
            continue;
        }
        let stream = name == "arc";
        let (ages, strengths, dir_) = if stream {
            ([3, 30, 120], [0.4, 1.0], [0.5, 1.0])
        } else if name.starts_with("destroy") {
            ([3, 14, 36], [0.4, 1.0], [0.0, 0.0])
        } else {
            ([2, 6, 14], [0.5, 1.0], [0.0, 1.0])
        };
        for zoom in [true, false] {
            sheet(&name, ages, stream, strengths, dir_, zoom, &dir);
        }
    }
}
