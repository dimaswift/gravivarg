//! Depth layers, ghost hands and building tools, driven like an agent or a network peer would:
//! only through the engine API (`hand.*`, `build.*`, `input.*`, `sim.step`) on a paused nogpu
//! engine with the repo packages (docs/systems/workshop.md). Runs natively and as wasm under node
//! (`cargo wtest -p gravivarg`): the `golden_*` hashes must match on both.
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

mod oracle;

const DT: f64 = 1.0 / 60.0;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game executable (`gravivarg::configure`, every game
/// plugin), loaded. `scene`: None = the game's default (the workshop), "none" = an empty world.
fn engine(scene: Option<&str>) -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    assert_eq!(boots.as_deref(), Some(scene.unwrap_or(gravivarg::START_SCENE)));
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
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

/// The workshop scene's `physics.Settings`, read from packages/core/scenes/workshop.scene.json,
/// for the empty worlds below.
fn shop_physics() -> Value {
    let path = format!("{}/core/scenes/workshop.scene.json", packages());
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap();
    let s = scene["resources"]["physics.Settings"].clone();
    assert!(s.is_object(), "{path} has no physics.Settings");
    s
}

/// Empty world without gravity: parts stay where they are put.
fn space() -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Empty world with gravity and a floor on every layer (top at y = 0).
fn floor() -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(&mut e.app, "entity.spawn", json!({"name": "floor", "components": c}));
    e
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

fn pos(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).pos
}

fn layer(app: &App, e: Entity) -> Option<i32> {
    app.world.get::<gv_physics::DepthLayer>(e).map(|l| l.index)
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

/// A player's hand as `hand.state` reports it.
fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

fn hand_entity(app: &mut App, player: u32) -> Entity {
    ent(&hand(app, player)["entity"])
}

fn hand_pos(app: &mut App, player: u32) -> [f32; 2] {
    let e = hand_entity(app, player);
    pos(app, e)
}

fn note(app: &mut App, player: u32) -> String {
    hand(app, player)["note"].as_str().unwrap().to_string()
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

/// `physics.body` of an entity.
fn body(app: &mut App, e: Entity) -> Value {
    call(app, "physics.body", json!({"entity": e}))
}

/// A pin as `build.state` reports it.
fn pin(app: &mut App, e: Entity) -> Value {
    let st = call(app, "build.state", json!({}));
    st["anchors"].as_array().unwrap().iter().find(|a| ent(&a["entity"]) == e).unwrap_or_else(|| panic!("no pin {e}: {st}")).clone()
}

fn parts(app: &mut App, kind: &str) -> Vec<Entity> {
    let st = call(app, "build.state", json!({}));
    st["parts"].as_array().unwrap().iter().filter(|p| p["kind"] == kind).map(|p| ent(&p["entity"])).collect()
}

/// Move player `p`'s cursor to `to` and run `ticks`.
fn go(app: &mut App, p: u32, to: [f32; 2], ticks: u64) {
    call(app, "hand.move", json!({"player": p, "to": to}));
    step(app, ticks);
}

/// Player `p`'s ghost hand goes to `layer`.
fn ghost_to_layer(app: &mut App, p: u32, layer: i64) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.grab", json!({"player": p, "on": false}));
    step(app, 1);
    for _ in 0..8 {
        let now = hand(app, p)["layer"].as_i64().unwrap();
        if now == layer {
            return;
        }
        call(app, "hand.hop", json!({"player": p, "delta": if layer > now { 1 } else { -1 }}));
        step(app, 1);
    }
    panic!("hand {p} did not reach layer {layer}: {}", hand(app, p));
}

/// Materialize player `p`'s hand at `at` (the cursor goes there first).
fn appear(app: &mut App, p: u32, at: [f32; 2]) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.move", json!({"player": p, "to": at}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p}));
    step(app, 2);
    assert_eq!(hand(app, p)["solid"], true, "hand {p} materializes at {at:?}: {}", hand(app, p));
}

/// The lowest height at which a hand centred on `x` is clear of `part` (found the way an agent
/// would: `physics.query_circle` on the part's layer, coming down in half-millimetre steps).
fn clear_above(app: &mut App, part: Entity, x: f32) -> f32 {
    let (c, l) = (pos(app, part), layer(app, part));
    let mut y = c[1] + 0.08;
    while y > c[1] - 0.08 {
        let q = json!({"center": [x, y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": l});
        let hits = call(app, "physics.query_circle", q);
        if hits["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            return y;
        }
        y -= 0.0005;
    }
    panic!("nothing of {part} under x = {x}");
}

/// Player `p` (a ghost on the part's layer) comes down over `part`, hovers just above it and
/// grips it.
fn pick(app: &mut App, p: u32, part: Entity) {
    call(app, "hand.grab", json!({"player": p, "on": false}));
    let x = pos(app, part)[0];
    let y = clear_above(app, part, x);
    appear(app, p, [x, y + 0.02]);
    go(app, p, [x, y], 30);
    call(app, "hand.grab", json!({"player": p}));
    step(app, 1);
    let h = hand(app, p);
    assert_eq!(h["grip"]["target"], json!(part), "hand {p} grips {part}: {h}");
}

/// Player `p`, holding `part`, brings the part's origin to `target` (within 0.3 mm): like a
/// player watching the part, it moves the cursor by what is still missing.
fn carry(app: &mut App, p: u32, part: Entity, target: [f32; 2]) {
    for _ in 0..16 {
        let (cursor, c) = (hand(app, p)["cursor"].clone(), pos(app, part));
        go(app, p, [f(&cursor[0]) + target[0] - c[0], f(&cursor[1]) + target[1] - c[1]], 30);
        if dist(pos(app, part), target) < 0.0003 {
            return;
        }
    }
    panic!("{part} did not reach {target:?}: it is at {:?}", pos(app, part));
}

/// A pin on the bare board at `at` on `layer` (an anchor or motor item used there).
fn world_pin(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    let item = spawn(app, kind, at, layer);
    let used = call(app, "build.use", json!({"item": item}));
    assert_eq!((used["made"].clone(), used["bodies"].clone(), used["consumed"].clone()), (json!(kind), json!([]), json!(true)));
    ent(&used["entity"])
}

/// A core tool of `kind` (its def has the kind's name) turned `rot`, put so that its tip is at
/// `tip` on `layer`, loaded with one `load`.
fn tool_at(app: &mut App, kind: &str, tip: [f32; 2], layer: i32, rot: f32, load: &str) -> Entity {
    let t = call(app, "tool.kit", json!({}))["tools"][kind]["tip"].clone();
    let (local, (s, c)) = ([f(&t[0]), f(&t[1])], rot.sin_cos());
    let at = [tip[0] - (c * local[0] - s * local[1]), tip[1] - (s * local[0] + c * local[1])];
    let e = ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "rot": rot}))["entity"]);
    call(app, "tool.load", json!({"tool": e, "kind": load}));
    e
}

/// The connectors that are not a rope's links (`build.state`'s fasteners).
fn fixings(app: &mut App) -> Vec<Entity> {
    let st = call(app, "build.state", json!({}));
    st["fasteners"].as_array().unwrap().iter().filter(|f| f["kind"] != "link").map(|f| ent(&f["entity"])).collect()
}

/// `tool` worked for `ticks` (`tool.use`): the fixing it made, or its note.
fn work_tool(app: &mut App, tool: Entity, ticks: u64) -> Result<Entity, String> {
    let had = fixings(app);
    call(app, "tool.use", json!({"tool": tool, "ticks": ticks}));
    step(app, ticks);
    let made: Vec<Entity> = fixings(app).into_iter().filter(|c| !had.contains(c)).collect();
    match made[..] {
        [c] => Ok(c),
        [] => Err(call(app, "tool.info", json!({"tool": tool}))["note"].as_str().unwrap().to_string()),
        _ => panic!("{made:?}"),
    }
}

/// The tip of `tool`, world [x, y] m.
fn tip(app: &mut App, tool: Entity) -> [f32; 2] {
    let t = call(app, "tool.info", json!({"tool": tool}))["tip"].clone();
    [f(&t[0]), f(&t[1])]
}

/// Player `p` (a ghost) takes `tool` by its grip, coming down on it on its layer.
fn pick_tool(app: &mut App, p: u32, tool: Entity) {
    let def = call(app, "tool.info", json!({"tool": tool}))["def"].as_str().unwrap().to_string();
    let g = call(app, "tool.kit", json!({}))["tools"][&def]["grip"]["at"].clone();
    let t = *app.world.get::<Transform2D>(tool).unwrap();
    let x = t.pos[0] + f(&g[0]) * t.rot.cos() - f(&g[1]) * t.rot.sin();
    call(app, "hand.grab", json!({"player": p, "on": false}));
    let y = clear_above(app, tool, x);
    appear(app, p, [x, y + 0.02]);
    go(app, p, [x, y], 30);
    call(app, "hand.grab", json!({"player": p}));
    step(app, 1);
    let h = hand(app, p);
    assert_eq!(h["grip"]["target"], json!(tool), "hand {p} takes {tool}: {h}");
    step(app, 10);
}

/// Player `p`, holding `tool`, brings its tip to `target` (within 0.3 mm), moving the cursor by
/// what is still missing.
fn tip_to(app: &mut App, p: u32, tool: Entity, target: [f32; 2]) {
    for _ in 0..20 {
        let (cursor, t) = (hand(app, p)["cursor"].clone(), tip(app, tool));
        go(app, p, [f(&cursor[0]) + target[0] - t[0], f(&cursor[1]) + target[1] - t[1]], 20);
        if dist(tip(app, tool), target) < 0.0003 {
            return;
        }
    }
    panic!("the tip of {tool} did not reach {target:?}: it is at {:?}", tip(app, tool));
}

/// Player `p`'s hand works the tool it holds for `ticks` ticks (`hand.work`), then stops.
fn hand_work(app: &mut App, p: u32, ticks: u64) {
    call(app, "hand.work", json!({"player": p, "on": true}));
    step(app, ticks);
    call(app, "hand.work", json!({"player": p, "on": false}));
    step(app, 1);
}

// ------------------------------------------------------------------------------------ hands

#[test]
fn every_player_gets_a_ghost_hand_that_follows_its_cursor() {
    let mut e = space();
    let app = &mut e.app;
    assert_eq!(call(app, "hand.state", json!({}))["hands"], json!([]), "no players, no hands");
    go(app, 1, [0.05, 0.1], 1);
    go(app, 7, [-0.1, 0.2], 1);
    assert_eq!((hand_pos(app, 1), hand_pos(app, 7)), ([0.05, 0.1], [-0.1, 0.2]));
    let h1 = hand(app, 1);
    assert_eq!((h1["solid"].clone(), h1["layer"].clone(), h1["grip"].clone()), (json!(false), json!(0), json!(null)));
    // A ghost has no body: it goes anywhere, at once.
    go(app, 1, [3.0, -2.0], 1);
    assert_eq!(hand_pos(app, 1), [3.0, -2.0]);
    assert!(app.call("physics.body", json!({"entity": h1["entity"]})).is_err(), "a ghost is not a body");
    // Leaving removes the hand; the other player's stays.
    call(app, "hand.leave", json!({"player": 1}));
    step(app, 1);
    let left = call(app, "hand.state", json!({}));
    assert_eq!(left["hands"].as_array().unwrap().len(), 1);
    assert_eq!(left["hands"][0]["player"], 7);
    let err = app.call("hand.state", json!({"player": 1})).unwrap_err();
    assert!(err.hint_text().is_some_and(|h| h.contains("hand.move")), "{err}");
}

#[test]
fn a_hand_refuses_to_materialize_inside_an_object_of_its_layer() {
    let mut e = space();
    let app = &mut e.app;
    let gear = spawn(app, "gear_32", [0.0, 0.1], 0);
    step(app, 1);
    // Over the gear's web, on the gear's layer: refused, and marked blocked while held.
    call(app, "hand.move", json!({"to": [0.0, 0.115]}));
    call(app, "hand.materialize", json!({}));
    step(app, 3);
    let h = hand(app, 1);
    assert_eq!((h["solid"].clone(), h["blocked"].clone()), (json!(false), json!(true)), "{h}");
    assert_eq!(pos(app, gear), [0.0, 0.1], "the gear is not pushed");
    // Still held: it appears as soon as the cursor is clear of the gear.
    go(app, 1, [0.06, 0.1], 2);
    let h = hand(app, 1);
    assert_eq!((h["solid"].clone(), h["blocked"].clone()), (json!(true), json!(false)), "{h}");
    // Released: a ghost again, which may pass over the gear; the layer in front is free.
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [0.0, 0.115], 1);
    assert_eq!(hand(app, 1)["solid"], false);
    call(app, "hand.hop", json!({"delta": 1}));
    call(app, "hand.materialize", json!({}));
    step(app, 2);
    let h = hand(app, 1);
    assert_eq!((h["solid"].clone(), h["layer"].clone()), (json!(true), json!(1)), "free on the next layer: {h}");
    assert_eq!(layer(app, ent(&h["entity"])), Some(1));
    // Nor inside something that is on every layer (a wall without a depth layer).
    let wall = json!({"core.Transform2D": {"pos": [0.3, 0.1]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.02, 0.02]}}}});
    call(app, "entity.spawn", json!({"name": "wall", "components": wall}));
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [0.3, 0.1], 1);
    call(app, "hand.materialize", json!({}));
    step(app, 2);
    assert_eq!(hand(app, 1)["blocked"], true);
}

#[test]
fn a_solid_hand_has_inertia_pushes_parts_of_its_layer_and_stops_at_walls() {
    let mut e = space();
    let app = &mut e.app;
    let same = spawn(app, "gear_12", [0.1, 0.1], 0);
    let other = spawn(app, "gear_12", [0.1, 0.1], 1);
    let wall = json!({"core.Transform2D": {"pos": [-0.3, 0.1]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.1]}}}});
    call(app, "entity.spawn", json!({"name": "wall", "components": wall}));
    appear(app, 1, [0.0, 0.1]);
    let h = hand_entity(app, 1);
    assert_eq!(body(app, h)["kind"], "dynamic");
    assert!((f(&body(app, h)["mass"]) - gravivarg::hand::HAND_MASS).abs() < 1e-6, "{}", body(app, h));
    // Inertia: it does not jump to the cursor, it is pulled there and settles.
    go(app, 1, [0.05, 0.1], 1);
    let x = pos(app, h)[0];
    assert!(x > 0.0 && x < 0.02, "one tick after the cursor moved 5 cm the hand is at x = {x}");
    step(app, 60);
    assert!(dist(pos(app, h), [0.05, 0.1]) < 0.0002, "{:?}", pos(app, h));
    assert!(f(&body(app, h)["linvel"][0]).abs() < 0.001, "at rest on the cursor");
    // A wall on every layer stops it, however far the cursor goes.
    go(app, 1, [-0.6, 0.1], 120);
    let x = pos(app, h)[0];
    assert!((x - (-0.29 + 0.006)).abs() < 0.001, "pressed against the wall face at x = -0.29: {x}");
    // It pushes what is on its layer and passes what is not.
    go(app, 1, [0.2, 0.1], 120);
    assert!(pos(app, same)[0] > 0.13, "pushed: {:?}", pos(app, same));
    assert_eq!(pos(app, other), [0.1, 0.1], "the gear on layer 1 is untouched");
}

