//! The editor (hand / stasis modes, selection, moves, spawning, start / reset) and projects,
//! driven through the API and with scene events the way a mouse drives them
//! (docs/systems/editor.md). Natively and as wasm under node (`cargo wtest -p gravivarg`).
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_platform::{InputEvent, Key, Modifiers, MouseButton};

const DT: f64 = 1.0 / 60.0;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game (every game plugin), loaded, saves in memory.
/// `scene`: None = the workshop, "none" = an empty world.
fn engine(scene: Option<&str>) -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

/// Empty world without gravity, with the workshop's physics settings.
fn space() -> Engine {
    let mut e = engine(Some("none"));
    let settings = json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4,
        "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0});
    call(&mut e.app, "physics.settings", settings);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {p}: {e}"))
}

/// The call fails with `code` and a hint.
fn fails(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should fail"));
    assert_eq!(e.code, code, "{m} {p}: {e}");
    assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{m} {p}: no hint: {e}");
    e
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "{r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn pose(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose"))
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    pose(app, e).pos
}

fn near(a: [f32; 2], b: [f32; 2], tol: f32) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort();
    v
}

fn state(app: &mut App) -> Value {
    call(app, "editor.state", json!({}))
}

fn parts(app: &mut App) -> usize {
    call(app, "build.state", json!({}))["parts"].as_array().unwrap().len()
}

// ------------------------------------------------------------------------------------ modes

#[test]
fn start_pause_and_reset_go_between_hand_and_stasis() {
    let mut e = engine(None);
    let app = &mut e.app;
    let s = state(app);
    assert_eq!(s["mode"], "stasis", "a paused engine is in stasis: {s}");
    assert!(s["checkpoint"].is_null());
    fails(app, "editor.reset", json!({}), codes::BAD_STATE);
    step(app, 1); // the scene's kit becomes parts

    let r = call(app, "editor.start", json!({}));
    assert_eq!((r["mode"].as_str(), r["kept_checkpoint"].as_bool()), (Some("hand"), Some(false)), "{r}");
    assert!(!app.control.paused);
    assert_eq!(state(app)["mode"], "hand");
    assert_eq!(call(app, "editor.start", json!({}))["already"], true);
    let at_start = app.state_hash_hex();
    step(app, 30);
    assert_ne!(app.state_hash_hex(), at_start, "the kit falls onto the bench");

    // pause and start again with nothing changed in between: the same checkpoint
    call(app, "editor.pause", json!({}));
    assert!(app.control.paused);
    assert_eq!(call(app, "editor.start", json!({}))["kept_checkpoint"], true);
    step(app, 10);
    let r = call(app, "editor.reset", json!({}));
    assert_eq!((r["mode"].as_str(), r["tick"].as_u64()), (Some("stasis"), Some(1)), "{r}");
    assert_eq!(app.state_hash_hex(), at_start, "back where Start was pressed");
    assert!(app.control.paused);

    // an edit in stasis: the next start remembers the edited world
    let g = ent(&call(app, "editor.spawn", json!({"kind": "gear_20", "layer": 3}))["entity"]);
    let edited = app.state_hash_hex();
    let r = call(app, "editor.start", json!({}));
    assert_eq!((r["kept_checkpoint"].as_bool(), r["checkpoint_tick"].as_u64()), (Some(false), Some(1)), "{r}");
    step(app, 20);
    assert_ne!(pos(app, g), pose(app, g).pos.map(|_| f32::NAN), "the gear exists");
    call(app, "editor.reset", json!({}));
    assert_eq!(app.state_hash_hex(), edited);
    assert!(app.world.is_alive(g));
    // reset as often as you like; a start right after it keeps the checkpoint
    step(app, 5);
    call(app, "editor.reset", json!({}));
    assert_eq!(app.state_hash_hex(), edited);
    assert_eq!(call(app, "editor.start", json!({}))["kept_checkpoint"], true);
}

// ------------------------------------------------------------------------------------ moves

