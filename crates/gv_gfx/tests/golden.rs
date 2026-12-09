//! GPU tests on headless Metal (macOS only): golden images, readback orientation, the deferred
//! `render.screenshot` flow and the mesh cache.
//!
//! Golden images live in `tests/golden/*.png` (320x240). A mismatch writes
//! `target/golden-out/<name>.actual.png` and `<name>.diff.png`; a missing golden fails (the
//! render goes to `<name>.actual.png`); `GV_UPDATE_GOLDEN=1` rewrites or creates the goldens
//! (look at them before committing!).
#![cfg(target_os = "macos")]

use gv_core::{App, Transform2D, json};
use gv_gfx::{Gfx, GfxDesc, Image, headless};
use gv_render::{RenderPlugin, Visual};
use std::path::PathBuf;
use std::sync::Mutex;

/// sokol is global, single-threaded state: one GPU test at a time.
static GPU: Mutex<()> = Mutex::new(());

const W: u32 = 320;
const H: u32 = 240;
/// Per-channel tolerance and allowed fraction of differing pixels (other GPUs / drivers).
const TOLERANCE: u8 = 8;
const MAX_MISMATCH: f64 = 0.01;

fn with_gfx<R>(f: impl FnOnce(&mut Gfx) -> R) -> R {
    let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
    headless::setup().expect("headless Metal setup");
    let mut gfx = Gfx::new(&GfxDesc::default());
    assert!(gfx.is_ready(), "renderer not ready: {:?}", gfx.error());
    let r = f(&mut gfx);
    gfx.shutdown();
    r
}

fn app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(RenderPlugin::default());
    app
}

fn spawn(app: &mut App, name: &str, pos: [f32; 2], rot: f32, v: Visual) {
    let e = app.world.spawn_named(name);
    app.world.insert(e, Transform2D { pos, rot });
    app.world.insert(e, v);
}

fn vis(mesh: &str, material: &str) -> Visual {
    Visual { mesh: mesh.into(), material: material.into(), ..Visual::default() }
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn check_golden(name: &str, img: &Image) {
    let update = std::env::var("GV_UPDATE_GOLDEN").is_ok_and(|v| v == "1");
    if let Err(e) = compare_golden(&root().join("tests/golden"), &root().join("../../target/golden-out"), name, img, update) {
        panic!("{e}");
    }
}

/// Compare `img` with `<dir>/<name>.png`. A missing golden is a failure unless `update`
/// (`GV_UPDATE_GOLDEN=1`) is set: a deleted or renamed file must not turn the test into a
/// silent pass that writes whatever the GPU produced today. The actual image goes to `out`.
fn compare_golden(dir: &std::path::Path, out: &std::path::Path, name: &str, img: &Image, update: bool) -> Result<(), String> {
    let golden = dir.join(format!("{name}.png"));
    let actual = out.join(format!("{name}.actual.png"));
    if update {
        img.save_png(&golden)?;
        eprintln!("golden {name}: wrote {}", golden.display());
        return Ok(());
    }
    if !golden.exists() {
        img.save_png(&actual)?;
        return Err(format!(
            "golden {name} is missing: {} does not exist (this render was saved to {}). Create it with \
             `GV_UPDATE_GOLDEN=1 cargo test -p gv_gfx --test golden golden_{name}` (or `cargo xtask golden --update`), \
             look at it, then commit it",
            golden.display(),
            actual.display()
        ));
    }
    let expected = Image::load_png(&golden)?;
    let d = img.compare(&expected, TOLERANCE)?;
    eprintln!("golden {name}: {d:?}");
    if d.mismatch_ratio() > MAX_MISMATCH {
        let diff = out.join(format!("{name}.diff.png"));
        img.save_png(&actual)?;
        img.diff_image(&expected, TOLERANCE).save_png(&diff)?;
        return Err(format!(
            "golden {name} differs: {:.2}% pixels > {TOLERANCE} (max delta {}); see {} and {} (GV_UPDATE_GOLDEN=1 to accept)",
            d.mismatch_ratio() * 100.0,
            d.max_delta,
            actual.display(),
            diff.display()
        ));
    }
    Ok(())
}

/// gfx-golden-missing: a missing golden PNG used to be written on the spot and the test passed.
/// It fails now (and writes nothing next to the goldens) unless GV_UPDATE_GOLDEN=1 asks for it.
#[test]
fn missing_golden_image_fails_unless_updating() {
    let tmp = root().join("../../target/golden-out/missing-golden-test");
    let _ = std::fs::remove_dir_all(&tmp);
    let (dir, out) = (tmp.join("golden"), tmp.join("out"));
    std::fs::create_dir_all(&dir).unwrap();
    let img = Image::new(4, 3, [10, 20, 30, 255]);
    let e = compare_golden(&dir, &out, "nothing_here", &img, false).expect_err("a missing golden must fail");
    assert!(e.contains("missing") && e.contains("GV_UPDATE_GOLDEN=1"), "{e}");
    assert!(!dir.join("nothing_here.png").exists(), "no golden is written without GV_UPDATE_GOLDEN=1");
    assert!(out.join("nothing_here.actual.png").exists(), "the render is kept for a look");
    // updating writes it; afterwards it compares (and passes against itself)
    compare_golden(&dir, &out, "nothing_here", &img, true).unwrap();
    assert!(dir.join("nothing_here.png").exists());
    compare_golden(&dir, &out, "nothing_here", &img, false).unwrap();
    let other = Image::new(4, 3, [200, 20, 30, 255]);
    assert!(compare_golden(&dir, &out, "nothing_here", &other, false).unwrap_err().contains("differs"));
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Every primitive in a different material (incl. the magenta fallback), ortho, shadows.
fn primitives_scene(app: &mut App) {
    let items = [
        ("box", "builtin:/prim/box?w=0.8&h=0.8&d=0.8&bevel=0.06", "pm/steel_painted?tint=#c0392b&wear=0.35", 0.3),
        ("cylinder", "builtin:/prim/cylinder?r=0.4&h=0.6", "pm/aluminium?brush=radial", 0.0),
        ("sphere", "builtin:/prim/sphere?r=0.42", "pm/copper?rough=0.2", 0.0),
        ("tube", "builtin:/prim/tube?r=0.42&inner=0.25&h=0.4", "pm/rubber", 0.0),
        ("gear", "builtin:/prim/gear?teeth=14", "pm/brass?brush=radial", 0.1),
        ("plate", "builtin:/prim/plate?w=0.9&h=0.6&t=0.05&holes=3x2&hole_r=0.08", "pm/steel_cast", 0.2),
        ("arrow", "builtin:/prim/arrow?len=0.8&w=0.08&t=0.06", "pm/plastic", 0.6),
        ("quad", "builtin:/prim/quad?w=0.8&h=0.6", "pm/wood", 0.0),
        ("fallback", "builtin:/prim/box?w=0.7&h=0.7&d=0.7", "pm/unobtainium", 0.0),
    ];
    for (i, (name, mesh, mat, rot)) in items.iter().enumerate() {
        let (x, y) = ((i % 3) as f32 * 1.25 - 1.25, 1.1 - (i / 3) as f32 * 1.1);
        spawn(app, name, [x, y], *rot, vis(mesh, mat));
    }
    app.call("render.camera", json!({"projection": {"ortho": {"height": 3.6}}, "position": [0.4, 0.8, 12.0], "target": [0.0, 0.0, 0.0]}))
        .unwrap();
}

#[test]
fn golden_showcase() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_showcase(&mut app);
        app.update(0.0);
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert_eq!((img.width, img.height, img.rgba.len()), (W, H, (W * H * 4) as usize));
        // rendering is deterministic on one machine
        let again = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert_eq!(img, again, "two renders of the same frame differ");
        check_golden("showcase", &img);
    });
}