#[test]
fn grab_carry_pull_and_throw() {
    let mut e = floor();
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.023], 0);
    let rod = spawn(app, "rod_5", [0.15, 0.006], 0);
    step(app, 40);
    let rest = pos(app, gear);
    // Out of reach: nothing to grab.
    appear(app, 1, [0.0, 0.1]);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"], json!(null));
    assert_eq!(note(app, 1), "grab: nothing within reach");
    // Within reach: gripped, and carried up with the hand.
    pick(app, 1, gear);
    go(app, 1, [0.0, 0.15], 90);
    let (g, h) = (pos(app, gear), hand_pos(app, 1));
    assert!(g[1] > rest[1] + 0.09, "lifted: {g:?}");
    // Weight: the gear hangs the hand a little below the cursor; the bare hand does not sag.
    let sag_gear = 0.15 - h[1];
    let gear_mass = f(&body(app, gear)["mass"]);
    assert!(sag_gear > 0.0004 && sag_gear < 0.003, "sag under a {gear_mass} kg gear: {sag_gear}");
    // Pull: it follows sideways, rigidly held.
    let offset = [g[0] - h[0], g[1] - h[1]];
    go(app, 1, [-0.1, 0.15], 90);
    let (g, h) = (pos(app, gear), hand_pos(app, 1));
    assert!(dist([g[0] - h[0], g[1] - h[1]], offset) < 0.0005, "the grip is rigid");
    assert!(g[0] < -0.09, "{g:?}");
    // Throw: let go while moving; the gear flies on, the hand stays with the cursor.
    go(app, 1, [0.2, 0.2], 8);
    call(app, "hand.grab", json!({"on": false}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"], json!(null));
    let v = f(&body(app, gear)["linvel"][0]);
    assert!(v > 0.5, "thrown at {v} m/s");
    let x0 = pos(app, gear)[0];
    step(app, 20);
    assert!(pos(app, gear)[0] > x0 + 0.1, "it keeps flying: {x0} -> {:?}", pos(app, gear));
    // The sag goes with the weight: a light gear sags a third as much as the gear_20 did, and the
    // steel rod (as heavy as the plastic gear_20) as much.
    step(app, 120);
    ghost_to_layer(app, 1, 0);
    let small = spawn(app, "gear_12", [-0.1, 0.015], 0);
    step(app, 60);
    for (part, home) in [(small, [-0.1, 0.15]), (rod, [0.15, 0.15])] {
        pick(app, 1, part);
        go(app, 1, home, 90);
        let sag = 0.15 - hand_pos(app, 1)[1];
        let expect = sag_gear * f(&body(app, part)["mass"]) / gear_mass;
        assert!((sag - expect).abs() < 0.15 * sag_gear, "{part}: sag {sag} where its weight says {expect} (gear_20: {sag_gear})");
        if part == small {
            call(app, "hand.grab", json!({"on": false}));
            step(app, 60);
        }
    }
    // Releasing the materialize button lets go as well.
    call(app, "hand.materialize", json!({"on": false}));
    step(app, 1);
    let h = hand(app, 1);
    assert_eq!((h["solid"].clone(), h["grip"].clone()), (json!(false), json!(null)));
    step(app, 60);
    assert!(pos(app, rod)[1] < 0.02, "the rod fell back on the floor");
}

#[test]
fn two_players_carry_one_rod() {
    let mut e = floor();
    let app = &mut e.app;
    let rod = spawn(app, "rod_11", [0.0, 0.006], 0);
    step(app, 30);
    for (p, x) in [(1u32, -0.045f32), (2, 0.045)] {
        let y = clear_above(app, rod, x);
        appear(app, p, [x, y + 0.02]);
        go(app, p, [x, y], 30);
        call(app, "hand.grab", json!({"player": p}));
    }
    step(app, 1);
    assert_eq!((hand(app, 1)["grip"]["target"].clone(), hand(app, 2)["grip"]["target"].clone()), (json!(rod), json!(rod)));
    // Both lift; then one goes higher than the other and the rod tilts between them.
    call(app, "hand.move", json!({"player": 1, "to": [-0.045, 0.1]}));
    call(app, "hand.move", json!({"player": 2, "to": [0.045, 0.1]}));
    step(app, 90);
    assert!((pos(app, rod)[1] - 0.09).abs() < 0.01, "{:?} / {} / {}", pos(app, rod), hand(app, 1), hand(app, 2));
    let level = app.world.get::<Transform2D>(rod).unwrap().rot;
    assert!(level.abs() < 0.02, "level: {level}");
    call(app, "hand.move", json!({"player": 2, "to": [0.04, 0.125]}));
    step(app, 90);
    let tilt = app.world.get::<Transform2D>(rod).unwrap().rot;
    assert!(tilt > 0.15, "tilted toward player 2's raised hand: {tilt}");
    // Hands are bodies to each other: player 1 cannot materialize inside player 2's hand.
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    let at = hand_pos(app, 2);
    go(app, 1, at, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    assert_eq!(hand(app, 1)["blocked"], true);
}

// ------------------------------------------------------------------------------------ layers

#[test]
fn parts_touch_only_within_their_layer() {
    let mut e = floor();
    let app = &mut e.app;
    let low = spawn(app, "gear_32", [0.0, 0.035], 0);
    step(app, 30);
    let rest = pos(app, low)[1];
    // Dropped over it on the next layer: falls straight through to the floor (on every layer).
    let through = spawn(app, "gear_12", [0.0, 0.2], 1);
    step(app, 60);
    assert!(pos(app, through)[1] < 0.016, "on the floor: {:?}", pos(app, through));
    assert!(dist(pos(app, through), pos(app, low)) < 0.03, "the two overlap in the plane, on different layers");
    assert_eq!(stuck(app).0, 0, "which is not being stuck in each other");
    // Dropped over it on its own layer: lands on it.
    let onto = spawn(app, "gear_12", [0.003, 0.2], 0);
    step(app, 240);
    assert!(dist(pos(app, onto), pos(app, low)) > 0.04, "kept out of the big gear: {:?} / {:?}", pos(app, onto), pos(app, low));
    // The hit may roll the big (plastic, 26 g) gear along the floor, but not into it.
    assert!((pos(app, low)[1] - rest).abs() < 0.001, "the big gear stays on the floor: {:?}, rested at {rest}", pos(app, low));
    assert_eq!(stuck(app).0, 0);
    // No room on the layer: build.spawn says what is in the way.
    let at = pos(app, low);
    let err = app.call("build.spawn", json!({"kind": "gear_12", "pos": at, "layer": 0})).unwrap_err();
    assert!(err.data["blocked_by"].as_array().unwrap().contains(&json!(low)), "{err}");
    assert!(app.call("build.spawn", json!({"kind": "gear_12", "pos": at, "layer": 2})).is_ok(), "the layer in front is free");
    let err = app.call("build.spawn", json!({"kind": "geer_12", "pos": at})).unwrap_err();
    assert!(err.data["similar"].as_array().unwrap().iter().any(|s| s == "gear_12"), "{err}");
    let err = app.call("build.spawn", json!({"kind": "gear_12", "pos": at, "layer": 9})).unwrap_err();
    assert!(err.message.contains("layer 9"), "{err}");
}

#[test]
fn hop_carries_the_held_part_and_snap_sends_it_alone() {
    let mut e = floor();
    let app = &mut e.app;
    let rod = spawn(app, "rod_5", [0.0, 0.006], 0);
    step(app, 30);
    pick(app, 1, rod);
    go(app, 1, [0.0, 0.1], 60);
    let h = hand_entity(app, 1);
    // Hop: the hand and what it holds change layer together.
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((layer(app, h), layer(app, rod), hand(app, 1)["layer"].clone()), (Some(1), Some(1), json!(1)));
    assert_eq!(hand(app, 1)["grip"]["target"], json!(rod), "still held");
    // Something in the way on the next layer: the hop is refused and nothing moves.
    let at = pos(app, rod);
    let block = spawn(app, "gear_12", at, 2);
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((layer(app, h), layer(app, rod)), (Some(1), Some(1)));
    assert_eq!(note(app, 1), format!("hop: blocked by {block}"));
    // Snap: the part goes to the adjacent layer alone, and the hand lets go.
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!((layer(app, h), layer(app, rod)), (Some(1), Some(0)));
    assert_eq!(hand(app, 1)["grip"], json!(null));
    assert!(note(app, 1).starts_with("snap: moved 1"), "{}", note(app, 1));
    step(app, 90);
    assert!(pos(app, rod)[1] < 0.02, "released on layer 0, it fell to the floor");
    // Nothing held: nothing to snap. No layer below 0 or above 7.
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!(note(app, 1), "snap: the hand holds nothing");
    ghost_to_layer(app, 1, 0);
    call(app, "hand.hop", json!({"delta": -1}));
    step(app, 1);
    assert_eq!(hand(app, 1)["layer"], 0);
    assert!(note(app, 1).contains("no layer -1"), "{}", note(app, 1));
    assert!(app.call("hand.hop", json!({"delta": 2})).is_err(), "one layer at a time");
}

#[test]
fn snapping_onto_an_anchor_locks_and_snapping_off_releases() {
    let mut e = floor();
    let app = &mut e.app;
    let at = [0.1, 0.1];
    let peg = world_pin(app, "anchor", at, 0);
    assert_eq!(
        (pin(app, peg)["layer"].clone(), pin(app, peg)["host"].clone(), pin(app, peg)["lock"].clone()),
        (json!(0), json!(null), json!(null))
    );
    let gear = spawn(app, "gear_20", [0.0, 0.023], 1);
    step(app, 30);
    ghost_to_layer(app, 1, 1);
    pick(app, 1, gear);
    // Not over the pin: snapping down just puts it on layer 0.
    carry(app, 1, gear, [0.1, 0.11]);
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!((layer(app, gear), pin(app, peg)["lock"].clone()), (Some(0), json!(null)), "10 mm off the pin: no lock");
    // Bring it back up and over the pin: now the bore locks onto it.
    assert_eq!(call(app, "build.snap", json!({"entity": gear, "delta": 1}))["moved"], json!([gear]));
    call(app, "hand.materialize", json!({"on": false}));
    step(app, 240);
    pick(app, 1, gear);
    carry(app, 1, gear, at);
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    let lock = pin(app, peg)["lock"].clone();
    assert_eq!((lock["part"].clone(), lock["socket"].clone()), (json!(gear), json!([0.0, 0.0])), "{}", note(app, 1));
    assert!(note(app, 1).contains("locked 1"), "{}", note(app, 1));
    // It hangs on the pin against gravity and turns freely about it.
    call(app, "physics.apply_impulse", json!({"entity": gear, "impulse": [0.0, 0.0], "angular_impulse": 0.0002}));
    step(app, 120);
    assert!(dist(pos(app, gear), at) < 0.0005, "on the pin: {:?}", pos(app, gear));
    assert!(f(&body(app, gear)["angvel"]) > 1.0, "spinning: {}", body(app, gear)["angvel"]);
    // The pin is taken: a second gear snapped over it does not lock.
    let second = spawn(app, "gear_12", at, 1);
    let before = (pos(app, second), app.world.get::<Transform2D>(second).unwrap().rot);
    let err = app.call("build.snap", json!({"entity": second, "delta": -1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([gear]), "the first gear is in the way: {err}");
    assert_eq!((pos(app, second), app.world.get::<Transform2D>(second).unwrap().rot), before, "a refused snap leaves it where it was");
    call(app, "build.delete", json!({"entity": second}));
    // Snapping the gear back up takes it off the pin.
    ghost_to_layer(app, 1, 0);
    appear(app, 1, [0.1, 0.14]);
    go(app, 1, [0.1, 0.1 + 0.0225 + 0.0075], 30);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(gear));
    call(app, "hand.snap", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((layer(app, gear), pin(app, peg)["lock"].clone()), (Some(1), json!(null)));
    assert!(note(app, 1).contains("released 1"), "{}", note(app, 1));
    step(app, 90);
    assert!(pos(app, gear)[1] < 0.03, "free again, it fell: {:?}", pos(app, gear));
}

/// Found driving the engine over MCP: next to a gear that is already on its pin, a second gear
/// snapped down a millimetre or two off its own pin, teeth on teeth, was refused nine times out
/// of ten. A part snapped onto a pin is seated: put exactly on the pin and turned (at most 15
/// degrees) until it fits.
#[test]
fn a_snapped_gear_is_seated_on_its_pin_and_turned_until_its_teeth_fit() {
    for (start_rot, off) in [(0.0f32, [0.0015f32, -0.001f32]), (0.09, [-0.002, 0.0]), (0.17, [0.0, 0.002]), (0.3, [0.001, 0.001])] {
        let mut e = space();
        let app = &mut e.app;
        // Module 2 mm: a z12 and a z20 mesh 32 mm apart.
        let (a, b) = ([0.0, 0.1], [0.032, 0.1]);
        let (pin_a, pin_b) = (world_pin(app, "anchor", a, 0), world_pin(app, "anchor", b, 0));
        let pinion = spawn(app, "gear_12", a, 1);
        assert_eq!(call(app, "build.snap", json!({"entity": pinion, "delta": -1}))["locked"], json!([pin_a]));
        let gear =
            ent(&call(app, "build.spawn", json!({"kind": "gear_20", "pos": [b[0] + off[0], b[1] + off[1]], "rot": start_rot, "layer": 1}))
                ["entity"]);
        let moved = call(app, "build.snap", json!({"entity": gear, "delta": -1}));
        assert_eq!(moved["locked"], json!([pin_b]), "rot {start_rot}, off {off:?}: {moved}");
        let rot = app.world.get::<Transform2D>(gear).unwrap().rot;
        assert!(dist(pos(app, gear), b) < 1e-5, "its bore is on the pin: {:?}", pos(app, gear));
        assert!((rot - start_rot).abs() <= gravivarg::build::SEAT_TURN + 1e-4, "turned {} rad from {start_rot}", rot - start_rot);
        // It fits: nothing is pushed apart or set spinning once the simulation runs.
        step(app, 60);
        assert!(dist(pos(app, gear), b) < 0.0003 && dist(pos(app, pinion), a) < 0.0003, "{:?} {:?}", pos(app, gear), pos(app, pinion));
        let (wg, wp) = (f(&body(app, gear)["angvel"]), f(&body(app, pinion)["angvel"]));
        assert!(wg.abs() < 0.3 && wp.abs() < 0.3, "rot {start_rot}: at rest, not sprung apart: gear {wg}, pinion {wp}");
        // Flick the pinion: the gear turns the other way, 12/20 as fast.
        call(app, "physics.apply_impulse", json!({"entity": pinion, "impulse": [0.0, 0.0], "angular_impulse": 0.00002}));
        step(app, 20);
        let (wg, wp) = (f(&body(app, gear)["angvel"]), f(&body(app, pinion)["angvel"]));
        assert!(wp.abs() > 0.2 && (wg + wp * 0.6).abs() < 0.15 * wp.abs(), "rot {start_rot}: meshed: pinion {wp}, gear {wg}");
    }
    // Carried down by a hand (hop) it locks too, still in the hand: the pin pulls it in.
    let mut e = space();
    let app = &mut e.app;
    let peg = world_pin(app, "anchor", [0.0, 0.1], 0);
    let gear = spawn(app, "gear_20", [0.002, 0.1], 1);
    ghost_to_layer(app, 1, 1);
    pick(app, 1, gear);
    call(app, "hand.hop", json!({"delta": -1}));
    step(app, 1);
    assert_eq!(pin(app, peg)["lock"]["part"], json!(gear), "{}", note(app, 1));
    assert_eq!(hand(app, 1)["grip"]["target"], json!(gear));
    step(app, 30);
    assert!(dist(pos(app, gear), [0.0, 0.1]) < 0.0005, "{:?}", pos(app, gear));
}

#[test]
fn a_hand_grabs_a_part_of_the_adjacent_layer_by_its_anchor() {
    let mut e = space();
    let app = &mut e.app;
    let gear = spawn(app, "gear_32", [0.0, 0.1], 0);
    // An anchor used one layer in front of the gear leaves a pin on the gear.
    let item = spawn(app, "anchor", [0.02, 0.1], 1);
    let used = call(app, "build.use", json!({"item": item}));
    let peg = ent(&used["entity"]);
    assert_eq!((used["made"].clone(), used["bodies"].clone()), (json!("anchor"), json!([gear])));
    assert_eq!((pin(app, peg)["host"].clone(), pin(app, peg)["layer"].clone()), (json!(gear), json!(1)));
    assert!(!app.world.is_alive(item), "the anchor item is used up");
    step(app, 1);
    // Two layers away: out of reach.
    ghost_to_layer(app, 1, 2);
    appear(app, 1, [0.027, 0.104]);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    assert_eq!((hand(app, 1)["grip"].clone(), note(app, 1)), (json!(null), "grab: nothing within reach".to_string()));
    // On the pin's layer: the hand jumps onto the nearest pin and holds the gear by it.
    call(app, "hand.grab", json!({"on": false}));
    call(app, "hand.hop", json!({"delta": -1}));
    step(app, 1);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    let h = hand(app, 1);
    assert_eq!((h["grip"]["target"].clone(), h["grip"]["pin"].clone(), h["layer"].clone()), (json!(gear), json!(peg), json!(1)), "{h}");
    let pin_at = |app: &mut App| [f(&pin(app, peg)["pos"][0]), f(&pin(app, peg)["pos"][1])];
    let pp = pin_at(app);
    assert!(dist(hand_pos(app, 1), pp) < 0.0005, "the hand jumped onto the pin at {pp:?}: {:?}", hand_pos(app, 1));
    assert!(dist(pp, [0.02, 0.1]) < 0.004, "about where the pin was, 8 mm from where the hand had been: {pp:?}");
    assert_eq!(layer(app, gear), Some(0), "the gear stays on its own layer");
    // Dragged by the pin: the pin stays under the hand, the gear swings about it.
    go(app, 1, [0.1, 0.16], 120);
    let pp = pin_at(app);
    assert!(dist(pp, hand_pos(app, 1)) < 0.001, "pin {pp:?} vs hand {:?}", hand_pos(app, 1));
    assert!(dist(hand_pos(app, 1), [0.1, 0.16]) < 0.002);
    assert!(dist(pos(app, gear), [0.0, 0.1]) > 0.08, "the gear came along: {:?}", pos(app, gear));
    // Hopping takes the gear along, one layer each.
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((hand(app, 1)["layer"].clone(), layer(app, gear), pin(app, peg)["layer"].clone()), (json!(2), Some(1), json!(2)));
    // A hand on the gear's own layer grips the gear itself, not the pin.
    call(app, "hand.grab", json!({"on": false}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"], json!(null));
}

// ------------------------------------------------------------------------------------ tools

/// Two rods on adjacent layers share a place but not a layer; the screwdriver (a screw loaded)
/// in a hand on the layer in front of both drives a screw where they overlap (F held, 30
/// ticks): one rigid piece across two layers, the one behind first in the screw. (Until stage
/// 7 a screw item did this when used; what it pinned holds through the screwdriver.)
#[test]
fn a_screw_joins_two_parts_on_adjacent_layers() {
    let mut e = floor();
    let app = &mut e.app;
    let a = spawn(app, "rod_7", [0.0, 0.006], 0);
    let b = spawn(app, "rod_7", [0.0, 0.006], 1);
    let lone = spawn(app, "rod_7", [-0.15, 0.006], 1);
    step(app, 30);
    // Before: the rods share the place but not the layer; pushing one leaves the other alone.
    appear(app, 1, [-0.06, 0.0075]);
    go(app, 1, [-0.035, 0.0075], 60);
    let (pa, pb) = (pos(app, a), pos(app, b));
    assert!(pa[0] > 0.004, "pushed along the floor: {pa:?}");
    assert!(pb[0].abs() < 1e-4, "not on the hand's layer: {pb:?}");
    // The hand takes the screwdriver on the layer in front of both.
    let sd = spawn(app, "screwdriver", [0.15, 0.0055], 2);
    step(app, 30);
    call(app, "tool.load", json!({"tool": sd, "kind": "screw"}));
    ghost_to_layer(app, 1, 2);
    pick_tool(app, 1, sd);
    // Over a single rod there is nothing to join: it says so and keeps its screw.
    let over = |app: &mut App, e: Entity, x: f32| [x, pos(app, e)[1] + 0.0065];
    let at = over(app, lone, -0.15);
    tip_to(app, 1, sd, at);
    hand_work(app, 1, 35);
    let i = call(app, "tool.info", json!({"tool": sd}));
    assert_eq!(
        (i["note"].clone(), i["loaded"].clone()),
        (json!("only one part under the tip: a join holds two stacked"), json!({"screw": 1})),
        "{i}"
    );
    // Where the two overlap: a screw.
    let at = over(app, a, 0.01);
    tip_to(app, 1, sd, at);
    hand_work(app, 1, 30);
    let st = call(app, "build.state", json!({}));
    let fast = st["fasteners"].as_array().unwrap();
    assert_eq!(fast.len(), 1, "{st}");
    // The one behind first, as `joint.make` and `build.fix` make a screw (the item made them
    // the other way round before the stage 4 review).
    assert_eq!((fast[0]["kind"].clone(), fast[0]["a"].clone(), fast[0]["b"].clone()), (json!("screw"), json!(a), json!(b)));
    assert_eq!(call(app, "tool.info", json!({"tool": sd}))["loaded"], json!({}), "the screw went in");
    // The screwdriver is put down out of the way.
    go(app, 1, [0.2, 0.05], 60);
    call(app, "hand.grab", json!({"on": false}));
    step(app, 60);
    // After: one rigid piece across two layers.
    let rel = |app: &App| [pos(app, b)[0] - pos(app, a)[0], pos(app, b)[1] - pos(app, a)[1]];
    let before = rel(app);
    ghost_to_layer(app, 1, 0);
    pick(app, 1, a);
    go(app, 1, [0.05, 0.12], 120);
    assert!(pos(app, b)[1] > 0.08, "the rod on layer 1 is lifted by the hand on layer 0: {:?}", pos(app, b));
    assert!(dist(rel(app), before) < 0.0005, "rigid: {before:?} -> {:?}", rel(app));
    // The pair changes layer together (hop), and cannot leave the layer range.
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((layer(app, a), layer(app, b), hand(app, 1)["layer"].clone()), (Some(1), Some(2), json!(1)));
    call(app, "hand.hop", json!({"delta": -1}));
    step(app, 1);
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!((layer(app, a), layer(app, b)), (Some(0), Some(1)), "{}", note(app, 1));
    assert!(note(app, 1).contains("no layer -1"), "{}", note(app, 1));
    // Deleting the screw separates them again.
    call(app, "hand.materialize", json!({"on": false}));
    step(app, 60);
    let screw = ent(&call(app, "build.state", json!({}))["fasteners"][0]["entity"]);
    call(app, "build.delete", json!({"entity": screw}));
    assert_eq!(call(app, "build.snap", json!({"entity": b, "delta": 1}))["moved"], json!([b]), "alone again");
}

/// The torch (a weld rod loaded) in a hand, pointing down at the seam of two rods on its own
/// layer, F held for 40 ticks: the rods become one piece; the torch stays in the hand, the rod
/// is burnt. On another layer it finds nothing to weld; at the same seam again it says they are
/// welded and keeps its rod. (Until stage 7 a welder item did this when used.)
#[test]
fn the_torch_joins_two_parts_on_its_own_layer() {
    let mut e = floor();
    let app = &mut e.app;
    let a = spawn(app, "rod_5", [-0.0255, 0.006], 0);
    let b = spawn(app, "rod_5", [0.0255, 0.006], 0);
    let torch = spawn(app, "torch", [0.15, 0.005], 0);
    step(app, 30);
    let seam = [0.0, pos(app, a)[1] + 0.006];
    // On another layer the torch finds nothing to weld, and says where the rods are (stage 7's
    // review: it said "nothing at the tip" of a seam one layer back).
    let far = tool_at(app, "torch", seam, 1, -std::f32::consts::FRAC_PI_2, "weld_rod");
    call(app, "entity.patch", json!({"entity": far, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    assert_eq!(
        work_tool(app, far, 41),
        Err("nothing at the tip on layer 1: there are parts under it on layer 0 (hop back: Q)".to_string())
    );
    call(app, "build.delete", json!({"entity": far}));
    // The hand takes the torch (its jaw holds one rod), turns it to point down and holds F at
    // the seam.
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod"}));
    pick_tool(app, 1, torch);
    go(app, 1, [0.1, 0.12], 40);
    call(app, "hand.turn", json!({"steps": -6}));
    step(app, 30);
    tip_to(app, 1, torch, seam);
    hand_work(app, 1, 40);
    let st = call(app, "build.state", json!({}));
    let fast = st["fasteners"].as_array().unwrap();
    assert_eq!((fast.len(), fast[0]["kind"].clone()), (1, json!("weld")), "{st}");
    let mut joined = [ent(&fast[0]["a"]), ent(&fast[0]["b"])];
    joined.sort();
    assert_eq!(joined, [a, b], "the rods, not the floor");
    assert_eq!(hand(app, 1)["grip"]["target"], json!(torch), "the torch is still in the hand");
    let rods =
        |app: &mut App| call(app, "tool.info", json!({"tool": torch}))["loaded"].get("weld_rod").and_then(Value::as_u64).unwrap_or(0);
    assert_eq!(rods(app), 0, "the rod burnt");
    // Another rod, and again at the same seam: nothing new, the rod kept.
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod"}));
    hand_work(app, 1, 40);
    let i = call(app, "tool.info", json!({"tool": torch}));
    assert!(i["note"].as_str().unwrap().contains("are already fixed together here"), "{i}");
    assert_eq!((fixings(app).len(), i["loaded"].clone()), (1, json!({"weld_rod": 1})));
    // The torch is put down out of the way; lift one rod: the other comes along, rigidly.
    go(app, 1, [0.15, 0.1], 60);
    call(app, "hand.grab", json!({"on": false}));
    step(app, 90);
    let gap = dist(pos(app, a), pos(app, b));
    pick(app, 1, a);
    go(app, 1, [-0.05, 0.12], 120);
    assert!(pos(app, b)[1] > 0.06, "lifted with it: {:?}", pos(app, b));
    assert!((dist(pos(app, a), pos(app, b)) - gap).abs() < 0.0005, "rigid");
    // Welded parts change layer as one.
    call(app, "hand.snap", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((layer(app, a), layer(app, b)), (Some(1), Some(1)));
}

/// Every refusal says what to do about it and names what it found: an item's (`build.use`)
/// in its message, hint and data; a tool's in its note, its consumable kept. (The connector
/// limit and a doubled screw used to come with the general hint on where to hold each tool:
/// `pins_screws_and_welds_are_limited` checks those two.)
#[test]
fn a_refused_tool_says_what_to_do() {
    let mut e = floor();
    let app = &mut e.app;
    // A second pin on the spot of one.
    let peg = world_pin(app, "anchor", [0.1, 0.2], 3);
    let item = spawn(app, "anchor", [0.103, 0.2], 3);
    let err = app.call("build.use", json!({"item": item})).unwrap_err();
    assert!(app.world.is_alive(item), "a refused item stays: {err}");
    assert!(err.message.contains("already a pin here") && err.data["pin"] == json!(peg), "{err}");
    assert!(err.data["hint"].as_str().is_some_and(|h| h.contains("7 mm or more from the pin")), "{err}");
    // A screwdriver with nothing under it, and over one part only.
    let sd = tool_at(app, "screwdriver", [0.2, 0.2], 3, 0.0, "screw");
    call(app, "entity.patch", json!({"entity": sd, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    assert_eq!(work_tool(app, sd, 31), Err("nothing at the tip".to_string()));
    let rod = spawn(app, "rod_7", [0.2, 0.2], 2);
    call(app, "entity.patch", json!({"entity": rod, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    assert_eq!(work_tool(app, sd, 31), Err("only one part under the tip: a join holds two stacked".to_string()));
    assert_eq!(call(app, "tool.info", json!({"tool": sd}))["loaded"], json!({"screw": 1}));
    // Two rods welded twice: the torch says so, in words (stage 7's review: it named the two by
    // their entity handles), and keeps its rod.
    spawn(app, "rod_5", [-0.0255, 0.006], 0);
    spawn(app, "rod_5", [0.0255, 0.006], 0);
    step(app, 30);
    let torch = tool_at(app, "torch", [0.0, 0.0121], 0, -std::f32::consts::FRAC_PI_2, "weld_rod");
    call(app, "entity.patch", json!({"entity": torch, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let weld = work_tool(app, torch, 41).unwrap();
    assert_eq!(call(app, "joint.info", json!({"joint": weld}))["kind"], json!("weld"));
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod"}));
    let again = work_tool(app, torch, 41).unwrap_err();
    assert_eq!(again, "the two parts are already fixed together here");
    assert_eq!(call(app, "tool.info", json!({"tool": torch}))["loaded"], json!({"weld_rod": 1}));
    // An empty torch says what it needs.
    call(app, "entity.patch", json!({"entity": torch, "component": "tool.Tool", "pointer": "/loaded", "value": {}}));
    assert_eq!(work_tool(app, torch, 41), Err("no weld rod loaded".to_string()));
}

/// What `build.spawn` keeps clear for a new part covers its whole collider. The welder item (a
/// square whose corners reach 5.7 mm) had a room of a circle of 4 mm: an unforced spawn put it
/// 1.5 mm into a motor item beside it. The welder went in stage 7; a bolt (10 × 4 mm) whose
/// corner would be 1.5 mm into the motor is refused the same way.
#[test]
fn the_room_a_spawn_keeps_clear_covers_the_collider() {
    let mut e = space();
    let app = &mut e.app;
    spawn(app, "motor", [0.0, 0.1], 4);
    let err = app.call("build.spawn", json!({"kind": "bolt", "pos": [0.009176, 0.10367], "layer": 4})).unwrap_err();
    assert!(err.message.contains("no room"), "{err}");
    assert_eq!(stuck(app).0, 0);
    // Every kind, straight and turned: each point of its collider is in the room checked.
    let at = [0.3f32, 0.2f32];
    let catalog = gravivarg::build::catalog(app, "test").unwrap();
    assert_eq!(catalog.kinds().len(), 26);
    // The part kinds (the devices of stage 6 C are machine kinds: their room is each body's,
    // held by tests/machine_whole.rs and tests/devices.rs).
    assert_eq!(catalog.kinds().iter().filter(|k| k.machine.is_some()).count(), 5);
    for k in catalog.kinds().iter().filter(|k| k.name != "rope" && k.machine.is_none()) {
        for rot in [0.0f32, 0.7] {
            let before = app.snapshot().unwrap();
            let part = ent(&call(app, "build.spawn", json!({"kind": k.name, "pos": at, "rot": rot, "layer": 6}))["entity"]);
            let (r, grid) = (k.radius + 0.002, 0.0015f32);
            let n = (2.0 * r / grid).ceil() as i32;
            let mut inside = 0;
            for i in 0..=n {
                for j in 0..=n {
                    let q = [at[0] - r + i as f32 * grid, at[1] - r + j as f32 * grid];
                    let hits = call(app, "physics.query_point", json!({"point": q, "depth_layer": 6}));
                    if !hits["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
                        continue;
                    }
                    inside += 1;
                    let covered = match k.room_box() {
                        Some((c, h)) => {
                            let l = gravivarg::build::rotate([q[0] - at[0], q[1] - at[1]], -rot);
                            (l[0] - c[0]).abs() <= h[0] + 1e-4 && (l[1] - c[1]).abs() <= h[1] + 1e-4
                        }
                        None => gravivarg::build::footprint(k, at, rot).iter().any(|(c, rr)| dist(q, *c) <= rr + 1e-4),
                    };
                    assert!(covered, "{} turned {rot}: {q:?} is in its collider but not in the room a spawn checks", k.name);
                }
            }
            assert!(inside > 0, "{}: the grid found its collider", k.name);
            app.restore(&before).unwrap();
        }
    }
}

#[test]
fn a_rope_hangs_from_a_pin_and_holds_a_load() {
    let mut e = floor();
    let app = &mut e.app;
    let top = [0.0, 0.2];
    let peg = world_pin(app, "anchor", top, 0);
    // A rope on layer 1 with its first end over the pin; snapped down, the whole rope moves and
    // that end locks on.
    let r = call(app, "build.spawn", json!({"kind": "rope", "pos": [0.048, 0.2], "layer": 1}));
    let segs: Vec<Entity> = r["entities"].as_array().unwrap().iter().map(ent).collect();
    assert_eq!(segs.len(), 12);
    let moved = call(app, "build.snap", json!({"entity": segs[6], "delta": -1}));
    assert_eq!((moved["moved"].as_array().unwrap().len(), moved["locked"].clone()), (12, json!([peg])), "{moved}");
    assert!(segs.iter().all(|s| layer(app, *s) == Some(0)));
    assert_eq!(pin(app, peg)["lock"]["part"], json!(segs[0]));
    step(app, 600);
    let end = pos(app, segs[11]);
    assert!(end[0].abs() < 0.01 && (end[1] - (0.2 - 0.092)).abs() < 0.006, "it hangs straight down from the pin: {end:?}");
    // A gear screwed... no: welded to the free end by a hand-held welder would need two hands;
    // the hand itself is the load: it pulls the end sideways and the rope stays its length.
    appear(app, 1, [end[0] + 0.02, end[1]]);
    go(app, 1, [end[0] + 0.0085, end[1]], 30);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(segs[11]), "{}", hand(app, 1));
    // Pulled two centimetres past its reach the rope is taut and holds the hand back.
    go(app, 1, [0.125, 0.2], 180);
    let len = dist(pos(app, segs[11]), top);
    assert!(len > 0.09 && len < 0.108, "taut: {len}");
    assert!(hand_pos(app, 1)[0] < 0.12, "the hand cannot go where the rope does not reach: {:?}", hand_pos(app, 1));
    // A hard pull (the hand's full 5 N on a chain of 8 g links) stretches it like a rubber
    // band (a chain of joints is only as stiff as the solver makes it), but the links hold, and
    // it is its own length again once the pull is gone.
    go(app, 1, [0.3, 0.2], 120);
    assert!(hand_pos(app, 1)[0] < 0.25, "{:?}", hand_pos(app, 1));
    go(app, 1, [0.09, 0.2], 180);
    let len = dist(pos(app, segs[11]), top);
    assert!(len > 0.07 && len < 0.1, "back to its length: {len}");
    assert_eq!(pin(app, peg)["lock"]["part"], json!(segs[0]), "still on its pin");
    // Deleting the held segment removes the whole rope and frees the pin.
    call(app, "hand.delete", json!({}));
    step(app, 1);
    assert!(segs.iter().all(|s| !app.world.is_alive(*s)));
    assert_eq!(pin(app, peg)["lock"], json!(null));
    assert_eq!(call(app, "build.state", json!({}))["parts"], json!([]));
    assert_eq!(app.world.find_by_name("rope_link").len(), 0, "the links went with it");
}

#[test]
fn a_wheel_rolls_and_a_motor_turns_it() {
    let mut e = floor();
    let app = &mut e.app;
    let wheel = spawn(app, "wheel", [0.0, 0.0201], 0);
    step(app, 30);
    call(app, "physics.apply_impulse", json!({"entity": wheel, "impulse": [0.006, 0.0]}));
    step(app, 60);
    let b = body(app, wheel);
    let (v, w) = (f(&b["linvel"][0]), f(&b["angvel"]));
    assert!(v > 0.05, "moving: {v}");
    assert!((w + v / 0.02).abs() < 0.2 * (v / 0.02), "rolling without slipping: v = {v}, w = {w}");
    // On a motor pin it is driven; build.motor sets and reads the drive.
    let at = [0.2, 0.15];
    let motor = world_pin(app, "motor", at, 0);
    let second = spawn(app, "wheel", at, 1);
    let moved = call(app, "build.snap", json!({"entity": second, "delta": -1}));
    assert_eq!(moved["locked"], json!([motor]));
    step(app, 60);
    assert!((f(&body(app, second)["angvel"]) - 3.0).abs() < 0.05, "{}", body(app, second)["angvel"]);
    let m = call(app, "build.motor", json!({"anchor": motor, "speed": -5.0}));
    assert_eq!(m["motor"]["speed"], json!(-5.0));
    step(app, 60);
    assert!((f(&body(app, second)["angvel"]) + 5.0).abs() < 0.05);
    // A hand pointing at the pin switches it: on → reversed → off → on.
    go(app, 1, [0.205, 0.15], 1);
    for (speed, on) in [(5.0, false), (5.0, true), (-5.0, true)] {
        call(app, "hand.use", json!({}));
        step(app, 1);
        let m = pin(app, motor)["motor"].clone();
        assert_eq!((f(&m["speed"]), m["on"].clone()), (speed, json!(on)), "{}", note(app, 1));
    }
    let err = app.call("build.motor", json!({"anchor": wheel})).unwrap_err();
    assert!(err.message.contains("not a motor pin"), "{err}");
    let err = app.call("build.motor", json!({"anchor": motor, "speed": 1e9})).unwrap_err();
    assert!(err.message.contains("speed"), "{err}");
}

#[test]
fn delete_takes_connectors_along() {
    let mut e = floor();
    let app = &mut e.app;
    let plate = spawn(app, "gear_32", [0.0, 0.035], 0);
    step(app, 30);
    let at = pos(app, plate);
    // A pin on the plate, a gear locked on the pin.
    let item = spawn(app, "anchor", at, 1);
    let peg = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    let gear = spawn(app, "gear_12", at, 2);
    assert_eq!(call(app, "build.snap", json!({"entity": gear, "delta": -1}))["locked"], json!([peg]));
    step(app, 30);
    assert!(dist(pos(app, gear), pos(app, plate)) < 0.0005);
    // A ghost hand over the pin on its layer deletes it: the gear is free.
    ghost_to_layer(app, 1, 1);
    go(app, 1, [at[0] + 0.003, at[1]], 1);
    call(app, "hand.delete", json!({}));
    step(app, 1);
    assert_eq!(note(app, 1), format!("delete: connector {peg}"));
    assert!(!app.world.is_alive(peg));
    assert_eq!(app.world.find_by_name("lock").len(), 0, "the lock joint went with the pin");
    step(app, 60);
    assert!(dist(pos(app, gear), pos(app, plate)) > 0.004, "the gear dropped off: {:?}", pos(app, gear));
    // A new pin and lock; deleting the host removes both and frees the gear again.
    let at = pos(app, plate);
    let item = spawn(app, "anchor", [at[0] + 0.02, at[1]], 1);
    let peg = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    call(app, "build.delete", json!({"entity": plate}));
    assert!(!app.world.is_alive(peg) && !app.world.is_alive(plate));
    // Nothing under the hand: the note says what delete wants.
    go(app, 1, [0.3, 0.2], 1);
    call(app, "hand.delete", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with("delete: hold a part"), "{}", note(app, 1));
    let own = hand_entity(app, 1);
    let err = app.call("build.delete", json!({"entity": own})).unwrap_err();
    assert!(err.message.contains("not a part"), "{err}");
}

// ------------------------------------------------------------------------------------ a machine

/// Player 1 spawns a tool item, picks it up and uses it at `at`. Only hand actions.
fn place_tool(app: &mut App, kind: &str, at: [f32; 2]) {
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [-0.2, 0.03], 1);
    call(app, "hand.spawn", json!({"kind": kind}));
    step(app, 40);
    let item = *parts(app, kind).last().unwrap_or_else(|| panic!("no {kind} spawned: {}", note(app, 1)));
    pick(app, 1, item);
    carry(app, 1, item, at);
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with(&format!("use: {kind}")), "{}", note(app, 1));
}

/// Player 1 spawns a gear on its layer, carries it over `at` and snaps it down onto the pin
/// there, trying again until the teeth of the turning neighbour let it in. Only hand actions.
fn mount_gear(app: &mut App, kind: &str, at: [f32; 2]) -> Entity {
    call(app, "hand.materialize", json!({"on": false}));
    go(app, 1, [-0.2, 0.05], 1);
    call(app, "hand.spawn", json!({"kind": kind}));
    step(app, 60);
    let gear = *parts(app, kind).last().unwrap_or_else(|| panic!("no {kind} spawned: {}", note(app, 1)));
    pick(app, 1, gear);
    carry(app, 1, gear, at);
    for _ in 0..240 {
        call(app, "hand.snap", json!({"delta": -1}));
        step(app, 1);
        if layer(app, gear) == Some(0) {
            assert!(
                note(app, 1).contains("locked 1"),
                "{} / gear at {:?} / {}",
                note(app, 1),
                pos(app, gear),
                call(app, "build.state", json!({}))
            );
            return gear;
        }
        assert!(note(app, 1).starts_with("snap: blocked by"), "{}", note(app, 1));
    }
    panic!("{kind} never fitted at {at:?}: {}", note(app, 1));
}

/// The session of the machine test: a motor, an anchor, and two gears that mesh. Returns the
/// pinion and the driven gear.
fn build_gear_train(app: &mut App) -> (Entity, Entity) {
    // Centre distance of a z12 and a z20, module 2 mm: 2 * (12 + 20) / 2 = 32 mm.
    let (drive, driven) = ([-0.02, 0.12], [0.012, 0.12]);
    place_tool(app, "motor", drive);
    place_tool(app, "anchor", driven);
    ghost_to_layer(app, 1, 1);
    let pinion = mount_gear(app, "gear_12", drive);
    let gear = mount_gear(app, "gear_20", driven);
    call(app, "hand.materialize", json!({"on": false}));
    step(app, 240);
    (pinion, gear)
}

#[test]
fn a_motor_driving_a_gear_train_built_only_with_the_hand() {
    let mut e = floor();
    let app = &mut e.app;
    let (pinion, gear) = build_gear_train(app);
    let st = call(app, "build.state", json!({}));
    assert_eq!(st["anchors"].as_array().unwrap().len(), 2, "{st}");
    assert!(st["anchors"].as_array().unwrap().iter().all(|a| !a["lock"].is_null() && a["layer"] == 0), "{st}");
    // The motor turns the pinion; the gear follows at 12/20 of its speed, the other way.
    let mut mean = [0.0f32; 2];
    for _ in 0..120 {
        step(app, 1);
        mean[0] += f(&body(app, pinion)["angvel"]) / 120.0;
        mean[1] += f(&body(app, gear)["angvel"]) / 120.0;
    }
    // Teeth knock as they mesh, so the speeds are means: the motor nearly holds its 3 rad/s,
    // and the ratio is exact.
    assert!((mean[0] - 3.0).abs() < 0.3, "pinion at {} rad/s", mean[0]);
    assert!((mean[1] + mean[0] * 12.0 / 20.0).abs() < 0.03, "gear at {} rad/s for a pinion at {}", mean[1], mean[0]);
    assert!(dist(pos(app, pinion), [-0.02, 0.12]) < 0.0005 && dist(pos(app, gear), [0.012, 0.12]) < 0.0005, "on their pins");
    // The player stops it with the hand: pointing at the motor pin and using it twice.
    ghost_to_layer(app, 1, 0);
    go(app, 1, [-0.02, 0.125], 1);
    for _ in 0..2 {
        call(app, "hand.use", json!({}));
        step(app, 1);
    }
    assert!(note(app, 1).ends_with("off"), "{}", note(app, 1));
    step(app, 240);
    assert!(f(&body(app, gear)["angvel"]).abs() < 0.5, "coasting down: {}", body(app, gear)["angvel"]);
}

// ------------------------------------------------------------------------------------ determinism

/// Two players build at once; every input goes through hand.* (the recorded input path).
fn duo_session(app: &mut App) -> (String, Value) {
    call(app, "input.record", json!({"action": "start", "name": "duo"}));
    let rod = *parts(app, "rod_7").first().unwrap();
    let gear = *parts(app, "gear_20").first().unwrap();
    pick(app, 1, rod);
    go(app, 1, [-0.05, 0.1], 40);
    call(app, "hand.hop", json!({"player": 1, "delta": 1}));
    pick(app, 2, gear);
    go(app, 2, [0.1, 0.12], 40);
    call(app, "hand.turn", json!({"player": 1, "steps": 3}));
    call(app, "hand.spawn", json!({"player": 2, "kind": "wheel"}));
    step(app, 30);
    call(app, "hand.snap", json!({"player": 1, "delta": -1}));
    go(app, 2, [-0.05, 0.1], 30);
    call(app, "hand.grab", json!({"player": 2, "on": false}));
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    go(app, 1, [0.2, 0.05], 1);
    call(app, "hand.spawn", json!({"player": 1, "kind": "rope"}));
    step(app, 60);
    call(app, "hand.leave", json!({"player": 2}));
    step(app, 30);
    let rec = call(app, "input.record", json!({"action": "stop", "include": true}));
    (app.state_hash_hex(), rec["recording"].clone())
}

#[test]
fn record_and_replay_reproduce_the_state_hash() {
    let mut e = floor();
    let app = &mut e.app;
    spawn(app, "rod_7", [-0.1, 0.006], 0);
    spawn(app, "gear_20", [0.1, 0.023], 0);
    step(app, 40);
    let start = app.snapshot().unwrap();
    let t0 = app.world.tick;
    let (h1, rec) = duo_session(app);
    let ticks = app.world.tick - t0;
    assert!(rec["player_frames"].as_array().unwrap().len() > 10, "the players' input was recorded");
    assert!(parts(app, "rope").len() == 12 && parts(app, "wheel").len() == 1, "the session built things");
    // The same calls again from the same snapshot.
    app.restore(&start).unwrap();
    let (h2, _) = duo_session(app);
    assert_eq!(h1, h2, "the same hand.* calls give another state");
    // Replay: no hand.* call at all, only the recorded per-player input.
    app.restore(&start).unwrap();
    call(app, "input.replay", json!({"recording": rec}));
    assert!(app.call("hand.move", json!({"to": [0.0, 0.0]})).is_err(), "no live input during a replay");
    step(app, ticks);
    assert_eq!(app.state_hash_hex(), h1, "replay diverged");
    // And in a fresh engine.
    let mut fresh = floor();
    fresh.app.restore(&start).unwrap();
    call(&mut fresh.app, "input.replay", json!({"recording": rec}));
    step(&mut fresh.app, ticks);
    assert_eq!(fresh.app.state_hash_hex(), h1, "replay in a fresh engine diverged");
}

/// A snapshot taken while hands hold things continues the same way after a restore.
#[test]
fn hands_and_grips_are_part_of_snapshots() {
    let mut e = floor();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    step(app, 30);
    pick(app, 1, rod);
    call(app, "hand.move", json!({"to": [0.1, 0.15]}));
    step(app, 10);
    let mid = app.snapshot().unwrap();
    step(app, 60);
    let (straight, at) = (app.state_hash_hex(), pos(app, rod));
    app.restore(&mid).unwrap();
    assert_eq!(hand(app, 1)["grip"]["target"], json!(rod), "the grip came back with the snapshot");
    step(app, 60);
    assert_eq!((app.state_hash_hex(), pos(app, rod)), (straight, at));
}

// Hand sessions whose state hash must be the same natively and as wasm under node
// (`cargo xtask golden` runs every `golden_*` test on both). They change whenever the parts, the
// physics or the hand change: edit a constant only when native and wasm fail with the same new
// value.
//
// Stage 4 of ADR 0009 changed the three of them that hold a fastener (the links of a rope part:
// the one a player spawns, the one of the start scene), and only by the layout fingerprint of
// `build.Fastener`, whose kinds went
// from three to seven: with the old fingerprint put back into the saved bytes each world still
// has the hash it had before the stage (`oracle::hash_before_stage_4`, the `*_BEFORE_STAGE_4`
// constants: the goldens as they were). Every pose, velocity and joint is what it was.
//
// Stage 7 changed the ones in the start scene (the workshop, and the rover on its marbles):
// the scene got a tool shelf with the kit on it, the torch, the screwdriver and what they use
// up, in place of the welder and the screw items, and a world that holds a tool the packages'
// `tool.Kit`. Those are other worlds, so their hashes of before stage 4 cannot be made again
// (they held from stage 4 to stage 6; the values are in the history of this file). The worlds
// without the start scene (the gear train, the two players) hold no tool and kept their hashes.
/// A motor, an anchor and two gears placed with the hand, then two seconds of running.
const GOLDEN_GEAR_TRAIN_HASH: &str = "dcd6ffef972030d4";
/// `duo_session`: two players carry, hop, turn, snap, spawn and leave.
const GOLDEN_DUO_SESSION_HASH: &str = "76d1c13fd472e551";
const DUO_SESSION_BEFORE_STAGE_4: &str = "a2506c58421e5bce";
/// The workshop scene after five seconds, then a player carries the wheel to layer 1. It was
/// a2a2bb94df33643f until stage 7 (the tool shelf and its kit), and 6a36e8c8194a5c2b until
/// stage 7's review changed the kit's table (every world's `tool.Kit`: the torch's load got a
/// point, the screwdriver's verbs an effect); its motion held (effect_state's digests).
const GOLDEN_WORKSHOP_HASH: &str = "87b4f6e7f89e0561";

#[test]
fn golden_gear_train_built_by_hand_hash() {
    let mut e = floor();
    let app = &mut e.app;
    build_gear_train(app);
    step(app, 120);
    assert_eq!(app.state_hash_hex(), GOLDEN_GEAR_TRAIN_HASH, "gear train hash changed (native vs wasm drift, or a sim change)");
    // It holds no fastener: stage 4 did not change its hash.
    assert_eq!(oracle::hash_before_stage_4(app), GOLDEN_GEAR_TRAIN_HASH);
    // What `connected_set` replaced says the same of every entity here.
    let seen = oracle::agrees(app, "the gear train");
    assert!(seen.tied >= 2, "a gear and the pin it turns on, twice: {seen:?}");
}

#[test]
fn golden_two_player_session_hash() {
    let mut e = floor();
    let app = &mut e.app;
    spawn(app, "rod_7", [-0.1, 0.006], 0);
    spawn(app, "gear_20", [0.1, 0.023], 0);
    step(app, 40);
    let (hash, _) = duo_session(app);
    assert_eq!(hash, GOLDEN_DUO_SESSION_HASH, "two-player session hash changed (native vs wasm drift, or a sim change)");
    assert_eq!(oracle::hash_before_stage_4(app), DUO_SESSION_BEFORE_STAGE_4, "only the fingerprint of build.Fastener changed");
    let seen = oracle::agrees(app, "the two-player session");
    assert!(seen.fastened >= 12, "the rope a player spawned is a chain of links: {seen:?}");
}

/// While the two players of the session hold things, what moves together is what it was.
#[test]
fn the_sets_of_a_session_with_hands_are_what_they_were() {
    let mut e = floor();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [-0.1, 0.006], 0);
    let gear = spawn(app, "gear_20", [0.1, 0.023], 0);
    step(app, 40);
    pick(app, 1, rod);
    pick(app, 2, gear);
    go(app, 1, [-0.05, 0.1], 20);
    let seen = oracle::agrees(app, "two hands holding");
    assert_eq!((seen.tied, seen.largest), (2, 2), "each part with the hand that holds it (a hand alone takes nothing along): {seen:?}");
    let (h1, h2) = (hand_entity(app, 1), hand_entity(app, 2));
    assert_eq!(gravivarg::editor::moving_set(&app.world, rod), (vec![rod.min(h1), rod.max(h1)], false));
    assert_eq!(gravivarg::editor::moving_set(&app.world, gear), (vec![gear.min(h2), gear.max(h2)], false));
}

#[test]
fn golden_workshop_scene_hash() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 300);
    let wheel = parts(app, "wheel")[0];
    pick(app, 1, wheel);
    go(app, 1, [0.1, 0.16], 60);
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 20);
    assert_eq!(layer(app, wheel), Some(1), "{}", note(app, 1));
    assert_eq!(app.state_hash_hex(), GOLDEN_WORKSHOP_HASH, "workshop scene hash changed (native vs wasm drift, or a sim change)");
    // The start scene, with a wheel in a hand: `fastened` is what `group_of` was, `tied` what
    // `rigid_set` was, for every entity.
    let seen = oracle::agrees(app, "the workshop scene");
    assert!(seen.roots > 30 && seen.fastened == 12 && seen.tied == 13, "the rope's twelve segments, and the wheel with its hand: {seen:?}");
}

// ------------------------------------------------------------------------------------ the scene

#[test]
fn the_workshop_scene_boots_with_a_starter_kit() {
    let mut e = engine(None);
    let app = &mut e.app;
    assert_eq!(app.world.find_by_name("player").len(), 0, "no showcase marker in the workshop");
    step(app, 1);
    assert_eq!(app.world.find_by_name("gear_20b").len(), 1, "kits became parts, keeping their names");
    let st = call(app, "build.state", json!({}));
    let count = |kind: &str| st["parts"].as_array().unwrap().iter().filter(|p| p["kind"] == kind).count();
    assert_eq!(
        [
            count("gear_12"),
            count("gear_20"),
            count("gear_32"),
            count("rope"),
            count("anchor"),
            count("motor"),
            count("torch"),
            count("weld_rod"),
            count("screwdriver"),
            count("screw"),
            count("bolt"),
            count("nut")
        ],
        [1, 2, 1, 12, 2, 1, 1, 3, 1, 4, 2, 2]
    );
    step(app, 300);
    let st = call(app, "build.state", json!({}));
    // On the bench, or on the shelf (its top at 9.5 cm): the tools and what they use.
    let shelf = ["torch", "weld_rod", "screwdriver", "screw", "bolt", "nut"];
    for p in st["parts"].as_array().unwrap() {
        let (x, y) = (f(&p["pos"][0]), f(&p["pos"][1]));
        if shelf.contains(&p["kind"].as_str().unwrap()) {
            assert!(x > 0.04 && x < 0.25 && y > 0.095 && y < 0.11, "on the shelf: {p}");
        } else {
            assert!(x.abs() < 0.25 && y > 0.0 && y < 0.1, "on the bench: {p}");
        }
        assert_eq!(p["layer"], 0);
    }
    // The tools know their rows (the world took the packages' kit with them).
    for name in ["torch", "screwdriver"] {
        let t = app.world.find_by_name(name)[0];
        assert_eq!(call(app, "tool.info", json!({"tool": t}))["known"], json!(true), "{name}");
    }
    // A player can start right away: pick the motor item up from the bench (under the shelf:
    // one layer forward first, the shelf is on layer 0) and lift it.
    let motor = parts(app, "motor")[0];
    pick(app, 1, motor);
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 20);
    go(app, 1, [0.0, 0.2], 60);
    assert!(pos(app, motor)[1] > 0.18);
    // The catalog says what there is.
    let cat = call(app, "build.catalog", json!({}));
    let kinds: Vec<&str> = cat["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "gear_12",
            "gear_20",
            "gear_32",
            "rod_5",
            "rod_7",
            "rod_11",
            "crank",
            "wheel",
            "marble",
            "drum",
            "block",
            "weight",
            "rope",
            "anchor",
            "motor",
            "battery",
            "electric_motor",
            "wire",
            "button",
            "lamp",
            "torch",
            "weld_rod",
            "screwdriver",
            "screw",
            "bolt",
            "nut"
        ]
    );
}

/// The catalog's sockets are the cooked parts' anchors (bores, holes, crank pins).
#[test]
fn catalog_sockets_match_the_cooked_parts() {
    let mut e = space();
    let app = &mut e.app;
    let catalog = gravivarg::build::catalog(app, "test").unwrap();
    let mut cooked = Vec::new();
    for k in catalog.kinds() {
        // The kinds made of a cooked part: their kind file nests its prefab.
        let Some(stem) =
            k.prefab_files().iter().find_map(|f| f.strip_prefix("core:/prefabs/parts/").and_then(|f| f.strip_suffix(".prefab.json")))
        else {
            continue;
        };
        cooked.push(k.name.as_str());
        let info = call(app, "scene.prefab_info", json!({"prefab": format!("core:/prefabs/parts/{stem}.prefab.json")}));
        let anchors: Vec<[f32; 2]> = info["anchors"].as_object().unwrap().values().map(|v| [f(&v[0]), f(&v[1])]).collect();
        for s in &k.sockets {
            assert!(anchors.iter().any(|a| dist(*a, *s) < 1e-6), "{}: socket {s:?} is not an anchor of {stem}: {anchors:?}", k.name);
        }
        // The room a spawn asks for covers the collider, closely.
        let e = spawn(app, &k.name, [0.0, 0.0], 3);
        step(app, 1);
        let aabb = body(app, e)["collider"]["aabb"].clone();
        let bounds = [f(&aabb["min"][0]), f(&aabb["min"][1]), f(&aabb["max"][0]), f(&aabb["max"][1])];
        let reach = bounds.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(reach <= k.radius && reach > k.radius * 0.9, "{}: collider reaches {reach}, radius {}", k.name, k.radius);
        let room = gravivarg::build::footprint(k, [0.0, 0.0], 0.0);
        let cover = [
            room.iter().map(|(c, r)| c[0] - r).fold(f32::MAX, f32::min),
            room.iter().map(|(c, r)| c[1] - r).fold(f32::MAX, f32::min),
            room.iter().map(|(c, r)| c[0] + r).fold(f32::MIN, f32::max),
            room.iter().map(|(c, r)| c[1] + r).fold(f32::MIN, f32::max),
        ];
        for i in 0..4 {
            let slack = if i < 2 { bounds[i] - cover[i] } else { cover[i] - bounds[i] };
            assert!((0.0..0.002).contains(&slack), "{}: room {cover:?} vs collider {bounds:?}", k.name);
        }
        call(app, "build.delete", json!({"entity": e}));
    }
    assert_eq!(cooked, ["gear_12", "gear_20", "gear_32", "rod_5", "rod_7", "rod_11", "crank"], "every cooked kind was looked at");
}

// ------------------------------------------------------------------------------------ regressions

/// rapier sweeps a CCD body ("bullet") against other bodies at their end-of-step pose and does
/// not know about joints: a bullet hand lifting a perforated rod was stopped every tick by the
/// rod it held (the rod arrived where the hand had been). A hand is a bullet only while empty.
#[test]
fn a_held_part_never_stalls_the_hand() {
    let mut e = floor();
    let app = &mut e.app;
    let rod = spawn(app, "rod_5", [0.15, 0.006], 0);
    step(app, 40);
    appear(app, 1, [0.15, 0.1]);
    let h = hand_entity(app, 1);
    assert_eq!(body(app, h)["ccd"], true, "an empty hand is a bullet");
    pick(app, 1, rod);
    step(app, 1);
    assert_eq!(body(app, h)["ccd"], false, "a hand that holds something is not");
    go(app, 1, [0.15, 0.15], 25);
    assert!(hand_pos(app, 1)[1] > 0.14, "25 ticks after the cursor went up 13 cm: {:?}", hand_pos(app, 1));
    let grip = [pos(app, rod)[0] - hand_pos(app, 1)[0], pos(app, rod)[1] - hand_pos(app, 1)[1]];
    assert!(dist(grip, [0.0, -0.0115]) < 0.001, "the rod hangs under the hand where it was gripped: {grip:?}");
    call(app, "hand.grab", json!({"on": false}));
    step(app, 2);
    assert_eq!(body(app, h)["ccd"], true, "a bullet again once it let go");
}

/// Components are data an agent, a scene or a save can write: a depth layer or a hand's layer
/// far outside 0..=7 must not overflow the layer arithmetic of pins, tools and hands.
#[test]
fn layers_far_out_of_range_never_panic() {
    let mut e = floor();
    let app = &mut e.app;
    let patch = |app: &mut App, entity: Entity, component: &str, pointer: &str, value: i64| {
        call(app, "entity.patch", json!({"entity": entity, "component": component, "pointer": pointer, "value": value}));
    };
    // A rod with a pin on it, then the rod is put on the last possible layer: the hosted pin
    // follows one layer in front of it (saturating).
    let rod = spawn(app, "rod_7", [0.0, 0.006], 0);
    step(app, 30);
    let item = spawn(app, "anchor", [pos(app, rod)[0], pos(app, rod)[1]], 1);
    let pin_e = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    assert_eq!(pin(app, pin_e)["host"], json!(rod));
    for far in [i32::MAX as i64, i32::MIN as i64] {
        patch(app, rod, "physics.DepthLayer", "/index", far);
        step(app, 2);
        assert_eq!(pin(app, pin_e)["layer"], json!((far as i32).saturating_add(1)), "the pin follows its host");
    }
    // Tool items there are refused, not applied (and not a crash).
    for (kind, far) in [("motor", i32::MAX as i64), ("anchor", i32::MIN as i64)] {
        let tool = spawn(app, kind, [0.1, 0.1], 2);
        patch(app, tool, "physics.DepthLayer", "/index", far);
        let err = app.call("build.use", json!({"item": tool})).unwrap_err();
        assert!(err.message.starts_with("build.use:"), "{kind} on layer {far}: {}", err.message);
        call(app, "build.delete", json!({"entity": tool}));
    }
    // Tools worked there look for what is on the layers next to theirs, and at the fixings
    // within two layers, without overflowing (a screwdriver on layer i32::MIN panicked).
    let (r3, r4) = (spawn(app, "rod_7", [-0.15, 0.006], 3), spawn(app, "rod_7", [-0.15, 0.006], 4));
    call(app, "joint.make", json!({"kind": "screw", "a": r4, "b": r3, "at": [-0.15, 0.006]}));
    for (kind, far) in
        [("screwdriver", i32::MIN as i64), ("screwdriver", i32::MAX as i64), ("torch", i32::MIN as i64), ("torch", i32::MAX as i64)]
    {
        let tool = spawn(app, kind, [0.1, 0.1], 2);
        call(app, "tool.load", json!({"tool": tool, "kind": if kind == "torch" { "weld_rod" } else { "screw" }}));
        patch(app, tool, "physics.DepthLayer", "/index", far);
        call(app, "tool.use", json!({"tool": tool, "ticks": 3}));
        step(app, 3);
        let i = call(app, "tool.info", json!({"tool": tool}));
        assert!(!i["note"].as_str().unwrap().is_empty() && i["working"] == json!(false), "{kind} on layer {far}: {i}");
        call(app, "build.delete", json!({"entity": tool}));
    }
    // A hand whose layer was written from outside: hop and delete answer with a note.
    go(app, 1, [0.2, 0.1], 1);
    let h = hand_entity(app, 1);
    for far in [i32::MAX as i64, i32::MIN as i64] {
        patch(app, h, "hand.Hand", "/layer", far);
        for delta in [1, -1] {
            call(app, "hand.hop", json!({"delta": delta}));
            step(app, 1);
            assert!(note(app, 1).starts_with("hop: "), "{}", note(app, 1));
        }
        call(app, "hand.delete", json!({}));
        call(app, "hand.use", json!({}));
        step(app, 1);
        assert!(note(app, 1).starts_with("use: "), "{}", note(app, 1));
    }
    // A screw between bodies whose layers were written far apart is still found (or not) by a
    // hand's delete without overflowing.
    patch(app, h, "hand.Hand", "/layer", 0);
    patch(app, rod, "physics.DepthLayer", "/index", i32::MIN as i64);
    go(app, 1, pos(app, rod), 1);
    call(app, "hand.delete", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with("delete: "), "{}", note(app, 1));
}

/// `turn` keeps the grip angle within one turn however often it is used (it used to grow
/// without bound and lose precision).
#[test]
fn the_grip_angle_stays_within_one_turn() {
    let mut e = space();
    let app = &mut e.app;
    appear(app, 1, [0.0, 0.1]);
    for _ in 0..40 {
        call(app, "hand.turn", json!({"steps": 6}));
        call(app, "hand.turn", json!({"steps": 5}));
        step(app, 1);
        let angle = f(&hand(app, 1)["angle"]);
        assert!(angle.abs() <= std::f32::consts::PI + 1e-4, "grip angle {angle}");
    }
}

/// A pin's host and the part locked on the pin overlap at the pin. The layer check passes
/// bodies joined with contacts disabled, so one of them could be sent onto the other's layer;
/// the lock then let go and left them inside each other. Since stage 4 of ADR 0009 the host
/// carries its pins and their parts (`build::connected_set`, rule `carried`): sent toward the
/// part it takes the part along, one layer ahead of it as before (this move was refused,
/// "blocked by" the part, before that stage).
#[test]
fn a_pinned_part_and_its_host_cannot_land_on_each_other() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    let item = spawn(app, "anchor", [0.0, 0.1], 1);
    let pin_e = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    let gear = spawn(app, "gear_12", [0.0, 0.1], 2);
    call(app, "build.snap", json!({"entity": gear, "delta": -1}));
    assert_eq!(pin(app, pin_e)["lock"]["part"], json!(gear), "the gear is locked on the rod's pin");
    step(app, 5);
    let before = app.state_hash_hex();
    let err = app.call("build.snap", json!({"entity": gear, "delta": -1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([rod]), "{}", err.message);
    assert_eq!(app.state_hash_hex(), before, "a refused snap changes nothing");
    // The rod toward the gear: both go, the gear stays on the rod's pin.
    let lock = pin(app, pin_e)["lock"].clone();
    let both = call(app, "build.snap", json!({"entity": rod, "delta": 1}));
    assert_eq!((both["moved"].clone(), both["released"].clone()), (json!([rod, gear]), json!([])), "{both}");
    assert_eq!((layer(app, rod), layer(app, gear), pin(app, pin_e)["layer"].clone()), (Some(1), Some(2), json!(2)));
    assert_eq!(pin(app, pin_e)["lock"], lock, "the same lock: nothing let go");
    // With something where the gear would land, neither goes.
    let above = spawn(app, "block", [0.0, 0.1], 3);
    let before = app.state_hash_hex();
    let err = app.call("build.snap", json!({"entity": rod, "delta": 1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([above]), "{}", err.message);
    assert_eq!(app.state_hash_hex(), before, "a refused snap changes nothing");
    call(app, "build.delete", json!({"entity": above}));
    // Away from each other they go: the gear up (off the pin).
    call(app, "build.snap", json!({"entity": gear, "delta": 1}));
    assert!(pin(app, pin_e)["lock"].is_null());
    assert_eq!((layer(app, rod), layer(app, gear)), (Some(1), Some(3)));
}

/// A plain grip holds a part of the hand's own layer. When another player sends the part to
/// another layer, the grip ends in that very tick (it used to reach across layers), whichever
/// of the two players is stepped first.
#[test]
fn a_grip_ends_when_the_part_leaves_the_hands_layer() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_11", [0.0, 0.1], 0);
    // Both players, on the rod's layer, take it: player 1 on the left, player 2 on the right.
    let both_hold = |app: &mut App, on: i64| {
        for (p, x) in [(1, -0.04), (2, 0.04)] {
            ghost_to_layer(app, p, on);
            let y = pos(app, rod)[1];
            appear(app, p, [x, y + 0.03]);
            go(app, p, [x, y + 0.013], 20);
            call(app, "hand.grab", json!({"player": p}));
            step(app, 1);
            assert_eq!(hand(app, p)["grip"]["target"], json!(rod), "{}", hand(app, p));
        }
    };
    // (who sends the rod away, who is left without it)
    for (sender, other, to) in [(1, 2, 1), (2, 1, 2)] {
        both_hold(app, to - 1);
        call(app, "hand.snap", json!({"player": sender, "delta": 1}));
        step(app, 1);
        assert_eq!(layer(app, rod), Some(to as i32), "{}", note(app, sender));
        assert!(hand(app, other)["grip"].is_null(), "player {other} lost the rod: {}", hand(app, other));
        assert_eq!(note(app, other), "grab: released (the part left this layer)");
        assert_eq!(app.world.find_by_name("grip").len(), 0, "no grip joint is left");
    }
    // The same when the part is sent away between ticks (build.snap): the grip ends before the
    // next physics step.
    both_hold(app, 2);
    call(app, "build.snap", json!({"entity": rod, "delta": -1}));
    step(app, 1);
    for p in [1, 2] {
        assert!(hand(app, p)["grip"].is_null(), "player {p}: {}", hand(app, p));
    }
    assert_eq!(app.world.find_by_name("grip").len(), 0);
}

/// Nothing arrives on top of a hand that holds it: a player who holds a rod by its pin (from
/// the layer in front) is in the way when another player lifts the rod onto that layer. A pin
/// that leaves the hand's layer, or is removed, ends the grips on it.
#[test]
fn a_part_never_lands_on_a_hand_that_holds_it() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.2], 1);
    let item = spawn(app, "anchor", [0.02, 0.2], 2);
    let pin_e = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    assert_eq!(pin(app, pin_e)["host"], json!(rod));
    // Player 2, on layer 2, takes the rod by the pin.
    let hold_pin = |app: &mut App| {
        go(app, 2, [0.02, 0.2], 1);
        let pin_layer = pin(app, pin_e)["layer"].as_i64().unwrap();
        ghost_to_layer(app, 2, pin_layer);
        appear(app, 2, [0.02, 0.2]);
        call(app, "hand.grab", json!({"player": 2}));
        step(app, 1);
        assert_eq!(hand(app, 2)["grip"]["pin"], json!(pin_e), "{}", hand(app, 2));
    };
    hold_pin(app);
    let h2 = hand_entity(app, 2);
    // Player 1, on layer 1, takes the rod itself and tries to bring it to layer 2.
    go(app, 1, [-0.03, 0.23], 1);
    ghost_to_layer(app, 1, 1);
    appear(app, 1, [-0.03, 0.23]);
    go(app, 1, [-0.03, 0.213], 20);
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(rod), "{}", hand(app, 1));
    let before = app.state_hash_hex();
    let err = app.call("build.snap", json!({"entity": rod, "delta": 1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([h2]), "{}", err.message);
    assert_eq!(app.state_hash_hex(), before, "a refused snap changes nothing");
    for action in ["hop", "snap"] {
        call(app, &format!("hand.{action}"), json!({"player": 1, "delta": 1}));
        step(app, 1);
        assert_eq!(note(app, 1), format!("{action}: blocked by {h2}"));
        assert_eq!((layer(app, rod), hand(app, 1)["layer"].as_i64()), (Some(1), Some(1)));
    }
    // Down is free: the rod, its pin and player 1 go. Player 2's pin is no longer on its layer.
    call(app, "hand.hop", json!({"player": 1, "delta": -1}));
    step(app, 1);
    assert_eq!((layer(app, rod), pin(app, pin_e)["layer"].as_i64()), (Some(0), Some(1)), "{}", note(app, 1));
    assert!(hand(app, 2)["grip"].is_null(), "the pin left: {}", hand(app, 2));
    assert_eq!(note(app, 2), "grab: released (the pin left this layer)");
    assert_eq!(app.world.find_by_name("grip").len(), 1, "player 1's grip only");
    // Taken again on the pin's new layer; then the pin is removed.
    hold_pin(app);
    call(app, "build.delete", json!({"entity": pin_e}));
    step(app, 1);
    assert!(hand(app, 2)["grip"].is_null(), "the pin is gone: {}", hand(app, 2));
    assert_eq!(note(app, 2), "grab: released (the pin is gone)");
    assert_eq!(app.world.find_by_name("grip").len(), 1, "player 1's grip only");
}

/// The grip a hand takes and the snap it sends in one tick: the hand knows what it holds.
#[test]
fn a_pin_grip_taken_this_tick_still_blocks_the_snap() {
    let mut e = space();
    let app = &mut e.app;
    let rod = spawn(app, "rod_7", [0.0, 0.2], 0);
    let item = spawn(app, "anchor", [0.02, 0.2], 1);
    let pin_e = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    go(app, 1, [0.02, 0.2], 1);
    ghost_to_layer(app, 1, 1);
    appear(app, 1, [0.02, 0.2]);
    call(app, "hand.grab", json!({"player": 1}));
    call(app, "hand.snap", json!({"player": 1, "delta": 1}));
    step(app, 1);
    let h = hand(app, 1);
    assert_eq!(h["grip"]["pin"], json!(pin_e), "{h}");
    assert_eq!(h["note"], json!(format!("snap: blocked by {}", ent(&h["entity"]))));
    assert_eq!(layer(app, rod), Some(0));
}

/// `hand.turn` takes up to a quarter turn, which the wrist can always honour (it gives way past
/// 143 degrees), and never panics on a number.
#[test]
fn a_turn_is_at_most_a_quarter_and_is_honoured() {
    let mut e = space();
    let app = &mut e.app;
    let gear = spawn(app, "gear_12", [0.0, 0.1], 0);
    step(app, 1);
    pick(app, 1, gear);
    for steps in [0, 7, -7, 12, i32::MAX, i32::MIN] {
        let err = app.call("hand.turn", json!({"steps": steps})).unwrap_err();
        assert_eq!(err.code, gv_core::codes::INVALID_PARAMS, "steps {steps}: {err}");
        assert!(err.data["hint"].as_str().is_some_and(|h| h.contains("quarter")), "{err}");
    }
    let rot = |app: &App| app.world.get::<Transform2D>(gear).unwrap().rot;
    let was = rot(app);
    for (steps, quarter) in [(6, 1.0), (-6, 0.0), (-6, -1.0)] {
        call(app, "hand.turn", json!({"steps": steps}));
        step(app, 1);
        let want = quarter * std::f32::consts::FRAC_PI_2;
        assert!((f(&hand(app, 1)["angle"]) - want).abs() < 1e-4, "the grip angle is the asked one: {}", hand(app, 1));
        step(app, 40);
        assert!((rot(app) - was - want).abs() < 0.02, "the gear turned to {want}: {}", rot(app) - was);
    }
    // The raw action (a peer's input) is clamped to the same quarter turn.
    for value in [1e9, f64::from(f32::MAX)] {
        call(app, "input.player", json!({"player": 1, "actions": [{"name": "turn", "value": value}]}));
        step(app, 1);
        assert_eq!(note(app, 1), "turn: 90 degrees");
    }
}

/// `build.snap` is for bodies; a hand changes layer with `hand.hop`.
#[test]
fn build_snap_refuses_a_hand() {
    let mut e = space();
    let app = &mut e.app;
    appear(app, 1, [0.0, 0.1]);
    let h = hand_entity(app, 1);
    let before = app.state_hash_hex();
    let err = app.call("build.snap", json!({"entity": h, "delta": 1})).unwrap_err();
    assert!(err.message.contains("is a hand") && err.data["hint"].as_str().is_some_and(|s| s.contains("hand.hop")), "{err}");
    assert_eq!(app.state_hash_hex(), before);
}

/// The workshop has an edge: cursors stay inside it, nothing is spawned outside it, and parts
/// that leave it are removed (with what hung on them).
#[test]
fn the_workshop_has_an_edge() {
    use gravivarg::build::BOUNDS;
    let mut e = space();
    let app = &mut e.app;
    for to in [[1e30, -3e38], [f32::MAX, f32::MAX], [-1e12, 0.1]] {
        call(app, "hand.materialize", json!({"on": false}));
        go(app, 1, to, 2);
        let at = hand_pos(app, 1);
        assert!(at[0].abs() <= BOUNDS && at[1].abs() <= BOUNDS, "the ghost stays inside: {at:?}");
        call(app, "hand.materialize", json!({}));
        step(app, 3);
        let (h, at) = (hand(app, 1), hand_pos(app, 1));
        assert_eq!(h["solid"], true, "{h}");
        assert!(at[0].abs() <= BOUNDS + 0.01 && at[1].abs() <= BOUNDS + 0.01, "the solid hand stays inside: {at:?}");
    }
    let err = app.call("build.spawn", json!({"kind": "gear_12", "pos": [0.0, BOUNDS + 0.5]})).unwrap_err();
    assert!(err.message.contains("outside the workshop"), "{err}");
    // A rod with a pin and a gear on it flies off: the rod and its pin go, the gear stays.
    let rod = spawn(app, "rod_7", [0.0, 0.3], 0);
    let item = spawn(app, "anchor", [0.0, 0.3], 1);
    let pin_e = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    call(app, "physics.set_velocity", json!({"entity": rod, "linvel": [0.0, 20.0]}));
    step(app, 1);
    let v = speed(app, rod);
    assert!((v - gravivarg::build::MAX_PART_SPEED).abs() < 0.01, "a part goes MAX_PART_SPEED at most: {v} m/s");
    step(app, 59);
    assert!(app.world.is_alive(rod) && pos(app, rod)[1] > 8.0, "on its way out: {:?}", pos(app, rod));
    step(app, 20);
    assert!(!app.world.is_alive(rod) && !app.world.is_alive(pin_e), "the rod left the workshop and is gone, with its pin");
    assert_eq!(parts(app, "rod_7"), Vec::<Entity>::new());
    assert_eq!(call(app, "build.state", json!({}))["anchors"], json!([]));
}

/// A workshop holds a limited number of parts, whoever asks.
#[test]
fn the_number_of_parts_is_limited() {
    use gravivarg::build::MAX_PARTS;
    let mut e = space();
    let app = &mut e.app;
    for i in 0..MAX_PARTS {
        let at = [-0.5 + (i % 100) as f32 * 0.01, 0.1 + (i / 100) as f32 * 0.01];
        spawn(app, "screw", at, 0);
    }
    assert_eq!(parts(app, "screw").len(), MAX_PARTS);
    for force in [false, true] {
        let err = app.call("build.spawn", json!({"kind": "gear_12", "pos": [0.0, 0.5], "force": force})).unwrap_err();
        assert!(err.message.contains("is full") && err.data["hint"].as_str().is_some_and(|h| h.contains("delete")), "{err}");
    }
    go(app, 1, [0.0, 0.5], 1);
    call(app, "hand.spawn", json!({"kind": "rope"}));
    step(app, 1);
    assert!(note(app, 1).starts_with("spawn: the workshop is full"), "{}", note(app, 1));
    assert_eq!(call(app, "build.state", json!({}))["parts"].as_array().unwrap().len(), MAX_PARTS);
    // A rope needs room for all its segments.
    for s in parts(app, "screw").into_iter().take(5) {
        call(app, "build.delete", json!({"entity": s}));
    }
    let err = app.call("build.spawn", json!({"kind": "rope", "pos": [0.0, 0.5]})).unwrap_err();
    assert!(err.message.contains("is full"), "{err}");
    spawn(app, "gear_12", [0.0, 0.5], 0);
}

/// A hand's `use` on a motor pin cycles on, reversed, off: also when the speed is zero.
#[test]
fn a_motor_at_speed_zero_can_be_switched_off() {
    let mut e = space();
    let app = &mut e.app;
    let motor = world_pin(app, "motor", [0.0, 0.1], 0);
    call(app, "build.motor", json!({"anchor": motor, "speed": 0.0}));
    go(app, 1, [0.0, 0.1], 1);
    let mut seen = Vec::new();
    for _ in 0..3 {
        call(app, "hand.use", json!({}));
        step(app, 1);
        seen.push(pin(app, motor)["motor"]["on"].clone());
    }
    assert_eq!(seen, vec![json!(true), json!(false), json!(true)], "on (reversed), off, on");
}

/// A hand takes four actions a tick; what a peer sends beyond that is dropped and said so.
#[test]
fn a_hand_takes_four_actions_a_tick() {
    let mut e = space();
    let app = &mut e.app;
    appear(app, 1, [0.0, 0.1]);
    let turns: Vec<Value> = (0..10).map(|_| json!({"name": "turn", "value": 1.0})).collect();
    call(app, "input.player", json!({"player": 1, "actions": turns}));
    step(app, 1);
    let h = hand(app, 1);
    assert!((f(&h["angle"]) - 4.0 * gravivarg::hand::TURN_STEP).abs() < 1e-5, "four of the ten turns: {h}");
    assert_eq!(h["note"], "turn: 15 degrees; dropped 6 more actions (4 a tick at most)");
    call(app, "input.player", json!({"player": 1, "actions": [{"name": "turn", "value": -1.0}]}));
    step(app, 1);
    assert_eq!(note(app, 1), "turn: -15 degrees");
}

// ------------------------------------------------------------------------------------ stability
// Parts never end up inside each other (docs/systems/workshop.md, "Stability"): the scene's
// physics settings (4 steps a tick, stiff contacts), soft CCD and hole-free colliders on every
// part. Each test here is a case that failed before.

/// Deeper than this, two parts count as stuck in each other (metres).
const STUCK: f32 = 0.0003;

/// How many pairs of parts are stuck in each other now, and the deepest overlap in the world.
fn stuck(app: &mut App) -> (u64, f32) {
    let o = call(app, "physics.overlaps", json!({"min_depth": STUCK}));
    (o["count"].as_u64().unwrap(), f(&call(app, "physics.overlaps", json!({"min_depth": 0.0}))["deepest"]))
}

/// The start scene without the tool shelf and what lies on it (stage 7 laid them over the right
/// half of the bench, on its layer): the bench and its kit as they were before.
fn without_the_shelf(app: &mut App) {
    let on_it: Vec<Entity> = call(app, "build.state", json!({}))["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| f(&p["pos"][1]) > 0.085)
        .map(|p| ent(&p["entity"]))
        .collect();
    assert_eq!(on_it.len(), 13, "the torch, the screwdriver and eleven things they use");
    for part in on_it {
        call(app, "build.delete", json!({"entity": part}));
    }
    let shelf = app.world.find_by_name("shelf")[0];
    call(app, "entity.despawn", json!({"entity": shelf}));
}

/// Run `ticks` one at a time. Returns the deepest overlap seen after any tick and the longest
/// run of ticks in a row with parts stuck in each other.
fn watch(app: &mut App, ticks: u64) -> (f32, u64) {
    let (mut worst, mut run, mut longest) = (0.0f32, 0u64, 0u64);
    for _ in 0..ticks {
        step(app, 1);
        let (count, deepest) = stuck(app);
        worst = worst.max(deepest);
        run = if count > 0 { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    (worst, longest)
}

fn speed(app: &mut App, e: Entity) -> f32 {
    let b = body(app, e);
    (f(&b["linvel"][0]).powi(2) + f(&b["linvel"][1]).powi(2)).sqrt()
}

/// The starter kit lies on the bench as it was put there: nothing sinks into anything (the rods
/// used to rest 2 to 4 mm inside each other; now they touch half a millimetre deep for one tick
/// as the stack lands) and everything goes to sleep.
#[test]
fn the_kit_rests_with_nothing_inside_anything() {
    let mut e = engine(None);
    let app = &mut e.app;
    let (worst, longest) = watch(app, 300);
    assert!(worst < 0.001 && longest <= 1, "deepest overlap while settling {worst} m, stuck for {longest} ticks in a row");
    assert_eq!(stuck(app).0, 0);
    let st = call(app, "physics.stats", json!({}));
    assert_eq!(st["awake"], 0, "everything sleeps (the big gear used to rock on two teeth for ever): {st}");
}

/// Parts dropped from a quarter of a metre onto the kit land on it: a hard hit squeezes two
/// parts together for one tick at most, and nothing stays inside anything (a gear used to end
/// up meshed into a rod's holes for good). The kit on the bench, without the tool shelf over it
/// ([`without_the_shelf`]): two of the drops would land on the shelf. (With the shelf there the
/// same drops make another run, as any change of the scene does: in it a gear_20 slides down
/// between the gear_32 and the kit's gear_20 0.4 to 0.6 mm inside the gear_32 for three ticks,
/// two seconds after it fell. Moved by 0.3 mm either way, up to 1.8 mm, it does not.)
#[test]
fn dropped_parts_land_on_the_kit_and_not_in_it() {
    let mut e = engine(None);
    let app = &mut e.app;
    without_the_shelf(app);
    step(app, 120);
    let drops = [
        ("wheel", [0.06, 0.27]),
        ("gear_20", [-0.12, 0.27]),
        ("rod_11", [-0.05, 0.22]),
        ("gear_12", [0.15, 0.28]),
        ("gear_32", [-0.19, 0.25]),
    ];
    let dropped: Vec<Entity> = drops.iter().map(|(k, at)| spawn(app, k, *at, 0)).collect();
    let (worst, longest) = watch(app, 360);
    assert!(worst < 0.0015, "deepest overlap at an impact: {worst} m");
    assert!(longest <= 1, "parts stuck in each other for {longest} ticks in a row");
    assert_eq!(stuck(app).0, 0, "{}", call(app, "physics.overlaps", json!({"min_depth": STUCK})));
    for d in dropped {
        let at = pos(app, d);
        assert!(at[0].abs() < 0.25 && at[1] > 0.0 && at[1] < 0.12, "on the bench or the kit: {at:?}");
        assert!(speed(app, d) < 0.01, "at rest: {}", speed(app, d));
    }
}

/// The workshop scene at `scale` with the kit settled, saved in snapshot slot "bench".
fn bench_at_scale(scale: f32) -> Engine {
    let mut e = engine(None);
    call(&mut e.app, "build.workshop", json!({"scale": scale}));
    step(&mut e.app, 1);
    call(&mut e.app, "snapshot.save", json!({"slot": "bench"}));
    e
}

/// A gear_32 dropped from 10 to 25 cm onto a rod_5 or rod_7 lying on the bench at scale 1 (real
/// gravity: the hardest hit). It used to push the rod through the bench, and the rod fell out
/// of the workshop and was removed (a 147 g steel gear on a 3.3 g aluminium rod). Now (a 26 g
/// plastic gear, a 9.6 g steel rod) the rod is squeezed for three ticks at most and stays.
#[test]
fn a_gear_dropped_on_a_rod_leaves_it_on_the_bench() {
    let mut e = bench_at_scale(1.0);
    let app = &mut e.app;
    let drops = [
        ("rod_5", [0.008, 0.1439]),
        ("rod_5", [0.004, 0.2]),
        ("rod_5", [0.012, 0.2]),
        ("rod_5", [0.0, 0.25]),
        ("rod_7", [0.008, 0.2]),
        ("rod_7", [0.012, 0.1]),
    ];
    for (kind, at) in drops {
        call(app, "snapshot.load", json!({"slot": "bench"}));
        let rod = spawn(app, kind, [0.0, 0.0061], 3);
        step(app, 150);
        let rest = pos(app, rod)[1];
        spawn(app, "gear_32", at, 3);
        let (worst, longest) = watch(app, 120);
        step(app, 600);
        assert!(app.world.is_alive(rod), "{kind} under a gear_32 from {at:?}: the rod was lost");
        assert!(
            (pos(app, rod)[1] - rest).abs() < 0.0005,
            "{kind} under a gear_32 from {at:?}: the rod left the bench: {:?}",
            pos(app, rod)
        );
        assert!(worst < 0.005 && longest <= 3, "{kind} under a gear_32 from {at:?}: {worst} m deep, {longest} ticks in a row");
        assert_eq!(stuck(app).0, 0, "{kind} under a gear_32 from {at:?}");
    }
}

/// A gear lying on a rod falls asleep, at the workshop's scale and at scale 1: a gear_20 used to
/// rock on two teeth for ever (and the rod under it jittered), and so did a gear_32 at scale 1
/// with contacts at 480 Hz.
#[test]
fn a_gear_on_a_rod_falls_asleep() {
    for scale in [10.0, 1.0] {
        let mut e = bench_at_scale(scale);
        let app = &mut e.app;
        for (gear, rest) in [("gear_20", 0.0318), ("gear_32", 0.0438)] {
            for rod_kind in ["rod_5", "rod_7", "rod_11"] {
                for x in [0.0, 0.004, 0.012] {
                    call(app, "snapshot.load", json!({"slot": "bench"}));
                    let rod = spawn(app, rod_kind, [0.0, 0.0061], 3);
                    step(app, 150);
                    let g = spawn(app, gear, [x, rest + 0.001], 3);
                    step(app, 300);
                    let (bg, br) = (body(app, g), body(app, rod));
                    assert!(pos(app, g)[1] > 0.02, "scale {scale}: the {gear} stays on the {rod_kind}: {:?}", pos(app, g));
                    assert!(
                        bg["sleeping"] == true && br["sleeping"] == true,
                        "scale {scale}: a {gear} {x} m off a {rod_kind}'s middle sleeps: gear {} {} / rod {}",
                        bg["linvel"],
                        bg["angvel"],
                        br["linvel"]
                    );
                }
            }
        }
    }
}

/// A gear thrown at its neighbour, or two thrown at each other, end up beside each other and not
/// one inside the other: a gear_32 at 20 m/s used to end 9 mm inside the gear_20 beside it for
/// good, and two at 11 m/s each did too. No part goes faster than `MAX_PART_SPEED`.
#[test]
fn a_gear_thrown_at_its_neighbour_does_not_end_inside_it() {
    use gravivarg::build::MAX_PART_SPEED;
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 120);
    call(app, "snapshot.save", json!({"slot": "kit"}));
    let (big, small) = (parts(app, "gear_32")[0], parts(app, "gear_20")[0]);
    assert_eq!((layer(app, big), layer(app, small)), (Some(0), Some(0)));
    let throws: [([f32; 2], [f32; 2]); 6] = [
        ([20.0, 0.0], [0.0, 0.0]),
        ([40.0, 0.0], [0.0, 0.0]),
        ([1000.0, 0.0], [0.0, 0.0]),
        ([11.0, 0.0], [-11.0, 5.5]),
        ([15.0, 0.0], [-15.0, 7.5]),
        ([20.0, 0.0], [-20.0, 10.0]),
    ];
    for (vb, vs) in throws {
        call(app, "snapshot.load", json!({"slot": "kit"}));
        call(app, "physics.set_velocity", json!({"entity": big, "linvel": vb}));
        call(app, "physics.set_velocity", json!({"entity": small, "linvel": vs}));
        step(app, 1);
        for g in [big, small] {
            assert!(speed(app, g) <= MAX_PART_SPEED + 0.01, "{g} thrown at {vb:?} / {vs:?} goes {} m/s", speed(app, g));
        }
        step(app, 299);
        let o = call(app, "physics.overlaps", json!({"min_depth": STUCK}));
        assert_eq!(o["count"], 0, "thrown at {vb:?} / {vs:?}: {o}");
    }
}

/// A marble thrown down at 15 m/s goes `MAX_PART_SPEED` (33 mm a physics step, five times a
/// rod's thickness) and stops on the rod it hits.
#[test]
fn a_fast_marble_stops_on_a_rod() {
    let mut e = floor();
    let app = &mut e.app;
    let rod = spawn(app, "rod_11", [0.0, 0.006], 0);
    step(app, 60);
    let top = pos(app, rod)[1];
    let marble = spawn(app, "marble", [0.01, 0.3], 0);
    let marble_radius = gravivarg::build::kind(app, "test", "marble").unwrap().radius;
    assert_eq!(marble_radius, 0.008);
    call(app, "physics.set_velocity", json!({"entity": marble, "linvel": [0.0, -15.0]}));
    let mut lowest = f32::MAX;
    for _ in 0..30 {
        step(app, 1);
        lowest = lowest.min(pos(app, marble)[1]);
    }
    assert!(lowest > top + marble_radius - 0.002, "it went {lowest} deep; the rod's middle is at {top}");
    step(app, 120);
    assert_eq!(stuck(app).0, 0);
}

/// 86 marbles poured into the workshop on a free layer: where they are 150 ticks later.
fn pour_marbles(app: &mut App) -> Vec<Entity> {
    let mut all = Vec::new();
    for row in 0..3 {
        for i in 0..29 - (row % 2) {
            let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
            all.push(spawn(app, "marble", at, 3));
        }
    }
    step(app, 150);
    all
}

/// A pile of marbles settles: none inside another or the bench, all at rest, all in the
/// workshop.
#[test]
fn a_marble_pile_settles() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 90);
    let marbles = pour_marbles(app);
    assert_eq!(marbles.len(), 86);
    let (worst, longest) = watch(app, 150);
    assert!(worst < STUCK && longest == 0, "deepest overlap {worst} m, stuck for {longest} ticks in a row");
    assert_eq!(call(app, "physics.stats", json!({}))["awake"], 0, "the pile sleeps");
    for m in &marbles {
        let at = pos(app, *m);
        assert!(at[0].abs() < 0.25 && at[1] > 0.0 && at[1] < 0.06, "in the pile: {at:?}");
        assert!(speed(app, *m) < 0.002, "at rest: {}", speed(app, *m));
    }
}

/// A rover built with the building tools only: a rod as the chassis (layer 2), two motor pins
/// on it and a wheel on each (layer 3, where the marbles are).
fn build_rover(app: &mut App, at: [f32; 2]) -> (Entity, [Entity; 2]) {
    let chassis = spawn(app, "rod_11", at, 2);
    let pins: Vec<Entity> = [-0.05, 0.05]
        .iter()
        .map(|dx| {
            let axle = [at[0] + dx, at[1]];
            let item = spawn(app, "motor", axle, 3);
            let wheel = spawn(app, "wheel", axle, 4);
            let used = call(app, "build.use", json!({"item": item}));
            assert_eq!(used["bodies"], json!([chassis]), "the pin sits on the chassis: {used}");
            let pin = ent(&used["entity"]);
            assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
            pin
        })
        .collect();
    (chassis, [pins[0], pins[1]])
}

fn drive(app: &mut App, pins: [Entity; 2], speed: f32) {
    for pin in pins {
        call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": speed, "max_torque": 0.02}));
    }
}

/// Drives the rover a good way over the marble pile and back; returns the state hash.
fn rover_run(app: &mut App) -> String {
    step(app, 90);
    pour_marbles(app);
    let (chassis, pins) = build_rover(app, [-0.12, 0.085]);
    step(app, 60);
    let start = pos(app, chassis);
    assert!(start[1] > 0.03 && start[1] < 0.07, "the rover stands on the marbles: {start:?}");
    drive(app, pins, -5.0);
    let mut deepest = 0.0f32;
    for _ in 0..8 {
        step(app, 20);
        let (count, d) = stuck(app);
        deepest = deepest.max(d);
        assert_eq!(count, 0, "going right: {}", call(app, "physics.overlaps", json!({"min_depth": STUCK})));
    }
    let far = pos(app, chassis);
    // At the workshop's scale (10) the marbles grip less: about 20 cm each way in 160 ticks.
    assert!(far[0] > start[0] + 0.15 && far[1] > 0.03 && far[1] < 0.08, "it drove over the pile: {start:?} -> {far:?}");
    drive(app, pins, 5.0);
    for _ in 0..8 {
        step(app, 20);
        let (count, d) = stuck(app);
        deepest = deepest.max(d);
        assert_eq!(count, 0, "going back: {}", call(app, "physics.overlaps", json!({"min_depth": STUCK})));
    }
    let back = pos(app, chassis);
    assert!(back[0] < far[0] - 0.15 && back[1] > 0.03 && back[1] < 0.08, "and came back: {far:?} -> {back:?}");
    app.state_hash_hex()
}

/// The rover on the marble pile, after its trip there and back. (Stage 4 of ADR 0009: only
/// the fingerprint of `build.Fastener` changed, see the other goldens above. It was
/// a07366b96eab8fdf until stage 7 put the tool shelf and its kit into the start scene, and
/// 3ede046a445fab3d until stage 7's review changed the kit's table, which every world holds as
/// its `tool.Kit`: the torch's load got a point, the screwdriver's verbs an effect. The rover
/// moves bit for bit as before: body_state's motion digests held.)
const GOLDEN_ROVER_HASH: &str = "db4235e8897ae37b";

/// A mechanism built by an agent drives over a pile of round marbles: it gets across and back,
/// and no marble, wheel or rod is ever stuck in another.
#[test]
fn golden_rover_on_a_marble_pile_hash() {
    let mut e = engine(None);
    let hash = rover_run(&mut e.app);
    assert_eq!(hash, GOLDEN_ROVER_HASH, "rover hash changed (native vs wasm drift, or a sim change)");
    // The rover (a chassis, two wheels on its motor pins) among the start scene's parts.
    let seen = oracle::agrees(&e.app, "the rover");
    assert!(seen.tied >= 5 + 12 && seen.largest >= 5, "the rover's five and the rope's twelve: {seen:?}");
}

/// A motor pin holds its speed against a load: a rod on a motor pin is swung round against
/// gravity (the motor used to push with 50 x inertia x speed error, which a light part's weight
/// beats).
#[test]
fn a_motor_turns_a_light_part_against_its_weight() {
    let mut e = floor();
    let app = &mut e.app;
    let at = [0.0, 0.2];
    let motor = world_pin(app, "motor", at, 0);
    let end = gravivarg::build::kind(app, "test", "rod_11").unwrap().sockets[0];
    let rod = spawn(app, "rod_11", [at[0] - end[0], at[1] - end[1]], 1);
    assert_eq!(call(app, "build.snap", json!({"entity": rod, "delta": -1}))["locked"], json!([motor]));
    step(app, 30);
    let (mut slowest, mut fastest) = (f32::MAX, f32::MIN);
    for _ in 0..150 {
        step(app, 1);
        let w = f(&body(app, rod)["angvel"]);
        slowest = slowest.min(w);
        fastest = fastest.max(w);
    }
    assert!(slowest > 2.9 && fastest < 3.1, "3 rad/s all the way round: {slowest}..{fastest}");
}

/// Switching a motor on moves a mechanism that had gone to sleep.
#[test]
fn a_motor_wakes_a_sleeping_mechanism() {
    let mut e = floor();
    let app = &mut e.app;
    let (chassis, pins) = build_rover(app, [0.0, 0.03]);
    for pin in pins {
        call(app, "build.motor", json!({"anchor": pin, "on": false}));
    }
    step(app, 300);
    assert_eq!(body(app, chassis)["sleeping"], true, "{}", body(app, chassis));
    let from = pos(app, chassis);
    drive(app, pins, -5.0);
    step(app, 60);
    let to = pos(app, chassis);
    assert!(to[0] > from[0] + 0.05, "it drove off: {from:?} -> {to:?}");
}

/// A gear dropped flat on its teeth stays where it lands and comes to rest. It lands on two
/// teeth at once: solved one after the other with a single sweep, the first tooth took the whole
/// hit, the gear span and rolled off (27 cm for the big gear) and then rocked for ever.
#[test]
fn a_dropped_gear_stays_where_it_lands() {
    for kind in ["gear_12", "gear_20", "gear_32"] {
        for height in [0.05, 0.1] {
            let mut e = floor();
            let app = &mut e.app;
            let gear = spawn(app, kind, [0.0, height], 1);
            step(app, 240);
            let at = pos(app, gear);
            assert!(at[0].abs() < 0.005, "{kind} from {height} m rolled to {at:?}");
            assert_eq!(body(app, gear)["sleeping"], true, "{kind} from {height} m: {}", body(app, gear));
        }
    }
}

/// Every part is hardened: soft CCD on its body, and a cooked collider without its holes.
#[test]
fn parts_are_solid_and_swept() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 1);
    let marble = spawn(app, "marble", [0.1, 0.2], 0);
    let kit = app.world.find_by_name("gear_20b")[0];
    let st = call(app, "build.state", json!({}));
    let mut all: Vec<Entity> = st["parts"].as_array().unwrap().iter().map(|p| ent(&p["entity"])).collect();
    all.extend([marble, kit]);
    let mut cooked = 0;
    for p in all {
        let c =
            call(app, "entity.get", json!({"entity": p, "components": ["physics.RigidBody", "physics.Collider"]}))["components"].clone();
        assert_eq!(f(&c["physics.RigidBody"]["soft_ccd"]), gravivarg::build::SOFT_CCD, "{p}: {c}");
        if let Some(asset) = c["physics.Collider"]["shape"].get("asset") {
            assert_eq!(asset["solid"], true, "{p}: {c}");
            cooked += 1;
        }
    }
    assert!(cooked >= 8, "the kit's gears and rods are cooked parts: {cooked}");
}

/// A hand pressing down on a stack of rods as hard as it can (it used to crush the rods a
/// centimetre into each other, where they stayed): the stack gives a little while it is
/// pressed and is whole again when the hand lets go.
#[test]
fn a_hand_pressing_on_a_stack_does_not_crush_it() {
    let mut e = floor();
    let app = &mut e.app;
    for (kind, y) in [("rod_11", 0.007), ("rod_7", 0.02), ("rod_5", 0.033)] {
        spawn(app, kind, [0.0, y], 0);
        step(app, 30);
    }
    step(app, 30);
    assert_eq!(stuck(app).0, 0);
    let rod = parts(app, "rod_5")[0];
    let top = pos(app, rod)[1];
    appear(app, 1, [0.0, top + 0.03]);
    call(app, "hand.move", json!({"player": 1, "to": [0.0, -0.05]}));
    let (hit, _) = watch(app, 30);
    let (pressed, _) = watch(app, 90);
    assert!(hit < 0.003 && pressed < 0.001, "the hand's hit pushed parts {hit} m into each other, its press {pressed} m");
    assert!(hand_pos(app, 1)[1] > top, "the hand stays on top of the stack: {:?}", hand_pos(app, 1));
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    let (after, longest) = watch(app, 120);
    assert!(after < 0.0005 && longest <= 1, "let go: {after} m, stuck for {longest} ticks in a row");
    assert_eq!(stuck(app).0, 0);
}

/// The same with a held gear pushed into the kit: the parts under it are squeezed for a few
/// ticks at most and nothing stays stuck (this left 33 pairs of parts 8 mm inside each other).
#[test]
fn a_part_pushed_into_the_kit_comes_out_again() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 120);
    let gear = parts(app, "gear_20")[0];
    let rod = parts(app, "rod_11")[0];
    let at = pos(app, rod);
    pick(app, 1, gear);
    go(app, 1, [at[0], at[1] + 0.06], 90);
    call(app, "hand.move", json!({"player": 1, "to": [at[0], -0.05]}));
    let (hit, _) = watch(app, 60);
    let (pressed, _) = watch(app, 60);
    assert!(hit < 0.005 && pressed < 0.0015, "pushed in: {hit} m at the hit, {pressed} m while pressing");
    call(app, "hand.grab", json!({"player": 1, "on": false}));
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    let (after, longest) = watch(app, 120);
    assert!(after < 0.0005 && longest <= 1, "let go: {after} m, stuck for {longest} ticks in a row");
    assert_eq!(stuck(app).0, 0);
}

/// Eighteen parts of every kind dropped in a heap, and parts dropped on a marble pile: they
/// land on each other, nothing ends up inside anything, and the heap goes to sleep.
#[test]
fn a_heap_of_parts_settles() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 60);
    let kinds = ["gear_12", "rod_5", "wheel", "gear_20", "crank", "rod_7", "marble", "gear_32", "rod_11"];
    let mut heap = 0;
    for i in 0..27 {
        // The long rods and the big gear find no room in this grid: the rest falls in a heap.
        let at = [-0.16 + 0.04 * (i % 9) as f32, 0.06 + 0.07 * (i / 9) as f32];
        heap += app.call("build.spawn", json!({"kind": kinds[(i * 4) % 9], "pos": at, "layer": 1})).is_ok() as u32;
    }
    assert_eq!(heap, 18);
    let (worst, longest) = watch(app, 300);
    assert!(worst < 0.001 && longest <= 1, "heap: deepest overlap {worst} m, stuck for {longest} ticks in a row");
    step(app, 300);
    assert_eq!((stuck(app).0, call(app, "physics.stats", json!({}))["awake"].clone()), (0, json!(0)), "the heap is at rest");

    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 90);
    pour_marbles(app);
    for (kind, at) in [("gear_32", [-0.1, 0.25]), ("rod_11", [0.05, 0.2]), ("wheel", [0.15, 0.25]), ("gear_12", [0.0, 0.28])] {
        spawn(app, kind, at, 3);
    }
    let (worst, longest) = watch(app, 300);
    assert!(worst < 0.0025 && longest <= 1, "on the marbles: deepest overlap {worst} m, stuck for {longest} ticks in a row");
    assert_eq!((stuck(app).0, call(app, "physics.stats", json!({}))["awake"].clone()), (0, json!(0)), "the pile is at rest");
}

/// A wheel (30 g) resting on a rod_11 (aluminium and 7.5 g then, steel and 21.8 g now) used to
/// sit 1.4 mm inside it, deeper than a layer change tolerates: it could not be snapped away and
/// back, nor handed to an identical rod on the next layer. It rests on the rod, and each of those
/// snaps goes through.
#[test]
fn a_heavy_part_rests_on_a_light_one() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    let rod = spawn(app, "rod_11", [-0.1, 0.006], 2);
    let wheel = spawn(app, "wheel", [-0.1, 0.034], 2);
    let (worst, longest) = watch(app, 180);
    let on = call(app, "physics.overlaps", json!({"entity": wheel, "min_depth": 0.0}));
    assert!(worst < 0.001 && longest <= 1, "landing: deepest overlap {worst} m, stuck for {longest} ticks in a row");
    assert!(f(&on["deepest"]) < STUCK, "the wheel rests on the rod, not in it: {on}");
    assert_eq!((body(app, wheel)["sleeping"].clone(), body(app, rod)["sleeping"].clone()), (json!(true), json!(true)));
    assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": 1}))["moved"], json!([wheel]));
    let back = call(app, "build.snap", json!({"entity": wheel, "delta": -1}));
    assert_eq!(back["moved"], json!([wheel]), "the rod it rested on is not in its way: {back}");
    spawn(app, "rod_11", [-0.1, 0.006], 3);
    step(app, 180);
    let over = call(app, "build.snap", json!({"entity": wheel, "delta": 1}));
    assert_eq!(over["moved"], json!([wheel]), "from one rod to the same rod a layer on: {over}");
    let (worst, longest) = watch(app, 60);
    assert!(worst < STUCK && longest == 0, "after the snaps: {worst} m, stuck for {longest} ticks");
}

/// A solid hand pressed on a part or a tool item on the bench, with the cursor at the part's
/// centre and then far below the bench (the hand's full force): the hand used to end up
/// wholly inside the wheel and the wheel 3.5 mm inside the bench, for as long as it pressed.
#[test]
fn a_pressing_hand_stays_out_of_what_it_presses() {
    for (name, radius) in [("wheel", 0.02), ("anchor_b", 0.004)] {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 61);
        let part = app.world.find_by_name(name)[0];
        let at = pos(app, part);
        appear(app, 1, [at[0], at[1] + radius + 0.03]);
        call(app, "hand.move", json!({"player": 1, "to": at}));
        let (hit, _) = watch(app, 60);
        call(app, "hand.move", json!({"player": 1, "to": [at[0], -0.2]}));
        let (pressed, _) = watch(app, 120);
        let (now, h) = (pos(app, part), hand_pos(app, 1));
        assert!(hit < 0.003 && pressed < 0.001, "{name}: the hand's hit pushed {hit} m deep, its press {pressed} m");
        assert_eq!(stuck(app).0, 0, "{name}");
        assert!(dist(now, h) > radius + gravivarg::hand::HAND_RADIUS - STUCK, "{name}: the hand is on it, not in it: {now:?} {h:?}");
        assert!(now[1] > radius - STUCK, "{name} is on the bench, not in it: {now:?}");
    }
}

/// A small item held by a hand that pushes it at the bench with all it has: the screw item
/// (2 g, retired in stage 7) used to end up with its centre under the bench top, 6 mm from a
/// hand that held it at 12.5 mm. An anchor (4 g, the lightest tool item since) gives a third of
/// a millimetre at most while it is pressed and lies on the bench once the hand lets go. The
/// things the hand tools use (0.4 to 1.7 g) are lighter than the physics holds apart from a
/// hand's 5 N (docs/systems/physics.md, mass ratios): pressed, they sink up to 3.4 mm into the
/// bench (a nut 3.2 mm, a weld rod 3.4); they stay on it, spring out within a tick of the hand
/// letting go (a weld rod 1 mm deep for that tick), and nothing stays in anything.
#[test]
fn a_held_item_pressed_on_the_bench_stays_out_of_it() {
    for (kind, rest) in [("anchor", 0.004), ("screw", 0.0015), ("bolt", 0.002), ("nut", 0.0026), ("weld_rod", 0.0015)] {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 61);
        appear(app, 1, [0.18, 0.08]);
        call(app, "hand.spawn", json!({"player": 1, "kind": kind}));
        step(app, 1);
        call(app, "hand.grab", json!({"player": 1}));
        step(app, 1);
        let item = ent(&hand(app, 1)["grip"]["target"]);
        let reach = dist(hand_pos(app, 1), pos(app, item));
        call(app, "hand.move", json!({"player": 1, "to": [0.17, -0.3]}));
        let (hit, longest) = watch(app, 40);
        let (pressed, _) = watch(app, 80);
        let (s, h) = (pos(app, item), hand_pos(app, 1));
        println!("PRESSED {kind}: hit {hit} m for {longest} ticks, pressed {pressed} m, centre {:.4} m", s[1]);
        if kind == "anchor" {
            assert!(hit < 0.003 && longest <= 2 && pressed < 0.001, "hit {hit} m for {longest} ticks, pressed {pressed} m");
            assert!(s[1] > rest - 0.001 && h[1] > gravivarg::hand::HAND_RADIUS, "both stay above the bench: {s:?} {h:?}");
            assert!((dist(s, h) - reach).abs() < 0.001, "the grip holds its distance: {} against {reach}", dist(s, h));
        } else {
            assert!(hit < 0.005 && pressed < 0.005 && s[1] > 0.0, "{kind}: hit {hit} m, pressed {pressed} m, centre at {s:?}");
        }
        call(app, "hand.materialize", json!({"player": 1, "on": false}));
        let (after, longest) = watch(app, 60);
        let s = pos(app, item);
        // Let go, a light one springs back out within a tick (a weld rod 1 mm deep for one).
        let most = if kind == "anchor" { 0.0005 } else { 0.002 };
        assert!(after < most && longest <= 1 && stuck(app).0 == 0, "{kind}: let go: {after} m, stuck for {longest} ticks in a row");
        if kind == "anchor" {
            assert!((s[1] - rest).abs() < STUCK, "the {kind} lies on the bench: {s:?}");
        } else {
            // The bolt (10 mm) lies across the gap between the wheel and the motor.
            assert!(s[1] > rest - STUCK, "the {kind} lies on the bench or on a part, not in it: {s:?}");
        }
    }
}