#[test]
fn a_move_takes_what_is_joined_along_and_stops_at_boxes() {
    let mut e = space();
    let app = &mut e.app;
    let a = spawn(app, "rod_7", [0.0, 0.1], 1);
    let b = spawn(app, "rod_7", [0.0, 0.1], 2);
    // Screwed together (by a screw item on layer 3 until stage 7: the same screw).
    call(app, "joint.make", json!({"kind": "screw", "a": a, "b": b, "at": [0.005, 0.1]}));
    let st = call(app, "build.state", json!({}));
    let fastener = ent(&st["fasteners"][0]["entity"]);
    let gear = spawn(app, "gear_32", [0.15, 0.1], 1);
    let loose = spawn(app, "rod_5", [-0.15, 0.1], 1);

    let r = call(app, "editor.move", json!({"entity": a, "by": [0.0, 0.05]}));
    assert_eq!(sorted(ents(&r["moved"])), sorted(vec![a, b]), "the screwed rod goes along: {r}");
    assert_eq!(r["fraction"], 1.0);
    assert!(near(pos(app, a), [0.0, 0.15], 1e-6) && near(pos(app, b), [0.0, 0.15], 1e-6));
    assert!(near(pos(app, fastener), [0.005, 0.15], 1e-5), "the screw's mark follows: {:?}", pos(app, fastener));
    assert!(near(pos(app, loose), [-0.15, 0.1], 0.0), "what is not joined stays");
    // a turn about the rod's centre turns the other rod with it
    call(app, "editor.move", json!({"entity": a, "turn": 0.5}));
    assert!((pose(app, b).rot - 0.5).abs() < 1e-5 && (pose(app, a).rot - 0.5).abs() < 1e-5);
    call(app, "editor.move", json!({"entity": a, "rot": 0.0}));

    // into the gear's box: refused, nothing moved, the gear named
    let before = app.state_hash_hex();
    let err = fails(app, "editor.move", json!({"entity": a, "to": [0.13, 0.1]}), codes::BAD_STATE);
    assert_eq!(ents(&err.data["blocked_by"]), vec![gear], "{err}");
    assert_eq!(app.state_hash_hex(), before, "a refused move changes nothing");
    // sliding: as far as it fits, up to the gear's box
    let r = call(app, "editor.move", json!({"entity": a, "to": [0.13, 0.1], "slide": true}));
    let f = r["fraction"].as_f64().unwrap();
    assert!(f > 0.3 && f < 1.0, "{r}");
    assert_eq!(ents(&r["blocked_by"]), vec![gear]);
    {
        let st = app.world.resource::<gv_physics::PhysicsState>();
        let deep = gv_physics::layers::box_blocker_depths_at(&st, a, Some(&pose(app, a)), 1, gravivarg::editor::OVERLAP_TOLERANCE);
        assert!(deep.is_empty(), "it stopped at the box: {deep:?}");
    }
    // without checks it goes all the way, and out again (never deeper)
    assert_eq!(call(app, "editor.move", json!({"entity": a, "to": [0.13, 0.1], "check": "none"}))["fraction"], 1.0);
    assert_eq!(call(app, "editor.move", json!({"entity": a, "by": [-0.03, 0.0]}))["fraction"], 1.0, "out of the box is fine");
    // still inside the gear: deeper is refused though the depth stopped growing long ago
    fails(app, "editor.move", json!({"entity": a, "by": [0.02, 0.0]}), codes::BAD_STATE);
    let r = call(app, "editor.move", json!({"entity": a, "to": [0.13, 0.1], "slide": true}));
    assert_eq!(r["fraction"], 0.0, "not a bit deeper: {r}");

    // limits and mistakes
    fails(app, "editor.move", json!({"entity": a, "to": [11.0, 0.0]}), codes::INVALID_PARAMS);
    fails(app, "editor.move", json!({"entity": a, "to": [0.0, 0.0], "by": [0.0, 0.0]}), codes::INVALID_PARAMS);
    fails(app, "editor.move", json!({"entity": fastener, "by": [0.01, 0.0]}), codes::BAD_STATE);
    fails(app, "editor.move", json!({"by": [0.01, 0.0]}), codes::INVALID_PARAMS); // nothing selected
    call(app, "editor.start", json!({}));
    fails(app, "editor.move", json!({"entity": loose, "by": [0.01, 0.0]}), codes::BAD_STATE); // hand mode
}