#[test]
fn golden_primitives() {
    with_gfx(|gfx| {
        let mut app = app();
        primitives_scene(&mut app);
        app.update(0.0);
        let stats = app.call("render.stats", json!({})).unwrap();
        assert_eq!(stats["stats"]["drawn"], 9, "{stats}");
        assert_eq!(stats["stats"]["material_errors"][0], "pm/unobtainium");
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        check_golden("primitives", &img);
    });
}

#[test]
fn golden_debug_overlay() {
    with_gfx(|gfx| {
        let mut app = app();
        primitives_scene(&mut app);
        app.call("render.debug", json!({"names": true, "aabbs": true, "origins": true, "lights": true})).unwrap();
        app.call("render.settings", json!({"shadows": false, "grid": false, "vignette": 0.0})).unwrap();
        app.update(0.0);
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        check_golden("debug_overlay", &img);
    });
}

/// An app that draws a UI with ImGui, laid out for a `w` x `h` viewport.
fn ui_app(w: f32, h: f32) -> App {
    let mut app = app();
    app.add_plugin(gv_ui::UiPlugin { backend: gv_ui::BackendKind::Imgui });
    gv_ui::set_host(&app, gv_ui::Host { size: [w, h], scale: 1.0, dt: 1.0 / 60.0 });
    app.call("render.settings", json!({"backdrop": false, "clear_color": [0.0, 0.0, 1.0], "shadows": false})).unwrap();
    app
}

/// The UI is drawn over the scene in points, scaled to the target and clipped per command.
#[test]
fn ui_is_drawn_over_the_scene_and_scales_with_the_target() {
    with_gfx(|gfx| {
        let mut app = ui_app(W as f32, H as f32);
        app.call(
            "ui.define",
            json!({"doc": {"name": "marks", "root": {"type": "shapes", "items": [
                {"rect": [10, 10, 60, 60], "fill": true, "color": "#ff0000"},
                {"rect": [100, 10, 140, 50], "fill": true, "color": "#00ff0080"}
            ]}}}),
        )
        .unwrap();
        for _ in 0..3 {
            app.update(1.0 / 60.0);
        }
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert_eq!(img.pixel(30, 30), Some([255, 0, 0, 255]), "the red box");
        assert_eq!(img.pixel(70, 30), Some([0, 0, 255, 255]), "the scene's clear colour beside it");
        let half = img.pixel(120, 30).unwrap();
        assert!(half[1].abs_diff(128) <= 2 && half[2].abs_diff(127) <= 2 && half[0] == 0, "half-transparent green over blue: {half:?}");
        let stats = app.call("render.stats", json!({})).unwrap();
        assert!(stats.to_string().contains("draw_calls"), "{stats}");
        // twice the size: the same layout, twice as large
        let big = gfx.render_offscreen(&mut app, W * 2, H * 2).unwrap();
        assert_eq!(big.pixel(60, 60), Some([255, 0, 0, 255]));
        assert_eq!(big.pixel(110, 110), Some([255, 0, 0, 255]));
        assert_eq!(big.pixel(130, 130), Some([0, 0, 255, 255]));
        // hiding the panel leaves only the scene
        app.call("ui.show", json!({"name": "marks", "shown": false})).unwrap();
        app.update(1.0 / 60.0);
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert_eq!(img.pixel(30, 30), Some([0, 0, 255, 255]));
    });
}

/// A panel with the common widgets in the dark theme: text, buttons, a slider, a field, a
/// table and a menu bar, drawn with ImGui's font atlas (golden `ui`).
#[test]
fn golden_ui() {
    with_gfx(|gfx| {
        let mut app = ui_app(W as f32, H as f32);
        app.call("render.settings", json!({"clear_color": [0.18, 0.2, 0.24]})).unwrap();
        app.call(
            "ui.define",
            json!({"doc": {"name": "bar", "order": -1, "root": {"type": "menu_bar", "children": [
                {"type": "menu", "label": "Project"}, {"type": "menu", "label": "Edit"}, {"type": "menu", "label": "View"}
            ]}}}),
        )
        .unwrap();
        app.call(
            "ui.define",
            json!({"doc": {"name": "demo", "state": {"name": "gearbox", "speed": 1.5, "on": true}, "root": {
            "type": "window", "title": "Workshop", "anchor": "top_left", "size": [230, 0], "title_bar": true, "children": [
                {"type": "row", "children": [
                    {"type": "button", "label": "Start", "style": "primary"},
                    {"type": "button", "label": "Reset"},
                    {"type": "button", "label": "Delete", "style": "danger"}
                ]},
                {"type": "slider", "label": "Speed", "bind": "state.speed", "min": 0, "max": 4, "format": "%.1fx"},
                {"type": "input", "label": "Name", "bind": "state.name"},
                {"type": "toggle", "label": "Stasis", "bind": "state.on"},
                {"type": "heading", "label": "Parts"},
                {"type": "table", "columns": [{"label": "Part"}, {"label": "Mass", "width": 50}], "striped": true, "children": [
                    {"type": "text", "text": "gear_14"}, {"type": "text", "text": "0.12 kg"},
                    {"type": "text", "text": "plate_3x2"}, {"type": "text", "text": "0.40 kg"}
                ]},
                {"type": "progress", "value": 0.6}
            ]}}}),
        )
        .unwrap();
        for _ in 0..4 {
            app.update(1.0 / 60.0);
        }
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        let again = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert_eq!(img, again, "two renders of the same UI frame differ");
        check_golden("ui", &img);
    });
}

#[test]
fn readback_is_top_left_and_clear_is_exact() {
    with_gfx(|gfx| {
        let mut app = app();
        // nothing drawn, no backdrop: the image is exactly the clear colour
        app.call("render.settings", json!({"backdrop": false, "clear_color": [1.0, 0.0, 0.5]})).unwrap();
        app.update(0.0);
        let img = gfx.render_offscreen(&mut app, 64, 48).unwrap();
        assert_eq!(img.pixel(0, 0), Some([255, 0, 128, 255]));
        assert_eq!(img.pixel(63, 47), Some([255, 0, 128, 255]));
        // a bright box in the upper half (+Y): rows near the top must contain it
        spawn(&mut app, "top", [0.0, 1.0], 0.0, vis("builtin:/prim/box?w=3&h=0.8", "pm/plastic?tint=#ffffff"));
        app.call("render.camera", json!({"projection": {"ortho": {"height": 4.0}}, "position": [0, 0, 10], "target": [0, 0, 0]})).unwrap();
        app.update(0.0);
        let img = gfx.render_offscreen(&mut app, 64, 48).unwrap();
        let top = img.mean_rgb(16, 8, 48, 16);
        let bottom = img.mean_rgb(16, 32, 48, 40);
        assert!(top[1] > 100.0, "box missing at the top: {top:?}");
        assert!((bottom[0] - 255.0).abs() < 1.0 && bottom[1] < 1.0, "bottom should be clear colour: {bottom:?}");
    });
}