/// A solid hand swung down onto a tool item on the bench as fast as it goes: the item (2 to
/// 4 g) used to be driven through the bench, fell out of the workshop and was removed. From
/// 15 cm, as before the tool shelf came over the bench ([`without_the_shelf`]); the screw item
/// of 2 g was retired in stage 7, and the anchor (4 g) is the lightest tool item. The things
/// the hand tools use (0.4 to 1.7 g) stay on the bench and nothing is lost, but the hand
/// squeezes them (up to 6 mm, for up to 36 ticks while it presses): the mass ratio
/// docs/systems/physics.md warns of.
#[test]
fn a_hand_slammed_onto_a_tool_item_leaves_it_on_the_bench() {
    let cases = [("anchor_b", 0.015), ("anchor_b", 0.0), ("motor", 0.0), ("screw", 0.0), ("bolt", 0.0), ("nut", 0.0), ("weld_rod", 0.0)];
    for (name, dx) in cases {
        let mut e = engine(None);
        let app = &mut e.app;
        without_the_shelf(app);
        step(app, 61);
        let light = !name.starts_with("anchor") && name != "motor";
        if light {
            // In the gap between the rods and the wheel (a weld rod, longer, on the gears).
            let at = if name == "weld_rod" { [-0.03, 0.07] } else { [0.119, 0.012] };
            spawn(app, name, at, 0);
            step(app, 60);
        }
        let item = if light { *parts(app, name).last().unwrap() } else { app.world.find_by_name(name)[0] };
        let at = pos(app, item);
        let count = call(app, "build.state", json!({}))["parts"].as_array().unwrap().len();
        appear(app, 1, [at[0] + dx, 0.15]);
        call(app, "hand.move", json!({"player": 1, "to": [at[0] - 2.0 * dx, -0.2]}));
        let (worst, longest) = watch(app, 40);
        step(app, 110);
        assert!(app.world.is_alive(item), "{name} is still there");
        assert_eq!(call(app, "build.state", json!({}))["parts"].as_array().unwrap().len(), count, "no part was lost");
        let now = pos(app, item);
        println!("SLAMMED {name}: {worst} m deep, {longest} ticks in a row, now at {now:?}");
        assert!(now[1] > 0.0 && now[0].abs() < 0.25, "{name} is on the bench: {now:?}");
        if !light {
            assert!(worst < 0.003 && longest <= 2, "{name}: the blow pushed {worst} m deep for {longest} ticks in a row");
            assert_eq!(stuck(app).0, 0, "{name}");
        }
    }
}

