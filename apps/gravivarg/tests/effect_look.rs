//! What effects look like (docs/systems/effect.md, "Particles"): pictures from the real path,
//! the table, an emit or a hit, ticks, a frame, the renderer. On headless Metal (macOS only,
//! like crates/gv_gfx/tests/golden.rs; nothing here runs elsewhere).
//!
//! - `golden_what_effects_look_like`: one scene at a fixed tick, a marble that hit the bench
//!   hard, a glass part just destroyed and an arc burning on a wooden block, in two pictures,
//!   pinned: looked at straight on (`tests/golden/effects_seen.png`) and with the workshop's
//!   own camera, which looks 5 degrees down at the depth layers
//!   (`tests/golden/effects_seen_workshop.png`: the middle of the game's 1280 x 720). Compared
//!   by the rules of the gv_gfx goldens (per channel 8, at most 1 % of the pixels). A mismatch
//!   writes `target/golden-out/<name>.actual.png` and `.diff.png`; `GV_UPDATE_GOLDEN=1`
//!   rewrites the goldens (look at them before committing).
//! - `the_toolbar_keeps_clear_of_the_panels_in_every_edit_mode`: the toolbar's window and the
//!   Parts and Inspector windows beside it do not meet, in every edit mode.
//!   (The inspector's own layout test, at its busiest, needs no GPU: ImGui lays out on the CPU,
//!   so it runs natively and in wasm, in tests/readouts.rs.)
//! - `look_at_hits` (ignored: a tool) throws six kinds of parts at the bench and writes what
//!   their hits look like at the workshop's camera and close up.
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

/// The scene of the golden pictures, at its fixed tick (156): a marble thrown at the bench that
/// hit it 4 ticks ago, a glass marble destroyed 5 ticks ago and an arc that has burnt for 36
/// ticks on the face of a wooden block (a glow on a part is what a camera that looks down at
/// the layers used to cut).
/// Returns the two pictures (with a renderer): straight on, and the middle of what the
/// workshop's camera sees; what the effects counted and the state hash.
fn the_scene(gpu: bool) -> (Option<(Image, Image)>, Value, String) {
    let mut e = workshop_in(gpu);
    let app = &mut e.app;
    // An arc on a block that stands on the bench, pointing up and to the left.
    let block = ent(&call(app, "build.spawn", json!({"kind": "block", "pos": [0.07, 0.02], "layer": 1}))["entity"]);
    call(app, "entity.patch", json!({"entity": block, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let stream = json!({"effect": "arc", "on": true, "rate": 60.0, "dir": [-0.4, 1.0], "offset": [-0.005, 0.008]});
    call(app, "entity.set", json!({"entity": block, "components": {"effect.Stream": stream}}));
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
    // First the workshop's own, of which the picture keeps the middle (the bench under the
    // three effects, at the game's size), then straight on.
    look_as_the_workshop(app);
    let shop = gpu.then(|| crop(&picture(&mut e, 1280, 720), 320, 330, 640, 360));
    look(&mut e.app, [0.0, 0.035], 1, 0.26);
    let img = gpu.then(|| picture(&mut e, 640, 360));
    let stats = call(&mut e.app, "effect.stats", json!({}));
    (img.zip(shop), stats, e.app.state_hash_hex())
}

/// The picture of three effects from the real path is the pinned one, and the same in two runs
/// of the engine: the same sprites, the same pixels.
#[test]
fn golden_what_effects_look_like() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let (first, stats, hash) = the_scene(true);
    let (second, again, hash_again) = the_scene(true);
    assert_eq!((&stats, &hash), (&again, &hash_again), "two runs count the same and leave the same state");
    let ((first, first_shop), (second, second_shop)) = (first.unwrap(), second.unwrap());
    for (a, b) in [(&first, &second), (&first_shop, &second_shop)] {
        let d = a.compare(b, 0).unwrap();
        assert_eq!(d.mismatched, 0, "two runs draw the same picture: {d:?}");
    }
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
    assert_eq!(p["held"], 3, "the glow of the arc: what its stream holds: {p}");
    check_golden("effects_seen", &first);
    check_golden("effects_seen_workshop", &first_shop);
}

/// The toolbar keeps clear of the Parts panel and the Inspector beside it, in every edit mode
/// (the strength field shown in Fix, Bolt, Slide and Spring), at the game's size: the UI of the
/// golden pictures above is laid out at it. With the eight modes, the scale and the check on one
/// row it ran into the Inspector and hid its title (stage 7).
#[test]
fn the_toolbar_keeps_clear_of_the_panels_in_every_edit_mode() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let mut e = workshop();
    let rect = |app: &mut App, panel: &str| -> [f64; 4] {
        let t = call(app, "ui.tree", json!({"panel": panel}));
        let r = &t["views"][0]["rect"];
        serde_json::from_value(r.clone()).unwrap_or_else(|_| panic!("{panel} has no rect: {t}"))
    };
    for mode in ["select", "axle", "motor", "fix", "bolt", "slide", "spring", "rope"] {
        call(&mut e.app, "editor.mode", json!({"mode": mode}));
        let _ = picture(&mut e, 640, 360);
        let size = call(&mut e.app, "ui.tree", json!({"panel": "toolbar"}))["viewport"].clone();
        let bar = rect(&mut e.app, "toolbar");
        for panel in ["parts", "inspector"] {
            let r = rect(&mut e.app, panel);
            let apart = bar[2] <= r[0] || r[2] <= bar[0] || bar[3] <= r[1] || r[3] <= bar[1];
            assert!(apart, "{mode}: the toolbar {bar:?} runs into {panel} {r:?} (viewport {size})");
        }
    }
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
        } else if name.starts_with("break") {
            // As `joint.stress` emits them: upwards, at 0.7 (at the limit) to 1 (twice over).
            ([3, 10, 24], [0.7, 1.0], [0.0, 1.0])
        } else {
            ([2, 6, 14], [0.5, 1.0], [0.0, 1.0])
        };
        for zoom in [true, false] {
            sheet(&name, ages, stream, strengths, dir_, zoom, &dir);
        }
    }
}