#[test]
fn screenshot_requests_are_completed_after_render() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_showcase(&mut app);
        gfx.attach(&mut app);
        let h = app.handle_json(r#"{"jsonrpc":"2.0","id":7,"method":"render.screenshot","params":{"width":96,"height":64}}"#);
        assert!(h.response.is_none(), "deferred: {:?}", h.response);
        let path = root().join("../../target/golden-out/screenshot_test.png");
        let _ = std::fs::remove_file(&path);
        let p = path.display().to_string();
        let h2 = app.handle_json(&format!(
            r#"{{"jsonrpc":"2.0","id":8,"method":"render.screenshot","params":{{"path":{},"include_data":false}}}}"#,
            serde_json::to_string(&p).unwrap()
        ));
        assert!(h2.response.is_none());
        app.update(0.0);
        let main = gfx.render_offscreen(&mut app, 200, 100).unwrap();
        assert_eq!(main.width, 200);
        let done = app.api.take_completed();
        assert_eq!(done.len(), 2);
        let r = done[0].1.as_ref().unwrap();
        assert_eq!((r["width"].as_u64(), r["height"].as_u64(), r["backend"].as_str()), (Some(96), Some(64), Some("metal")));
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap()).unwrap();
        assert_eq!(png.len() as u64, r["bytes"].as_u64().unwrap());
        let img = Image::from_png(&png).unwrap();
        assert_eq!((img.width, img.height), (96, 64));
        // the second used the last render size (200x100) and wrote a file, no inline data
        let r = done[1].1.as_ref().unwrap();
        assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(200), Some(100)));
        assert!(r.get("data").is_none());
        assert!(std::path::Path::new(r["path"].as_str().unwrap()).exists());
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!(s["renderer"]["active"], true);
        assert!(s["renderer"]["screenshot_ms"].as_f64().unwrap() > 0.0);
        // bad output path: the request still completes, with an actionable error
        app.handle_json(
            r#"{"jsonrpc":"2.0","id":9,"method":"render.screenshot","params":{"path":"/dev/null/x.png","include_data":false}}"#,
        );
        gfx.render_offscreen(&mut app, 32, 32).unwrap();
        let done = app.api.take_completed();
        let e = done[0].1.as_ref().unwrap_err();
        assert!(e.data["hint"].is_string(), "{e:?}");
    });
}

/// screenshot-empty-hint: a screenshot of a world without render.Visual entities (physics-only
/// bodies) came back as a blank picture with nothing saying why. Its reply carries a hint that
/// names render.debug {"physics": true}; a picture with something drawn has none.
#[test]
fn empty_screenshots_carry_a_hint() {
    with_gfx(|gfx| {
        let mut app = app();
        gfx.attach(&mut app);
        let mut shot = |app: &mut App| {
            app.handle_json(r#"{"jsonrpc":"2.0","id":1,"method":"render.screenshot","params":{"width":32,"height":32}}"#);
            app.update(0.0);
            gfx.fulfil_screenshots(app);
            let mut done = app.api.take_completed();
            assert_eq!(done.len(), 1);
            done.remove(0).1.unwrap()
        };
        let r = shot(&mut app);
        let hint = r["hint"].as_str().unwrap_or_else(|| panic!("no hint: {r}"));
        assert!(hint.contains("no entity has a render.Visual") && hint.contains(r#"render.debug {"physics": true}"#), "{hint}");
        app.call("render.debug", json!({"physics": true})).unwrap();
        let r = shot(&mut app);
        assert!(r["hint"].as_str().unwrap().contains("outlines (render.debug physics) are on"), "{r}");
        gv_render::demo::spawn_showcase(&mut app);
        let r = shot(&mut app);
        assert!(r.get("hint").is_none(), "something was drawn: {r}");
    });
}

#[test]
fn mesh_generation_bump_reuploads_and_sizes_are_validated() {
    with_gfx(|gfx| {
        let mut app = app();
        let box_mesh = gv_render::prim::generate("box?w=0.5&h=0.5&d=0.5").unwrap();
        let ball = gv_render::prim::generate("sphere?r=1").unwrap();
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_mesh("core:/part.gvmesh", box_mesh).unwrap();
        spawn(&mut app, "part", [0.0, 0.0], 0.0, vis("core:/part.gvmesh", "pm/plastic"));
        app.call("render.camera", json!({"projection": {"ortho": {"height": 3.0}}, "position": [0, 0, 10], "target": [0, 0, 0]})).unwrap();
        app.update(0.0);
        let a = gfx.render_offscreen(&mut app, 64, 64).unwrap();
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!(s["renderer"]["gpu_meshes"], 1);
        // hot reload: same path, new generation -> new GPU mesh, different picture
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_mesh("core:/part.gvmesh", ball).unwrap();
        app.update(0.0);
        let b = gfx.render_offscreen(&mut app, 64, 64).unwrap();
        assert_ne!(a, b);
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!(s["renderer"]["gpu_meshes"], 2, "old generation kept until evicted");
        assert!(gfx.render_offscreen(&mut app, 0, 10).is_err());
        assert!(gfx.render_offscreen(&mut app, 9000, 10).is_err());
        // MSAA off works too
        app.call("render.settings", json!({"msaa": 1})).unwrap();
        app.update(0.0);
        let c = gfx.render_offscreen(&mut app, 64, 64).unwrap();
        assert_eq!(c.width, 64);
    });
}

fn shot(app: &mut App, id: u32, params: serde_json::Value) {
    let h = app.handle_json(&json!({"jsonrpc": "2.0", "id": id, "method": "render.screenshot", "params": params}).to_string());
    assert!(h.response.is_none(), "queued: {:?}", h.response);
}

/// render-3: a failed main render still completes the queued screenshots (they render at their
/// own size) and reports why in renderer.error until a render succeeds.
#[test]
fn failed_main_render_still_completes_screenshots() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_showcase(&mut app);
        gfx.attach(&mut app);
        app.update(0.0);
        shot(&mut app, 1, json!({"width": 96, "height": 64}));
        let e = gfx.render_offscreen(&mut app, 9000, 720).unwrap_err();
        assert!(e.contains("out of range"), "{e}");
        let done = app.api.take_completed();
        assert_eq!(done.len(), 1, "the screenshot is not left waiting");
        assert_eq!(done[0].1.as_ref().unwrap()["width"], 96);
        let s = app.call("render.stats", json!({})).unwrap();
        assert!(s["renderer"]["error"].as_str().unwrap().contains("out of range"), "{s}");
        gfx.render_offscreen(&mut app, 64, 48).unwrap();
        let s = app.call("render.stats", json!({})).unwrap();
        assert!(s["renderer"]["error"].is_null(), "{s}");
    });
}

/// render-9: a large screenshot's render target is released after use instead of pinning GPU
/// memory for the session; small ones (and the main target) are kept.
#[test]
fn large_screenshot_targets_are_released() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_showcase(&mut app);
        gfx.attach(&mut app);
        app.update(0.0);
        gfx.render_offscreen(&mut app, 64, 64).unwrap();
        let bytes = |app: &mut App| app.call("render.stats", json!({})).unwrap()["renderer"]["gpu_target_bytes"].as_u64().unwrap();
        let main = bytes(&mut app);
        assert_eq!(main, 64 * 64 * (8 * 4 + 4), "4x MSAA colour + depth + resolve");
        let path = root().join("../../target/golden-out/large_shot_test.png").display().to_string();
        shot(&mut app, 1, json!({"width": 2048, "height": 2048, "include_data": false, "path": path}));
        gfx.fulfil_screenshots(&mut app);
        assert_eq!(app.api.take_completed()[0].1.as_ref().unwrap()["width"], 2048);
        assert_eq!(bytes(&mut app), main, "the 2048² target is gone");
        shot(&mut app, 2, json!({"width": 320, "height": 200}));
        gfx.fulfil_screenshots(&mut app);
        assert!(app.api.take_completed()[0].1.is_ok());
        assert_eq!(bytes(&mut app), main + 320 * 200 * 36, "small screenshot targets are kept");
        // a screenshot at the main size reuses the main target
        shot(&mut app, 3, json!({"width": 64, "height": 64}));
        gfx.fulfil_screenshots(&mut app);
        assert!(app.api.take_completed()[0].1.is_ok());
        assert_eq!(bytes(&mut app), main + 320 * 200 * 36);
    });
}