#[test]
fn a_slide_stops_at_a_thin_part_on_its_way_a_placement_jumps_it() {
    let mut e = space();
    let app = &mut e.app;
    let g = spawn(app, "gear_12", [0.0, 0.1], 1);
    let wall = ent(&call(
        app,
        "build.spawn",
        json!({"kind": "rod_11", "pos": [0.06, 0.1], "layer": 1, "rot": std::f32::consts::FRAC_PI_2}),
    )["entity"]);
    // the far side is clear: a slide still stops at the rod
    let r = call(app, "editor.move", json!({"entity": g, "to": [0.12, 0.1], "slide": true}));
    assert_eq!(ents(&r["blocked_by"]), vec![wall], "{r}");
    assert!(pos(app, g)[0] < 0.06 - 0.01, "stopped before the rod: {:?}", pos(app, g));
    // and does not creep on through it
    let r = call(app, "editor.move", json!({"entity": g, "to": [0.12, 0.1], "slide": true}));
    assert_eq!(r["fraction"], 0.0, "{r}");
    // a placement only asks whether it fits there
    assert_eq!(call(app, "editor.move", json!({"entity": g, "to": [0.12, 0.1]}))["fraction"], 1.0);
    assert!(near(pos(app, g), [0.12, 0.1], 1e-6));
}

#[test]
fn where_boxes_overlap_already_the_shapes_decide() {
    let mut e = space();
    let app = &mut e.app;
    // two gears on a diagonal: their boxes overlap, their teeth are clear
    let g = spawn(app, "gear_20", [0.0, 0.1], 1);
    let h = spawn(app, "gear_20", [0.035, 0.135], 1);
    {
        let st = app.world.resource::<gv_physics::PhysicsState>();
        let tol = gravivarg::editor::OVERLAP_TOLERANCE;
        assert_eq!(gv_physics::layers::box_blocker_depths_at(&st, h, None, 1, tol).len(), 1, "the boxes overlap");
        assert!(gv_physics::layers::blocker_depths_at(&st, h, None, 1, 0.0).is_empty(), "the teeth do not");
    }
    assert_eq!(call(app, "editor.move", json!({"entity": h, "turn": 0.3}))["fraction"], 1.0, "it turns in the other's box");
    assert_eq!(call(app, "editor.move", json!({"entity": h, "by": [0.002, -0.002]}))["fraction"], 1.0, "and moves along it");
    assert_eq!(call(app, "editor.move", json!({"entity": h, "by": [0.004, 0.004]}))["fraction"], 1.0, "and out");
    let err = fails(app, "editor.move", json!({"entity": h, "by": [-0.014, -0.014]}), codes::BAD_STATE);
    assert_eq!(ents(&err.data["blocked_by"]), vec![g], "not into the teeth: {err}");
    let r = call(app, "editor.move", json!({"entity": h, "by": [-0.014, -0.014], "slide": true}));
    let f = r["fraction"].as_f64().unwrap();
    assert!(f > 0.0 && f < 1.0, "up to the teeth: {r}");
    assert!(call(app, "physics.overlaps", json!({"min_depth": gravivarg::editor::OVERLAP_TOLERANCE}))["count"] == 0);
    // shapes checked: the same
    let r = call(app, "editor.move", json!({"entity": h, "by": [-0.01, -0.01], "check": "shapes", "slide": true}));
    assert!(r["fraction"].as_f64().unwrap() < 1.0, "{r}");
}

#[test]
fn a_pin_on_the_board_goes_with_the_part_locked_on_it() {
    let mut e = space();
    let app = &mut e.app;
    let item = spawn(app, "anchor", [0.3, 0.1], 1);
    let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    let gear = spawn(app, "gear_20", [0.3, 0.1], 0);
    call(app, "build.snap", json!({"entity": gear, "delta": 1}));
    let locked = |app: &mut App| {
        let st = call(app, "build.state", json!({}));
        st["anchors"].as_array().unwrap().iter().find(|a| ent(&a["entity"]) == pin).unwrap().clone()
    };
    assert_eq!(ent(&locked(app)["lock"]["part"]), gear);
    let r = call(app, "editor.move", json!({"entity": gear, "by": [0.02, 0.01]}));
    assert_eq!(sorted(ents(&r["moved"])), sorted(vec![pin, gear]), "{r}");
    let p = locked(app);
    assert!(near(serde_json::from_value(p["pos"].clone()).unwrap(), [0.32, 0.11], 1e-5), "{p}");
    assert_eq!(ent(&p["lock"]["part"]), gear, "still locked");
    // the joint is where it was made: running it changes nothing
    call(app, "editor.start", json!({}));
    step(app, 30);
    assert!(near(pos(app, gear), [0.32, 0.11], 1e-4), "{:?}", pos(app, gear));
    call(app, "editor.pause", json!({}));
    // picking the pin moves the gear too
    let hit = call(app, "editor.pick", json!({"pos": [0.321, 0.11], "layer": 1}))["hit"].clone();
    assert_eq!(ent(&hit["entity"]), pin, "{hit}");
    assert_eq!(sorted(ents(&call(app, "editor.move", json!({"entity": pin, "by": [-0.02, 0.0]}))["moved"])), sorted(vec![pin, gear]));
    assert!(near(pos(app, gear), [0.30, 0.11], 1e-4));
}