/// A wheel held by a pin off its centre and pulled against the side board, the cursor far
/// beyond it: hand and wheel used to bounce 2 cm, four ticks a cycle, for as long as the
/// player pulled. They come to rest against the board.
#[test]
fn a_part_held_by_its_pin_rests_against_a_wall() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    let wheel = app.world.find_by_name("wheel")[0];
    let at = pos(app, wheel);
    let item = spawn(app, "anchor", [at[0] + 0.007, at[1]], 1);
    let used = call(app, "build.use", json!({"item": item}));
    assert_eq!(used["bodies"], json!([wheel]), "{used}");
    ghost_to_layer(app, 1, 1);
    appear(app, 1, [at[0] + 0.007, at[1]]);
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["pin"], used["entity"], "{}", hand(app, 1));
    go(app, 1, [0.15, 0.1], 60);
    call(app, "hand.move", json!({"player": 1, "to": [0.5, 0.1]}));
    let (worst, longest) = watch(app, 120);
    let xs: Vec<f32> = (0..8).map(|_| (step(app, 1), hand_pos(app, 1)[0]).1).collect();
    let swing = xs.iter().cloned().fold(f32::MIN, f32::max) - xs.iter().cloned().fold(f32::MAX, f32::min);
    assert!(swing < 0.0005, "the hand rests: it moved {swing} m in 8 ticks ({xs:?})");
    assert!(worst < 0.001 && longest <= 1, "deepest overlap {worst} m, stuck for {longest} ticks in a row");
    assert!(pos(app, wheel)[0] < 0.25 - 0.02 + STUCK, "the wheel is at the board, not in it: {:?}", pos(app, wheel));
}