/// render-8: meshes whose upload failed because the buffer pool was full are retried once
/// buffers free up, instead of staying invisible for the session.
#[test]
fn meshes_that_failed_for_lack_of_buffers_are_retried() {
    with_gfx(|gfx| {
        let mut app = app();
        // 2100 distinct meshes need 4200 buffers: more than the pool (4096) holds
        let mut es = Vec::new();
        for i in 0..2100 {
            let e = app.world.spawn_named("b");
            app.world.insert(e, Transform2D { pos: [(i % 50) as f32 * 0.1, (i / 50) as f32 * 0.1], rot: 0.0 });
            app.world.insert(e, vis(&format!("builtin:/prim/box?w=0.05&h=0.05&d=0.{:04}", 100 + i), "pm/plastic"));
            es.push(e);
        }
        app.update(0.0);
        gfx.render_offscreen(&mut app, 64, 64).unwrap();
        let st = |app: &mut App| app.call("render.stats", json!({})).unwrap()["renderer"].clone();
        let s = st(&mut app);
        let failed = s["gpu_failed_transient"].as_u64().unwrap();
        assert!(failed > 0, "the pool ran out: {s}");
        assert_eq!(s["gpu_meshes"].as_u64().unwrap() + failed, 2100);
        // keep the last 100 (uploaded last, so they include the failed ones)
        for e in es.drain(..2000) {
            app.world.despawn(e);
        }
        app.update(0.0);
        for _ in 0..62 {
            gfx.render_offscreen(&mut app, 64, 64).unwrap();
        }
        let s = st(&mut app);
        assert_eq!(s["gpu_failed_meshes"], 0, "{s}");
        assert_eq!(s["gpu_meshes"], 100, "idle meshes were evicted to make room: {s}");
    });
}

/// render-10: per-frame stream buffers shrink back after a burst of debug lines.
#[test]
fn stream_buffers_shrink_after_a_burst() {
    with_gfx(|gfx| {
        let mut app = app();
        let line = json!({"a": [0, 0, 0], "b": [1, 1, 0]});
        let lines: Vec<_> = (0..100_000).map(|_| line.clone()).collect();
        for _ in 0..2 {
            app.call("render.draw", json!({"lines": lines, "seconds": 0})).unwrap();
        }
        app.update(0.0);
        gfx.render_offscreen(&mut app, 16, 16).unwrap();
        let stream = |app: &mut App| app.call("render.stats", json!({})).unwrap()["renderer"]["gpu_stream_bytes"].as_u64().unwrap();
        assert!(stream(&mut app) >= 200_000 * 2 * 7 * 4, "{}", stream(&mut app));
        app.update(0.0);
        // the burst's 600-frame window ends with it in; the next window uses next to nothing
        for _ in 0..1200 {
            gfx.render_offscreen(&mut app, 16, 16).unwrap();
        }
        assert!(stream(&mut app) <= 2 * 64 * 1024, "{}", stream(&mut app));
    });
}

/// gap3-4: while the GPU context is lost nothing renders and screenshots fail with a specific
/// error; when it is restored the renderer rebuilds sokol and draws the same picture again.
#[test]
fn context_loss_and_restore() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_showcase(&mut app);
        gfx.attach(&mut app);
        app.update(0.0);
        let before = gfx.render_offscreen(&mut app, 160, 120).unwrap();
        shot(&mut app, 1, json!({"width": 64, "height": 64}));
        gfx.set_context_lost_override(Some(true));
        assert!(gfx.render_offscreen(&mut app, 160, 120).unwrap_err().contains("context lost"));
        assert!(gfx.context_lost());
        let done = app.api.take_completed();
        let e = done[0].1.as_ref().unwrap_err();
        assert!(e.message.contains("context") && e.data["hint"].as_str().unwrap().contains("reload"), "{e:?}");
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!((s["renderer"]["context_lost"].as_bool(), s["renderer"]["context_losses"].as_u64()), (Some(true), Some(1)));
        // new requests are refused at once
        let h = app.handle_json(r#"{"jsonrpc":"2.0","id":2,"method":"render.screenshot","params":{}}"#);
        assert!(h.response.unwrap().contains("context"));
        // restored: sokol and the renderer are rebuilt, meshes re-uploaded
        gfx.set_context_lost_override(Some(false));
        let after = gfx.render_offscreen(&mut app, 160, 120).unwrap();
        assert!(!gfx.context_lost() && gfx.is_ready());
        assert_eq!(before, after, "the rebuilt renderer draws the same picture");
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!(s["renderer"]["context_lost"], false);
        assert!(s["renderer"]["error"].is_null() && s["renderer"]["gpu_meshes"].as_u64().unwrap() > 0, "{s}");
        shot(&mut app, 3, json!({"width": 64, "height": 64}));
        gfx.fulfil_screenshots(&mut app);
        assert!(app.api.take_completed()[0].1.is_ok());
        gfx.set_context_lost_override(None);
    });
}

#[test]
fn renders_without_render_plugin() {
    with_gfx(|gfx| {
        let mut app = App::new();
        let img = gfx.render_offscreen(&mut app, 32, 16).unwrap();
        assert_eq!(img.rgba.len(), 32 * 16 * 4);
    });
}

// ---------------------------------------------------------------- unlit sprites

/// The test card of the unlit sprites (`gv_render::demo::spawn_sprite_card`): lit parts on three
/// depth layers and sprites of every shape in both blends in front of, behind and between
/// them. The same frame rendered twice is the same picture.
#[test]
fn golden_sprites() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_sprite_card(&mut app);
        let n = gv_render::demo::sprite_card().len();
        app.update(0.0);
        let img = gfx.render_offscreen(&mut app, W, H).unwrap();
        let again = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert!(img == again, "the same frame rendered twice differs: {:?}", img.compare(&again, 0));
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!(s["renderer"]["sprites"], n, "{s}");
        assert_eq!(s["stats"]["sprites"]["drawn"], n, "{s}");
        let with = s["renderer"]["draw_calls"].as_u64().unwrap();
        check_golden("sprites", &img);
        // all of them are one draw call
        app.call("render.draw", json!({"clear": true})).unwrap();
        app.update(0.0);
        let bare = gfx.render_offscreen(&mut app, W, H).unwrap();
        let s = app.call("render.stats", json!({})).unwrap();
        assert_eq!((s["renderer"]["sprites"].as_u64(), s["renderer"]["draw_calls"].as_u64()), (Some(0), Some(with - 1)), "{s}");
        assert!(img.compare(&bare, 8).unwrap().mismatch_ratio() > 0.1, "the sprites changed too little of the picture");
    });
}