// ------------------------------------------------------------------------------------ spawning

#[test]
fn spawn_finds_room_and_the_selection_follows_the_edits() {
    let mut e = space();
    let app = &mut e.app;
    let g1 = ent(&call(app, "editor.spawn", json!({"kind": "gear_20", "layer": 1, "near": [0.0, 0.1]}))["entity"]);
    assert!(near(pos(app, g1), [0.0, 0.1], 1e-6));
    assert_eq!(ent(&state(app)["selected"]["entity"]), g1);
    let g2 = ent(&call(app, "editor.spawn", json!({"kind": "gear_20", "layer": 1, "near": [0.0, 0.1]}))["entity"]);
    assert!(!near(pos(app, g2), [0.0, 0.1], 0.02), "the second one goes beside the first: {:?}", pos(app, g2));
    assert_eq!(call(app, "physics.overlaps", json!({"min_depth": 0.0}))["count"], 0);
    {
        // clear of the first one's box too (a spot clear for its teeth would mesh them), so it
        // turns at once
        let st = app.world.resource::<gv_physics::PhysicsState>();
        let boxes = gv_physics::layers::box_blocker_depths_at(&st, g2, None, 1, gravivarg::editor::OVERLAP_TOLERANCE);
        assert!(boxes.is_empty(), "{boxes:?}");
    }
    call(app, "editor.move", json!({"entity": g2, "turn": 0.3}));
    let g3 = ent(&call(app, "editor.duplicate", json!({}))["entity"]);
    assert_eq!(ent(&state(app)["selected"]["entity"]), g3);
    assert!((pose(app, g3).rot - 0.3).abs() < 1e-6, "turned like the original");
    assert_eq!(call(app, "physics.overlaps", json!({"min_depth": 0.0}))["count"], 0);
    call(app, "editor.select", json!({"entity": g1}));
    call(app, "editor.delete", json!({}));
    assert!(!app.world.is_alive(g1));
    assert!(state(app)["selected"].is_null());
    fails(app, "editor.delete", json!({}), codes::INVALID_PARAMS);

    // settings: the spawn layer and the check
    assert_eq!(call(app, "editor.settings", json!({"layer": 4, "check": "shapes"})), json!({"check": "shapes", "layer": 4}));
    let g4 = ent(&call(app, "editor.spawn", json!({"kind": "wheel"}))["entity"]);
    assert_eq!(app.world.get::<gv_physics::DepthLayer>(g4).map(|l| l.index), Some(4));
    fails(app, "editor.settings", json!({"layer": 9}), codes::INVALID_PARAMS);
    fails(app, "editor.settings", json!({"check": "spheres"}), codes::INVALID_PARAMS);

    // mistakes
    let err = app.call("editor.spawn", json!({"kind": "gear_21"})).unwrap_err();
    assert!(err.data.get("hint").is_some(), "{err}");
    fails(app, "editor.spawn", json!({"kind": "gear_20", "layer": 8}), codes::INVALID_PARAMS);
    let floor =
        ent(&call(app, "entity.spawn", json!({"name": "floor", "components": {"core.Transform2D": {"pos": [0.0, 0.0]}}}))["entity"]);
    fails(app, "editor.select", json!({"entity": floor}), codes::BAD_STATE);
    fails(app, "editor.duplicate", json!({"entity": floor}), codes::BAD_STATE);
    // reads change nothing
    let h = app.state_hash_hex();
    call(app, "editor.state", json!({"viewport": [800, 600]}));
    call(app, "editor.pick", json!({"pos": [0.0, 0.1], "layer": 1}));
    assert_eq!(app.state_hash_hex(), h);
}

// ------------------------------------------------------------------------------------ the mouse

fn screen_of(app: &App, p: [f32; 2], layer: i32) -> [f32; 2] {
    let (_, view) = gv_engine::view::active_camera_view(&app.world).expect("a camera");
    let vp = app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    view.plane_to_screen_z(p, vp[0] / vp[1], gravivarg::build::layer_z(layer)).expect("in view")
}

fn send(e: &mut Engine, ev: InputEvent) {
    gv_engine::ui_input::platform_event(&mut e.app, &ev, 1.0);
}

