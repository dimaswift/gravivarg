//! gv_render contract tests. Run natively (`cargo test -p gv_render`) AND under node
//! (`cargo wtest -p gv_render`): extraction is CPU-only, so results (incl. the golden hash of
//! the render components) must match on both.
use glam::{Vec2, Vec3};
use gv_core::{App, Plugin, Stage, Transform2D, codes, json};
use gv_render::{
    Camera, Light, LightKind, Projection, RenderFrame, RenderPlugin, Visual,
    extract::{self, lerp_transform},
};
use serde_json::Value;

fn app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(RenderPlugin::default());
    app
}

fn spawn(app: &mut App, name: &str, pos: [f32; 2], v: Visual) -> gv_core::Entity {
    let e = app.world.spawn_named(name);
    app.world.insert(e, Transform2D { pos, rot: 0.0 });
    app.world.insert(e, v);
    e
}

fn vis(mesh: &str, material: &str) -> Visual {
    Visual { mesh: mesh.into(), material: material.into(), ..Visual::default() }
}

fn frame(app: &App) -> RenderFrame {
    app.world.runtime::<RenderFrame>().unwrap().clone()
}

#[test]
fn extraction_batches_by_material_and_mesh() {
    let mut app = app();
    for i in 0..5 {
        spawn(&mut app, "a", [i as f32, 0.0], vis("builtin:/prim/box", "pm/brass"));
    }
    for i in 0..3 {
        spawn(&mut app, "b", [i as f32, 2.0], vis("builtin:/prim/gear?teeth=10", "pm/brass"));
    }
    spawn(&mut app, "c", [0.0, -2.0], vis("builtin:/prim/box", "pm/rubber"));
    spawn(&mut app, "glass", [0.0, -3.0], vis("builtin:/prim/box", "pm/glass"));
    spawn(&mut app, "hidden", [0.0, 5.0], Visual { visible: false, ..vis("builtin:/prim/box", "pm/brass") });
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.frame, 1);
    assert_eq!(f.stats.visuals, 11);
    assert_eq!(f.stats.drawn, 10);
    assert_eq!(f.stats.hidden, 1);
    assert_eq!(f.instances.len(), 10);
    assert_eq!(f.batches.len(), 4, "{:#?}", f.batches);
    assert_eq!(f.batches.iter().map(|b| b.instance_count).sum::<u32>(), 10);
    // translucent batches come last
    assert!(f.batches.last().unwrap().transparent);
    assert!(f.batches[..3].iter().all(|b| !b.transparent));
    // batch ranges are contiguous and consistent with instances
    for b in &f.batches {
        for i in b.first_instance..b.first_instance + b.instance_count {
            let inst = &f.instances[i as usize];
            assert_eq!((inst.mesh, inst.material), (b.mesh, b.material));
        }
    }
    assert_eq!(f.meshes.len(), 2);
    assert!(f.stats.triangles > 0);
    assert!(f.auto_camera, "no camera entity -> automatic camera");
    let b = f.bounds.unwrap();
    assert!(b.min.x < -0.4 && b.max.x > 4.4 && b.max.y > 2.4);
    // the automatic camera looks straight down -Z at the bounds centre
    assert!((f.camera.target - b.center()).length() < 1e-4);
    assert!(f.camera.eye.z > b.max.z);
    assert!(f.lights.default_rig && f.lights.key.unwrap().shadows);
}

#[test]
fn missing_meshes_and_bad_materials_are_reported() {
    let mut app = app();
    spawn(&mut app, "x", [0.0, 0.0], vis("core:/nope.gvmesh", ""));
    spawn(&mut app, "y", [0.0, 0.0], vis("builtin:/prim/blob", ""));
    spawn(&mut app, "z", [0.0, 0.0], vis("builtin:/prim/box", "pm/stell"));
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.stats.drawn, 1);
    assert_eq!(f.stats.missing.len(), 2);
    assert!(f.stats.missing.iter().any(|m| m.state.contains("available")), "{:?}", f.stats.missing);
    assert_eq!(f.stats.material_errors, vec!["pm/stell".to_string()]);
    assert_eq!(f.material(f.instances[0].material).preset, "fallback");
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["missing"].as_array().unwrap().len(), 2);
    assert_eq!(s["renderer"]["active"], false);
    assert!(s["hint"].as_str().unwrap().contains("headless"));
}

#[test]
fn cooked_mesh_bytes_are_decoded() {
    let mut app = app();
    let mesh = gv_render::prim::generate("box").unwrap();
    app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_bytes("core:/part.gvmesh", gv_assets::encode_mesh(&mesh)).unwrap();
    app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_bytes("core:/junk.gvmesh", b"nope".to_vec()).unwrap();
    spawn(&mut app, "p", [0.0, 0.0], vis("core:/part.gvmesh", ""));
    spawn(&mut app, "q", [0.0, 0.0], vis("core:/junk.gvmesh", ""));
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.stats.drawn, 1);
    assert!(f.stats.missing[0].state.contains("not a mesh"), "{:?}", f.stats.missing);
    // a mesh with no material on the submesh falls back to the prim default (brushed steel)
    assert_eq!(f.material(f.instances[0].material).preset, "steel_brushed");
}