/// A flat grey picture with an orthographic camera in which a pixel is a millimetre: pixel
/// (x, y) shows the world point ((x - 159.5) mm, (119.5 - y) mm).
fn sprite_bench() -> App {
    let mut app = app();
    app.call("render.settings", json!({"backdrop": false, "clear_color": [0.2, 0.2, 0.2], "vignette": 0.0})).unwrap();
    app.call("render.camera", json!({"projection": {"ortho": {"height": 0.24}}, "position": [0, 0, 1], "target": [0, 0, 0]})).unwrap();
    app
}

/// Draw `sprites` (render.draw items) for one frame and render it.
fn draw_sprites(gfx: &mut Gfx, app: &mut App, sprites: serde_json::Value) -> Image {
    app.call("render.draw", json!({"sprites": sprites, "seconds": 0, "clear": true})).unwrap();
    app.update(0.0);
    gfx.render_offscreen(app, W, H).unwrap()
}

/// The pixel that shows the world point (x, y), given in millimetres.
fn at_mm(img: &Image, x: f32, y: f32) -> [i32; 3] {
    let p = img.pixel((x + 159.5).round() as u32, (119.5 - y).round() as u32).expect("inside the picture");
    [p[0] as i32, p[1] as i32, p[2] as i32]
}

/// The clear colour of [`sprite_bench`], untouched.
fn is_grey(p: [i32; 3]) -> bool {
    same(p, [51; 3])
}

/// The same colour: the dither of `finish()` moves a channel by one step at most.
fn same(a: [i32; 3], b: [i32; 3]) -> bool {
    a.iter().zip(&b).all(|(a, b)| (a - b).abs() <= 1)
}

/// Without sprites nothing of theirs exists or is drawn: the same draw calls and stream bytes
/// as before, and after sprites were drawn the picture without them is the one from before.
#[test]
fn no_sprites_cost_nothing_and_leave_nothing() {
    with_gfx(|gfx| {
        let mut app = app();
        gv_render::demo::spawn_showcase(&mut app);
        app.update(0.0);
        let before = gfx.render_offscreen(&mut app, W, H).unwrap();
        let stats = |app: &mut App| {
            let s = app.call("render.stats", json!({})).unwrap();
            let r = &s["renderer"];
            (r["sprites"].as_u64().unwrap(), r["draw_calls"].as_u64().unwrap(), r["gpu_stream_bytes"].as_u64().unwrap())
        };
        let (sprites0, draws0, bytes0) = stats(&mut app);
        assert_eq!(sprites0, 0);
        let with = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0.6], "half_length": 0.5, "color": [1, 0, 0, 1]}]));
        let (sprites1, draws1, bytes1) = stats(&mut app);
        assert_eq!((sprites1, draws1), (1, draws0 + 1));
        assert!(bytes1 >= bytes0 + 48, "the sprite buffer exists now: {bytes0} -> {bytes1}");
        assert!(with != before);
        app.update(0.0);
        let after = gfx.render_offscreen(&mut app, W, H).unwrap();
        assert_eq!(stats(&mut app).0, 0);
        assert_eq!(stats(&mut app).1, draws0);
        assert!(after == before, "a frame without sprites differs after sprites were drawn: {:?}", after.compare(&before, 0));
    });
}

/// The shapes, pixel by pixel: a dot is a full disc with an edge about a pixel wide and no
/// corners, a puff falls off smoothly to nothing at its rim, a spark runs along its axis with
/// its bright head at the +axis end, and a sprite longer than wide has round ends.
#[test]
fn sprite_shapes() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        // dot: 20 mm radius, white
        let img = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": 0.02}]));
        let centre = at_mm(&img, 0.5, 0.5);
        assert!(centre.iter().all(|c| *c > 200), "{centre:?}");
        for (x, y) in [(18.5, 0.5), (0.5, -18.5), (13.5, 13.5), (-13.5, 13.5)] {
            assert!(same(at_mm(&img, x, y), centre), "inside the disc at ({x}, {y}): full, flat: {:?} vs {centre:?}", at_mm(&img, x, y));
        }
        for (x, y) in [(21.5, 0.5), (0.5, 21.5), (15.5, 15.5), (19.5, 19.5), (-19.5, 19.5), (19.5, -19.5)] {
            assert!(is_grey(at_mm(&img, x, y)), "outside the disc at ({x}, {y}): untouched, no corners: {:?}", at_mm(&img, x, y));
        }
        // the edge: between full and nothing on the rim (r = 20 mm lies between two pixels)
        let rim = at_mm(&img, 19.5, 0.5)[0] + at_mm(&img, 20.5, 0.5)[0];
        assert!((rim - (centre[0] + 51)).abs() <= 40, "the edge is centred on the rim: {rim} vs {}", centre[0] + 51);

        // puff: full in the middle, monotonically less towards the rim, nothing at it; no ring
        let img = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": 0.03, "shape": "puff"}]));
        let row: Vec<i32> = (0..36).map(|i| at_mm(&img, i as f32 + 0.5, 0.5)[0]).collect();
        assert!(row[0] > 200, "{row:?}");
        assert!(row.windows(2).all(|w| w[1] <= w[0] + 1), "brightness never rises towards the rim: {row:?}");
        assert!(
            (row[15] - (51.0 + (row[0] - 51) as f32 * 0.5625) as i32).abs() <= 12,
            "half way out it is (1 - 1/4)^2 of the middle: {row:?}"
        );
        assert!(row[27] - 51 <= 12 && row[27] > 51, "close to the rim next to nothing is left: {row:?}");
        assert!(row[30..].iter().all(|v| (v - 51).abs() <= 1), "nothing at and beyond the rim: {row:?}");
        assert!(is_grey(at_mm(&img, 22.5, 22.5)), "round: nothing in the corner of its quad");

        // spark along +y: head up. Bright near the head, faint near the tail, nothing beside it.
        let spark = |axis: [f32; 2]| json!([{"pos": [0, 0, 0], "half_length": 0.04, "half_width": 0.008, "axis": axis, "shape": "spark"}]);
        let img = draw_sprites(gfx, &mut app, spark([0.0, 1.0]));
        let (head, mid, tail) = (at_mm(&img, 0.5, 30.5)[0], at_mm(&img, 0.5, 0.5)[0], at_mm(&img, 0.5, -30.5)[0]);
        assert!(head > mid + 20 && mid > tail + 20 && tail < 80, "head {head}, middle {mid}, tail {tail}");
        assert!(head > 200, "the core near the head is full: {head}");
        assert!(at_mm(&img, 3.5, 30.5)[0] < head - 20, "it fades towards its sides");
        for (x, y) in [(9.5, 0.5), (-9.5, 30.5), (30.5, 0.5), (0.5, 41.5), (0.5, -41.5), (7.5, 38.5)] {
            assert!(is_grey(at_mm(&img, x, y)), "beside or beyond the streak at ({x}, {y}): {:?}", at_mm(&img, x, y));
        }
        // the same streak along other axes is the same picture turned
        let right = draw_sprites(gfx, &mut app, spark([1.0, 0.0]));
        let down = draw_sprites(gfx, &mut app, spark([0.0, -5.0]));
        for (a, b) in [(0.5f32, 30.5f32), (0.5, 0.5), (0.5, -30.5), (3.5, 30.5), (9.5, 0.5), (2.5, -10.5)] {
            let up = at_mm(&img, a, b)[0];
            assert!((right.pixel_mm(b, a) - up).abs() <= 3, "turned to +x at ({a}, {b}): {} vs {up}", right.pixel_mm(b, a));
            assert!((down.pixel_mm(a, -b) - up).abs() <= 3, "turned to -y at ({a}, {b}): {} vs {up}", down.pixel_mm(a, -b));
        }
        // diagonal: head towards (+1, +1)
        let diag = draw_sprites(gfx, &mut app, spark([1.0, 1.0]));
        assert!(at_mm(&diag, 21.5, 21.5)[0] > 200 && at_mm(&diag, -21.5, -21.5)[0] < 80);
        assert!(is_grey(at_mm(&diag, 21.5, -21.5)) && is_grey(at_mm(&diag, -21.5, 21.5)));

        // a dot longer than wide is a capsule along its axis: round ends, no corners
        let img = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": 0.05, "half_width": 0.01, "axis": [1, 0]}]));
        assert!(at_mm(&img, 48.5, 0.5)[0] > 200 && at_mm(&img, -48.5, 0.5)[0] > 200 && at_mm(&img, 30.5, 8.5)[0] > 200);
        for (x, y) in [(48.5, 8.5), (-48.5, -8.5), (51.5, 0.5), (0.5, 11.5)] {
            assert!(is_grey(at_mm(&img, x, y)), "({x}, {y}): {:?}", at_mm(&img, x, y));
        }
        // without an axis the length lies along the screen's x
        let flat = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": 0.05, "half_width": 0.01}]));
        assert!(flat == img, "{:?}", flat.compare(&img, 0));
    });
}