fn mouse(e: &mut Engine, kind: &str, norm: [f32; 2]) {
    let vp = e.app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    let pos = [norm[0] * vp[0], norm[1] * vp[1]];
    let mods = Modifiers::default();
    send(
        e,
        match kind {
            "down" => InputEvent::MouseDown { button: MouseButton::Left, pos, norm, mods },
            "up" => InputEvent::MouseUp { button: MouseButton::Left, pos, norm, mods },
            _ => InputEvent::MouseMove { pos, norm, delta: [1.0, 0.0] },
        },
    );
}

fn key(e: &mut Engine, k: Key) {
    send(e, InputEvent::KeyDown { key: k, repeat: false, mods: Modifiers::default() });
    send(e, InputEvent::KeyUp { key: k, mods: Modifiers::default() });
}

fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

#[test]
fn the_mouse_picks_drags_and_turns_in_stasis() {
    let mut e = engine(None);
    step(&mut e.app, 1);
    let g = ent(&call(&mut e.app, "editor.spawn", json!({"kind": "gear_20", "layer": 5}))["entity"]);
    call(&mut e.app, "editor.select", json!({"entity": null}));
    let at = pos(&e.app, g);
    let s = screen_of(&e.app, at, 5);
    frame(&mut e);
    assert!(gv_engine::ui_input::scene_claimed(&e.app), "in stasis the editor has the scene");

    mouse(&mut e, "down", s);
    frame(&mut e);
    let st = state(&mut e.app);
    assert_eq!((ent(&st["selected"]["entity"]), ent(&st["dragging"])), (g, g), "{st}");
    let pending = e.app.world.runtime::<gv_engine::input::InputQueue>().map(|q| q.events.clone()).unwrap_or_default();
    assert!(!pending.iter().any(|p| matches!(p, gv_engine::input::PendingInput::MouseDown(_))), "the game never sees the press");
    mouse(&mut e, "move", [s[0] + 0.05, s[1]]);
    frame(&mut e);
    assert!(pos(&e.app, g)[0] > at[0] + 0.01, "dragged right: {:?} from {at:?}", pos(&e.app, g));
    assert!((pos(&e.app, g)[1] - at[1]).abs() < 1e-3, "{:?}", pos(&e.app, g));
    mouse(&mut e, "up", [s[0] + 0.05, s[1]]);
    frame(&mut e);
    assert!(state(&mut e.app)["dragging"].is_null());
    // one fast flick across a rod: the gear stops at it
    let here = pos(&e.app, g);
    let rod = ent(&call(
        &mut e.app,
        "build.spawn",
        json!({"kind": "rod_11", "pos": [here[0] + 0.05, here[1]], "layer": 5, "rot": std::f32::consts::FRAC_PI_2}),
    )["entity"]);
    let s2 = screen_of(&e.app, here, 5);
    let far = screen_of(&e.app, [here[0] + 0.1, here[1]], 5);
    mouse(&mut e, "down", s2);
    frame(&mut e);
    mouse(&mut e, "move", far);
    mouse(&mut e, "up", far);
    frame(&mut e);
    assert!(pos(&e.app, g)[0] < here[0] + 0.05 - 0.01, "stopped at the rod: {:?}", pos(&e.app, g));
    assert_eq!(ents(&state(&mut e.app)["blocked_by"]), vec![rod]);
    call(&mut e.app, "editor.delete", json!({"entity": rod}));
    call(&mut e.app, "editor.select", json!({"entity": g}));
    assert_eq!(e.app.world.tick, 1, "stasis: no ticks");

    key(&mut e, Key::T);
    frame(&mut e);
    assert!((pose(&e.app, g).rot - gravivarg::hand::TURN_STEP).abs() < 1e-5, "T turns 15°");
    send(&mut e, InputEvent::MouseWheel { delta: [0.0, -1.0], pos: [0.0; 2], norm: [0.5; 2] });
    frame(&mut e);
    assert!(pose(&e.app, g).rot.abs() < 1e-5, "the wheel turns back");
    key(&mut e, Key::E);
    frame(&mut e);
    assert_eq!(e.app.world.get::<gv_physics::DepthLayer>(g).map(|l| l.index), Some(6), "E: one layer forward");
    key(&mut e, Key::D);
    frame(&mut e);
    let copy = ent(&state(&mut e.app)["selected"]["entity"]);
    assert!(copy != g && e.app.world.is_alive(copy), "D duplicates");
    key(&mut e, Key::Delete);
    frame(&mut e);
    assert!(!e.app.world.is_alive(copy) && state(&mut e.app)["selected"].is_null(), "Delete deletes");
    // a click on nothing selects nothing
    call(&mut e.app, "editor.select", json!({"entity": g}));
    mouse(&mut e, "down", [0.02, 0.02]);
    mouse(&mut e, "up", [0.02, 0.02]);
    frame(&mut e);
    assert!(state(&mut e.app)["selected"].is_null());

    // Space starts; then the game has the scene, and Space pauses
    key(&mut e, Key::Space);
    frame(&mut e);
    assert_eq!(state(&mut e.app)["mode"], "hand");
    frame(&mut e);
    assert!(!gv_engine::ui_input::scene_claimed(&e.app));
    key(&mut e, Key::Space);
    frame(&mut e);
    assert_eq!(state(&mut e.app)["mode"], "stasis");
    // the overlay outlines the selection in viewport points
    call(&mut e.app, "editor.select", json!({"entity": g}));
    let o = call(&mut e.app, "editor.state", json!({"viewport": [1280, 720]}))["overlay"].clone();
    let lines = o.as_array().unwrap();
    assert!((4..=8).contains(&lines.len()) && lines.iter().all(|l| l.get("line").is_some()), "lines around the gear: {o}");
}