/// `img` with every pixel `scale` across.
fn enlarged(img: &Image, scale: u32) -> Image {
    let mut out = Image::new(img.width * scale, img.height * scale, [0, 0, 0, 255]);
    for y in 0..out.height {
        for x in 0..out.width {
            let (s, d) = ((((y / scale) * img.width + x / scale) * 4) as usize, ((y * out.width + x) * 4) as usize);
            out.rgba[d..d + 4].copy_from_slice(&img.rgba[s..s + 4]);
        }
    }
    out
}

/// The workshop's own camera (the start scene's): it looks 5 degrees down at the board.
fn look_as_the_workshop(app: &mut App) {
    let cam = camera(app);
    let mut c = call(app, "entity.get", json!({"entity": cam}))["components"]["render.Camera"].clone();
    c["position"] = json!([0.0, 0.17, 0.52]);
    c["target"] = json!([0.0, 0.125, 0.0]);
    call(app, "entity.set", json!({"entity": cam, "components": {"render.Camera": c}}));
}

/// The tool the hits were tuned with: six kinds of parts (a steel weight, a brass anchor, a
/// plastic gear, a rubber wheel, a wooden block, a glass marble) thrown at the bench on depth
/// layer 2 at `GV_LOOK_SPEED` m/s (default 1.6: full strength; 0.4: a part set down
/// carelessly), into `GV_LOOK_DIR`: the bench at the workshop's camera 2, 5, 9 and 16 ticks
/// after the first hit (cut out, twice the size), and each part close up 5 ticks after it.
///
/// ```text
/// GV_LOOK_DIR=/tmp/look GV_LOOK_SPEED=0.4 cargo test -p gravivarg --test effect_look look_at_hits -- --ignored --nocapture
/// ```
#[test]
#[ignore]
fn look_at_hits() {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let dir = PathBuf::from(std::env::var("GV_LOOK_DIR").expect("GV_LOOK_DIR: where the pictures go"));
    std::fs::create_dir_all(&dir).unwrap();
    let speed: f32 = std::env::var("GV_LOOK_SPEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1.6);
    const KINDS: [&str; 6] = ["weight", "anchor", "gear_12", "wheel", "block", "marble"];
    let mut e = workshop();
    let panels = call(&mut e.app, "ui.list", json!({}))["panels"].as_array().unwrap().clone();
    for p in panels {
        call(&mut e.app, "ui.show", json!({"name": p["name"], "shown": false}));
    }
    let app = &mut e.app;
    let before = call(app, "effect.recent", json!({"limit": 1}))["next"].as_u64().unwrap();
    let mut parts = Vec::new();
    for (i, kind) in KINDS.iter().enumerate() {
        let x = -0.22 + 0.075 * i as f32;
        let part = ent(&call(app, "build.spawn", json!({"kind": kind, "pos": [x, 0.05], "layer": 2}))["entity"]);
        call(app, "entity.patch", json!({"entity": part, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 0.0}));
        call(app, "entity.set", json!({"entity": part, "components": {"physics.Velocity": {"linvel": [0.0, -speed], "angvel": 0.0}}}));
        parts.push((kind, part, x));
    }
    let hits = |app: &mut App| -> Vec<Value> {
        let r = call(app, "effect.recent", json!({"limit": 256}));
        r["bursts"].as_array().unwrap().iter().filter(|b| b["source"] == "impact" && b["seq"].as_u64().unwrap() > before).cloned().collect()
    };
    let mut first = None;
    for _ in 0..400 {
        step(app, 1);
        if !hits(app).is_empty() {
            first = Some(app.world.tick);
            break;
        }
    }
    let first = first.expect("a part reaches the bench");
    let name = format!("hits_{:.1}", speed).replace('.', "_");
    let mut close = Image::new(3 * 480, 2 * 270, [0, 0, 0, 255]);
    for age in [2u64, 5, 9, 16] {
        let now = e.app.world.tick;
        step(&mut e.app, first + age - now);
        look_as_the_workshop(&mut e.app);
        let full = picture(&mut e, 1280, 720);
        let path = dir.join(format!("{name}_shop_age_{age}_x2.png"));
        enlarged(&crop(&full, 120, 500, 1040, 180), 2).save_png(&path).unwrap();
        eprintln!("{}", path.display());
        if age == 5 {
            for (i, (_, _, x)) in parts.iter().enumerate() {
                look(&mut e.app, [*x, 0.02], 2, 0.13);
                let tile = picture(&mut e, 480, 270);
                blit(&mut close, &tile, (i as u32 % 3) * 480, (i as u32 / 3) * 270);
            }
            let path = dir.join(format!("{name}_close_age_5.png"));
            close.save_png(&path).unwrap();
            eprintln!("{}", path.display());
        }
    }
    for b in hits(&mut e.app) {
        let kind = parts.iter().find(|(_, p, _)| json!(p) == b["entity"]).map_or("bench", |(k, _, _)| k);
        eprintln!(
            "tick {} (first hit {first}): {} of {kind} on layer {}, strength {:.2}, {} particles",
            b["tick"],
            b["effect"],
            b["layer"],
            b["strength"].as_f64().unwrap_or(0.0),
            b["particles"]
        );
    }
}