/// The edge of a dot is the shader's own one-pixel ramp and nothing else: the quad reaches far
/// enough beyond the rim that no pixel of the ramp is cut by the quad's edge. (It reached half
/// a pixel, so the outer pixels of the ramp were partly covered and multisampling dimmed them
/// by its sample pattern: up to 41/255 between Metal and WebGL2 on a thin beam.)
#[test]
fn a_dot_s_edge_does_not_depend_on_the_multisampling() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        for msaa in [4, 1] {
            app.call("render.settings", json!({"msaa": msaa})).unwrap();
            for radius in [20.1f32, 20.2, 20.3, 20.4, 20.6, 20.8] {
                // centred on a pixel corner: the pixel centres along the axes are at n + 0.5 mm
                let img = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": radius * 0.001}]));
                let full = at_mm(&img, 0.5, 0.5)[0];
                for r in [20.5f32, 21.5] {
                    // the ramp: full half a pixel inside the rim, nothing half a pixel outside
                    let k = (0.5 + radius - r).clamp(0.0, 1.0);
                    let want = 51.0 + k * (full - 51) as f32;
                    for (x, y) in [(r, 0.5), (-r, 0.5), (0.5, r), (0.5, -r), (r, -0.5), (-0.5, -r)] {
                        let got = at_mm(&img, x, y)[0] as f32;
                        // the pixel is 0.5 mm off the axis: its distance is a little more than r
                        let k = (0.5 + radius - (x * x + y * y).sqrt()).clamp(0.0, 1.0);
                        let want_here = 51.0 + k * (full - 51) as f32;
                        assert!(
                            (got - want_here).abs() <= 4.0,
                            "msaa {msaa}, radius {radius} mm, pixel ({x}, {y}): {got}, the ramp gives {want_here:.0} (on the axis {want:.0})"
                        );
                    }
                }
            }
        }
    });
}

/// A sprite without area (a half size of zero, or one so small that the product underflows)
/// draws nothing. (The shader told the blends apart by the faded alpha, so an alpha blended
/// sprite whose area faded to exactly 0 was drawn as an additive one of its full colour, a
/// pixel wide.)
#[test]
fn a_sprite_without_area_draws_nothing() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        let bare = draw_sprites(gfx, &mut app, json!([]));
        for (length, width) in [(0.0, 0.0), (0.0, 0.01), (0.01, 0.0), (1e-30, 1e-30)] {
            for shape in ["dot", "puff", "spark"] {
                for blend in ["alpha", "add"] {
                    let img = draw_sprites(
                        gfx,
                        &mut app,
                        json!([{"pos": [0.0005, 0.0005, 0], "half_length": length, "half_width": width, "shape": shape,
                                "color": [16, 16, 16, 1], "blend": blend}]),
                    );
                    assert_eq!(app.call("render.stats", json!({})).unwrap()["renderer"]["sprites"], 1);
                    let d = img.compare(&bare, 0).unwrap();
                    assert!(
                        d.max_delta == 0,
                        "{shape}, {blend}, {length} x {width} m: drew something: {d:?}, middle {:?}",
                        at_mm(&img, 0.5, 0.5)
                    );
                }
            }
        }
        // the smallest sizes that still have an area fade in from nothing: no pop
        let img = draw_sprites(gfx, &mut app, json!([{"pos": [0.0005, 0.0005, 0], "half_length": 1e-6, "color": [1, 1, 1, 1]}]));
        assert!(img.compare(&bare, 1).unwrap().mismatched == 0, "a dot of a micrometre is next to nothing");
    });
}

trait PixelMm {
    fn pixel_mm(&self, x: f32, y: f32) -> i32;
}
impl PixelMm for Image {
    /// The red channel at the world point (x, y) mm.
    fn pixel_mm(&self, x: f32, y: f32) -> i32 {
        at_mm(self, x, y)[0]
    }
}