// ------------------------------------------------------------------------------------ projects

#[test]
fn projects_save_open_rename_delete_and_start_new() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 1);
    let fresh = parts(app);
    assert_eq!(call(app, "project.list", json!({})), json!({"current": null, "projects": [], "storage": "memory", "persistent": false}));
    fails(app, "project.save", json!({}), codes::INVALID_PARAMS);
    fails(app, "project.save", json!({"name": "bad name"}), codes::INVALID_PARAMS);

    let g = ent(&call(app, "editor.spawn", json!({"kind": "gear_20", "layer": 3}))["entity"]);
    call(app, "project.save", json!({"name": "gearbox", "label": "first try"}));
    let saved = app.state_hash_hex();
    call(app, "editor.start", json!({}));
    step(app, 30);
    call(app, "editor.delete", json!({"entity": g}));
    let r = call(app, "project.open", json!({"name": "gearbox"}));
    assert_eq!(r["mode"], "stasis");
    assert!(app.control.paused);
    assert_eq!(app.state_hash_hex(), saved, "opened as saved");
    assert!(app.world.is_alive(g));
    fails(app, "editor.reset", json!({}), codes::BAD_STATE); // a new world: no checkpoint
    call(app, "project.save", json!({}));
    let l = call(app, "project.list", json!({}));
    assert_eq!((l["current"].as_str(), l["projects"][0]["label"].as_str()), (Some("gearbox"), Some("first try")), "{l}");

    call(app, "project.rename", json!({"name": "gearbox", "to": "gearbox-2"}));
    let l = call(app, "project.list", json!({}));
    assert_eq!(l["current"], "gearbox-2");
    assert_eq!(l["projects"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["gearbox-2"]);
    let err = fails(app, "project.open", json!({"name": "gearbx-2"}), codes::NOT_FOUND);
    assert_eq!(err.data["similar"], json!(["gearbox-2"]), "told in project names: {err}");
    assert!(!err.message.contains("project-"), "{err}");

    // a new project is the workshop as the game boots it, in stasis, its kit made at once
    let tick = app.world.tick;
    let r = call(app, "project.new", json!({"name": "rover"}));
    assert_eq!(r["mode"], "stasis");
    assert!(!app.world.is_alive(g));
    frame(&mut e);
    let app = &mut e.app;
    assert_eq!(parts(app), fresh, "the starter kit is there");
    assert_eq!(app.world.tick, tick, "without a tick");
    assert_eq!(call(app, "project.list", json!({}))["current"], "rover");
    call(app, "project.delete", json!({"name": "gearbox-2"}));
    assert_eq!(call(app, "project.list", json!({}))["projects"], json!([]));
    fails(app, "project.delete", json!({"name": "gearbox-2"}), codes::NOT_FOUND);

    let mut empty = engine(Some("none"));
    fails(&mut empty.app, "project.new", json!({}), codes::BAD_STATE);
}

// ------------------------------------------------------------------------------------ the panels

fn act(app: &mut App, id: &str, p: Value) -> Value {
    let mut params = json!({"id": id});
    if let Some(o) = p.as_object() {
        for (k, v) in o {
            params[k] = v.clone();
        }
    }
    let r = call(app, "ui.act", params);
    assert_eq!(r["ok"], true, "{id}: {r}");
    r
}