// ------------------------------------------------------------------------------------ review
// Findings of the independent review of the workshop (layers, hand, tools), each with the case
// that failed.

/// A part snapped onto a pin is put exactly on the pin. That pose was tested only against the
/// parts of the pin's layer, so a gear resting on the floor with its bore 2.8 mm above a low
/// pin was seated with its teeth inside the floor (a body on every layer) and spun there for
/// ever. The snap is refused; carried down by a hand, the gear arrives without locking.
#[test]
fn a_seat_inside_the_floor_is_refused() {
    let mut e = floor();
    let app = &mut e.app;
    let ground = app.world.find_by_name("floor")[0];
    let peg = world_pin(app, "anchor", [0.0, 0.019], 0);
    let gear = spawn(app, "gear_20", [0.0, 0.023], 1);
    step(app, 120);
    let rest = *app.world.get::<Transform2D>(gear).unwrap();
    let above = rest.pos[1] - 0.019;
    assert!(above > 0.002 && above < gravivarg::build::LOCK_TOLERANCE, "the bore rests {above} m above the pin: within its reach");
    let err = app.call("build.snap", json!({"entity": gear, "delta": -1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([ground]), "seated, its teeth would be in the floor: {err}");
    let pose = *app.world.get::<Transform2D>(gear).unwrap();
    assert_eq!(
        (layer(app, gear), pose, pin(app, peg)["lock"].clone()),
        (Some(1), rest, json!(null)),
        "a refused snap leaves it where it was"
    );
    // The same through a hand: its snap is refused too.
    ghost_to_layer(app, 1, 1);
    pick(app, 1, gear);
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!(note(app, 1), format!("snap: blocked by {ground}"));
    assert_eq!((layer(app, gear), pin(app, peg)["lock"].clone()), (Some(1), json!(null)));
    // Carried down (hop) the gear changes layer as it is, in the hand; the pin, which would pull
    // it into the floor, does not take it.
    call(app, "hand.hop", json!({"delta": -1}));
    step(app, 1);
    assert_eq!((layer(app, gear), pin(app, peg)["lock"].clone()), (Some(0), json!(null)), "{}", note(app, 1));
    call(app, "hand.materialize", json!({"on": false}));
    let (worst, longest) = watch(app, 120);
    assert!(worst < STUCK && longest == 0, "nothing is in the floor: {worst} m, stuck for {longest} ticks");
    assert_eq!(body(app, gear)["sleeping"], json!(true), "the gear rests: {}", body(app, gear));
    // A pin 2 mm above the bore of a resting gear takes it as before: seated, it hangs clear.
    let high = world_pin(app, "anchor", [0.1, rest.pos[1] + 0.002], 2);
    let second = spawn(app, "gear_20", [0.1, 0.023], 3);
    step(app, 120);
    let moved = call(app, "build.snap", json!({"entity": second, "delta": -1}));
    assert_eq!(moved["locked"], json!([high]), "{moved}");
    let (worst, longest) = watch(app, 120);
    assert!(worst < STUCK && longest == 0, "on the high pin: {worst} m, stuck for {longest} ticks");
    assert!(dist(pos(app, second), [0.1, rest.pos[1] + 0.002]) < 0.0003, "it hangs on the pin: {:?}", pos(app, second));
}

/// The same in the workshop, as a player gets there without choosing a number: an anchor item
/// dropped on the bench and used there leaves a pin 3.9 mm above the bench; a rod lying on the
/// bench one layer on has its holes at 5 mm. Seated on the pin, the rod would be a millimetre
/// inside the bench.
#[test]
fn a_rod_on_the_bench_is_not_seated_into_it() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    let bench = app.world.find_by_name("bench")[0];
    let item = spawn(app, "anchor", [0.0, 0.006], 4);
    step(app, 60);
    let used = call(app, "build.use", json!({"item": item}));
    let peg = ent(&used["entity"]);
    let rod = spawn(app, "rod_5", [0.0, 0.0058], 5);
    step(app, 120);
    let (pin_y, rod_y) = (f(&pin(app, peg)["pos"][1]), pos(app, rod)[1]);
    assert!(pin_y < 0.0045 && rod_y > 0.0045 && rod_y - pin_y < gravivarg::build::LOCK_TOLERANCE, "pin at {pin_y}, rod at {rod_y}");
    let err = app.call("build.snap", json!({"entity": rod, "delta": -1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([bench]), "{err}");
    assert_eq!((layer(app, rod), pin(app, peg)["lock"].clone()), (Some(5), json!(null)));
    let (worst, longest) = watch(app, 60);
    assert!(worst < STUCK && longest == 0, "nothing is in the bench: {worst} m, stuck for {longest} ticks");
}

/// A player's cursor as `hand.state` reports it.
fn cursor(app: &mut App, player: u32) -> [f32; 2] {
    let c = hand(app, player)["cursor"].clone();
    [f(&c[0]), f(&c[1])]
}

/// A rod lying on the bench has its holes 5 mm above it and a hand is 6 mm in radius. The hand
/// had to fit on the pin it takes, so a pin on such a rod could not be taken at all ("grab:
/// nothing within reach", from 7.5 mm away). The hand goes as near to the pin as it fits and
/// holds it from there.
#[test]
fn a_hand_takes_a_pin_that_is_close_to_the_bench() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    let rod = spawn(app, "rod_5", [0.0, 0.0058], 2);
    step(app, 40);
    let item = spawn(app, "anchor", [0.0, 0.005], 3);
    let used = call(app, "build.use", json!({"item": item}));
    let peg = ent(&used["entity"]);
    assert_eq!(used["bodies"], json!([rod]), "{used}");
    let pin_at = |app: &mut App| [f(&pin(app, peg)["pos"][0]), f(&pin(app, peg)["pos"][1])];
    ghost_to_layer(app, 1, 3);
    appear(app, 1, [0.0, 0.0125]);
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    let h = hand(app, 1);
    assert_eq!((h["grip"]["target"].clone(), h["grip"]["pin"].clone()), (json!(rod), json!(peg)), "{h}");
    let (at, reach) = (hand_pos(app, 1), dist(hand_pos(app, 1), pin_at(app)));
    assert!(
        at[1] > gravivarg::hand::HAND_RADIUS - STUCK && reach < 0.0025,
        "above the bench, as near the pin as it fits: {at:?}, {reach} m"
    );
    // Dragged by the pin: the rod comes along, the pin keeps its place under the hand, and
    // nothing ends up in anything.
    call(app, "hand.move", json!({"player": 1, "to": [0.05, 0.1]}));
    let (worst, longest) = watch(app, 90);
    let (hp, pp) = (hand_pos(app, 1), pin_at(app));
    assert!(worst < 0.001 && longest <= 1, "deepest overlap {worst} m, stuck for {longest} ticks in a row");
    assert!((dist(hp, pp) - reach).abs() < 0.001 && dist(hp, [0.05, 0.1]) < 0.003, "hand {hp:?}, pin {pp:?}");
    assert!(pos(app, rod)[1] > 0.08, "the rod came along: {:?}", pos(app, rod));
    // Set down and let go: where it lies it is taken by the same pin again.
    go(app, 1, [0.0, 0.0125], 120);
    call(app, "hand.grab", json!({"player": 1, "on": false}));
    step(app, 90);
    assert!(pin_at(app)[1] < gravivarg::hand::HAND_RADIUS, "the rod lies on the bench again, its pin at {:?}", pin_at(app));
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["pin"], json!(peg), "{}", hand(app, 1));
    let (worst, longest) = watch(app, 30);
    assert!(worst < 0.001 && longest <= 1, "held again: {worst} m, stuck for {longest} ticks in a row");
    // In the open the hand still goes onto the pin itself.
    let mut e = space();
    let app = &mut e.app;
    let gear = spawn(app, "gear_32", [0.0, 0.1], 0);
    let item = spawn(app, "anchor", [0.02, 0.1], 1);
    let peg = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
    ghost_to_layer(app, 1, 1);
    appear(app, 1, [0.027, 0.104]);
    call(app, "hand.grab", json!({}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(gear));
    let pp = [f(&pin(app, peg)["pos"][0]), f(&pin(app, peg)["pos"][1])];
    assert!(dist(hand_pos(app, 1), pp) < 0.0005, "on the pin: {:?} against {pp:?}", hand_pos(app, 1));
}

/// Adjacent layers are 8 mm apart in depth and the camera looks at them in perspective: one
/// spot on the screen is up to 5 mm apart in world x/y on two neighbouring layers, more the
/// further from the middle of the board. A gear lined up on screen over a pin of the layer
/// below was further from it than the 3 mm a lock reached, went down without locking and fell.
#[test]
fn a_part_lined_up_on_screen_over_a_pin_locks_onto_it() {
    let mut widest = 0.0f32;
    for screen in [[0.8537f32, 0.7992f32], [0.14, 0.3], [0.88, 0.25], [0.5, 0.45]] {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 61);
        // The mouse rests on one spot of the screen: the cursor is where its ray meets the plane
        // of the hand's layer.
        call(app, "input.set_mouse", json!({"screen": screen}));
        step(app, 2);
        ghost_to_layer(app, 1, 2);
        step(app, 2);
        let below = cursor(app, 1);
        ghost_to_layer(app, 1, 3);
        step(app, 2);
        let above = cursor(app, 1);
        let apart = dist(below, above);
        widest = widest.max(apart);
        assert!(apart < gravivarg::build::LOCK_TOLERANCE - 0.0005, "screen {screen:?}: the layers are {apart} m apart on this ray");
        let peg = world_pin(app, "anchor", below, 2);
        let gear = spawn(app, "gear_12", above, 3);
        let moved = call(app, "build.snap", json!({"entity": gear, "delta": -1}));
        assert_eq!(moved["locked"], json!([peg]), "screen {screen:?}, {apart} m apart: {moved}");
        assert!(dist(pos(app, gear), below) < 1e-5, "seated on the pin: {:?} against {below:?}", pos(app, gear));
    }
    assert!(widest > 0.0035, "the test covers an offset wider than the old 3 mm: {widest}");
}

/// With a lock reaching 6 mm and holes 10 mm apart, two holes of a rod can both be within
/// reach of one pin: the nearer one goes on it.
#[test]
fn the_nearest_hole_goes_on_the_pin() {
    for (pin_x, hole) in [(0.0045f32, 0.0f32), (0.0055, 0.01), (-0.0145, -0.01), (0.0241, 0.02)] {
        let mut e = space();
        let app = &mut e.app;
        let peg = world_pin(app, "anchor", [pin_x, 0.1], 0);
        let rod = spawn(app, "rod_5", [0.0, 0.1], 1);
        let moved = call(app, "build.snap", json!({"entity": rod, "delta": -1}));
        assert_eq!(moved["locked"], json!([peg]), "pin at {pin_x}: {moved}");
        assert_eq!(pin(app, peg)["lock"]["socket"], json!([hole, 0.0]), "pin at {pin_x}");
        assert!(dist(pos(app, rod), [pin_x - hole, 0.1]) < 1e-5, "pin at {pin_x}: seated at {:?}", pos(app, rod));
    }
    // Two holes over two pins: both lock where they are, nothing is seated.
    let mut e = space();
    let app = &mut e.app;
    let (a, b) = (world_pin(app, "anchor", [-0.019, 0.1], 0), world_pin(app, "anchor", [0.021, 0.1], 0));
    let rod = spawn(app, "rod_5", [0.0, 0.1], 1);
    let moved = call(app, "build.snap", json!({"entity": rod, "delta": -1}));
    assert_eq!(moved["locked"], json!([a, b]), "{moved}");
    assert_eq!(
        (pin(app, a)["lock"]["socket"].clone(), pin(app, b)["lock"]["socket"].clone()),
        (json!([-0.02f32, 0.0]), json!([0.02f32, 0.0]))
    );
    assert_eq!(pos(app, rod), [0.0, 0.1]);
    // The first pin pulls the rod 1 mm onto its hole; the second, 1 mm off its own hole too
    // (the pins are exactly 40 mm apart), is then on its hole as well: both locks are closed,
    // and they stay closed.
    let (worst, longest) = watch(app, 120);
    assert!(worst < STUCK && longest == 0, "{worst} m, {longest} ticks");
    for p in [a, b] {
        assert!(lock_gap(app, p) < 1e-4, "{p}: {} m from its hole", lock_gap(app, p));
    }
}

/// How far a locked pin is from the hole it holds (world, m).
fn lock_gap(app: &mut App, peg: Entity) -> f32 {
    let p = pin(app, peg);
    let part = ent(&p["lock"]["part"]);
    let s = [f(&p["lock"]["socket"][0]), f(&p["lock"]["socket"][1])];
    let (c, r) = (pos(app, part), rot(app, part));
    let hole = [c[0] + s[0] * r.cos() - s[1] * r.sin(), c[1] + s[0] * r.sin() + s[1] * r.cos()];
    dist(hole, [f(&p["pos"][0]), f(&p["pos"][1])])
}

/// A rod snapped onto two pins, the second a few millimetres off the hole the first one leaves
/// over it: both locked, the two joints turned the rod about one pin and into the rod beside it
/// (5 mm off: 7 mm deep, for good). The second pin now takes the rod only if it is on that hole
/// or within `MESH_REACH` of it (then it moves onto the hole, and the snap lists it as nudged).
#[test]
fn a_second_pin_locks_only_on_its_hole() {
    use gravivarg::build::MESH_REACH;
    for (off, both) in [(0.005f32, false), (0.0029, false), (MESH_REACH + 0.0003, false), (0.0015, true), (0.0, true)] {
        let mut e = space();
        let app = &mut e.app;
        let side = spawn(app, "rod_7", [-0.045, 0.005], 3);
        let a = world_pin(app, "anchor", [0.0, 0.0156], 3);
        let b = world_pin(app, "anchor", [0.01, 0.0156 + off], 3);
        let rod = spawn(app, "rod_5", [0.0, 0.0156], 4);
        assert_eq!(stuck(app).0, 0);
        let moved = call(app, "build.snap", json!({"entity": rod, "delta": -1}));
        let (worst, longest) = watch(app, 240);
        assert!(worst < STUCK && longest == 0, "B {off} m off: {worst} m deep into the rod beside it ({side}), {longest} ticks: {moved}");
        assert!(rot(app, rod).abs() < 1e-3, "B {off} m off: the rod turned {}", rot(app, rod));
        if both {
            assert_eq!(moved["locked"], json!([a, b]), "B {off} m off: {moved}");
            assert_eq!(moved["nudged"], if off > 0.0 { json!([b]) } else { json!([]) }, "B {off} m off: {moved}");
            assert!(lock_gap(app, b) < 1e-4, "B {off} m off: {} m from its hole", lock_gap(app, b));
        } else {
            assert_eq!(moved["locked"], json!([a]), "B {off} m off: {moved}");
            assert_eq!(pin(app, b)["lock"], json!(null));
            assert!(dist(pin_at(app, b), [0.01, 0.0156 + off]) < 1e-6, "B stays where it was put: {:?}", pin_at(app, b));
        }
        assert!(lock_gap(app, a) < 1e-4, "B {off} m off: A is {} m from its hole", lock_gap(app, a));
    }
    // Through a hand: held on layer 4 and snapped down (Z), the same.
    let mut e = space();
    let app = &mut e.app;
    spawn(app, "rod_7", [-0.045, 0.005], 3);
    let a = world_pin(app, "anchor", [0.0, 0.0156], 3);
    let b = world_pin(app, "anchor", [0.01, 0.0185], 3);
    let rod = spawn(app, "rod_5", [0.0, 0.04], 4);
    ghost_to_layer(app, 1, 4);
    pick(app, 1, rod);
    carry(app, 1, rod, [0.0, 0.0156]);
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!(note(app, 1), "snap: moved 1, locked 1, released 0");
    assert_eq!((pin(app, a)["lock"]["part"].clone(), pin(app, b)["lock"].clone()), (json!(rod), json!(null)));
    let (worst, longest) = watch(app, 120);
    assert!(worst < STUCK && longest == 0, "held: {worst} m, {longest} ticks");
}

/// A second pin that fits no hole used to take the rod too: the two holes 20 mm apart on pins
/// 12 mm apart, one lock left 8 mm open for good and the rod fixed instead of turning. A rod
/// over two pins now locks on the nearest pair, and on a second pin only where its hole is; every
/// lock it has is closed, and on one pin it turns.
#[test]
fn a_pin_that_fits_no_hole_does_not_take_the_rod() {
    // (pin B's x, where the rod comes from, the pins that lock, B moved onto a hole).
    // The re-check's case had B at 12 mm: seated on B, A is then exactly MESH_REACH off a hole.
    let cases: [(f32, [f32; 2], &[usize], bool); 4] = [
        (0.0125, [-0.0045, 0.1], &[1], false), // B's hole (3 mm) is nearer than A's (4.5 mm); A is then 2.5 mm off a hole
        (0.014, [0.0, 0.105], &[0], false),    // seated on A; B is 4 mm off the next hole
        (0.0085, [0.0, 0.1], &[0, 1], true),   // seated on A; B 1.5 mm off a hole gives to it
        (0.0205, [-0.0045, 0.1], &[0, 1], true), // A first (4.5 mm against 5), B 0.5 mm off
    ];
    for (bx, from, want, gave) in cases {
        let mut e = space();
        let app = &mut e.app;
        let pins = [world_pin(app, "anchor", [0.0, 0.1], 0), world_pin(app, "anchor", [bx, 0.1], 0)];
        let rod = spawn(app, "rod_5", from, 1);
        let moved = call(app, "build.snap", json!({"entity": rod, "delta": -1}));
        let locked: Vec<Entity> = want.iter().map(|&i| pins[i]).collect();
        assert_eq!(moved["locked"], json!(locked), "B at {bx}, rod from {from:?}: {moved}");
        assert_eq!(moved["nudged"], if gave { json!([pins[1]]) } else { json!([]) }, "B at {bx}: {moved}");
        // A rod seated on one pin is on it at once; one over two pins is pulled onto both.
        step(app, 30);
        for &p in &locked {
            assert!(lock_gap(app, p) < 2e-4, "B at {bx}: {p} is {} m from its hole", lock_gap(app, p));
        }
        // Spun: on one pin the rod turns about it, its hole staying on the pin (2 rad/s about the
        // centre is 0.7 rad/s about an end hole); on two it holds.
        call(app, "physics.set_velocity", json!({"entity": rod, "angvel": 2.0}));
        step(app, 30);
        for &p in &locked {
            assert!(lock_gap(app, p) < 5e-4, "B at {bx}, spun: {p} is {} m from its hole", lock_gap(app, p));
        }
        if locked.len() == 1 {
            assert!(rot(app, rod).abs() > 0.25, "B at {bx}: the rod turns on its pin: {}", rot(app, rod));
        } else {
            assert!(rot(app, rod).abs() < 0.01, "B at {bx}: the rod is held by two pins: {}", rot(app, rod));
        }
    }
}

/// In the corners of the board one spot of the screen is up to 5 mm apart on two neighbouring
/// layers. A gear lined up on screen over pin A of the layer below, with another free pin B
/// 8 mm from A toward the middle of the board (3.2 mm from the gear in world x/y, against A's
/// 4.75 mm), used to lock onto B. The pin it is lined up with on screen wins, through
/// `build.snap` and through a hand and Z; a rod's end hole 5 mm off in a corner locks too.
#[test]
fn a_part_lined_up_on_screen_in_a_corner_locks_onto_that_pin() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    call(app, "snapshot.save", json!({"slot": "start"}));
    let ray = |app: &mut App, screen: [f32; 2]| {
        call(app, "input.set_mouse", json!({"screen": screen}));
        step(app, 2);
        ghost_to_layer(app, 1, 6);
        step(app, 2);
        let below = cursor(app, 1);
        ghost_to_layer(app, 1, 7);
        step(app, 2);
        (below, cursor(app, 1))
    };
    let (below, above) = ray(app, [0.94, 0.877]);
    let apart = dist(below, above);
    assert!(apart > 0.0047, "a bottom corner: the layers are {apart} m apart");
    let toward = [(above[0] - below[0]) / apart, (above[1] - below[1]) / apart];
    let a = world_pin(app, "anchor", below, 6);
    let b = world_pin(app, "anchor", [below[0] + 0.008 * toward[0], below[1] + 0.008 * toward[1]], 6);
    call(app, "snapshot.save", json!({"slot": "corner"}));
    let gear = spawn(app, "gear_12", above, 7);
    let moved = call(app, "build.snap", json!({"entity": gear, "delta": -1}));
    assert_eq!(moved["locked"], json!([a]), "{moved}");
    assert!(dist(pos(app, gear), below) < 1e-5, "seated on A: {:?} against {below:?}", pos(app, gear));
    // A hand carries the gear there on layer 7 and Z snaps it down.
    call(app, "snapshot.load", json!({"slot": "corner"}));
    let gear = spawn(app, "gear_12", [0.17, 0.03], 7);
    step(app, 30);
    pick(app, 1, gear);
    carry(app, 1, gear, above);
    tap(app, "z");
    assert_eq!(note(app, 1), "snap: moved 1, locked 1, released 0");
    assert_eq!((pin(app, a)["lock"]["part"].clone(), pin(app, b)["lock"].clone()), (json!(gear), json!(null)));
    // A rod_5's end hole lined up 5 mm off, further into the bottom right corner.
    call(app, "snapshot.load", json!({"slot": "start"}));
    let (below, above) = ray(app, [0.96, 0.9]);
    let apart = dist(below, above);
    assert!(apart > 0.0049, "the bottom right corner: {apart} m");
    let peg = world_pin(app, "anchor", below, 6);
    let rod = spawn(app, "rod_5", [above[0] - 0.02, above[1]], 7);
    let moved = call(app, "build.snap", json!({"entity": rod, "delta": -1}));
    assert_eq!(moved["locked"], json!([peg]), "{moved}");
    assert_eq!(pin(app, peg)["lock"]["socket"], json!([0.02f32, 0.0]));
    assert!(lock_gap(app, peg) < 1e-5, "{}", lock_gap(app, peg));
}

