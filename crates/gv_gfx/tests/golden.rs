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