fn view(app: &mut App, id: &str) -> Option<Value> {
    fn find(v: &Value, id: &str) -> Option<Value> {
        if v["id"] == id {
            return Some(v.clone());
        }
        v["children"].as_array().into_iter().flatten().find_map(|c| find(c, id))
    }
    let t = call(app, "ui.tree", json!({}));
    t["views"].as_array().unwrap().iter().find_map(|v| find(v, id))
}

#[test]
fn the_editor_panels_load_clean_and_drive_the_editor() {
    let mut e = engine(None);
    // without a backend (nogpu) the UI runs when asked: the first ask reads the /ui files
    call(&mut e.app, "ui.tree", json!({}));
    for _ in 0..3 {
        frame(&mut e);
    }
    let app = &mut e.app;
    step(app, 1);
    call(app, "ui.tree", json!({}));
    let l = call(app, "ui.list", json!({}));
    let mut names: Vec<&str> = l["panels"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["dialogs", "hand", "inspector", "menu", "motors", "overlay", "parts", "status", "toolbar"], "{l}");
    assert_eq!(l["problems"], json!([]), "{l}");
    for (path, f) in l["files"].as_object().unwrap() {
        assert!(f["error"].is_null(), "{path}: {f}");
    }
    let t = call(app, "ui.tree", json!({}));
    assert_eq!((t["duplicates"].clone(), t["truncated"].clone()), (json!([]), json!(false)), "ids are unique");
    let l = call(app, "ui.list", json!({}));
    for p in l["panels"].as_array().unwrap() {
        assert!(p.get("data_errors").is_none(), "{p}");
    }
    // reading the panels changes nothing
    let h = app.state_hash_hex();
    call(app, "ui.tree", json!({}));
    assert_eq!(app.state_hash_hex(), h);

    // start, pause, reset
    assert_eq!(view(app, "toolbar.mode").unwrap()["text"], "STASIS");
    act(app, "toolbar.run", json!({}));
    assert_eq!(state(app)["mode"], "hand");
    assert!(view(app, "toolbar.step").unwrap()["enabled"] == false, "no stepping in hand mode");
    step(app, 20);
    act(app, "toolbar.run", json!({}));
    assert_eq!(state(app)["mode"], "stasis");
    act(app, "toolbar.reset", json!({}));
    assert_eq!(app.world.tick, 1);
    act(app, "toolbar.step", json!({}));
    assert_eq!(app.world.tick, 2);
    act(app, "toolbar.speed", json!({"event": "change", "value": 0.5}));
    assert_eq!(app.control.timescale, 0.5);
    act(app, "menu.speed.2", json!({}));
    assert_eq!(app.control.timescale, 2.0);
    act(app, "toolbar.check", json!({"value": "shapes"}));
    assert_eq!(state(app)["check"], "shapes");

    // the parts browser: search, pick, spawn; the inspector edits the selection
    act(app, "parts.filter", json!({"value": "12"}));
    assert!(view(app, "parts.kind.gear_20").is_none() && view(app, "parts.kind.gear_12").is_some(), "the search filters");
    act(app, "parts.kind.gear_12", json!({}));
    act(app, "parts.layer", json!({"value": 6}));
    act(app, "parts.spawn", json!({}));
    let sel = state(app)["selected"].clone();
    assert_eq!((sel["kind"].as_str(), sel["layer"].as_i64()), (Some("gear_12"), Some(6)), "{sel}");
    let g = ent(&sel["entity"]);
    act(app, "inspector.turn_right", json!({}));
    assert!((pose(app, g).rot - gravivarg::hand::TURN_STEP).abs() < 1e-5);
    act(app, "inspector.x", json!({"event": "commit", "value": 50.0}));
    assert!((pos(app, g)[0] - 0.05).abs() < 1e-6, "{:?}", pos(app, g));
    act(app, "inspector.layer_down", json!({}));
    assert_eq!(app.world.get::<gv_physics::DepthLayer>(g).map(|l| l.index), Some(5));
    assert!(!state(app)["selected"].is_null());
    let o = call(app, "editor.state", json!({"viewport": [1280, 720]}))["overlay"].clone();
    assert!(!o.as_array().unwrap().is_empty(), "the overlay outlines the selection");
    act(app, "inspector.duplicate", json!({}));
    let copy = ent(&state(app)["selected"]["entity"]);
    assert_ne!(copy, g);
    act(app, "inspector.delete", json!({}));
    assert!(!app.world.is_alive(copy));
    assert!(view(app, "inspector.none").is_some());

    // a refused edit shows its message in the status bar
    call(app, "editor.select", json!({"entity": g}));
    act(app, "toolbar.check", json!({"value": "boxes"}));
    let r = call(app, "ui.act", json!({"id": "inspector.x", "event": "commit", "value": 20000.0}));
    assert_eq!(r["ok"], false, "{r}");
    let err = view(app, "status.error").expect("the error is shown")["text"].clone();
    assert!(err.as_str().unwrap().contains("outside the workshop"), "{err}");

    // projects: save as, open, rename, delete, new
    act(app, "menu.save_as", json!({}));
    act(app, "dialog.save_as.name", json!({"value": "bad name"}));
    assert_eq!(call(app, "ui.act", json!({"id": "dialog.save_as.ok"}))["ok"], false);
    assert!(call(app, "ui.state", json!({"path": "state.dialog.error"})).as_str().unwrap().contains("not a project name"));
    assert_eq!(call(app, "ui.state", json!({"path": "state.dialog.kind"})), "save_as", "the dialog stays open");
    act(app, "dialog.save_as.name", json!({"value": "demo"}));
    act(app, "dialog.save_as.ok", json!({}));
    assert_eq!(call(app, "ui.state", json!({"path": "state.dialog.kind"})), "");
    assert_eq!(view(app, "status.project").unwrap()["text"], "demo");
    let saved = app.state_hash_hex();
    act(app, "inspector.delete", json!({}));
    act(app, "menu.open", json!({}));
    act(app, "dialog.open.demo", json!({}));
    act(app, "dialog.open.ok", json!({}));
    assert_eq!(app.state_hash_hex(), saved);
    act(app, "menu.rename", json!({}));
    act(app, "dialog.rename.name", json!({"value": "demo-2"}));
    act(app, "dialog.rename.ok", json!({}));
    assert_eq!(call(app, "project.list", json!({}))["current"], "demo-2");
    act(app, "menu.delete", json!({}));
    act(app, "dialog.delete.ok", json!({}));
    assert_eq!(call(app, "project.list", json!({}))["projects"], json!([]));
    act(app, "menu.new", json!({}));
    act(app, "dialog.new.ok", json!({}));
    assert_eq!(state(app)["mode"], "stasis");
    act(app, "menu.theme.light", json!({}));
    assert_eq!(call(app, "ui.list", json!({}))["theme"], "light");
    // the two refused calls above are the only problems
    let problems = call(app, "ui.list", json!({}))["problems"].clone();
    let msgs: Vec<&str> = problems.as_array().unwrap().iter().map(|p| p["message"].as_str().unwrap()).collect();
    assert!(msgs.len() == 2 && msgs[0].contains("outside the workshop") && msgs[1].contains("not a project name"), "{problems}");
}