// ------------------------------------------------------------------------------------ devices
// The local player's hand driven the way a player drives it: mouse and keys through
// `hand::device_binder` (`input.set_mouse`, `input.press`), not `hand.*`.

/// Put the mouse over world point `at` of the board plane (layer 0).
fn mouse_to(app: &mut App, at: [f32; 2]) {
    call(app, "input.set_mouse", json!({"world": at}));
}

/// Press a key or a mouse button for one tick and run that tick.
fn tap(app: &mut App, key: &str) {
    call(app, "input.press", json!({"key": key, "ticks": 1}));
    step(app, 1);
}

/// One player's session with mouse and keys only: every binding of the device table.
fn device_session(app: &mut App) {
    let part = app.world.find_by_name("wheel")[0];
    let at = pos(app, part);
    // The cursor is the point under the mouse on the plane of the hand's layer.
    mouse_to(app, [at[0], at[1] + 0.05]);
    step(app, 2);
    assert!(dist(cursor(app, 1), [at[0], at[1] + 0.05]) < 1e-4, "{:?}", cursor(app, 1));
    assert_eq!(hand(app, 1)["solid"], false, "a ghost until the right button goes down");
    // Right button held: a physical hand. It comes down onto the wheel with the mouse.
    call(app, "input.press", json!({"key": "mouse_right"}));
    step(app, 2);
    assert_eq!((hand(app, 1)["solid"].clone(), hand(app, 1)["held"].clone()), (json!(true), json!(["materialize"])));
    let top = clear_above(app, part, at[0]);
    mouse_to(app, [at[0], top]);
    step(app, 30);
    // Left button held: grab.
    call(app, "input.press", json!({"key": "mouse_left"}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(part), "{}", hand(app, 1));
    // One wheel notch: hand and part go one layer up, and the cursor is where the same mouse
    // ray meets the new layer's plane.
    let before = cursor(app, 1);
    call(app, "input.set_mouse", json!({"wheel": [0.0, 1.0]}));
    step(app, 2);
    assert_eq!(
        (hand(app, 1)["layer"].clone(), layer(app, part), note(app, 1)),
        (json!(1), Some(1), "hop: layer 1 with 1 held".to_string())
    );
    let shift = dist(before, cursor(app, 1));
    assert!(shift > 0.0005 && shift < gravivarg::build::LOCK_TOLERANCE, "the cursor moved {shift} m along the ray");
    // Keys: T / R turn the grip, Q / E hop, Z snaps the part a layer down and lets go.
    tap(app, "t");
    assert_eq!(note(app, 1), "turn: 15 degrees");
    tap(app, "r");
    assert_eq!(note(app, 1), "turn: -15 degrees");
    tap(app, "q");
    assert_eq!((hand(app, 1)["layer"].clone(), layer(app, part)), (json!(0), Some(0)), "{}", note(app, 1));
    tap(app, "e");
    assert_eq!((hand(app, 1)["layer"].clone(), layer(app, part)), (json!(1), Some(1)), "{}", note(app, 1));
    tap(app, "z");
    assert_eq!(
        (note(app, 1), layer(app, part), hand(app, 1)["grip"].clone()),
        ("snap: moved 1, locked 0, released 0".to_string(), Some(0), json!(null))
    );
    // X: the hand goes back down to the wheel's layer, grabs it again (a new press of the left
    // button) and snaps it a layer up: the wheel goes alone, the hand stays and lets go.
    call(app, "input.release", json!({"key": "mouse_left"}));
    step(app, 1);
    tap(app, "q");
    assert_eq!(hand(app, 1)["layer"], json!(0), "{}", note(app, 1));
    call(app, "input.press", json!({"key": "mouse_left"}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(part), "{}", hand(app, 1));
    tap(app, "x");
    assert_eq!(
        (note(app, 1), layer(app, part), hand(app, 1)["layer"].clone(), hand(app, 1)["grip"].clone()),
        ("snap: moved 1, locked 0, released 0".to_string(), Some(1), json!(0), json!(null))
    );
    // Both buttons up: a ghost again, on the board's layer. B spawns an anchor item at the
    // ghost; it drops onto the bench, the solid hand comes down on it, grabs it and carries it
    // up, F uses it there: a pin.
    call(app, "input.release", json!({"key": "mouse_left"}));
    call(app, "input.release", json!({"key": "mouse_right"}));
    step(app, 2);
    assert_eq!((hand(app, 1)["solid"].clone(), hand(app, 1)["held"].clone()), (json!(false), json!([])));
    assert_eq!(hand(app, 1)["layer"], json!(0), "{}", note(app, 1));
    mouse_to(app, [0.215, 0.2]);
    step(app, 2);
    tap(app, "b");
    assert!(note(app, 1).starts_with("spawn: anchor "), "{}", note(app, 1));
    let item = *parts(app, "anchor").last().unwrap();
    step(app, 60);
    let x = pos(app, item)[0];
    let top = clear_above(app, item, x);
    mouse_to(app, [x, top + 0.02]);
    step(app, 1);
    call(app, "input.press", json!({"key": "mouse_right"}));
    step(app, 2);
    mouse_to(app, [x, top]);
    step(app, 30);
    call(app, "input.press", json!({"key": "mouse_left"}));
    step(app, 1);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(item), "{}", hand(app, 1));
    mouse_to(app, [0.215, 0.1]);
    step(app, 40);
    tap(app, "f");
    assert!(note(app, 1).starts_with("use: anchor "), "{}", note(app, 1));
    let st = call(app, "build.state", json!({}));
    let pins = st["anchors"].as_array().unwrap();
    assert_eq!(pins.len(), 1, "{st}");
    // Delete removes the pin under the hand; with nothing there it says what it needs.
    mouse_to(app, [f(&pins[0]["pos"][0]), f(&pins[0]["pos"][1])]);
    step(app, 20);
    tap(app, "delete");
    assert!(note(app, 1).starts_with("delete: connector "), "{}", note(app, 1));
    tap(app, "backspace");
    assert_eq!(note(app, 1), "delete: hold a part, or point at a pin, screw or weld");
    call(app, "input.release", json!({"all": true}));
    step(app, 2);
    // The number row and the letters the kind files state (`meta.kind.key`: B M N W S O U)
    // spawn parts, tool items, tools and consumables at the ghost.
    let cat = call(app, "build.catalog", json!({}));
    let keyed: Vec<(String, String)> = cat["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|k| Some((k["key"].as_str()?.to_string(), k["kind"].as_str()?.to_string())))
        .collect();
    let keys: Vec<&str> = keyed.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["1", "2", "3", "4", "5", "6", "7", "8", "9", "b", "m", "n", "w", "s", "0", "o", "u"], "{cat}");
    for (i, (key, kind)) in keyed.iter().map(|(k, n)| (k.as_str(), n.as_str())).enumerate() {
        let had = parts(app, kind).len();
        mouse_to(app, [-0.2 + 0.026 * i as f32, 0.25]);
        step(app, 1);
        tap(app, key);
        assert!(parts(app, kind).len() > had, "{key} spawns a {kind}: {}", note(app, 1));
        step(app, 40);
    }
}

/// The user's controls, never driven by a test before: the right button materializes for as
/// long as it is held, the left one grabs, the wheel and Q / E hop, Z / X snap, R / T turn, F
/// uses, Delete deletes, the number row spawns. Recorded and replayed, the session reproduces
/// its state hash.
#[test]
fn a_hand_driven_by_mouse_and_keys() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    let start = app.snapshot().unwrap();
    let t0 = app.world.tick;
    call(app, "input.record", json!({"action": "start", "name": "devices"}));
    device_session(app);
    let rec = call(app, "input.record", json!({"action": "stop", "include": true}))["recording"].clone();
    let (h1, ticks) = (app.state_hash_hex(), app.world.tick - t0);
    // The same device input again from the same snapshot.
    app.restore(&start).unwrap();
    call(app, "input.record", json!({"action": "start", "name": "devices"}));
    device_session(app);
    call(app, "input.record", json!({"action": "stop"}));
    assert_eq!(app.state_hash_hex(), h1, "the same mouse and keys give another state");
    // Replayed: no device at all, only the recorded input.
    app.restore(&start).unwrap();
    call(app, "input.replay", json!({"recording": rec}));
    step(app, ticks);
    assert_eq!(app.state_hash_hex(), h1, "replay diverged");
}