/// Blending and order: alpha sprites cover in the order of their depth whatever order they
/// were submitted in (ties: the later one on top), additive ones only ever add, and both are
/// one sorted list.
#[test]
fn sprites_blend_in_depth_order() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        let dot =
            |x: f32, z: f32, color: [f32; 4], blend: &str| json!({"pos": [x, 0, z], "half_length": 0.02, "color": color, "blend": blend});
        let (red, blue) = ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]);
        // red near, blue far, overlapping around x = 0
        let a = draw_sprites(gfx, &mut app, json!([dot(-0.01, 0.01, red, "alpha"), dot(0.01, -0.01, blue, "alpha")]));
        let b = draw_sprites(gfx, &mut app, json!([dot(0.01, -0.01, blue, "alpha"), dot(-0.01, 0.01, red, "alpha")]));
        assert!(a == b, "the order of submission shows: {:?}", a.compare(&b, 0));
        let (only_red, only_blue, both) = (at_mm(&a, -20.5, 0.5), at_mm(&a, 20.5, 0.5), at_mm(&a, 0.5, 0.5));
        assert!(only_red[0] > 150 && only_red[2] < 60 && only_blue[2] > 150 && only_blue[0] < 60, "{only_red:?} {only_blue:?}");
        assert!(same(both, only_red), "the nearer one covers: {both:?} vs {only_red:?}");
        // at one depth the later one is on top
        let tie = draw_sprites(gfx, &mut app, json!([dot(-0.01, 0.0, red, "alpha"), dot(0.01, 0.0, blue, "alpha")]));
        assert!(same(at_mm(&tie, 0.5, 0.5), only_blue), "{:?}", at_mm(&tie, 0.5, 0.5));
        let tie = draw_sprites(gfx, &mut app, json!([dot(0.01, 0.0, blue, "alpha"), dot(-0.01, 0.0, red, "alpha")]));
        assert!(same(at_mm(&tie, 0.5, 0.5), only_red), "{:?}", at_mm(&tie, 0.5, 0.5));

        // half transparent black over the grey: half the grey, exactly (the picture's own values are mixed)
        let half = draw_sprites(gfx, &mut app, json!([dot(0.0, 0.0, [0.0, 0.0, 0.0, 0.5], "alpha")]));
        assert!(at_mm(&half, 0.5, 0.5).iter().all(|c| (c - 26).abs() <= 1), "{:?}", at_mm(&half, 0.5, 0.5));
        // alpha 0 draws nothing at all
        let none =
            draw_sprites(gfx, &mut app, json!([dot(0.0, 0.0, [1.0, 1.0, 1.0, 0.0], "alpha"), dot(0.0, 0.0, [0.0, 0.0, 0.0, 1.0], "add")]));
        assert!(is_grey(at_mm(&none, 0.5, 0.5)), "{:?}", at_mm(&none, 0.5, 0.5));

        // additive: adds to what is there, and two add up; the order does not matter
        let dim = [0.05, 0.1, 0.2, 1.0];
        let one = draw_sprites(gfx, &mut app, json!([dot(-0.01, 0.0, dim, "add")]));
        let two = draw_sprites(gfx, &mut app, json!([dot(-0.01, 0.01, dim, "add"), dot(0.01, -0.01, dim, "add")]));
        let two_rev = draw_sprites(gfx, &mut app, json!([dot(0.01, -0.01, dim, "add"), dot(-0.01, 0.01, dim, "add")]));
        assert!(two == two_rev);
        let (single, double) = (at_mm(&two, -20.5, 0.5), at_mm(&two, 0.5, 0.5));
        assert!(same(at_mm(&one, -20.5, 0.5), single));
        for c in 0..3 {
            assert!(single[c] > 51 + 5, "an additive sprite brightens: {single:?}");
            assert!((double[c] - (2 * single[c] - 51).min(255)).abs() <= 3, "two of them add up: {single:?} {double:?}");
        }
        assert!(single[2] > single[1] && single[1] > single[0], "in its own colour: {single:?}");
        // alpha scales an additive sprite's light
        let faint = draw_sprites(gfx, &mut app, json!([dot(-0.01, 0.0, [0.05, 0.1, 0.2, 0.5], "add")]));
        let halved = draw_sprites(gfx, &mut app, json!([dot(-0.01, 0.0, [0.025, 0.05, 0.1, 1.0], "add")]));
        assert!(faint == halved);
        // a strong one is white-hot: 8x over the tone map's shoulder
        let hot = draw_sprites(gfx, &mut app, json!([dot(0.0, 0.0, [8.0, 4.0, 1.0, 1.0], "add")]));
        assert!(at_mm(&hot, 0.5, 0.5).iter().all(|c| *c >= 250), "{:?}", at_mm(&hot, 0.5, 0.5));

        // one sorted list for both blends: an alpha sprite in front covers an additive one
        // behind it, and an additive one in front adds to the alpha one behind
        let black = [0.0, 0.0, 0.0, 1.0];
        let glow = [0.2, 0.2, 0.2, 1.0];
        let covered = draw_sprites(gfx, &mut app, json!([dot(0.0, 0.01, black, "alpha"), dot(0.0, -0.01, glow, "add")]));
        assert!(at_mm(&covered, 0.5, 0.5).iter().all(|c| *c <= 1), "{:?}", at_mm(&covered, 0.5, 0.5));
        let lit = draw_sprites(gfx, &mut app, json!([dot(0.0, 0.01, glow, "add"), dot(0.0, -0.01, black, "alpha")]));
        assert!(at_mm(&lit, 0.5, 0.5).iter().all(|c| *c > 60), "{:?}", at_mm(&lit, 0.5, 0.5));
    });
}

/// Sprites are tested against the depth of the lit scene and write none themselves; they are
/// drawn before the debug lines.
#[test]
fn sprites_are_depth_tested_and_write_no_depth() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        // an opaque box 40 mm wide at z = 0 (4 mm thick), left of the middle
        spawn(&mut app, "box", [-0.03, 0.0], 0.0, vis("builtin:/prim/box?w=0.04&h=0.08&d=0.004&bevel=0", "pm/plastic?tint=#20c020"));
        let dot = |z: f32| json!([{"pos": [-0.01, 0, z], "half_length": 0.02, "color": [1, 0, 0, 1]}]);
        let bare = draw_sprites(gfx, &mut app, json!([]));
        let on_box = at_mm(&bare, -20.5, 0.5);
        assert!(on_box[1] > on_box[0] + 40, "the box is green: {on_box:?}");
        // behind the box: hidden where the box is, visible beside it
        let behind = draw_sprites(gfx, &mut app, dot(-0.01));
        assert!(same(at_mm(&behind, -20.5, 0.5), on_box), "{:?} vs {on_box:?}", at_mm(&behind, -20.5, 0.5));
        let red = at_mm(&behind, 0.5, 0.5);
        assert!(red[0] > 150 && red[1] < 60, "{red:?}");
        // in front of it: over the box too
        let front = draw_sprites(gfx, &mut app, dot(0.01));
        assert!(same(at_mm(&front, -20.5, 0.5), red) && same(at_mm(&front, 0.5, 0.5), red), "{:?}", at_mm(&front, -20.5, 0.5));
        // a faint sprite in front of a debug line: the line (drawn after it, depth tested) still shows
        let line = json!({"a": [-0.1, 0.05, 0], "b": [0.1, 0.05, 0], "color": [1, 1, 0, 1]});
        app.call("render.draw", json!({"lines": [line], "seconds": 0, "clear": true})).unwrap();
        app.update(0.0);
        let just_line = gfx.render_offscreen(&mut app, W, H).unwrap();
        app.call(
            "render.draw",
            json!({"lines": [line], "sprites": [{"pos": [0, 0.05, 0.02], "half_length": 0.02, "color": [0, 0, 0, 0.02]}], "seconds": 0, "clear": true}),
        )
        .unwrap();
        app.update(0.0);
        let under = gfx.render_offscreen(&mut app, W, H).unwrap();
        let row = (119.5f32 - 50.0).round() as u32;
        let yellow =
            |img: &Image| (150..170).filter(|x| img.pixel(*x, row).is_some_and(|p| p[0] > 150 && p[1] > 150 && p[2] < 100)).count();
        assert!(yellow(&just_line) >= 18, "{}", yellow(&just_line));
        assert_eq!(yellow(&under), yellow(&just_line), "a sprite wrote depth: the line behind it is gone");
    });
}

