//! The editor's edit modes (axle, motor, fix, bolt, slide, spring, rope) driven the way the
//! mouse and keys drive them, the strength they give, undo and redo, ropes in stasis edits, and
//! the panels that drive motors, ropes and the world scale (docs/systems/editor.md, "Edit
//! modes"). Natively and as wasm under node (`cargo wtest -p gravivarg`).
use gv_core::{App, Entity, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_platform::{InputEvent, Key, Modifiers, MouseButton};

const DT: f64 = 1.0 / 60.0;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game, loaded. `scene`: None = the workshop.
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

fn fails(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should fail"));
    assert_eq!(e.code, code, "{m} {p}: {e}");
    assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{m} {p}: no hint: {e}");
    e
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn pos(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<gv_core::Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).pos
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn state(app: &mut App) -> Value {
    call(app, "editor.state", json!({}))
}

fn parts(app: &mut App) -> usize {
    call(app, "build.state", json!({}))["parts"].as_array().unwrap().len()
}

fn screen_of(app: &App, p: [f32; 2], layer: i32) -> [f32; 2] {
    let (_, view) = gv_engine::view::active_camera_view(&app.world).expect("a camera");
    let vp = app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    view.plane_to_screen_z(p, vp[0] / vp[1], gravivarg::build::layer_z(layer)).expect("in view")
}

fn send(e: &mut Engine, ev: InputEvent) {
    gv_engine::ui_input::platform_event(&mut e.app, &ev, 1.0);
}

fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

fn frames(e: &mut Engine, n: u32) {
    for _ in 0..n {
        frame(e);
    }
}

fn button(e: &mut Engine, b: MouseButton, down: bool, norm: [f32; 2], mods: Modifiers) {
    let vp = e.app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    let pos = [norm[0] * vp[0], norm[1] * vp[1]];
    send(e, if down { InputEvent::MouseDown { button: b, pos, norm, mods } } else { InputEvent::MouseUp { button: b, pos, norm, mods } });
}

/// Move there, press and let go (with Shift when `shift`), then a frame.
fn click_at(e: &mut Engine, norm: [f32; 2], shift: bool) {
    let vp = e.app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    send(e, InputEvent::MouseMove { pos: [norm[0] * vp[0], norm[1] * vp[1]], norm, delta: [1.0, 0.0] });
    let mods = Modifiers { shift, ..Modifiers::default() };
    button(e, MouseButton::Left, true, norm, mods);
    button(e, MouseButton::Left, false, norm, mods);
    frame(e);
}

fn click(e: &mut Engine, p: [f32; 2], layer: i32) {
    let s = screen_of(&e.app, p, layer);
    click_at(e, s, false);
}

fn key(e: &mut Engine, k: Key) {
    key_with(e, k, Modifiers::default());
}

fn key_with(e: &mut Engine, k: Key, mods: Modifiers) {
    send(e, InputEvent::KeyDown { key: k, repeat: false, mods });
    send(e, InputEvent::KeyUp { key: k, mods });
    frame(e);
}

/// The pins a part turns on (editor.state reports them for the selection).
fn axles_of(app: &mut App, part: Entity) -> Vec<Value> {
    call(app, "editor.select", json!({"entity": part}));
    state(app)["selected"]["axles"].as_array().cloned().unwrap_or_default()
}

// ------------------------------------------------------------------------------------ edit modes

#[test]
fn the_edit_modes_connect_parts_where_the_mouse_clicks() {
    let mut e = engine(None);
    call(&mut e.app, "sim.step", json!({"ticks": 1}));
    let rod = spawn(&mut e.app, "rod_11", [0.0, 0.15], 1);
    let wheel = spawn(&mut e.app, "wheel", [0.05, 0.15], 2);
    frame(&mut e);

    // A picks the axle mode; the status line says how to use it
    key(&mut e, Key::A);
    let st = state(&mut e.app);
    assert_eq!(st["edit_mode"], "axle");
    assert!(st["note"].as_str().unwrap().starts_with("Axle:"), "{st}");
    // the pointer over the wheel: it is the target, the axle snaps to its hub, the overlay says so
    let s = screen_of(&e.app, [0.052, 0.153], 2);
    let vp = e.app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    send(&mut e, InputEvent::MouseMove { pos: [s[0] * vp[0], s[1] * vp[1]], norm: s, delta: [1.0, 0.0] });
    frame(&mut e);
    let h = state(&mut e.app)["hover"].clone();
    assert_eq!(ent(&h["part"]), wheel, "{h}");
    let snap: [f32; 2] = serde_json::from_value(h["snap"].clone()).unwrap();
    assert!((snap[0] - 0.05).abs() < 1e-4 && (snap[1] - 0.15).abs() < 1e-4, "snapped to the hub: {snap:?}");
    let o = call(&mut e.app, "editor.state", json!({"viewport": [1280, 720]}))["overlay"].clone();
    assert!(o.as_array().unwrap().iter().any(|i| i["text"] == "axle"), "{o}");

    // a click puts the axle: the wheel turns on the rod, and is selected
    click(&mut e, [0.052, 0.153], 2);
    let st = state(&mut e.app);
    assert_eq!(ent(&st["selected"]["entity"]), wheel, "{st}");
    assert!(st["note"].as_str().unwrap().contains("axle"), "{st}");
    let a = axles_of(&mut e.app, wheel);
    assert_eq!(a.len(), 1, "{a:?}");
    let pin = ent(&a[0]["pin"]);
    assert_eq!((ent(&a[0]["host"]), a[0]["motor"].is_null()), (rod, true), "{a:?}");

    // M makes it a motor, parked (holding still); clicking again keeps the speed it was given
    key(&mut e, Key::M);
    click(&mut e, [0.05, 0.15], 2);
    let a = axles_of(&mut e.app, wheel);
    assert_eq!((ent(&a[0]["pin"]), a[0]["motor"]["on"].clone(), a[0]["motor"]["speed"].as_f64()), (pin, json!(true), Some(0.0)), "{a:?}");
    assert!(state(&mut e.app)["note"].as_str().unwrap().contains("Motors panel"), "the note says how to run it");
    call(&mut e.app, "build.motor", json!({"anchor": pin, "speed": -2.0}));
    click(&mut e, [0.05, 0.15], 2);
    assert_eq!(axles_of(&mut e.app, wheel)[0]["motor"]["speed"].as_f64(), Some(-2.0), "the motor keeps its speed");
    // A on a motor makes it a free axle again
    key(&mut e, Key::A);
    click(&mut e, [0.05, 0.15], 2);
    assert!(axles_of(&mut e.app, wheel)[0]["motor"].is_null());
    // a click on nothing is refused in the status line, and changes nothing
    let h0 = e.app.state_hash_hex();
    click(&mut e, [-0.15, 0.25], 0);
    assert!(state(&mut e.app)["note"].as_str().unwrap().contains("nothing there"), "{}", state(&mut e.app));
    assert_eq!(e.app.state_hash_hex(), h0);

    // F: where the rod lies over a weight, a screw; it is selected
    let weight = spawn(&mut e.app, "weight", [-0.03, 0.15], 0);
    key(&mut e, Key::F);
    click(&mut e, [-0.03, 0.15], 1);
    let st = state(&mut e.app);
    assert_eq!(st["selected"]["what"], "screw", "{st}");
    let fixed = axles_and_fixings(&mut e.app, rod);
    assert!(fixed.iter().any(|f| f["kind"] == "screw" && ent(&f["to"]) == weight), "{fixed:?}");

    // a gear screwed to the rod cannot get an axle there: refused with the reason
    let gear = spawn(&mut e.app, "gear_12", [-0.04, 0.15], 2);
    call(&mut e.app, "editor.mode", json!({"mode": "fix"}));
    click(&mut e, [-0.04, 0.15], 2);
    assert!(axles_and_fixings(&mut e.app, gear).iter().any(|f| f["kind"] == "screw" && ent(&f["to"]) == rod));
    key(&mut e, Key::A);
    click(&mut e, [-0.04, 0.15], 2);
    let note = state(&mut e.app)["note"].as_str().unwrap().to_string();
    assert!(note.contains("could not turn"), "{note}");
    assert!(axles_of(&mut e.app, gear).is_empty());
    let err = fails(&mut e.app, "build.axle", json!({"at": [-0.04, 0.15], "part": gear}), codes::BAD_STATE);
    assert!(err.data["fastener"].is_string(), "{err}");

    // C: a rope from a drum, over a point of the board, to a block
    let drum = spawn(&mut e.app, "drum", [0.0, 0.1], 2);
    let block = spawn(&mut e.app, "block", [0.1, 0.06], 2);
    key(&mut e, Key::C);
    click(&mut e, [0.003, 0.102], 2);
    let st = state(&mut e.app);
    let start: Vec<[f32; 2]> = serde_json::from_value(st["points"].clone()).unwrap();
    assert!(start.len() == 1 && start[0][0].abs() < 1e-6 && (start[0][1] - 0.1).abs() < 1e-6, "a rope starts in a drum's middle: {st}");
    let s = screen_of(&e.app, [0.1, 0.2], 0);
    click_at(&mut e, s, true);
    assert_eq!(state(&mut e.app)["points"].as_array().unwrap().len(), 2, "Shift+click: a point it runs over");
    click(&mut e, [0.1, 0.06], 2);
    let st = state(&mut e.app);
    assert_eq!(st["points"], json!([]), "{st}");
    let sel = st["selected"].clone();
    assert_eq!((sel["what"].as_str(), sel["drum"].as_f64().is_some()), (Some("rope"), true), "{sel}");
    let ties = sel["ties"].as_array().unwrap().clone();
    assert_eq!(ties.len(), 3, "{sel}");
    assert_eq!((ent(&ties[0]["body"]), ties[1]["board"].clone(), ent(&ties[2]["body"])), (drum, json!(true), block), "{sel}");
    let rope = ent(&sel["entity"]);
    assert_eq!(st["edit_mode"], "rope", "the mode stays on for the next rope");

    // Escape drops a rope being laid, then goes back to Select, then lets go of the selection
    click(&mut e, [0.1, 0.06], 2);
    assert_eq!(state(&mut e.app)["points"].as_array().unwrap().len(), 1);
    key(&mut e, Key::Escape);
    let st = state(&mut e.app);
    assert_eq!((st["points"].clone(), st["edit_mode"].clone()), (json!([]), json!("rope")), "{st}");
    // a right click does the same
    let s = screen_of(&e.app, [0.0, 0.2], 0);
    button(&mut e, MouseButton::Right, true, s, Modifiers::default());
    frame(&mut e);
    assert_eq!(state(&mut e.app)["edit_mode"], "select");
    key(&mut e, Key::Escape);
    assert!(state(&mut e.app)["selected"].is_null());

    // Select: a click on the rope picks it (it is not dragged), Delete deletes it with its board point
    let board_tie = ent(&ties[1]["body"]);
    click(&mut e, [0.1, 0.13], 2);
    let st = state(&mut e.app);
    assert_eq!((ent(&st["selected"]["entity"]), st["dragging"].clone()), (rope, Value::Null), "{st}");
    let o = call(&mut e.app, "editor.state", json!({"viewport": [1280, 720]}))["overlay"].clone();
    assert!(o.as_array().unwrap().iter().filter(|i| i.get("line").is_some()).count() >= 2, "the rope is outlined: {o}");
    fails(&mut e.app, "editor.move", json!({"by": [0.01, 0.0]}), codes::BAD_STATE);
    fails(&mut e.app, "editor.layer", json!({"delta": 1}), codes::BAD_STATE);
    key(&mut e, Key::Delete);
    assert!(!e.app.world.is_alive(rope) && !e.app.world.is_alive(board_tie));
    assert!(e.app.world.is_alive(drum) && e.app.world.is_alive(block));

    // the edit modes work in stasis only; an agent can click in them too
    call(&mut e.app, "editor.mode", json!({"mode": "fix"}));
    let s = screen_of(&e.app, [0.0, 0.2], 0);
    let r = e.app.call("editor.mode", json!({"click": s}));
    assert!(r.is_err(), "nothing to fix there: {r:?}");
    fails(&mut e.app, "editor.mode", json!({"mode": "select", "click": [0.5, 0.5]}), codes::INVALID_PARAMS);
    fails(&mut e.app, "editor.mode", json!({"mode": "hammer"}), codes::INVALID_PARAMS);
    // the old name is gone (a clean rename): it says what is there instead
    let err = fails(&mut e.app, "editor.tool", json!({"tool": "fix"}), codes::METHOD_NOT_FOUND);
    assert!(err.data["similar"].as_array().unwrap().contains(&json!("editor.mode")), "{err}");
    call(&mut e.app, "editor.start", json!({}));
    fails(&mut e.app, "editor.mode", json!({"mode": "fix", "click": [0.5, 0.5]}), codes::BAD_STATE);
}

/// What a part is fixed to (editor.state reports it for the selection).
fn axles_and_fixings(app: &mut App, part: Entity) -> Vec<Value> {
    call(app, "editor.select", json!({"entity": part}));
    state(app)["selected"]["fixed"].as_array().cloned().unwrap_or_default()
}

/// The selection as editor.state describes it.
fn selected(app: &mut App) -> Value {
    state(app)["selected"].clone()
}

/// The force a connector breaks at (its `joint.Stress`), None: it has none, it never breaks.
fn break_force(app: &App, connector: Entity) -> Option<f32> {
    app.world.get_cloned::<gravivarg::joint::Stress>(connector).and_then(|s| s.break_force)
}

/// Undo takes the connector the last click made back, redo brings it again (the same world).
fn undo_and_redo(e: &mut Engine, connector: Entity) {
    frames(e, 8);
    let made = e.app.state_hash_hex();
    call(&mut e.app, "editor.undo", json!({}));
    assert!(!e.app.world.is_alive(connector), "undone: {connector}");
    call(&mut e.app, "editor.redo", json!({}));
    assert!(e.app.world.is_alive(connector), "redone: {connector}");
    assert_eq!(e.app.state_hash_hex(), made, "redone as it was");
    frames(e, 8);
}

/// Bolt (B), Slide (S) and Spring (G) join parts where the mouse clicks, each through
/// joint.make with its own checks (a refusal changes nothing and keeps what was begun); the
/// overlay says what a click would do; undo takes each back and redo brings it again.
#[test]
fn bolt_slide_and_spring_join_parts_where_the_mouse_clicks() {
    let mut e = engine(None);
    call(&mut e.app, "sim.step", json!({"ticks": 1}));
    let rod = spawn(&mut e.app, "rod_11", [0.0, 0.15], 1);
    let bar = spawn(&mut e.app, "rod_7", [0.08, 0.15], 2);
    let sled = spawn(&mut e.app, "block", [-0.1, 0.22], 3);
    let bob = spawn(&mut e.app, "block", [0.1, 0.22], 3);
    let other = spawn(&mut e.app, "block", [0.16, 0.22], 3);
    frames(&mut e, 8);

    // B: the bar lies over the rod (the layer right behind it): a bolt there, selected
    key(&mut e, Key::B);
    let st = state(&mut e.app);
    assert_eq!(st["edit_mode"], "bolt");
    assert!(st["note"].as_str().unwrap().starts_with("Bolt:"), "{st}");
    let s = screen_of(&e.app, [0.05, 0.15], 2);
    let vp = e.app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    send(&mut e, InputEvent::MouseMove { pos: [s[0] * vp[0], s[1] * vp[1]], norm: s, delta: [1.0, 0.0] });
    frame(&mut e);
    let o = call(&mut e.app, "editor.state", json!({"viewport": [1280, 720]}))["overlay"].clone();
    assert!(o.as_array().unwrap().iter().any(|i| i["text"] == "bolt"), "{o}");
    click(&mut e, [0.05, 0.15], 2);
    let sel = selected(&mut e.app);
    assert_eq!((sel["what"].as_str(), sel["kind"].as_str()), (Some("bolt"), Some("bolt")), "{sel}");
    assert_eq!(sel["bodies"], json!([rod, bar]), "the one behind first, as joint.make has it: {sel}");
    let bolt = ent(&sel["entity"]);
    assert_eq!(break_force(&e.app, bolt), None, "no strength: it never breaks");
    assert!(axles_and_fixings(&mut e.app, bar).iter().any(|f| f["how"] == "Bolted" && ent(&f["to"]) == rod));
    // nothing on the layer right behind: refused, nothing changes
    let h = e.app.state_hash_hex();
    click(&mut e, [0.1, 0.15], 2);
    assert!(state(&mut e.app)["note"].as_str().unwrap().contains("nothing behind"), "{}", state(&mut e.app));
    assert_eq!(e.app.state_hash_hex(), h);
    // joint.make's own checks: the bolt is there already
    click(&mut e, [0.05, 0.15], 2);
    assert!(state(&mut e.app)["note"].as_str().unwrap().contains("already fixed together"), "{}", state(&mut e.app));
    assert_eq!(e.app.state_hash_hex(), h);
    undo_and_redo(&mut e, bolt);

    // S: the sled, then where it slides to: a slide on the board along that line
    key(&mut e, Key::S);
    assert_eq!(state(&mut e.app)["edit_mode"], "slide");
    click(&mut e, [-0.1, 0.22], 3);
    let st = state(&mut e.app);
    assert_eq!(st["points"].as_array().unwrap().len(), 1, "{st}");
    assert!(st["note"].as_str().unwrap().contains("now click where it slides to"), "{st}");
    // Escape drops what was begun, the mode stays
    key(&mut e, Key::Escape);
    let st = state(&mut e.app);
    assert_eq!((st["points"].clone(), st["edit_mode"].clone(), st["note"].clone()), (json!([]), json!("slide"), json!("slide dropped")));
    click(&mut e, [-0.1, 0.22], 3);
    click(&mut e, [-0.06, 0.22], 3);
    let sel = selected(&mut e.app);
    assert_eq!(sel["what"], "slide", "{sel}");
    assert!(sel["bodies"].as_array().unwrap().contains(&json!(sled)), "{sel}");
    let travel: [f32; 2] = serde_json::from_value(sel["travel"].clone()).unwrap();
    assert!(travel[0] == 0.0 && (travel[1] - 0.04).abs() < 1e-4, "40 mm to where the second click was: {sel}");
    assert!(axles_and_fixings(&mut e.app, sled).iter().any(|f| f["how"] == "On a slide" && f["to"] == "the board"));
    assert_eq!(state(&mut e.app)["points"], json!([]));
    let slide = ent(&sel["entity"]);
    undo_and_redo(&mut e, slide);

    // G: the bob, then a point of the board above it: a spring (2 N/m, 0.1 N·s/m)
    key(&mut e, Key::G);
    click(&mut e, [0.1, 0.22], 3);
    click(&mut e, [0.1, 0.26], 3);
    let sel = selected(&mut e.app);
    assert_eq!(sel["what"], "spring", "{sel}");
    assert_eq!((sel["stiffness"].as_f64(), sel["damping"].as_f64()), (Some(2.0), Some(f64::from(0.1f32))), "{sel}");
    assert!((sel["rest_length"].as_f64().unwrap() - 0.04).abs() < 1e-4, "relaxed as it is: {sel}");
    assert!(axles_and_fixings(&mut e.app, bob).iter().any(|f| f["how"] == "On a spring" && f["to"] == "the board"));
    let spring = ent(&sel["entity"]);
    undo_and_redo(&mut e, spring);
    // and from one part to another
    click(&mut e, [0.1, 0.22], 3);
    click(&mut e, [0.16, 0.22], 3);
    let sel = selected(&mut e.app);
    assert_eq!(sel["what"], "spring", "{sel}");
    assert!([bob, other].iter().all(|b| sel["bodies"].as_array().unwrap().contains(&json!(b))), "{sel}");
    // a spring to itself is refused by joint.make: the first click stays for another try
    let h = e.app.state_hash_hex();
    click(&mut e, [0.1, 0.22], 3);
    click(&mut e, [0.1, 0.221], 3);
    let st = state(&mut e.app);
    assert_eq!(st["points"].as_array().unwrap().len(), 1, "{st}");
    assert_eq!(e.app.state_hash_hex(), h, "{st}");
    key(&mut e, Key::Escape);
}

/// The strength field: what Fix (and Bolt, Slide, Spring) make from then on breaks at that
/// force, as joint.make {strength} has it; 0 makes it never break again. The toolbar shows the
/// field in those modes. A weld of 0.01 N under a hanging rod snaps; one without holds.
#[test]
fn the_strength_field_makes_a_weld_that_breaks() {
    let mut e = engine(None);
    call(&mut e.app, "sim.step", json!({"ticks": 1}));
    // Two rods end to end, each pair hanging from a parked motor at the left rod's first hole.
    let pair = |e: &mut Engine, x: f32| {
        let a = spawn(&mut e.app, "rod_7", [x, 0.2], 1);
        let b = spawn(&mut e.app, "rod_5", [x + 0.0355 + 0.0255, 0.2], 1);
        (a, b)
    };
    let (a1, b1) = pair(&mut e, -0.1);
    let (a2, b2) = pair(&mut e, 0.06);
    key(&mut e, Key::M);
    click(&mut e, [-0.13, 0.2], 1);
    click(&mut e, [0.03, 0.2], 1);
    assert_eq!((axles_of(&mut e.app, a1).len(), axles_of(&mut e.app, a2).len()), (1, 1));

    // the field is on the toolbar in Fix
    let app = &mut e.app;
    call(app, "editor.mode", json!({"mode": "select"}));
    assert!(view(app, "toolbar.strength").is_none(), "no strength in Select");
    act(app, "toolbar.mode.fix", json!({}));
    assert_eq!(view(app, "toolbar.strength").unwrap()["value"].as_f64(), Some(0.0));
    act(app, "toolbar.strength", json!({"event": "commit", "value": 0.01}));
    assert_eq!(state(app)["strength"].as_f64(), Some(f64::from(0.01f32)));
    // a bad strength is refused with a hint, and the one there stays
    let err = fails(app, "editor.mode", json!({"strength": -1.0}), codes::INVALID_PARAMS);
    assert!(err.message.contains("strength"), "{err}");
    fails(app, "editor.mode", json!({"strength": 1.0e7}), codes::INVALID_PARAMS);
    assert_eq!(state(app)["strength"].as_f64(), Some(f64::from(0.01f32)));
    // a click on the rod 2 mm before its end welds it to the one it touches there
    click(&mut e, [-0.1 + 0.0335, 0.2], 1);
    let sel = selected(&mut e.app);
    assert_eq!(sel["what"], "weld", "{sel}");
    let weak = ent(&sel["entity"]);
    assert_eq!(break_force(&e.app, weak), Some(0.01));
    // 0: the next one never breaks
    let r = call(&mut e.app, "editor.mode", json!({"strength": 0.0}));
    assert_eq!(r["strength"], Value::Null, "{r}");
    click(&mut e, [0.06 + 0.0335, 0.2], 1);
    let strong = ent(&selected(&mut e.app)["entity"]);
    assert_eq!(break_force(&e.app, strong), None);
    // the same through build.fix, an agent's call (two more rods end to end, on layer 4)
    let c = spawn(&mut e.app, "rod_5", [-0.1, 0.12], 4);
    let d = spawn(&mut e.app, "rod_5", [-0.1 + 0.051, 0.12], 4);
    let seam = [-0.1 + 0.0255, 0.12];
    fails(&mut e.app, "build.fix", json!({"at": seam, "part": d, "strength": 0.0}), codes::INVALID_PARAMS);
    let r = call(&mut e.app, "build.fix", json!({"at": seam, "part": d, "strength": 2.0}));
    assert_eq!((r["made"].as_str(), r["stress"]["break_force"].as_f64()), (Some("weld"), Some(2.0)), "{r}");
    assert_eq!(break_force(&e.app, ent(&r["joint"])), Some(2.0));
    call(&mut e.app, "build.delete", json!({"entity": c}));
    call(&mut e.app, "build.delete", json!({"entity": d}));

    // run: the weak weld snaps under the rod it holds, the other holds
    let y = (pos(&e.app, b1)[1], pos(&e.app, b2)[1]);
    call(&mut e.app, "editor.start", json!({}));
    call(&mut e.app, "sim.step", json!({"ticks": 120}));
    call(&mut e.app, "editor.pause", json!({}));
    assert!(!e.app.world.is_alive(weak), "the 0.01 N weld broke");
    assert!(e.app.world.is_alive(strong), "the weld without a strength holds");
    assert!(pos(&e.app, b1)[1] < y.0 - 0.02, "its rod fell: {:?}", pos(&e.app, b1));
    assert!((pos(&e.app, b2)[1] - y.1).abs() < 0.005, "the other hangs where it was: {:?}", pos(&e.app, b2));
}

/// What a click in an edit mode makes (and `build.fix {strength}`) is simulation state like any
/// other: saved in a snapshot, it steps to the same hashes after a restore (principle 5), the
/// strength's `joint.Stress` included.
#[test]
fn what_the_modes_make_restores_to_the_same_hashes() {
    let mut e = engine(None);
    call(&mut e.app, "sim.step", json!({"ticks": 1}));
    let app = &mut e.app;
    call(app, "editor.pause", json!({}));
    spawn(app, "rod_11", [0.0, 0.15], 1);
    spawn(app, "rod_7", [0.08, 0.15], 2);
    spawn(app, "block", [-0.1, 0.22], 3);
    spawn(app, "block", [0.1, 0.22], 3);
    call(app, "editor.mode", json!({"mode": "bolt", "strength": 0.5, "at": [0.05, 0.15], "layer": 2}));
    call(app, "editor.mode", json!({"mode": "slide", "at": [-0.1, 0.22], "layer": 3}));
    call(app, "editor.mode", json!({"at": [-0.07, 0.24], "layer": 3}));
    call(app, "editor.mode", json!({"mode": "spring", "strength": 0.2, "at": [0.1, 0.22], "layer": 3}));
    let r = call(app, "editor.mode", json!({"at": [0.1, 0.26], "layer": 3}));
    assert!(r["note"].as_str().unwrap().contains("spring"), "{r}");
    // and an agent's weld with a strength
    spawn(app, "rod_5", [-0.1, 0.12], 4);
    let d = spawn(app, "rod_5", [-0.1 + 0.051, 0.12], 4);
    let r = call(app, "build.fix", json!({"at": [-0.1 + 0.0255, 0.12], "part": d, "strength": 0.05}));
    assert_eq!((r["made"].as_str(), r["stress"]["break_force"].as_f64()), (Some("weld"), Some(f64::from(0.05f32))), "{r}");
    let made = call(app, "joint.list", json!({}))["connectors"].as_array().unwrap().clone();
    let kinds: Vec<&str> = made.iter().filter_map(|c| c["kind"].as_str()).filter(|k| ["bolt", "slide", "spring"].contains(k)).collect();
    assert_eq!(kinds.len(), 3, "{made:?}");
    call(app, "snapshot.save", json!({"slot": "made"}));
    call(app, "sim.step", json!({"ticks": 90}));
    let once = app.state_hash_hex();
    call(app, "snapshot.load", json!({"slot": "made"}));
    call(app, "sim.step", json!({"ticks": 90}));
    assert_eq!(app.state_hash_hex(), once);
}

/// Agent friction: a paused engine kept the starter kit as placeholders without colliders until
/// the first tick, so a part spawned onto the bench landed in the kit when it ran.
#[test]
fn the_starter_kit_is_solid_in_stasis_before_the_first_tick() {
    let mut e = engine(None);
    frame(&mut e);
    assert_eq!(e.app.world.tick, 0);
    assert!(parts(&mut e.app) >= 16, "{}", call(&mut e.app, "build.state", json!({})));
    let g = e.app.world.find_by_name("gear_32")[0];
    let at = pos(&e.app, g);
    let err = fails(&mut e.app, "build.spawn", json!({"kind": "gear_20", "pos": at, "layer": 0}), codes::BAD_STATE);
    assert!(err.data["blocked_by"].as_array().unwrap().contains(&json!(g)), "{err}");
    assert_eq!(e.app.world.tick, 0);
}

// ------------------------------------------------------------------------------------ undo

#[test]
fn undo_and_redo_take_back_edits_in_stasis() {
    let mut e = engine(None);
    call(&mut e.app, "sim.step", json!({"ticks": 1}));
    frames(&mut e, 8);
    let n0 = parts(&mut e.app);
    let h0 = e.app.state_hash_hex();
    let g = ent(&call(&mut e.app, "editor.spawn", json!({"kind": "gear_20", "layer": 4}))["entity"]);
    frames(&mut e, 8);
    let p0 = pos(&e.app, g);
    call(&mut e.app, "editor.move", json!({"by": [0.02, 0.0]}));
    let h2 = e.app.state_hash_hex();
    // no frames between the move and the undo: the move is still the one undone
    let r = call(&mut e.app, "editor.undo", json!({}));
    assert_eq!(pos(&e.app, g), p0, "{r}");
    assert_eq!(state(&mut e.app)["redo"], 1);
    call(&mut e.app, "editor.undo", json!({}));
    assert!(!e.app.world.is_alive(g) && parts(&mut e.app) == n0);
    assert_eq!(e.app.state_hash_hex(), h0, "back to how it was");
    call(&mut e.app, "editor.redo", json!({}));
    call(&mut e.app, "editor.redo", json!({}));
    assert_eq!(e.app.state_hash_hex(), h2, "redone");
    fails(&mut e.app, "editor.redo", json!({}), codes::BAD_STATE);

    // Ctrl+Z and Ctrl+Shift+Z (Cmd too) do it from the keyboard
    key_with(&mut e, Key::Z, Modifiers { ctrl: true, ..Modifiers::default() });
    assert_eq!(pos(&e.app, g), p0);
    key_with(&mut e, Key::Z, Modifiers { super_key: true, shift: true, ..Modifiers::default() });
    assert_eq!(e.app.state_hash_hex(), h2);
    // a new edit drops what could be redone
    key_with(&mut e, Key::Z, Modifiers { ctrl: true, ..Modifiers::default() });
    call(&mut e.app, "editor.move", json!({"entity": g, "by": [0.0, 0.02]}));
    frames(&mut e, 8);
    assert_eq!(state(&mut e.app)["redo"], 0);

    // after a run, undo goes back to the world as Start found it
    let before_run = e.app.state_hash_hex();
    call(&mut e.app, "editor.start", json!({}));
    frame(&mut e);
    call(&mut e.app, "sim.step", json!({"ticks": 30}));
    call(&mut e.app, "editor.pause", json!({}));
    frames(&mut e, 8);
    assert_ne!(e.app.state_hash_hex(), before_run);
    call(&mut e.app, "editor.undo", json!({}));
    assert_eq!(e.app.state_hash_hex(), before_run);
    // and undo is refused while it runs
    call(&mut e.app, "editor.start", json!({}));
    fails(&mut e.app, "editor.undo", json!({}), codes::BAD_STATE);
    call(&mut e.app, "editor.pause", json!({}));
    // a new project starts with nothing to undo
    call(&mut e.app, "project.new", json!({}));
    frames(&mut e, 2);
    fails(&mut e.app, "editor.undo", json!({}), codes::BAD_STATE);
}

// ------------------------------------------------------------------------------------ ropes and moves

#[test]
fn a_move_takes_along_what_ropes_tie_and_pays_rope_out_to_the_board() {
    let mut e = space();
    let app = &mut e.app;
    let a = spawn(app, "block", [0.0, 0.1], 1);
    let b = spawn(app, "block", [0.06, 0.05], 1);
    call(app, "build.rope", json!({"from": [0.0, 0.1], "to": [0.06, 0.05]}));
    let r = call(app, "editor.move", json!({"entity": a, "by": [0.02, 0.0]}));
    assert!(r["moved"].as_array().unwrap().contains(&json!(b)), "{r}");
    assert!((pos(app, b)[0] - 0.08).abs() < 1e-5, "{:?}", pos(app, b));
    // tied to the board, a part moves alone and the rope pays out what it needs
    let c = spawn(app, "block", [-0.1, 0.0], 1);
    let rope = ent(&call(app, "build.rope", json!({"from": [-0.1, 0.0], "to": [-0.1, 0.1]}))["cable"]);
    let r = call(app, "editor.move", json!({"entity": c, "by": [0.0, -0.05]}));
    assert_eq!(r["moved"], json!([c]), "{r}");
    let l = call(app, "build.cable", json!({"cable": rope}))["length"].as_f64().unwrap();
    assert!((l - 0.15).abs() < 1e-4, "paid out to 15 cm: {l}");
    // closer again, the rope keeps its length (it hangs slack)
    call(app, "editor.move", json!({"entity": c, "by": [0.0, 0.03]}));
    let l2 = call(app, "build.cable", json!({"cable": rope}))["length"].as_f64().unwrap();
    assert!((l2 - l).abs() < 1e-6, "{l2} vs {l}");
}

/// An agent aims clicks in an edit mode by world points: editor.pick says where a point of a
/// layer is on screen and what a screen position is over (the point, and what the mode would
/// act on), and editor.mode clicks at a world point of a layer as the mouse would there.
#[test]
fn an_agent_aims_mode_clicks_with_world_points() {
    let mut e = engine(None);
    frames(&mut e, 2);
    let app = &mut e.app;
    call(app, "editor.pause", json!({}));
    let rod = spawn(app, "rod_11", [0.0, 0.15], 1);
    let wheel = spawn(app, "wheel", [0.05, 0.15], 2);
    let p = call(app, "editor.pick", json!({"pos": [0.052, 0.153], "layer": 2}));
    assert_eq!(ent(&p["hit"]["entity"]), wheel, "{p}");
    let s: [f32; 2] = serde_json::from_value(p["screen"].clone()).unwrap();
    let want = screen_of(app, [0.052, 0.153], 2);
    assert!((s[0] - want[0]).abs() < 1e-5 && (s[1] - want[1]).abs() < 1e-5, "{s:?} vs {want:?}");
    call(app, "editor.mode", json!({"mode": "axle"}));
    let p = call(app, "editor.pick", json!({"screen": s}));
    assert_eq!((ent(&p["hit"]["entity"]), p["at"]["layer"].as_i64(), p["mode"].clone()), (wheel, Some(2), json!("axle")), "{p}");
    let at: [f32; 2] = serde_json::from_value(p["at"]["pos"].clone()).unwrap();
    assert!((at[0] - 0.052).abs() < 1e-4 && (at[1] - 0.153).abs() < 1e-4, "{p}");
    assert_eq!(ent(&p["aim"]["part"]), wheel, "{p}");
    let snap: [f32; 2] = serde_json::from_value(p["aim"]["snap"].clone()).unwrap();
    assert!((snap[0] - 0.05).abs() < 1e-4 && (snap[1] - 0.15).abs() < 1e-4, "the axle would go through the hub: {p}");
    // the click at that world point puts the axle there
    let r = call(app, "editor.mode", json!({"at": [0.052, 0.153], "layer": 2}));
    assert!(r["note"].as_str().unwrap().contains("axle"), "{r}");
    assert_eq!(ent(&axles_of(app, wheel)[0]["host"]), rod);
    // a point drawn behind something nearer the camera: the click lands on what is drawn there,
    // the wheel, which turns on the rod: a screw would stop it, so it is refused
    let err = fails(app, "editor.mode", json!({"mode": "fix", "at": [0.05, 0.15], "layer": 1}), gv_core::codes::BAD_STATE);
    assert!(err.message.contains("turn on each other"), "{err}");
    // bad aims are refused with a hint
    let code = gv_core::codes::INVALID_PARAMS;
    fails(app, "editor.mode", json!({"at": [0.0, 0.1]}), code);
    fails(app, "editor.mode", json!({"click": [0.5, 0.5], "at": [0.0, 0.1], "layer": 1}), code);
    fails(app, "editor.pick", json!({"screen": [0.5, 0.5], "layer": 1}), code);
}

/// The overlay outlines a selected rope where it is drawn (leaving its drum at the rim, not the
/// middle) and a round part round however it is turned.
#[test]
fn the_overlay_outlines_ropes_as_drawn_and_round_parts_round() {
    let mut e = engine(None);
    frames(&mut e, 2);
    let app = &mut e.app;
    call(app, "editor.pause", json!({}));
    spawn(app, "drum", [0.0, 0.2], 1);
    call(app, "build.axle", json!({"at": [0.0, 0.2]}));
    spawn(app, "block", [0.1, 0.15], 1);
    let rope = ent(&call(app, "build.rope", json!({"from": [0.0, 0.2], "to": [0.1, 0.16]}))["cable"]);
    call(app, "editor.select", json!({"entity": rope}));
    let vp = app.world.runtime::<gv_engine::input::InputView>().unwrap().viewport;
    let o = call(app, "editor.state", json!({"viewport": vp}))["overlay"].clone();
    let first = o.as_array().unwrap().iter().find_map(|i| i.get("line").cloned()).expect("the rope's line");
    let start = [f(&first[0]) / vp[0], f(&first[1]) / vp[1]];
    let centre = screen_of(app, [0.0, 0.2], 1);
    let layer = gravivarg::connect::cable_layer(&app.world, &app.world.get_cloned::<gravivarg::connect::Cable>(rope).unwrap());
    // drum radius 9 mm, rope going right and down: it leaves the rim above the middle
    let c = gravivarg::connect::drawn_points(&app.world, &app.world.get_cloned::<gravivarg::connect::Cable>(rope).unwrap());
    let rim = screen_of(app, c[0], layer);
    assert!(gravivarg::build::dist(c[0], [0.0, 0.2]) > 0.008, "drawn from the rim: {c:?}");
    let off_rim = ((start[0] - rim[0]) * vp[0]).hypot((start[1] - rim[1]) * vp[1]);
    let off_mid = ((start[0] - centre[0]) * vp[0]).hypot((start[1] - centre[1]) * vp[1]);
    assert!(off_rim < 2.0 && off_mid > 2.0, "the outline starts at the rim ({off_rim} px), not the middle ({off_mid} px)");
    // a wheel turned 30°: a circle, not a turned box
    let wheel = spawn(app, "wheel", [-0.1, 0.2], 1);
    call(app, "editor.move", json!({"entity": wheel, "turn": 0.5}));
    call(app, "editor.select", json!({"entity": wheel}));
    let o = call(app, "editor.state", json!({"viewport": vp}))["overlay"].clone();
    let items = o.as_array().unwrap();
    assert_eq!(items.iter().filter(|i| i.get("circle").is_some()).count(), 1, "{o}");
    assert_eq!(items.iter().filter(|i| i.get("line").is_some()).count(), 0, "{o}");
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

/// The status line's note is about the last edit: it stays while nothing runs, and goes once the
/// simulation has run 3 s past it.
#[test]
fn a_note_goes_away_once_the_world_runs_past_it() {
    let mut e = engine(None);
    frames(&mut e, 2);
    call(&mut e.app, "editor.pause", json!({}));
    let b = spawn(&mut e.app, "block", [0.0, 0.2], 1);
    call(&mut e.app, "editor.move", json!({"entity": b, "by": [0.01, 0.0]}));
    frames(&mut e, 5);
    assert_eq!(state(&mut e.app)["note"], "moved 1", "it stays while nothing runs");
    call(&mut e.app, "sim.step", json!({"ticks": 170}));
    frame(&mut e);
    assert_eq!(state(&mut e.app)["note"], "moved 1");
    call(&mut e.app, "sim.step", json!({"ticks": 20}));
    frame(&mut e);
    assert_eq!(state(&mut e.app)["note"], "", "stale after 3 s of running");
    // a new note is new again
    call(&mut e.app, "editor.undo", json!({}));
    frames(&mut e, 2);
    assert_eq!(state(&mut e.app)["note"], "undone");
}

/// A parked motor holds its part where it is now: turned by hand in stasis (with its pin), a
/// wheel stays turned when the world runs (it is not pulled back to where it was parked).
#[test]
fn a_parked_motor_turned_by_hand_holds_its_new_angle() {
    let mut e = space();
    let app = &mut e.app;
    let wheel = spawn(app, "wheel", [0.05, 0.1], 0);
    let pin = ent(&call(app, "build.axle", json!({"at": [0.05, 0.1], "motor": true}))["pin"]);
    assert!(call(app, "build.motor", json!({"anchor": pin}))["host"].is_null(), "on the board");
    assert_eq!(call(app, "build.motor", json!({"anchor": pin}))["motor"]["speed"].as_f64(), Some(0.0), "parked");
    call(app, "editor.move", json!({"entity": wheel, "turn": 1.0}));
    let turned = app.world.get::<gv_core::Transform2D>(wheel).unwrap().rot;
    assert!((turned - 1.0).abs() < 1e-4, "{turned}");
    call(app, "sim.step", json!({"ticks": 60}));
    let now = app.world.get::<gv_core::Transform2D>(wheel).unwrap().rot;
    assert!((now - turned).abs() < 0.002, "it stays turned: {turned} -> {now}");
}

// ------------------------------------------------------------------------------------ panels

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
fn the_panels_pick_modes_drive_motors_wind_ropes_and_set_the_scale() {
    let mut e = engine(None);
    call(&mut e.app, "ui.tree", json!({}));
    frames(&mut e, 3);
    let app = &mut e.app;
    call(app, "sim.step", json!({"ticks": 1}));
    let l = call(app, "ui.list", json!({}));
    assert_eq!(l["problems"], json!([]), "{l}");
    assert!(view(app, "motors.none").is_some(), "the Motors panel says how to make one");

    // the toolbar picks edit modes and the world scale
    act(app, "toolbar.mode.rope", json!({}));
    assert_eq!(state(app)["edit_mode"], "rope");
    assert_eq!(view(app, "toolbar.mode.rope").unwrap()["active"], true);
    act(app, "menu.mode.select", json!({}));
    assert_eq!(state(app)["edit_mode"], "select");
    assert_eq!(state(app)["scale"], 10.0, "the workshop runs at 10");
    act(app, "toolbar.scale", json!({"value": 20.0}));
    assert_eq!(call(app, "build.workshop", json!({}))["scale"], 20.0);
    act(app, "menu.scale.5", json!({}));
    let w = call(app, "build.workshop", json!({}));
    assert_eq!(w["scale"], 5.0);
    assert!((w["gravity"][1].as_f64().unwrap() + 9.81 / 5.0).abs() < 1e-5, "{w}");

    // a winch: the Motors panel and the inspector drive it
    let rod = spawn(app, "rod_11", [0.0, 0.15], 1);
    spawn(app, "drum", [0.0, 0.15], 2);
    let pin = ent(&call(app, "build.axle", json!({"at": [0.0, 0.15], "motor": true}))["pin"]);
    spawn(app, "block", [0.0, 0.08], 2);
    let rope = ent(&call(app, "build.rope", json!({"from": [0.0, 0.15], "to": [0.0, 0.09]}))["cable"]);
    let m = call(app, "build.motors", json!({}))["motors"].clone();
    assert_eq!((ent(&m[0]["pin"]), m[0]["kind"].clone(), m[0]["winds"].clone()), (pin, json!("drum"), json!([rope])), "{m}");
    let id = |s: &str| format!("motors.{pin}.{s}");
    assert!(view(app, &id("pick")).unwrap()["label"].as_str().unwrap().contains("winch"));
    let motor = |app: &mut App| {
        let d = call(app, "build.motor", json!({"anchor": pin}))["motor"].clone();
        (d["on"].as_bool().unwrap(), d["speed"].as_f64().unwrap())
    };
    assert_eq!(motor(app), (true, 0.0), "a new motor is parked");
    assert_eq!(view(app, &id("stop")).unwrap()["active"], true);
    act(app, &id("back"), json!({}));
    assert_eq!(motor(app), (true, -3.0), "from parked, an arrow runs it at 3 rad/s");
    act(app, &id("fwd"), json!({}));
    assert_eq!(motor(app), (true, 3.0));
    act(app, &id("stop"), json!({}));
    assert_eq!(motor(app), (true, 0.0), "Stop holds it (on, speed 0)");
    act(app, &id("free"), json!({}));
    assert!(!motor(app).0, "Free lets it turn");
    assert_eq!(view(app, &id("free")).unwrap()["active"], true);
    act(app, &id("fwd"), json!({}));
    call(app, "build.motor", json!({"anchor": pin, "speed": 5.0}));
    act(app, &id("back"), json!({}));
    assert_eq!(motor(app), (true, -5.0), "an arrow keeps the speed it ran at");
    assert!(view(app, &id("pick")).unwrap()["label"].as_str().unwrap().ends_with("-5.0"), "{:?}", view(app, &id("pick")));
    act(app, &id("pick"), json!({}));
    let drum = ent(&state(app)["selected"]["entity"]);
    // the inspector: the drum's motor, off and on again; its strength
    let ax = |s: &str| format!("inspector.axle.{pin}.{s}");
    assert!(view(app, &ax("what")).unwrap()["text"].as_str().unwrap().starts_with("Motor"), "{:?}", view(app, &ax("what")));
    act(app, &ax("torque"), json!({"event": "change", "value": 1.5}));
    assert_eq!(call(app, "build.motor", json!({"anchor": pin}))["motor"]["max_torque"].as_f64(), Some(1.5));
    act(app, &ax("motor"), json!({"value": false}));
    assert!(axles_of(app, drum)[0]["motor"].is_null());
    assert!(view(app, "motors.none").is_some());
    act(app, &ax("motor"), json!({"value": true}));
    assert_eq!(axles_of(app, drum)[0]["motor"]["on"], true);
    // a rope's length
    call(app, "editor.select", json!({"entity": rope}));
    let l0 = call(app, "build.cable", json!({"cable": rope}))["length"].as_f64().unwrap();
    act(app, "inspector.rope.longer", json!({}));
    let l1 = call(app, "build.cable", json!({"cable": rope}))["length"].as_f64().unwrap();
    assert!((l1 - l0 - 0.01).abs() < 1e-5, "{l0} -> {l1}");
    act(app, "inspector.rope.length", json!({"event": "commit", "value": 40.0}));
    assert!((call(app, "build.cable", json!({"cable": rope}))["length"].as_f64().unwrap() - 0.04).abs() < 1e-5);
    // a fixing is listed on its part, and the inspector takes it out
    let w = spawn(app, "weight", [0.03, 0.15], 0);
    let screw = ent(&call(app, "build.fix", json!({"at": [0.03, 0.15]}))["joint"]);
    call(app, "editor.select", json!({"entity": rod}));
    act(app, &format!("inspector.fixed.{screw}.remove"), json!({}));
    assert!(!app.world.is_alive(screw) && app.world.is_alive(w));
    // the Motors panel works while the machine runs, the Undo button in stasis
    act(app, "toolbar.run", json!({}));
    act(app, &id("back"), json!({}));
    assert!(call(app, "build.motor", json!({"anchor": pin}))["motor"]["speed"].as_f64().unwrap() < 0.0);
    assert_eq!(view(app, "toolbar.undo").unwrap()["enabled"], false);
    act(app, "toolbar.run", json!({}));
    let problems = call(app, "ui.list", json!({}))["problems"].clone();
    assert_eq!(problems, json!([]), "{problems}");
}

/// An electric motor (a motor pin with `power.Motor`, a battery on its node) in the Motors panel
/// and the inspector: its buttons set the throttle (the self-powered ones are not shown), the
/// list says its volts and speed, the inspector its volts, current and speed, and its Motor
/// toggle is off limits (build.axle refuses to take its drive).
#[test]
fn the_panels_drive_an_electric_motor_by_its_throttle() {
    let mut e = engine(None);
    call(&mut e.app, "ui.tree", json!({}));
    frames(&mut e, 3);
    let app = &mut e.app;
    call(app, "sim.step", json!({"ticks": 1}));
    spawn(app, "drum", [0.0, 0.15], 1);
    let pin = ent(&call(app, "build.axle", json!({"at": [0.0, 0.15], "motor": true}))["pin"]);
    call(
        app,
        "entity.set",
        json!({"entity": pin, "components": {"power.Motor": {"k": 1.5, "resistance": 3374.0, "rated": 9.0, "node": pin}}}),
    );
    call(
        app,
        "entity.spawn",
        json!({"components": {"power.Source": {"voltage": 9.0, "resistance": 1.0, "capacity": 100.0, "charge": 100.0, "node": pin}}}),
    );
    call(app, "sim.step", json!({"ticks": 30}));
    let id = |s: &str| format!("motors.{pin}.{s}");
    for gone in ["back", "stop", "fwd", "free"] {
        assert!(view(app, &id(gone)).is_none(), "{gone}: a self-powered motor's button");
    }
    assert_eq!(view(app, &id("run")).unwrap()["active"], true, "throttle 1 to begin with");
    let label = view(app, &id("pick")).unwrap()["label"].as_str().unwrap().to_string();
    assert!(label.ends_with("9.0 V 6.0"), "its volts and speed: {label}");
    let throttle = |app: &mut App| call(app, "build.motor", json!({"anchor": pin}))["power"]["throttle"].as_f64().unwrap();
    act(app, &id("rev"), json!({}));
    assert_eq!(throttle(app), -1.0);
    act(app, &id("off"), json!({}));
    assert_eq!(throttle(app), 0.0);
    assert_eq!(view(app, &id("off")).unwrap()["active"], true);
    act(app, &id("run"), json!({}));
    assert_eq!(throttle(app), 1.0);
    act(app, &id("pick"), json!({}));
    let ax = |s: &str| format!("inspector.axle.{pin}.{s}");
    assert!(view(app, &ax("what")).unwrap()["text"].as_str().unwrap().starts_with("Electric motor"), "{:?}", view(app, &ax("what")));
    assert_eq!(view(app, &ax("motor")).unwrap()["enabled"], false, "its drive is power's");
    assert!(view(app, &ax("speed")).is_none() && view(app, &ax("torque")).is_none());
    let text = view(app, &ax("power")).unwrap()["text"].as_str().unwrap().to_string();
    // No load: no current (a hair either way), its no-load speed V / k.
    assert!(text.starts_with("9.00 V, ") && text.contains("0.00 mA, 6.00 rad/s (k 1.500"), "{text}");
    act(app, &ax("throttle"), json!({"event": "change", "value": 0.5}));
    assert_eq!(throttle(app), 0.5);
    act(app, &ax("rev"), json!({}));
    assert_eq!(throttle(app), -1.0);
    let problems = call(app, "ui.list", json!({}))["problems"].clone();
    assert_eq!(problems, json!([]), "{problems}");
}

// ------------------------------------------------------------------------------------ hostile clicks (stage 7 review)

fn step(app: &mut App, ticks: u64) {
    call(app, "sim.step", json!({"ticks": ticks}));
}

/// Every pose and velocity of the world is finite.
fn all_finite(app: &App) -> Result<(), String> {
    for (e, t) in app.world.store::<gv_core::Transform2D>().iter() {
        if !(t.pos.iter().all(|x| x.is_finite()) && t.rot.is_finite()) {
            return Err(format!("{e}: pose {t:?}"));
        }
    }
    for (e, v) in app.world.store::<gv_physics::Velocity>().iter() {
        if !(v.linvel.iter().all(|x| x.is_finite()) && v.angvel.is_finite()) {
            return Err(format!("{e}: velocity {v:?}"));
        }
    }
    Ok(())
}

/// The editor's mode, strength and laid points (what `editor.mode {}` reads back).
fn editor_now(app: &mut App) -> Value {
    let v = call(app, "editor.mode", json!({}));
    json!({"mode": v["mode"], "strength": v["strength"], "points": v["points"]})
}

/// An empty world with the workshop's camera, a rod_7 on layer 3 and a slide begun on it in
/// the editor (its first point laid, strength 2 N): the editor as it is, and the world's image.
fn a_slide_begun(app: &mut App) -> (Value, Vec<u8>) {
    let camera = json!({
        "core.Transform2D": {"pos": [0.0, 0.12]},
        "render.Camera": {"projection": {"perspective": {"fov_y": 0.6}}, "position": [0.0, 0.17, 0.52], "target": [0.0, 0.125, 0.0]},
    });
    call(app, "entity.spawn", json!({"name": "camera", "components": camera}));
    spawn(app, "rod_7", [0.0, 0.15], 3);
    step(app, 1);
    call(app, "editor.mode", json!({"mode": "slide", "strength": 2.0, "at": [0.0, 0.15], "layer": 3}));
    let before = editor_now(app);
    assert_eq!(before["points"].as_array().map(Vec::len), Some(1), "{before}");
    (before, app.snapshot().unwrap())
}

/// Back to the world of `image` and lay the slide's first point again.
fn return_to_one_slide_point(app: &mut App, image: &[u8]) {
    app.restore(image).unwrap();
    call(app, "editor.mode", json!({"mode": "select", "strength": 2.0}));
    call(app, "editor.mode", json!({"mode": "slide", "at": [0.0, 0.15], "layer": 3}));
}

/// Hostile `editor.mode`: unknown modes and fields, strengths out of range or not finite, a
/// point without its layer, layers at the ends of i32, points and clicks far off the screen,
/// a click in Select, a click on nothing: each refused with a hint, no panic, the world as it
/// was, and the editor's mode, strength and the slide's first point as they were ("A refused
/// click changes nothing", editor.md). Stage 7's review: `{mode, strength, at}` with a click
/// that was refused still switched the mode and the strength, and dropped the slide's point.
#[test]
fn editor_mode_refuses_hostile_input_and_a_refused_click_changes_nothing() {
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    let (before, image) = a_slide_begun(app);
    let hostile = [
        json!({"mode": "weld"}),
        json!({"mode": "Bolt"}),
        json!({"mode": 3}),
        json!({"strength": -1.0}),
        json!({"strength": 1e7}),
        json!({"strength": 1e-9}),
        json!({"strength": 1e39}),
        json!({"strength": "strong"}),
        json!({"at": [0.0, 0.15]}),
        json!({"layer": 3}),
        json!({"at": [0.0, 0.15], "layer": 3, "click": [0.5, 0.5]}),
        json!({"at": [0.0, 1e39], "layer": 3}),
        json!({"at": [0.0, 0.15], "layer": 2147483647}),
        json!({"at": [0.0, 0.15], "layer": 2147483648u64}),
        json!({"click": [1e39, 0.5]}),
        json!({"click": [0.5]}),
        json!({"mode": "select", "click": [0.5, 0.5]}),
        json!({"shift": true, "nonsense": 1}),
        json!({"click": [0.5, 0.5], "shift": "yes"}),
        // Refused clicks in another mode: nothing at the point.
        json!({"mode": "bolt", "strength": 5.0, "at": [0.3, 0.3], "layer": 3}),
        json!({"mode": "fix", "at": [0.3, 0.3], "layer": 3}),
        json!({"mode": "axle", "strength": 7.0, "at": [-0.3, 0.3], "layer": 3}),
    ];
    let mut bad = Vec::new();
    for p in hostile {
        let hash = app.state_hash_hex();
        match app.call("editor.mode", p.clone()) {
            Ok(v) => bad.push(format!("{p} was taken: {v}")),
            Err(err) => {
                if !err.data["hint"].as_str().is_some_and(|h| !h.is_empty()) {
                    bad.push(format!("{p}: refused without a hint: {err}"));
                }
                let now = editor_now(app);
                if now != before {
                    bad.push(format!("{p}: refused ({}) yet the editor went from {before} to {now}", err.message));
                    return_to_one_slide_point(app, &image);
                }
            }
        }
        assert_eq!(app.last_panic, None, "{p}");
        if app.state_hash_hex() != hash {
            let made = call(app, "joint.list", json!({}))["connectors"].clone();
            bad.push(format!("{p}: the world changed; connectors now {made}"));
            return_to_one_slide_point(app, &image);
        }
    }
    all_finite(app).unwrap();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// `editor.mode {at, layer}` clicks a world point where it is drawn; one drawn nowhere on the
/// screen (1e30 m off, or on a layer that is not the board's 0..=7, down to i32::MIN) is
/// refused ("not in view", or the layer named), as a direct `click` off the screen is: with a
/// slide begun, such a call does not finish the slide. Stage 7's review: such a point was
/// clicked at a screen position far off the screen and made a slide there.
#[test]
fn editor_mode_at_a_point_drawn_nowhere_on_the_screen_is_not_in_view() {
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    let (before, _) = a_slide_begun(app);
    let mut bad = Vec::new();
    for p in [
        json!({"at": [1e30, 0.0], "layer": 3}),
        json!({"at": [0.0, -1e30], "layer": 3}),
        json!({"at": [0.0, 0.15], "layer": 8}),
        json!({"at": [0.0, 0.15], "layer": -1}),
        json!({"at": [0.0, 0.15], "layer": -2147483648}),
        json!({"click": [1e30, 0.5]}),
        json!({"click": [-5.0, 7.0]}),
    ] {
        let hash = app.state_hash_hex();
        let r = app.call("editor.mode", p.clone());
        assert_eq!(app.last_panic, None, "{p}");
        all_finite(app).unwrap();
        match r {
            Ok(v) => bad.push(format!("{p}: taken, clicked at screen {}: {}", v["clicked"], v["note"])),
            Err(err) => {
                if !err.data["hint"].as_str().is_some_and(|h| !h.is_empty()) {
                    bad.push(format!("{p}: refused without a hint: {err}"));
                }
            }
        }
        if app.state_hash_hex() != hash || editor_now(app) != before {
            bad.push(format!("{p}: the world or the editor changed"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