struct Mover;
impl Plugin for Mover {
    fn name(&self) -> &'static str {
        "test.mover"
    }
    fn build(&self, app: &mut App) {
        app.add_system(Stage::Tick, "test.move", 0, |app| {
            for (_, t) in app.world.store_mut::<Transform2D>().iter_mut() {
                t.pos[0] += 1.0;
                t.rot += 0.5;
            }
        });
    }
}

#[test]
fn interpolates_between_ticks_with_alpha() {
    let mut app = app();
    app.add_plugin(Mover);
    let e = spawn(&mut app, "m", [0.0, 0.0], vis("builtin:/prim/box", ""));
    let dt = app.world.resource::<gv_core::Time>().dt as f64;
    app.update(dt * 1.5); // one tick (x: 0 -> 1) + half a tick accumulated
    let f = frame(&app);
    let a = f.alpha;
    assert!((a - 0.5).abs() < 1e-3, "alpha {a}");
    let inst = f.instances.iter().find(|i| i.entity == e).unwrap();
    let x = inst.model.w_axis.x;
    assert!((x - 0.5).abs() < 1e-3, "interpolated x {x}");
    // `drawn_pose` is that pose, for feeders that put sprites on an entity
    let pose = extract::drawn_pose(&app.world, e, a).unwrap();
    assert_eq!((pose.pos[0], pose.rot), (x, lerp_transform(&Transform2D::default(), &Transform2D { pos: [1.0, 0.0], rot: 0.5 }, a).rot));
    assert_eq!(extract::drawn_pose(&app.world, e, 1.0).unwrap().pos, [1.0, 0.0], "the pose now at alpha 1");
    let nobody = app.world.spawn_named("no pose");
    assert!(extract::drawn_pose(&app.world, nobody, a).is_none());
    // paused: draw exactly the current state
    app.control.paused = true;
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.alpha, 1.0);
    assert!((f.instances[0].model.w_axis.x - 1.0).abs() < 1e-6);
    // a restore invalidates history (no interpolation across a load)
    let snap = app.snapshot().unwrap();
    app.control.paused = false;
    app.restore(&snap).unwrap();
    app.control.accumulator = dt * 0.25;
    app.update(0.0);
    assert!((frame(&app).instances[0].model.w_axis.x - 1.0).abs() < 1e-6);
    assert_eq!(extract::drawn_pose(&app.world, e, 0.25).unwrap().pos, [1.0, 0.0], "and neither does drawn_pose");
}

#[test]
fn lerp_transform_takes_short_arc_and_snaps_teleports() {
    let a = Transform2D { pos: [0.0, 0.0], rot: 3.0 };
    let b = Transform2D { pos: [1.0, 0.0], rot: -3.0 }; // ~0.28 rad apart across ±π
    let m = lerp_transform(&a, &b, 0.5);
    assert!((m.pos[0] - 0.5).abs() < 1e-6);
    let mid = (m.rot - b.rot).rem_euclid(std::f32::consts::TAU);
    assert!(!(0.2..=std::f32::consts::TAU - 0.2).contains(&mid), "rot {}", m.rot);
    let far = Transform2D { pos: [100.0, 0.0], rot: 0.0 };
    assert_eq!(lerp_transform(&a, &far, 0.1), far);
    assert_eq!(lerp_transform(&a, &b, 1.0).pos, b.pos);
}

#[test]
fn camera_matrices_project_target_to_centre() {
    let mut app = app();
    spawn(&mut app, "box", [0.0, 0.0], vis("builtin:/prim/box", ""));
    let cam = app.world.spawn_named("cam");
    app.world.insert(cam, Camera { position: [0.0, 0.0, 10.0], target: [2.0, 1.0, 0.0], ..Camera::default() });
    app.update(0.0);
    let f = frame(&app);
    assert!(!f.auto_camera);
    assert_eq!(f.camera.entity, Some(cam));
    for z01 in [true, false] {
        let vp = f.camera.view_proj(2.0, z01);
        let c = vp * Vec3::new(2.0, 1.0, 0.0).extend(1.0);
        let n = c.truncate() / c.w;
        assert!(n.x.abs() < 1e-5 && n.y.abs() < 1e-5, "{n}");
        assert!(if z01 { (0.0..1.0).contains(&n.z) } else { (-1.0..1.0).contains(&n.z) });
    }
    let (px, depth) = f.camera.project(Vec3::new(2.0, 1.0, 0.0), 800.0, 600.0).unwrap();
    assert!((px - Vec2::new(400.0, 300.0)).length() < 1e-2 && depth > 0.0);
    // ray through the centre pixel points at the target
    let (o, d) = f.camera.ray(Vec2::ZERO, 4.0 / 3.0);
    let to_t = (Vec3::new(2.0, 1.0, 0.0) - o).normalize();
    assert!(d.dot(to_t) > 0.9999);
    // ortho: visible height = height / zoom
    let mut c = app.world.get_cloned::<Camera>(cam).unwrap();
    c.projection = Projection::Ortho { height: 4.0 };
    c.zoom = 2.0;
    c.position = [2.0, 1.0, 10.0]; // straight-on, so world +Y is screen up
    app.world.insert(cam, c);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.camera.projection, Projection::Ortho { height: 2.0 });
    let vp = f.camera.view_proj(1.0, true);
    let top = vp * (f.camera.target + Vec3::Y * 1.0).extend(1.0);
    assert!((top.y / top.w - 1.0).abs() < 1e-3, "top edge at +h/2");
}