/// A sprite belongs to its depth layer (the plane z = its centre's z), however the camera looks
/// at the layers: half a millimetre in front of a face it is whole, half a millimetre behind
/// it is hidden, with a camera that looks 5 and 20 degrees down as well as straight on, in
/// perspective and orthographic. (The quad faces the eye: tested at its own depth, its upper
/// half dipped behind the face in front of which its centre is, and the face cut it along a
/// straight line; the lower half of one behind the face showed through it.) A camera that
/// sees the layers nearly edge on draws it without harm.
#[test]
fn a_sprite_is_hidden_by_what_is_in_front_of_its_layer_and_by_nothing_else() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        let red = |img: &Image| {
            (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).filter(|(x, y)| img.pixel(*x, *y).is_some_and(|p| p[0] > 150)).count()
        };
        // a disc of 20 mm at depth z, in the middle
        let disc = |z: f32| json!([{"pos": [0, 0, z], "half_length": 0.02, "color": [1, 0, 0, 1]}]);
        for projection in [json!({"perspective": {"fov_y": 0.6}}), json!({"ortho": {"height": 0.24}})] {
            for down in [0.0f32, 5.0, 20.0] {
                let (sin, cos) = down.to_radians().sin_cos();
                let camera = json!({"projection": projection, "position": [0, 0.52 * sin, 0.52 * cos], "target": [0, 0, 0]});
                app.call("render.camera", camera).unwrap();
                let what = format!("{projection}, looking {down} degrees down");
                // alone: all of it
                let alone = red(&draw_sprites(gfx, &mut app, disc(0.0025)));
                assert!(alone > 400, "{what}: {alone} red pixels of the disc alone");
                // with a wall behind it whose face is at z = +2 mm (an opaque box, 4 mm thick)
                spawn(&mut app, "wall", [0.0, 0.0], 0.0, vis("builtin:/prim/box?w=0.2&h=0.2&d=0.004&bevel=0", "pm/plastic?tint=#20c020"));
                let in_front = red(&draw_sprites(gfx, &mut app, disc(0.0025)));
                let behind = red(&draw_sprites(gfx, &mut app, disc(0.0015)));
                let wall = app.world.find_by_name("wall")[0];
                app.world.despawn(wall);
                // (the pixels of its soft edge mix with the wall's colour instead of the grey:
                // a few of them fall to the other side of "red"; a cut takes a quarter and more)
                assert!(
                    in_front.abs_diff(alone) <= alone / 20,
                    "{what}: half a millimetre in front of the wall's face {in_front} of the disc's {alone} pixels are drawn"
                );
                assert_eq!(behind, 0, "{what}: half a millimetre behind the wall's face the disc shows through it");
            }
        }
        // nearly edge on (80 degrees): the plane of the layer is no depth to test at, and the
        // disc is drawn as the quad it is
        let (sin, cos) = 80.0f32.to_radians().sin_cos();
        app.call(
            "render.camera",
            json!({"projection": {"perspective": {"fov_y": 0.6}}, "position": [0, 0.52 * sin, 0.52 * cos], "target": [0, 0, 0]}),
        )
        .unwrap();
        assert!(red(&draw_sprites(gfx, &mut app, disc(0.0025))) > 400);
    });
}

/// Small and large: a sprite far smaller than a pixel neither vanishes nor pops as it moves
/// between pixels, and one far larger than the picture (or behind the camera, or huge and
/// close) is drawn without harm.
#[test]
fn sprites_smaller_than_a_pixel_and_larger_than_the_picture() {
    with_gfx(|gfx| {
        let mut app = sprite_bench();
        app.call("render.settings", json!({"clear_color": [0, 0, 0]})).unwrap();
        // (shape, half length and half width in mm, brightness): each a fraction of a pixel wide
        // in a picture whose pixels are 1 mm, bright enough to stay above the tone map's toe
        for (shape, length, width, rgb) in [("dot", 0.2, 0.2, 2.0), ("puff", 0.2, 0.2, 16.0), ("spark", 2.0, 0.2, 4.0)] {
            let sprite = |x: f32, y: f32, scale: f32| {
                json!([{"pos": [x, y, 0], "half_length": length * scale * 0.001, "half_width": width * scale * 0.001, "axis": [1, 0],
                        "shape": shape, "color": [rgb, rgb, rgb, 1], "blend": "add"}])
            };
            // twenty times the size, the same sprite is white where it is brightest
            let big = draw_sprites(gfx, &mut app, sprite(0.0005, 0.0005, 20.0));
            let brightest =
                |img: &Image| (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).map(|(x, y)| img.pixel(x, y).unwrap()[1]).max().unwrap();
            assert!(brightest(&big) >= 250, "{shape}: {}", brightest(&big));
            let mut sums = Vec::new();
            for step in 0..8 {
                // eight places within a pixel
                let (x, y) = (0.0005 + step as f32 * 0.000125, 0.0005 + step as f32 * 0.00005);
                let img = draw_sprites(gfx, &mut app, sprite(x, y, 1.0));
                let (mut light, mut lit) = (0.0f64, 0);
                for py in 0..H {
                    for px in 0..W {
                        let v = img.pixel(px, py).unwrap()[1] as f64 / 255.0;
                        // the light of the pixel (sRGB decoded)
                        light += if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
                        lit += (v > 2.5 / 255.0) as i32;
                    }
                }
                let max = brightest(&img);
                assert!(max >= 40, "{shape} at step {step}: vanished (brightest pixel {max})");
                assert!(max <= 235, "{shape} at step {step}: a sprite thinner than a pixel lit one fully ({max})");
                assert!((1..=18).contains(&lit), "{shape} at step {step}: {lit} pixels lit");
                sums.push(light);
            }
            let (lo, hi) = (sums.iter().cloned().fold(f64::MAX, f64::min), sums.iter().cloned().fold(0.0, f64::max));
            // measured on Metal: 1.30 (dot), 1.12 (puff), 1.45 (spark); most of it is the tone
            // map's toe, which takes more of the light when it is spread over more pixels
            assert!(hi <= lo * 2.0, "{shape}: its light flickers as it moves within a pixel: {sums:?}");
        }
        // huge sprites: the picture is covered, nothing breaks
        let img = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": 1000, "color": [1, 0, 0, 1]}]));
        for (x, y) in [(0, 0), (W - 1, 0), (0, H - 1), (W - 1, H - 1), (W / 2, H / 2)] {
            let p = img.pixel(x, y).unwrap();
            assert!(p[0] > 150 && p[1] < 60, "({x}, {y}): {p:?}");
        }
        // a perspective camera: sprites behind it and at the eye itself draw nothing harmful
        app.call("render.camera", json!({"projection": {"perspective": {"fov_y": 0.6}}, "position": [0, 0, 0.45], "target": [0, 0, 0]}))
            .unwrap();
        let img = draw_sprites(
            gfx,
            &mut app,
            json!([
                {"pos": [0, 0, 0.9], "half_length": 0.1, "color": [1, 0, 0, 1]},
                {"pos": [0, 0, 0.45], "half_length": 0.0, "color": [1, 0, 0, 1]},
                {"pos": [0, 0, 0.45], "half_length": 0.1, "axis": [1, 0], "shape": "spark", "color": [1, 0, 0, 1]},
                {"pos": [0, 0, 0], "half_length": 0.0, "half_width": 0.0},
                {"pos": [1e6, -1e6, 1e6], "half_length": 1000, "color": [16, 16, 16, 1], "blend": "add"}
            ]),
        );
        assert_eq!(app.call("render.stats", json!({})).unwrap()["renderer"]["sprites"], 5);
        assert_eq!(img.pixel(10, 10), Some([0, 0, 0, 255]));
        // seen from the side, a sprite without an axis still faces the camera: a disc as wide as high
        app.call("render.camera", json!({"position": [0.4, 0.2, 0.3], "target": [0, 0, 0]})).unwrap();
        let img = draw_sprites(gfx, &mut app, json!([{"pos": [0, 0, 0], "half_length": 0.03}]));
        let (mut x0, mut x1, mut y0, mut y1) = (W, 0, H, 0);
        for py in 0..H {
            for px in 0..W {
                if img.pixel(px, py).unwrap()[0] > 128 {
                    (x0, x1, y0, y1) = (x0.min(px), x1.max(px), y0.min(py), y1.max(py));
                }
            }
        }
        let (w, h) = (x1 as i32 - x0 as i32 + 1, y1 as i32 - y0 as i32 + 1);
        assert!(w > 20 && (w - h).abs() <= 1, "a billboard is round on screen: {w} x {h}");
    });
}