/// The device binder remembered the cursor it had last sent in a variable of its own, outside
/// the world. After a snapshot was restored that memory was of another time: with the mouse at
/// rest, a hop no longer moved the cursor to where the mouse ray meets the new layer, and the
/// same snapshot with the same device input gave two different states.
#[test]
fn the_device_binder_keeps_nothing_outside_the_world() {
    let mut e = engine(None);
    let app = &mut e.app;
    call(app, "input.set_mouse", json!({"screen": [0.7, 0.4]}));
    step(app, 2);
    let (still, on0) = (app.snapshot().unwrap(), cursor(app, 1));
    let hop = |app: &mut App| {
        tap(app, "e");
        step(app, 3);
        (app.state_hash_hex(), hand(app, 1)["layer"].clone(), cursor(app, 1))
    };
    let first = hop(app);
    assert_eq!(first.1, json!(1));
    assert!(dist(first.2, on0) > 0.001, "on layer 1 the mouse ray meets another point: {:?} against {on0:?}", first.2);
    for again in 0..2 {
        app.restore(&still).unwrap();
        assert_eq!(hop(app), first, "run {again} after a restore: same snapshot, same mouse and keys");
    }
    // A cursor an agent set is not the device's: a hop leaves it where it is.
    app.restore(&still).unwrap();
    call(app, "hand.move", json!({"to": [0.05, 0.1]}));
    step(app, 1);
    tap(app, "e");
    step(app, 3);
    assert_eq!((hand(app, 1)["layer"].clone(), cursor(app, 1)), (json!(1), [0.05, 0.1]));
}

/// Send wheel movements through the device, one a tick.
fn wheel(app: &mut App, amounts: &[f32]) {
    for a in amounts {
        call(app, "input.set_mouse", json!({"wheel": [0.0, a]}));
        step(app, 1);
    }
}

fn hand_layer(app: &mut App, player: u32) -> i64 {
    hand(app, player)["layer"].as_i64().unwrap()
}

/// The wheel hopped a layer on every tick with any wheel movement: a third of a notch spread
/// over five ticks took the hand from layer 0 to layer 5, and a trackpad or touch-mouse swipe
/// (many small movements, more while it coasts) sent the hand, and what it held, across all
/// layers. One wheel gesture (movements at most 8 ticks apart) hops one layer.
#[test]
fn the_wheel_hops_one_layer_a_gesture() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    call(app, "input.set_mouse", json!({"screen": [0.5, 0.3]}));
    step(app, 2);
    // A third of a notch in five small movements: one hop, at the first of them.
    wheel(app, &[0.1]);
    assert_eq!((hand_layer(app, 1), note(app, 1)), (1, "hop: layer 1".to_string()));
    wheel(app, &[0.1, 0.05, 0.05, 0.02]);
    assert_eq!(hand_layer(app, 1), 1, "{}", hand(app, 1));
    // However long the swipe coasts, and whichever way it wobbles.
    wheel(app, &[0.5; 40]);
    wheel(app, &[-0.2, 0.3, -0.1]);
    assert_eq!(hand_layer(app, 1), 1, "one swipe, one layer");
    // The wheel rests: the gesture is over and leaves nothing on the hand.
    let he = hand_entity(app, 1);
    let gesture =
        |app: &mut App| call(app, "entity.get", json!({"entity": he, "components": ["hand.Scroll"]}))["components"]["hand.Scroll"].clone();
    assert!(gesture(app).is_object(), "{}", gesture(app));
    step(app, 10);
    assert_eq!(gesture(app), json!(null));
    // A notched wheel: a notch after a rest is a hop, whatever number the platform gives a notch
    // (0.1 for a slow one on macOS, 4 on Windows, 0.04 in a browser on macOS).
    for (amount, to) in [(1.0, 2), (0.1, 3), (4.0, 4), (-3.0, 3), (-0.04, 2)] {
        wheel(app, &[amount]);
        assert_eq!(hand_layer(app, 1), to, "a notch of {amount}");
        step(app, 10);
    }
    // Notches without a rest between them are one gesture, however long it lasts.
    for _ in 0..6 {
        wheel(app, &[1.0]);
        step(app, 6);
    }
    assert_eq!(hand_layer(app, 1), 3, "{}", hand(app, 1));
    step(app, 10);
    // The limit (workshop.md): movements 8 ticks apart are one gesture, 9 ticks apart two.
    wheel(app, &[1.0]);
    step(app, 7);
    wheel(app, &[1.0]);
    assert_eq!(hand_layer(app, 1), 4, "8 ticks apart: {}", hand(app, 1));
    step(app, 10);
    wheel(app, &[-1.0]);
    step(app, 8);
    wheel(app, &[-1.0]);
    assert_eq!(hand_layer(app, 1), 2, "9 ticks apart: {}", hand(app, 1));
    step(app, 10);
    wheel(app, &[1.0]);
    assert_eq!(hand_layer(app, 1), 3);
    step(app, 10);
    // A gesture is simulation state: a snapshot taken in the middle of one goes on the same way.
    wheel(app, &[0.4, 0.3]);
    let mid = app.snapshot().unwrap();
    wheel(app, &[0.2, 0.2, 0.2]);
    let (straight, went_to) = (app.state_hash_hex(), hand_layer(app, 1));
    app.restore(&mid).unwrap();
    wheel(app, &[0.2, 0.2, 0.2]);
    assert_eq!((app.state_hash_hex(), hand_layer(app, 1), went_to), (straight, 4, 4));

    // With a part in the hand: a decaying swipe of 1.4 notches used to carry it to layer 7.
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 61);
    let part = app.world.find_by_name("wheel")[0];
    pick(app, 1, part);
    wheel(app, &[0.2, 0.4, 0.3, 0.2, 0.1, 0.1, 0.05, 0.05, 0.02, 0.01]);
    assert_eq!((hand_layer(app, 1), layer(app, part), note(app, 1)), (1, Some(1), "hop: layer 1 with 1 held".to_string()));
    // Through the API a hop is a hop, gesture or not.
    call(app, "hand.hop", json!({"delta": 1}));
    call(app, "hand.hop", json!({"delta": 1}));
    step(app, 1);
    assert_eq!((hand_layer(app, 1), layer(app, part)), (3, Some(3)));
    // The action takes any amount, from anyone; two in one tick are one gesture.
    step(app, 10);
    let far = json!({"name": "scroll", "value": -1e30});
    call(app, "input.player", json!({"player": 1, "actions": [far, far]}));
    step(app, 1);
    assert_eq!((hand_layer(app, 1), layer(app, part)), (2, Some(2)), "{}", hand(app, 1));
    call(app, "input.player", json!({"player": 1, "actions": [{"name": "scroll", "value": 0.0}]}));
    step(app, 1);
    assert_eq!(hand_layer(app, 1), 2);
}

// ------------------------------------------------------------------------------------ gears

fn rot(app: &App, e: Entity) -> f32 {
    app.world.get::<Transform2D>(e).unwrap_or_else(|| panic!("{e} has no pose")).rot
}

fn pin_at(app: &mut App, peg: Entity) -> [f32; 2] {
    let p = pin(app, peg);
    [f(&p["pos"][0]), f(&p["pos"][1])]
}

/// A motor pin at [0, 0.1] with gear `ka` on it, an anchor pin `d` to its right, and gear `kb`
/// snapped down onto that pin from the layer in front. Returns the two gears, the anchor pin
/// and what the snap said.
fn gear_pair(app: &mut App, ka: &str, kb: &str, d: f32) -> (Entity, Entity, Entity, Result<Value, gv_core::ApiError>) {
    world_pin(app, "motor", [0.0, 0.1], 0);
    let a = spawn(app, ka, [0.0, 0.1], 1);
    call(app, "build.snap", json!({"entity": a, "delta": -1}));
    let peg = world_pin(app, "anchor", [d, 0.1], 0);
    let b = spawn(app, kb, [d, 0.1], 1);
    let snapped = app.call("build.snap", json!({"entity": b, "delta": -1}));
    (a, b, peg, snapped)
}