#[test]
fn camera_follow_tracks_entity() {
    let mut app = app();
    app.add_plugin(Mover);
    let e = spawn(&mut app, "car", [0.0, 0.0], vis("builtin:/prim/box", ""));
    let r = app.call("render.camera", json!({"follow": e, "position": [0, 0, 8], "target": [0, 0, 0]})).unwrap();
    assert_eq!(r["created"], true);
    app.control.paused = true;
    app.call("sim.step", json!({"ticks": 3})).unwrap();
    app.update(0.0);
    let f = frame(&app);
    assert!((f.camera.target.x - 3.0).abs() < 1e-5 && (f.camera.eye.x - 3.0).abs() < 1e-5);
    let r = app.call("render.camera", json!({"unfollow": true})).unwrap();
    assert!(r["camera"]["follow"].is_null());
}

#[test]
fn camera_api_get_set_fit_and_errors() {
    let mut app = app();
    spawn(&mut app, "a", [-3.0, 0.0], vis("builtin:/prim/box", ""));
    spawn(&mut app, "b", [3.0, 1.0], vis("builtin:/prim/box", ""));
    let r = app.call("render.camera", json!({})).unwrap();
    assert_eq!(r["auto"], true);
    assert!(r["entity"].is_null());
    let r = app.call("render.camera", json!({"zoom": 2.0})).unwrap();
    assert_eq!(r["created"], true);
    assert_eq!(r["camera"]["zoom"], 2.0);
    let r = app.call("render.camera", json!({"position": [1, 2, 30], "target": [0, 0, 0], "fit": true})).unwrap();
    let view = &r["view"];
    // fitted: everything projects inside the viewport
    let f = gv_render::extract::extract(&mut app);
    for p in f.bounds.unwrap().corners() {
        let (px, _) = f.camera.project(p, 1280.0, 720.0).unwrap();
        assert!(px.x >= -1.0 && px.x <= 1281.0 && px.y >= -1.0 && px.y <= 721.0, "{px} not visible; view {view}");
    }
    let e = app.call("render.camera", json!({"zoom": -1})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["hint"].is_string());
    let e = app.call("render.camera", json!({"projection": {"perspective": {"fov_y": 60}}})).unwrap_err();
    assert!(e.data["hint"].as_str().unwrap().contains("radians"));
    let e = app.call("render.camera", json!({"entity": "99v0"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    let e = app.call("render.camera", json!({"near": 10, "far": 5})).unwrap_err();
    assert!(e.message.contains("far"));
    let e = app.call("render.camera", json!({"zom": 1})).unwrap_err();
    assert!(e.data["params_schema"].is_object());
    let e = app.call("render.camera", json!({"follow": "77v3"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
}

#[test]
fn settings_debug_draw_materials_prims_api() {
    let mut app = app();
    let s = app.call("render.settings", json!({"exposure": 1.5, "grid": false})).unwrap();
    assert_eq!(s["exposure"], 1.5);
    assert_eq!(s["grid"], false);
    assert!(app.call("render.settings", json!({"msaa": 3})).unwrap_err().data["hint"].is_string());
    assert!(app.call("render.settings", json!({"backdrop_color": [2, 0, 0]})).is_err());
    let s = app.call("render.settings", json!({"reset": true})).unwrap();
    assert_eq!(s["grid"], true);

    spawn(&mut app, "named", [0.0, 0.0], vis("builtin:/prim/box", ""));
    let d = app.call("render.debug", json!({"aabbs": true, "names": true, "origins": true})).unwrap();
    assert_eq!(d["aabbs"], true);
    app.call("render.draw", json!({"lines": [{"a": [0, 0, 0], "b": [1, 0, 0]}], "texts": [{"pos": [0, 1, 0], "text": "hi"}]})).unwrap();
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.lines.len(), 12 + 2 + 1, "aabb edges + origin axes + user line");
    assert_eq!(f.texts.len(), 2);
    assert!(f.texts.iter().any(|t| t.text.starts_with("named")));
    app.update(0.0);
    assert_eq!(frame(&app).lines.len(), 14, "seconds=0 items live for one frame");
    let d = app.call("render.debug", json!({"all": false})).unwrap();
    assert_eq!(d["names"], false);
    assert!(app.call("render.draw", json!({"seconds": -1})).is_err());

    let m = app.call("render.materials", json!({})).unwrap();
    assert!(m["presets"].as_array().unwrap().len() >= 11);
    let m = app.call("render.materials", json!({"key": "pm/steel_painted?tint=#2f6f4f&wear=0.3"})).unwrap();
    assert_eq!(m["ok"], true);
    let e = app.call("render.materials", json!({"key": "pm/brass?roughness=x"})).unwrap_err();
    assert!(e.data["hint"].is_string());
    let p = app.call("render.prims", json!({})).unwrap();
    assert!(p["prims"].as_array().unwrap().iter().any(|x| x["name"] == "gear"));
}

/// render-debug-physics: `render.debug {"physics": true}` is a toggle like the others (`all`
/// included), the lines another plugin puts in `OverlayLines` are drawn for that frame, and a
/// frame that drew nothing gets a hint naming the toggle (the screenshot reply carries it).
#[test]
fn physics_toggle_overlay_lines_and_empty_picture_hint() {
    let mut app = app();
    let d = app.call("render.debug", json!({"physics": true})).unwrap();
    assert_eq!(d["physics"], true);
    assert_eq!(app.call("render.debug", json!({"all": false})).unwrap()["physics"], false);
    assert_eq!(app.call("render.debug", json!({"all": true})).unwrap()["physics"], true);
    app.call("render.debug", json!({"all": false, "physics": true})).unwrap();

    app.update(0.0);
    let hint = gv_render::api::empty_picture_hint(&frame(&app)).expect("nothing drawn");
    assert!(hint.contains("no entity has a render.Visual") && hint.contains("physics outlines"), "{hint}");
    app.call("render.debug", json!({"physics": false})).unwrap();
    app.update(0.0);
    let hint = gv_render::api::empty_picture_hint(&frame(&app)).unwrap();
    assert!(hint.contains(r#"render.debug {"physics": true}"#), "{hint}");

    let line = gv_render::settings::DebugLine { a: [0.0, 0.0, 0.0], b: [1.0, 0.0, 0.0], color: [1.0; 4] };
    app.world.runtime_or_default::<gv_render::OverlayLines>().lines = vec![line.clone(); 3];
    app.update(0.0);
    assert_eq!(frame(&app).lines, vec![line; 3], "overlay lines are drawn");
    app.world.runtime_or_default::<gv_render::OverlayLines>().lines.clear();
    app.update(0.0);
    assert!(frame(&app).lines.is_empty(), "and only while supplied");

    spawn(&mut app, "box", [0.0, 0.0], vis("builtin:/prim/box", ""));
    app.update(0.0);
    assert_eq!(gv_render::api::empty_picture_hint(&frame(&app)), None, "something was drawn");
    let mut hidden = vis("builtin:/prim/box", "");
    hidden.visible = false;
    let mut app2 = self::app();
    spawn(&mut app2, "hidden", [0.0, 0.0], hidden);
    app2.update(0.0);
    let hint = gv_render::api::empty_picture_hint(&frame(&app2)).unwrap();
    assert!(hint.contains("none of the 1 render.Visual entities was drawn (1 hidden"), "{hint}");
}

#[test]
fn screenshot_is_deferred_and_needs_a_renderer() {
    let mut app = app();
    // nogpu: immediate, actionable error
    let h = app.handle_json(r#"{"jsonrpc":"2.0","id":1,"method":"render.screenshot","params":{}}"#);
    let v: Value = serde_json::from_str(h.response.as_ref().unwrap()).unwrap();
    assert_eq!(v["error"]["code"], codes::UNSUPPORTED);
    assert!(v["error"]["data"]["hint"].as_str().unwrap().contains("--mode=headless"));
    // with a renderer attached the request is queued until gv_gfx completes it
    gv_render::set_renderer_active(&mut app, "test");
    let h = app.handle_json(r#"{"jsonrpc":"2.0","id":2,"method":"render.screenshot","params":{"width":64,"height":32}}"#);
    assert!(h.response.is_none());
    let (tok, _id) = h.deferred.unwrap();
    let reqs = gv_render::take_screenshot_requests(&mut app);
    assert_eq!(reqs.len(), 1);
    assert_eq!((reqs[0].token, reqs[0].width, reqs[0].height), (tok, Some(64), Some(32)));
    assert!(gv_render::take_screenshot_requests(&mut app).is_empty());
    // validation
    let h = app.handle_json(r#"{"jsonrpc":"2.0","id":3,"method":"render.screenshot","params":{"width":5}}"#);
    assert!(h.response.unwrap().contains(&format!("16..{}", gv_render::settings::MAX_SCREENSHOT_SIZE)));
    let h = app.handle_json(r#"{"jsonrpc":"2.0","id":4,"method":"render.screenshot","params":{"path":"x.jpg"}}"#);
    assert!(h.response.unwrap().contains(".png"));
    // deferred methods can't run synchronously
    assert!(app.call("render.screenshot", json!({})).is_err());
}

#[test]
fn pick_and_project() {
    let mut app = app();
    let a = spawn(&mut app, "left", [-2.0, 0.0], vis("builtin:/prim/box", ""));
    let b = spawn(&mut app, "right", [2.0, 0.0], vis("builtin:/prim/sphere", ""));
    app.call("render.camera", json!({"position": [0, 0, 10], "target": [0, 0, 0]})).unwrap();
    let r = app.call("render.project", json!({"entities": [a, b], "points": [[0, 0, 0]], "width": 1000, "height": 500})).unwrap();
    let pts = r["points"].as_array().unwrap();
    assert!((pts[0]["pixel"][0].as_f64().unwrap() - 500.0).abs() < 0.1);
    let pa = pts[1]["pixel"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect::<Vec<_>>();
    assert!(pa[0] < 500.0 && (pa[1] - 250.0).abs() < 0.5);
    let hit = app.call("render.pick", json!({"x": pa[0], "y": pa[1], "width": 1000, "height": 500})).unwrap();
    assert_eq!(hit["hit"], true);
    assert_eq!(hit["entity"], json!(a));
    assert_eq!(hit["name"], "left");
    let z = hit["point"][2].as_f64().unwrap();
    assert!((z - 0.5).abs() < 1e-3, "hit the front face of the unit box, z = {z}");
    let miss = app.call("render.pick", json!({"x": 500, "y": 10, "width": 1000, "height": 500})).unwrap();
    assert_eq!(miss["hit"], false);
    assert!(app.call("render.pick", json!({"x": -5, "y": 0})).is_err());
    assert_eq!(app.call("render.project", json!({"entities": ["50v0"]})).unwrap_err().code, codes::NOT_FOUND);
}

#[test]
fn lights_key_fill_and_point_limits() {
    let mut app = app();
    spawn(&mut app, "x", [0.0, 0.0], vis("builtin:/prim/box", ""));
    let mk = |app: &mut App, l: Light, pos: [f32; 2]| {
        let e = app.world.spawn();
        app.world.insert(e, Transform2D { pos, rot: 0.0 });
        app.world.insert(e, l);
    };
    mk(&mut app, Light { kind: LightKind::Directional { dir: [0.0, -1.0, 0.0] }, cast_shadows: false, ..Light::default() }, [0.0, 0.0]);
    mk(&mut app, Light { kind: LightKind::Directional { dir: [1.0, -1.0, -1.0] }, cast_shadows: true, ..Light::default() }, [0.0, 0.0]);
    for i in 0..6 {
        mk(&mut app, Light { kind: LightKind::Point { range: 3.0, z: 1.0 }, ..Light::default() }, [i as f32, 0.0]);
    }
    app.update(0.0);
    let f = frame(&app);
    let key = f.lights.key.unwrap();
    assert!(key.shadows && (key.dir - Vec3::new(1.0, -1.0, -1.0).normalize()).length() < 1e-5);
    assert!(!f.lights.fill.unwrap().shadows);
    assert_eq!(f.lights.points.len(), 4);
    assert_eq!(f.lights.dropped, 2);
    assert!(!f.lights.default_rig);
    assert!(f.lights.points[0].pos.x <= f.lights.points[3].pos.x, "nearest to the view centre first");
}

#[test]
fn showcase_scene_extracts() {
    let mut app = app();
    let cam = gv_render::demo::spawn_showcase(&mut app);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.camera.entity, Some(cam));
    assert_eq!(f.stats.drawn, 12);
    assert!(f.stats.missing.is_empty(), "{:?}", f.stats.missing);
    assert!(f.stats.material_errors.is_empty(), "{:?}", f.stats.material_errors);
    assert!(f.batches.iter().any(|b| b.transparent));
}

/// Render components are simulation state: their serialized form must hash identically on
/// aarch64-apple-darwin and wasm32-unknown-emscripten. Update deliberately (say so in the commit).
#[test]
fn golden_state_hash_of_render_components() {
    let mut app = app();
    gv_render::demo::spawn_showcase(&mut app);
    let l = app.world.spawn_named("sun");
    app.world.insert(l, Light::default());
    app.step(10);
    let snap = app.snapshot().unwrap();
    let mut b = self::app();
    b.restore(&snap).unwrap();
    assert_eq!(b.snapshot().unwrap(), snap, "render components round-trip byte-exactly");
    let h = app.state_hash_hex();
    eprintln!("render golden hash = {h}");
    assert_eq!(h, GOLDEN);
}
const GOLDEN: &str = "cdfdb9b7c84cc3af";

#[test]
fn schemas_are_documented() {
    let mut app = app();
    let s = app.call("world.schemas", json!({"names": ["render.Visual", "render.Camera", "render.Light"]})).unwrap();
    let v = &s["components"]["render.Visual"];
    assert!(v["doc"].as_str().unwrap().contains("mesh"));
    assert!(v["schema"]["properties"]["mesh"]["description"].is_string());
    assert_eq!(v["schema"]["additionalProperties"], false);
    let d = app.call("rpc.discover", json!({"group": "render"})).unwrap();
    let methods = d["methods"].as_array().unwrap();
    assert!(methods.len() >= 10);
    for m in methods {
        assert!(!m["summary"].as_str().unwrap().is_empty());
    }
    let shot = methods.iter().find(|m| m["name"] == "render.screenshot").unwrap();
    assert_eq!(shot["deferred"], true);
    // spawn through the generic API with defaults filled in
    let r = app
        .call("entity.spawn", json!({"components": {"core.Transform2D": {"pos": [0, 0]}, "render.Visual": {"mesh": "builtin:/prim/gear"}}}))
        .unwrap();
    assert!(r.is_object() || r.is_string());
    let _ = extract::extract(&mut app);
}

// ------------------------------------------------------------------ review regressions

/// render-1: primitive parameters that used to panic in `f32::clamp` inside render.extract
/// (pausing the sim and breaking every render.* call) now draw or report a failed mesh.
#[test]
fn bad_primitive_parameters_never_pause_the_sim() {
    let mut app = app();
    spawn(&mut app, "ok", [0.0, 0.0], vis("builtin:/prim/box", ""));
    app.update(1.0 / 60.0);
    for mesh in ["builtin:/prim/tube?r=0", "builtin:/prim/plate?holes=256x256", "builtin:/prim/plate?w=0.03&h=0.01&holes=16x1"] {
        spawn(&mut app, "bad", [1.0, 0.0], vis(mesh, ""));
    }
    app.update(1.0 / 60.0);
    assert!(app.last_panic.is_none(), "{:?}", app.last_panic);
    assert!(!app.control.paused);
    assert!(app.world.has_runtime::<extract::MeshResolver>() && app.world.has_runtime::<gv_render::MaterialTable>());
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["drawn"], 3, "box, tiny tube, small strip: {s}");
    let missing = s["stats"]["missing"].as_array().unwrap();
    assert_eq!(missing.len(), 1);
    assert!(missing[0]["state"].as_str().unwrap().contains("limit"), "{missing:?}");
    app.call("render.pick", json!({"x": 10, "y": 10})).unwrap();
}

/// render-4: every distinct parametric primitive used to stay in Assets (pinned, in-memory)
/// forever. Unused ones are dropped after `evict_after` extractions and regenerated on demand.
#[test]
fn unused_generated_primitives_are_evicted() {
    let mut app = app();
    let bytes = |app: &App| app.world.runtime::<gv_assets::Assets>().unwrap().stats().bytes_cached;
    let entries = |app: &App| app.world.runtime::<gv_assets::Assets>().unwrap().stats().entries;
    app.update(1.0 / 60.0);
    let (b0, n0) = (bytes(&app), entries(&app));
    let mut es = Vec::new();
    for i in 0..40 {
        es.push(spawn(&mut app, "s", [i as f32, 0.0], vis(&format!("builtin:/prim/sphere?r=0.{}&seg=48", 100 + i), "")));
    }
    app.update(1.0 / 60.0);
    assert_eq!(frame(&app).stats.drawn, 40);
    assert_eq!(frame(&app).stats.mesh_cache.generated, 40);
    assert!(bytes(&app) > b0 + 40 * 50_000, "{} vs {b0}", bytes(&app));
    for e in es {
        app.world.despawn(e);
    }
    for _ in 0..(extract::MESH_CACHE_EVICT_FRAMES + 61) {
        app.update(1.0 / 60.0);
    }
    assert_eq!((bytes(&app), entries(&app)), (b0, n0), "generated meshes left Assets");
    let st = frame(&app).stats.mesh_cache;
    assert_eq!((st.generated, st.generated_bytes), (0, 0));
    // used again: regenerated, drawn
    spawn(&mut app, "again", [0.0, 0.0], vis("builtin:/prim/sphere?r=0.105&seg=48", ""));
    app.update(1.0 / 60.0);
    assert_eq!(frame(&app).stats.drawn, 1);
    assert_eq!(frame(&app).stats.mesh_cache.generated, 1);
    // default primitives (registered at startup) are never evicted
    let a = app.world.runtime::<gv_assets::Assets>().unwrap();
    assert!(a.mesh(gv_assets::AssetPath::parse("builtin:/prim/box").unwrap().id()).is_some());
}

/// gap1_hot_reload_e2e-16 (render half): cooked meshes decoded from bytes were cached per
/// (asset, generation), so every hot reload kept another decoded copy until it aged out. Now one
/// generation per asset is kept (a reload replaces it at once) and decoded meshes stay within a
/// byte budget, least recently used first.
#[test]
fn decoded_meshes_keep_one_generation_within_a_budget() {
    let mut app = app();
    let put = |app: &mut App, path: &str, spec: &str| {
        let m = gv_render::prim::generate(spec).unwrap();
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_bytes(path, gv_assets::encode_mesh(&m)).unwrap();
    };
    put(&mut app, "core:/part.gvmesh", "sphere?seg=48");
    let e = spawn(&mut app, "p", [0.0, 0.0], vis("core:/part.gvmesh", ""));
    app.update(0.0);
    let st = frame(&app).stats.mesh_cache;
    let sphere = st.decoded_bytes;
    assert!(st.decoded == 1 && sphere > 10_000, "{st:?}");
    for spec in ["gear?teeth=12", "box?w=2", "sphere?seg=48"] {
        put(&mut app, "core:/part.gvmesh", spec); // a hot reload: next generation
        app.update(0.0);
        assert_eq!(frame(&app).stats.drawn, 1);
        let st = frame(&app).stats.mesh_cache;
        assert_eq!(st.decoded, 1, "the old generation is dropped at once: {st:?}");
    }
    assert_eq!(frame(&app).stats.mesh_cache.decoded_bytes, sphere, "bytes follow the current generation");
    // distinct cooked meshes drawn one after another: bounded by the byte budget
    app.world.despawn(e);
    app.world.runtime_mut::<extract::MeshResolver>().unwrap().decoded_budget = sphere * 5 / 2;
    let mut last = None;
    for i in 0..12 {
        let path = format!("core:/parts/p{i}.gvmesh");
        put(&mut app, &path, "sphere?seg=48");
        if let Some(e) = last.take() {
            app.world.despawn(e);
        }
        last = Some(spawn(&mut app, "q", [0.0, 0.0], vis(&path, "")));
        app.update(0.0);
        assert_eq!(frame(&app).stats.drawn, 1, "the mesh drawn this frame is never evicted");
        let st = frame(&app).stats.mesh_cache;
        assert!(st.decoded_bytes <= sphere * 5 / 2 && st.decoded <= 2, "{i}: {st:?}");
    }
}

/// gap-hints: a mesh that failed says what to do: the exact assets.info / assets.reload calls
/// for files, render.prims for primitives (render.stats and render.project).
#[test]
fn failed_meshes_carry_a_hint() {
    let mut app = app();
    let x = spawn(&mut app, "x", [0.0, 0.0], vis("core:/nope.gvmesh", ""));
    spawn(&mut app, "y", [0.0, 0.0], vis("builtin:/prim/blob", ""));
    app.world.runtime_mut::<gv_assets::Assets>().unwrap().insert_bytes("core:/junk.gvmesh", b"nope".to_vec()).unwrap();
    spawn(&mut app, "z", [0.0, 0.0], vis("core:/junk.gvmesh", ""));
    app.update(0.0);
    let s = app.call("render.stats", json!({})).unwrap();
    let missing = s["stats"]["missing"].as_array().unwrap();
    let hint = |mesh: &str| {
        let m = missing.iter().find(|m| m["mesh"] == mesh).unwrap_or_else(|| panic!("{mesh} not missing: {s}"));
        m["hint"].as_str().unwrap_or_else(|| panic!("no hint: {m}")).to_string()
    };
    for f in ["core:/nope.gvmesh", "core:/junk.gvmesh"] {
        let h = hint(f);
        assert!(
            h.contains(&format!(r#"assets.reload {{"path": "{f}"}}"#)) && h.contains(&format!(r#"assets.info {{"path": "{f}"}}"#)),
            "{h}"
        );
    }
    assert!(hint("builtin:/prim/blob").contains("render.prims"));
    let e = app.call("render.project", json!({"entities": [x]})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert!(e.data["hint"].as_str().unwrap().contains("assets.reload"), "{e:?}");
}

/// render-4: past the byte budget, generated primitives not drawn this frame go first.
#[test]
fn generated_primitives_respect_the_byte_budget() {
    let mut app = app();
    app.world.runtime_mut::<extract::MeshResolver>().unwrap().budget = 1 << 20;
    let mut last = None;
    for i in 0..30 {
        if let Some(e) = last.take() {
            app.world.despawn(e);
        }
        last = Some(spawn(&mut app, "s", [0.0, 0.0], vis(&format!("builtin:/prim/sphere?r=0.{}&seg=64", 100 + i), "")));
        app.update(1.0 / 60.0);
        assert_eq!(frame(&app).stats.drawn, 1);
    }
    let st = frame(&app).stats.mesh_cache;
    assert!(st.generated_bytes <= 1 << 20, "{st:?}");
    assert!(st.generated < 30, "{st:?}");
}

/// render-4: distinct material keys (e.g. a tint animated by a script) no longer grow the
/// interning table without bound.
#[test]
fn material_interning_is_bounded() {
    let mut app = app();
    let e = spawn(&mut app, "m", [0.0, 0.0], vis("builtin:/prim/box", "pm/brass"));
    for i in 0..(extract::MAX_MATERIAL_KEYS + 200) {
        app.world.insert(e, vis("builtin:/prim/box", &format!("pm/brass?tint=#{:06x}", i)));
        app.update(1.0 / 60.0);
    }
    let n = app.world.runtime::<gv_render::MaterialTable>().unwrap().len();
    assert!(n <= extract::MAX_MATERIAL_KEYS + 1, "{n}");
    let f = frame(&app);
    assert_eq!(f.material(f.instances[0].material).preset, "brass");
}

/// render-7: a failed render.camera call changes nothing (no spawned camera, no partially
/// applied edits).
#[test]
fn failed_camera_calls_leave_no_trace() {
    let mut app = app();
    let n0 = app.world.entity_count();
    let h0 = app.state_hash_hex();
    let e = app.call("render.camera", json!({"near": 600})).unwrap_err();
    assert!(e.message.contains("far"), "{e:?}");
    let e = app.call("render.camera", json!({"fit": true, "position": [1, 2, 3], "zoom": 3})).unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE);
    assert_eq!(app.world.entity_count(), n0);
    assert_eq!(app.state_hash_hex(), h0);
    let q = app.call("world.query", json!({"with": ["render.Camera"]})).unwrap();
    assert_eq!(q["total"], 0, "{q}");
    // an existing camera keeps its values when the edit fails
    spawn(&mut app, "a", [0.0, 0.0], vis("builtin:/prim/box", ""));
    let r = app.call("render.camera", json!({"zoom": 2.0})).unwrap();
    assert_eq!(r["created"], true);
    let before = app.call("render.camera", json!({})).unwrap()["camera"].clone();
    assert!(app.call("render.camera", json!({"zoom": 5.0, "near": 900})).is_err());
    assert!(app.call("render.camera", json!({"zoom": 5.0, "layers": 0, "fit": true})).is_err(), "nothing visible on no layer");
    assert_eq!(app.call("render.camera", json!({})).unwrap()["camera"], before);
    // and the successful path still fits, without spawning another camera
    let r = app.call("render.camera", json!({"fit": true})).unwrap();
    assert_eq!(r["created"], false);
    assert_eq!(app.call("world.query", json!({"with": ["render.Camera"]})).unwrap()["total"], 1);
}

/// render-10: the total of live debug items is capped (all-or-nothing per call) and reported.
#[test]
fn debug_draw_total_is_bounded() {
    use gv_render::settings::{DebugDraw, DebugText, MAX_DEBUG_LINES, MAX_DEBUG_TEXTS};
    let mut app = app();
    let line = json!({"a": [0, 0, 0], "b": [1, 1, 0]});
    let lines: Vec<_> = (0..100_000).map(|_| line.clone()).collect();
    let mut ok = 0;
    let mut err = None;
    for _ in 0..4 {
        match app.call("render.draw", json!({"lines": lines, "seconds": 3600})) {
            Ok(v) => {
                ok += 1;
                assert!(v["total_lines"].as_u64().unwrap() as usize <= MAX_DEBUG_LINES);
            }
            Err(e) => err = Some(e),
        }
    }
    assert_eq!(ok, MAX_DEBUG_LINES / 100_000);
    let e = err.expect("the call over the cap fails");
    assert_eq!(e.code, codes::BAD_STATE);
    assert!(e.data["hint"].as_str().unwrap().contains("clear"), "{e:?}");
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["debug_lines"], ok * 100_000);
    // clear:true replaces instead of adding
    let r = app.call("render.draw", json!({"lines": lines, "seconds": 1, "clear": true})).unwrap();
    assert_eq!(r["total_lines"], 100_000);
    // texts too, and code that adds directly is capped as well
    let mut dd = app.world.runtime_mut::<DebugDraw>().unwrap();
    for _ in 0..MAX_DEBUG_TEXTS + 10 {
        dd.text(DebugText { pos: [0.0; 3], text: "x".into(), color: [1.0; 4] }, 10.0);
    }
    assert_eq!(dd.texts.len(), MAX_DEBUG_TEXTS);
    assert_eq!(dd.dropped, 10);
}

/// gap3-7: queued screenshots are bounded in count and pixels (every queued shot is rendered,
/// read back and encoded in one frame; in the browser that exhausted the heap and aborted).
#[test]
fn screenshot_queue_is_bounded() {
    use gv_render::settings::{MAX_PENDING_SCREENSHOT_PIXELS, MAX_PENDING_SCREENSHOTS, MAX_SCREENSHOT_SIZE};
    let mut app = app();
    gv_render::set_renderer_active(&mut app, "test");
    let shot = |app: &mut App, id: u32, w: u32, h: u32| -> Option<Value> {
        let h = app
            .handle_json(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"render.screenshot","params":{{"width":{w},"height":{h}}}}}"#));
        h.response.map(|r| serde_json::from_str(&r).unwrap())
    };
    let max = MAX_SCREENSHOT_SIZE;
    let fit = (MAX_PENDING_SCREENSHOT_PIXELS / (max as u64 * max as u64)) as u32;
    for i in 0..fit {
        assert!(shot(&mut app, i, max, max).is_none(), "max-size shot {i} is queued");
    }
    let r = shot(&mut app, 100, max, max).expect("refused at once");
    assert_eq!(r["error"]["code"], codes::BAD_STATE);
    assert!(r["error"]["data"]["hint"].as_str().unwrap().contains("wait"), "{r}");
    // once gv_gfx took them there is room again; small shots are limited by count
    assert_eq!(gv_render::take_screenshot_requests(&mut app).len(), fit as usize);
    for i in 0..MAX_PENDING_SCREENSHOTS as u32 {
        assert!(shot(&mut app, 200 + i, 16, 16).is_none());
    }
    assert!(shot(&mut app, 999, 16, 16).unwrap()["error"].is_object());
    // a lost GPU context refuses with its own error (not the GPU-memory hint)
    gv_render::take_screenshot_requests(&mut app);
    app.world.runtime_mut::<gv_render::RendererStatus>().unwrap().context_lost = true;
    let r = shot(&mut app, 1000, 64, 64).unwrap();
    assert!(r["error"]["message"].as_str().unwrap().contains("context"), "{r}");
    assert!(r["error"]["data"]["hint"].as_str().unwrap().contains("reload"), "{r}");
}

/// docs/systems/render.md, "Known limits", says one thing about the browser: the sprites were
/// "Checked in a browser" (the web build in headless Chrome drew them and the pictures were
/// read back), and no item still says that WebGL2 "is compile-checked only".
#[test]
fn the_known_limits_of_render_md_do_not_contradict_what_was_run_in_a_browser() {
    const RENDER_MD: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/systems/render.md"));
    let limits = RENDER_MD.split("## Known limits").nth(1).expect("render.md has a section of known limits");
    let never_run = limits.lines().find(|l| l.contains("WebGL2 is compile-checked only"));
    let was_run = limits.lines().find(|l| l.contains("Checked in a browser"));
    assert!(was_run.is_some(), "render.md no longer says the sprites were checked in a browser");
    assert!(
        never_run.is_none(),
        "render.md says both:\n  {}\n  {}",
        never_run.unwrap_or_default().trim(),
        was_run.unwrap_or_default().trim()
    );
}