/// The inspector's Duplicate button is on for a part and a tool only: `editor.duplicate`
/// refuses every fastener ("is not a part, tool or item"), and a button that is on and always
/// refuses is the inspector lying to the player (stage 4 review: it was on for a weld). With a
/// weld selected the button is off and pressing it is refused, nothing made; with a part
/// selected it is on.
#[test]
fn the_inspector_offers_duplicate_for_a_part_and_not_for_a_weld() {
    let mut e = engine(None);
    let app = &mut e.app;
    call(app, "ui.tree", json!({}));
    let x = spawn(app, "block", [0.1, 0.25], 3);
    let y = spawn(app, "block", [0.13, 0.25], 3);
    let weld = ent(&call(app, "joint.make", json!({"kind": "weld", "a": x, "b": y, "at": [0.115, 0.25]}))["connector"]);
    for _ in 0..2 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    let app = &mut e.app;
    call(app, "editor.select", json!({"entity": weld}));
    let button = view(app, "inspector.duplicate").expect("the inspector shows its buttons for a selected weld");
    assert_eq!(button["enabled"], json!(false), "the Duplicate button for weld {weld}: {button}");
    let count = app.world.entities().count();
    let err = app.call("ui.act", json!({"id": "inspector.duplicate"})).expect_err("a button that is off is not pressed");
    assert!(err.message.contains("disabled") && app.world.entities().count() == count, "{err:?}");
    call(app, "editor.select", json!({"entity": x}));
    let button = view(app, "inspector.duplicate").expect("the inspector shows its buttons for a selected part");
    assert_ne!(button["enabled"], json!(false), "the Duplicate button for part {x}: {button}");
}