/// Five seconds with the motor on (3 rad/s): the driver's share of the motor's speed, the turn
/// of `driven` per turn of `driver`, and the deepest overlap seen.
fn run_gears(app: &mut App, driver: Entity, driven: Entity) -> (f32, f32, f32) {
    step(app, 60);
    let (a0, b0, mut deepest) = (rot(app, driver), rot(app, driven), 0.0f32);
    for _ in 0..30 {
        step(app, 10);
        deepest = deepest.max(stuck(app).1);
    }
    let (da, db) = (rot(app, driver) - a0, rot(app, driven) - b0);
    (da / 15.0, db / da, deepest)
}

/// Two gears meshed only when the second pin was put down, by eye, within about 2.5 mm of the
/// right distance, whose lower edge was the exact sum of the pitch radii. A pin 0.2 to 1 mm too
/// close was taken by the snap (the seat stopped at the first turn with less than 0.5 mm of
/// tooth inside tooth) and the motor then stood still; a pin 3 mm too far jammed on the tooth
/// tips. A seat is now clear of the neighbour's teeth, and the pin gives up to 2 mm so that the
/// two mesh.
#[test]
fn gears_mesh_when_their_pins_are_a_little_off() {
    let teeth = |k: &str| k[5..].parse::<f32>().unwrap();
    // Small drives large, large drives small; the pin from 1.5 mm too close to 4.4 mm too far.
    for (ka, kb) in [("gear_12", "gear_20"), ("gear_32", "gear_12"), ("gear_20", "gear_32")] {
        let nominal = (teeth(ka) + teeth(kb)) * 0.001;
        for off in [-1.5f32, -0.5, -0.2, 0.0, 1.5, 2.9, 3.3, 3.9, 4.4] {
            let at = format!("{ka} drives {kb}, the pin {off:+} mm off");
            let mut e = floor();
            let app = &mut e.app;
            let (a, b, peg, snapped) = gear_pair(app, ka, kb, nominal + off * 0.001);
            let snapped = snapped.unwrap_or_else(|e| panic!("{at}: {e}"));
            assert_eq!(snapped["locked"], json!([peg]), "{at}");
            // Within the range the pin stays; outside it goes to 0.2 mm or 2.5 mm past the sum.
            let now = (dist(pin_at(app, peg), [0.0, 0.1]) - nominal) * 1000.0;
            let (stays, to) = match off {
                x if x < -0.05 => (false, 0.2),
                x if x > 3.0 => (false, 2.5),
                x => (true, x),
            };
            assert_eq!(snapped["nudged"], if stays { json!([]) } else { json!([peg]) }, "{at}");
            assert!((now - to).abs() < 0.01, "{at}: the pin is {now} mm past the sum of the pitch radii");
            assert!(dist(pos(app, b), pin_at(app, peg)) < 1e-5, "{at}: the gear is on the pin");
            // Seated clear of the driver's teeth, and it runs: full speed, the right ratio, the
            // other way round, and no tooth stuck in a tooth.
            assert!(stuck(app).1 < 0.00003, "{at}: seated {} m inside", stuck(app).1);
            let (speed, ratio, deepest) = run_gears(app, a, b);
            assert!(speed > 0.98 && speed < 1.01, "{at}: the motor runs at {speed} of its speed");
            assert!((ratio * teeth(kb) / teeth(ka) + 1.0).abs() < 0.02, "{at}: ratio {ratio}");
            assert!(deepest < STUCK, "{at}: {deepest} m inside while running");
        }
    }
    // Too close for a pin to give (2 mm): refused with the distances, and nothing moved.
    let mut e = floor();
    let app = &mut e.app;
    let (a, b, peg, snapped) = gear_pair(app, "gear_12", "gear_20", 0.0295);
    let err = snapped.unwrap_err();
    let numbers = "their pins are 29.5 mm apart, these two mesh at 32.0 to 35.0 mm, and a pin gives 2 mm at most";
    assert!(err.message.contains(numbers) && err.message.contains(&format!("gear {b} cannot mesh with gear {a}")), "{err}");
    assert_eq!(err.data["blocked_by"], json!([a]));
    assert_eq!((layer(app, b), pin(app, peg)["lock"].clone()), (Some(1), json!(null)));
    assert!(dist(pin_at(app, peg), [0.0295, 0.1]) < 1e-6);
    // Far enough for the teeth not to meet at all: two gears that have nothing to do with
    // each other. The pin stays, the second gear stands still.
    let mut e = floor();
    let app = &mut e.app;
    let (a, b, peg, snapped) = gear_pair(app, "gear_12", "gear_20", 0.037);
    assert_eq!(snapped.unwrap()["nudged"], json!([]));
    assert!(dist(pin_at(app, peg), [0.037, 0.1]) < 1e-6);
    let (speed, ratio, _) = run_gears(app, a, b);
    assert!(speed > 0.98 && ratio.abs() < 1e-3, "speed {speed}, ratio {ratio}");

    // An idler between two gears: its pin gives until it meshes with both, and the third gear
    // turns the way the first does.
    let mut e = floor();
    let app = &mut e.app;
    let (a, c, _, snapped) = gear_pair(app, "gear_12", "gear_20", 0.0566);
    assert_eq!(snapped.unwrap()["nudged"], json!([]), "24.6 mm from the pinion's teeth");
    let mid = world_pin(app, "anchor", [0.023, 0.1005], 0);
    let b = spawn(app, "gear_12", [0.023, 0.1005], 1);
    let snapped = call(app, "build.snap", json!({"entity": b, "delta": -1}));
    assert_eq!((snapped["locked"].clone(), snapped["nudged"].clone()), (json!([mid]), json!([mid])));
    let (from_a, from_c) = (dist(pin_at(app, mid), [0.0, 0.1]) * 1000.0, dist(pin_at(app, mid), [0.0566, 0.1]) * 1000.0);
    assert!((from_a - 24.2).abs() < 0.01 && (31.95..=35.0).contains(&from_c), "{from_a} mm and {from_c} mm");
    let (speed, ratio, deepest) = run_gears(app, a, c);
    assert!(speed > 0.98 && (ratio - 0.6).abs() < 0.012 && deepest < STUCK, "speed {speed}, ratio {ratio}, {deepest} m inside");
    // No room between two gears: refused, the pin and the gear stay.
    let mut e = floor();
    let app = &mut e.app;
    let (a, _, _, _) = gear_pair(app, "gear_12", "gear_20", 0.054);
    let mid = world_pin(app, "anchor", [0.023, 0.1], 0);
    let b = spawn(app, "gear_12", [0.023, 0.1], 1);
    let err = app.call("build.snap", json!({"entity": b, "delta": -1})).unwrap_err();
    assert!(err.message.contains(&format!("gear {b} cannot mesh with gear {a} from this pin: their pins are 23.0 mm apart")), "{err}");
    assert_eq!((layer(app, b), pin(app, mid)["lock"].clone()), (Some(1), json!(null)));
    assert!(dist(pin_at(app, mid), [0.023, 0.1]) < 1e-6);

    // A pin never takes a gear beside a gear it would jam with, however the gear comes to it:
    // a hand carries it onto the pin's layer (when the turning pinion's teeth let it pass).
    for (off, takes) in [(-0.4f32, false), (1.0, true)] {
        let mut e = floor();
        let app = &mut e.app;
        world_pin(app, "motor", [0.0, 0.1], 0);
        let a = spawn(app, "gear_12", [0.0, 0.1], 1);
        call(app, "build.snap", json!({"entity": a, "delta": -1}));
        let at = [0.032 + off * 0.001, 0.1];
        let peg = world_pin(app, "anchor", at, 0);
        let b = spawn(app, "gear_20", [0.15, 0.03], 1);
        step(app, 30);
        ghost_to_layer(app, 1, 1);
        pick(app, 1, b);
        carry(app, 1, b, at);
        for _ in 0..240 {
            call(app, "hand.hop", json!({"delta": -1}));
            step(app, 1);
            if layer(app, b) == Some(0) {
                break;
            }
        }
        assert_eq!((layer(app, b), note(app, 1)), (Some(0), "hop: layer 0 with 1 held".to_string()), "{off:+} mm");
        assert_eq!(pin(app, peg)["lock"]["part"], if takes { json!(b) } else { json!(null) }, "{off:+} mm");
    }

    // With the hand, as the review did it: pins 31.5 mm apart, the gear carried over the second
    // and snapped down. The note says that the pin moved, and the train turns.
    let mut e = floor();
    let app = &mut e.app;
    world_pin(app, "motor", [-0.02, 0.12], 0);
    let a = spawn(app, "gear_12", [-0.02, 0.12], 1);
    call(app, "build.snap", json!({"entity": a, "delta": -1}));
    let peg = world_pin(app, "anchor", [0.0115, 0.12], 0);
    let b = spawn(app, "gear_20", [0.1, 0.03], 1);
    step(app, 30);
    ghost_to_layer(app, 1, 1);
    pick(app, 1, b);
    carry(app, 1, b, [0.0115, 0.12]);
    call(app, "hand.snap", json!({"delta": -1}));
    step(app, 1);
    assert_eq!(note(app, 1), "snap: moved 1, locked 1, released 0, the pin moved to let the gears mesh");
    assert!((dist(pin_at(app, peg), [-0.02, 0.12]) - 0.0322).abs() < 1e-5, "{:?}", pin_at(app, peg));
    call(app, "hand.materialize", json!({"on": false}));
    let (speed, ratio, deepest) = run_gears(app, a, b);
    assert!(speed > 0.98 && (ratio + 0.6).abs() < 0.012 && deepest < STUCK, "speed {speed}, ratio {ratio}, {deepest} m inside");
}

// ------------------------------------------------------------------------------------ limits

/// `build.spawn {force: true}` skipped the room check altogether: a script could put all 1024
/// parts on one spot, and the next tick took 80 s and ended in a panic inside the solver. A
/// forced spawn goes into eight bodies at most.
#[test]
fn a_forced_spawn_does_not_pile_parts_without_end() {
    use gravivarg::build::MAX_FORCED_OVERLAP;
    let mut e = floor();
    let app = &mut e.app;
    let force = |app: &mut App, at: [f32; 2]| app.call("build.spawn", json!({"kind": "gear_12", "pos": at, "layer": 2, "force": true}));
    for i in 0..=MAX_FORCED_OVERLAP {
        force(app, [0.0, 0.15]).unwrap_or_else(|e| panic!("gear {i}: {e}"));
    }
    let err = force(app, [0.0, 0.15]).unwrap_err();
    assert!(err.message.contains("9 bodies are in the way") && err.message.contains("into 8 at most"), "{err}");
    assert_eq!((err.data["blocked_by"].as_array().unwrap().len(), err.data["max_forced_overlap"].clone()), (9, json!(8)));
    assert!(err.data["hint"].as_str().is_some_and(|h| h.contains("blocked_by")), "{err}");
    // A little to the side it is still in all nine.
    assert!(force(app, [0.002, 0.151]).is_err());
    assert_eq!(parts(app, "gear_12").len(), 9);
    // Elsewhere force still puts a part into another, and without force nothing has changed.
    force(app, [0.2, 0.15]).unwrap();
    force(app, [0.2, 0.15]).unwrap();
    let err = app.call("build.spawn", json!({"kind": "gear_12", "pos": [0.2, 0.15], "layer": 2})).unwrap_err();
    assert!(err.message.contains("no room"), "{err}");
    assert_eq!(call(app, "build.catalog", json!({}))["max_forced_overlap"], json!(8));
    // The pile is pushed apart by ordinary ticks, and the simulation goes on: the gears are out
    // of each other within 20 s (810 ticks, measured; after 30 ticks, where this test used to
    // stop looking, they were still 8 mm inside each other).
    let mut ticks = 0;
    while call(app, "physics.overlaps", json!({"min_depth": STUCK}))["count"] != 0 {
        assert!(
            ticks < 1200,
            "still inside each other after {ticks} ticks: {}",
            call(app, "physics.overlaps", json!({"min_depth": STUCK}))
        );
        step(app, 30);
        ticks += 30;
    }
    assert_eq!(call(app, "sim.status", json!({}))["last_panic"], json!(null));
}

/// `MAX_PARTS` did not bound the world: a used anchor, motor or screw item frees its part and
/// leaves a pin or a screw that nothing counted (3000 pins without a refusal, or the same two
/// rods screwed together 2000 times at one point). The screws and welds come from the
/// screwdriver and the torch since stage 7.
#[test]
fn pins_screws_and_welds_are_limited() {
    use gravivarg::build::MAX_CONNECTORS;
    let mut e = space();
    let app = &mut e.app;
    // An item at `at` on `layer`, used; a refused item is taken away again.
    let item = |app: &mut App, kind: &str, at: [f32; 2], layer: i32| {
        let item = spawn(app, kind, at, layer);
        let used = app.call("build.use", json!({"item": item}));
        if used.is_err() {
            assert!(app.world.is_alive(item), "a refused item is not used up");
            call(app, "build.delete", json!({"entity": item}));
        }
        used
    };
    let count = |app: &mut App| {
        let st = call(app, "build.state", json!({}));
        (st["anchors"].as_array().unwrap().len(), st["fasteners"].as_array().unwrap().iter().filter(|f| f["kind"] != "link").count())
    };
    let down = -std::f32::consts::FRAC_PI_2;
    // Two rods, one behind the other: a screw joins them once at one point. A second there is
    // refused, naming the screw and saying how far off a second one goes (it used to carry the
    // general hint on where to hold each tool); the screwdriver at it would take it out.
    let behind = spawn(app, "rod_7", [0.0, 0.2], 0);
    let front = spawn(app, "rod_7", [0.0, 0.2], 1);
    let sd = tool_at(app, "screwdriver", [0.025, 0.2], 2, 0.0, "screw");
    let first = work_tool(app, sd, 31).unwrap();
    for at in [[0.025, 0.2], [0.028, 0.202]] {
        let err = app.call("joint.make", json!({"kind": "screw", "a": front, "b": behind, "at": at})).unwrap_err();
        assert!(err.message.contains("already fixed together here"), "{err}");
        assert_eq!(err.data["fastener"], json!(first), "{err}");
        assert!(err.data["hint"].as_str().is_some_and(|h| h.contains("add another elsewhere")), "{err}");
    }
    call(app, "build.delete", json!({"entity": sd}));
    let sd = tool_at(app, "screwdriver", [-0.025, 0.2], 2, 0.0, "screw");
    work_tool(app, sd, 31).unwrap();
    call(app, "build.delete", json!({"entity": sd}));
    assert_eq!(count(app), (0, 2));
    // A weld counts as well: two rods end to end on layer 4 and the torch at their seam.
    spawn(app, "rod_5", [0.1245, 0.2], 4);
    spawn(app, "rod_5", [0.1755, 0.2], 4);
    let torch = tool_at(app, "torch", [0.15, 0.2065], 4, down, "weld_rod");
    let weld = work_tool(app, torch, 41).unwrap();
    assert_eq!(call(app, "joint.info", json!({"joint": weld}))["kind"], json!("weld"));
    assert_eq!(count(app), (0, 3));
    // Pins on a grid up to the limit: the next item or tool of any kind is refused and says why.
    let spot = |i: usize| [-0.45 + (i % 90) as f32 * 0.01, 0.3 + (i / 90) as f32 * 0.01];
    for i in 0..MAX_CONNECTORS - 3 {
        item(app, if i % 2 == 0 { "anchor" } else { "motor" }, spot(i), 3).unwrap_or_else(|e| panic!("pin {i}: {e}"));
    }
    assert_eq!(count(app), (MAX_CONNECTORS - 3, 3));
    // A snapshot at the limit loads, and the limit holds after it.
    call(app, "snapshot.save", json!({"slot": "full"}));
    let one = ent(&call(app, "build.state", json!({}))["anchors"][0]["entity"]);
    call(app, "build.delete", json!({"entity": one}));
    assert_eq!(count(app), (MAX_CONNECTORS - 4, 3));
    call(app, "snapshot.load", json!({"slot": "full"}));
    assert_eq!(count(app), (MAX_CONNECTORS - 3, 3));
    // (Until stage 4 of ADR 0009 the words were "1024 of 1024 pins, screws and welds" and
    // "delete pins, screws or welds": the limit holds ropes, bolts, slides and springs too.)
    let full = format!("the workshop is full of connectors ({MAX_CONNECTORS} of {MAX_CONNECTORS})");
    for (kind, at, layer) in [("anchor", spot(MAX_CONNECTORS), 3), ("motor", spot(MAX_CONNECTORS), 3)] {
        let err = item(app, kind, at, layer).unwrap_err();
        assert!(err.message.contains(&full), "{kind}: {err}");
        // What to do and the numbers, as the part limit gives them.
        assert_eq!((err.data["connectors"].clone(), err.data["max_connectors"].clone()), (json!(MAX_CONNECTORS), json!(MAX_CONNECTORS)));
        assert!(err.data["hint"].as_str().is_some_and(|h| h.starts_with("delete connectors you no longer need")), "{kind}: {err}");
    }
    // The tools say it in their notes and keep what they hold: a screw between the other two,
    // and a weld of two more rods (layer 1).
    let sd = tool_at(app, "screwdriver", [0.0, 0.2], 2, 0.0, "screw");
    let note_sd = work_tool(app, sd, 31).unwrap_err();
    spawn(app, "rod_5", [-0.0255, 0.25], 1);
    spawn(app, "rod_5", [0.0255, 0.25], 1);
    let torch = tool_at(app, "torch", [0.0, 0.2565], 1, down, "weld_rod");
    let note_torch = work_tool(app, torch, 41).unwrap_err();
    for (what, note, tool, kind) in [("screwdriver", note_sd, sd, "screw"), ("torch", note_torch, torch, "weld_rod")] {
        assert!(note.contains(&full), "{what}: {note}");
        assert_eq!(call(app, "tool.info", json!({"tool": tool}))["loaded"][kind], json!(1), "{what}");
    }
    assert_eq!(count(app), (MAX_CONNECTORS - 3, 3));
    assert_eq!(call(app, "build.catalog", json!({}))["max_connectors"], json!(MAX_CONNECTORS));
    // A hand's item and a hand's tool say the same and keep what they hold: an anchor, and the
    // torch held at the seam of two rod ends with F (work) held.
    let anchor = spawn(app, "anchor", [0.3, 0.1], 0);
    pick(app, 1, anchor);
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert_eq!(note(app, 1), format!("use: {full}: delete some first"));
    assert_eq!(hand(app, 1)["grip"]["target"], json!(anchor));
    spawn(app, "rod_5", [-0.1755, 0.2], 5);
    spawn(app, "rod_5", [-0.1245, 0.2], 5);
    let held = tool_at(app, "torch", [-0.15, 0.25], 5, down, "weld_rod");
    ghost_to_layer(app, 2, 5);
    pick_tool(app, 2, held);
    call(app, "hand.turn", json!({"player": 2, "steps": -6}));
    step(app, 30);
    tip_to(app, 2, held, [-0.15, 0.2065]);
    hand_work(app, 2, 41);
    let i = call(app, "tool.info", json!({"tool": held}));
    assert!(i["note"].as_str().unwrap().contains(&full), "{i}");
    assert_eq!((i["loaded"].clone(), hand(app, 2)["grip"]["target"].clone()), (json!({"weld_rod": 1}), json!(held)));
    // Room again once a connector is deleted.
    let one = ent(&call(app, "build.state", json!({}))["anchors"][0]["entity"]);
    call(app, "build.delete", json!({"entity": one}));
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with("use: anchor "), "{}", note(app, 1));
    assert_eq!(count(app), (MAX_CONNECTORS - 3, 3));
}

/// A refused `build.spawn` changed the physics state for good. Its room check synced the parts
/// still pending; a part made after it without that check (a forced spawn, the generic
/// `entity.spawn`) that reused a lower entity index then entered the solver after them instead
/// of before: other hashes from then on, and other poses once the bodies touched. A `build.*`
/// call that succeeds now leaves nothing pending, and a forced spawn looks at the room like any
/// other, so a refused call finds nothing to sync.
#[test]
fn a_refused_spawn_leaves_the_state_as_it_was() {
    // `refused`: none, or the build call that is refused (spawn, snap or use).
    let run = |refused: Option<&str>, generic: bool, at: [f32; 2]| {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 30);
        let x = ent(&call(app, "entity.spawn", json!({"name": "x"}))["entity"]);
        let first = spawn(app, "wheel", [0.0, 0.2], 3);
        // What a build call made is in the physics state when the call returns.
        let seen = call(app, "physics.query_circle", json!({"center": [0.0, 0.2], "radius": 0.001, "depth_layer": 3}));
        assert_eq!(seen["hits"][0]["entity"], json!(first), "{seen}");
        // In the way of a snap of the first wheel to layer 2, and a part that is no tool item
        // (until stage 7: a welder item with nothing to weld).
        let block = spawn(app, "wheel", [0.0, 0.2], 2);
        let welder = spawn(app, "screw", [0.15, 0.25], 5);
        call(app, "entity.despawn", json!({"entity": x}));
        if let Some(method) = refused {
            let before = app.state_hash_hex();
            let err = match method {
                "spawn" => app.call("build.spawn", json!({"kind": "wheel", "pos": [0.0, 0.2], "layer": 3})).unwrap_err(),
                "snap" => app.call("build.snap", json!({"entity": first, "delta": -1})).unwrap_err(),
                _ => app.call("build.use", json!({"item": welder})).unwrap_err(),
            };
            match method {
                "spawn" => assert_eq!(err.data["blocked_by"], json!([first]), "{err}"),
                "snap" => assert_eq!(err.data["blocked_by"], json!([block]), "{err}"),
                _ => assert!(err.message.contains("is not an item"), "{err}"),
            }
            assert_eq!(app.state_hash_hex(), before, "the refused build.{method} changed the state");
        }
        // The next body reuses the freed index, below the first wheel's.
        let second = if generic {
            let c = json!({
                "core.Transform2D": {"pos": at},
                "physics.RigidBody": {},
                "physics.Collider": {"shape": {"circle": {"radius": 0.02}}},
                "physics.DepthLayer": {"index": 3},
            });
            ent(&call(app, "entity.spawn", json!({"name": "ball", "components": c}))["entity"])
        } else {
            ent(&call(app, "build.spawn", json!({"kind": "wheel", "pos": at, "layer": 3, "force": true}))["entity"])
        };
        assert!(second < first, "{second} reuses the freed index, below {first}");
        step(app, 1);
        let at_once = app.state_hash_hex();
        step(app, 240);
        (at_once, app.state_hash_hex(), pos(app, first), pos(app, second))
    };
    for generic in [false, true] {
        // Apart, and where the two meet as they fall.
        for at in [[0.05, 0.2], [0.015, 0.245]] {
            let without = run(None, generic, at);
            for method in ["spawn", "snap", "use"] {
                assert_eq!(
                    run(Some(method), generic, at),
                    without,
                    "generic {generic}, at {at:?}: with and without the refused build.{method}"
                );
            }
        }
    }
}

/// What `gravivarg --mode=nogpu --ticks=N --print-hash` prints for the game's start scene
/// (docs/systems/engine.md, docs/systems/physics.md "Showcase"): the numbers in the documents
/// are held here. Stage 4 of ADR 0009 changed both by the layout fingerprint of
/// `build.Fastener` alone (c332d937055045d3 and 9a383b3961539e48 before it); stage 7 changed
/// them on purpose, from e088bc4fc1fcad92 and 10f10ee10536b841: the start scene got the tool
/// shelf and its kit (the torch, the screwdriver and what they use up); stage 7's review, from
/// 0309e6f0a56ea230 and f260422a4cbeaa87: the kit's table (`tool.Kit`, state) gave the torch's
/// load a point and the screwdriver's verbs an effect.
#[test]
fn the_start_scene_runs_to_the_hashes_the_documents_print() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 600);
    assert_eq!(app.state_hash_hex(), "ecd45cb717923e76", "600 ticks");
    step(app, 600);
    assert_eq!(app.state_hash_hex(), "2e12ffaa00c6df55", "1200 ticks");
}
