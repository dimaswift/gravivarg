//! Depth layers, ghost hands and building tools, driven like an agent or a network peer would:
//! only through the engine API (`hand.*`, `build.*`, `input.*`, `sim.step`) on a paused nogpu
//! engine with the repo packages (docs/systems/workshop.md). Runs natively and as wasm under node
//! (`cargo wtest -p gravivarg`): the `golden_*` hashes must match on both.
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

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

/// Empty world without gravity: parts stay where they are put.
fn space() -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", json!({"length_unit": 0.05, "num_solver_iterations": 8}));
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Empty world with gravity and a floor on every layer (top at y = 0).
fn floor() -> Engine {
    let mut e = engine(Some("none"));
    call(&mut e.app, "physics.settings", json!({"length_unit": 0.05, "num_solver_iterations": 8}));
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
    assert!(x > 0.0 && x < 0.01, "one tick after the cursor moved 5 cm the hand is at x = {x}");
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
    assert!(sag_gear > 0.0004 && sag_gear < 0.003, "sag under a 55 g gear: {sag_gear}");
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
    // A light rod sags far less than the gear did.
    step(app, 120);
    ghost_to_layer(app, 1, 0);
    pick(app, 1, rod);
    go(app, 1, [0.15, 0.15], 90);
    let sag_rod = 0.15 - hand_pos(app, 1)[1];
    assert!(sag_rod < sag_gear / 3.0, "rod {sag_rod} vs gear {sag_gear}");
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
    // Dropped over it on the next layer: falls straight through to the floor (on every layer).
    let through = spawn(app, "gear_12", [0.0, 0.2], 1);
    // Dropped over it on its own layer: lands on it.
    let onto = spawn(app, "gear_12", [0.003, 0.2], 0);
    step(app, 240);
    assert!(pos(app, through)[1] < 0.016, "on the floor: {:?}", pos(app, through));
    assert!(pos(app, onto)[1] > 0.03 || pos(app, onto)[0].abs() > 0.03, "kept out of the big gear: {:?}", pos(app, onto));
    assert!(dist(pos(app, low), [0.0, 0.035]) < 0.03, "the big gear stayed near its place");
    assert!(dist(pos(app, through), pos(app, low)) < 0.03, "the two overlap in the plane, on different layers");
    // No room on the layer: build.spawn says what is in the way.
    let at = pos(app, low);
    let err = app.call("build.spawn", json!({"kind": "gear_12", "pos": at, "layer": 0})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([low]), "{err}");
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

#[test]
fn a_screw_joins_two_parts_on_adjacent_layers() {
    let mut e = floor();
    let app = &mut e.app;
    let a = spawn(app, "rod_7", [0.0, 0.006], 0);
    let b = spawn(app, "rod_7", [0.0, 0.006], 1);
    step(app, 30);
    // Before: the rods share the place but not the layer; pushing one leaves the other alone.
    appear(app, 1, [-0.06, 0.0075]);
    go(app, 1, [-0.035, 0.0075], 60);
    let (pa, pb) = (pos(app, a), pos(app, b));
    assert!(pa[0] > 0.004, "pushed along the floor: {pa:?}");
    assert!(pb[0].abs() < 1e-4, "not on the hand's layer: {pb:?}");
    // A screw with a single body under it has nothing to join.
    let lone = spawn(app, "screw", [pb[0] + 0.034, 0.03], 2);
    let err = app.call("build.use", json!({"item": lone})).unwrap_err();
    assert!(err.message.contains("two bodies"), "{err}");
    call(app, "build.delete", json!({"entity": lone}));
    // The hand takes a screw on the layer in front of both and drives it in where they overlap.
    let screw = spawn(app, "screw", [0.1, 0.004], 2);
    step(app, 30);
    ghost_to_layer(app, 1, 2);
    pick(app, 1, screw);
    carry(app, 1, screw, [0.01, 0.006]);
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with("use: screw"), "{}", note(app, 1));
    assert!(!app.world.is_alive(screw), "used up");
    assert_eq!(hand(app, 1)["grip"], json!(null));
    let st = call(app, "build.state", json!({}));
    let fast = st["fasteners"].as_array().unwrap();
    assert_eq!(fast.len(), 1, "{st}");
    assert_eq!((fast[0]["kind"].clone(), fast[0]["a"].clone(), fast[0]["b"].clone()), (json!("screw"), json!(b), json!(a)));
    // After: one rigid piece across two layers.
    step(app, 30);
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

#[test]
fn the_welder_joins_two_parts_on_its_own_layer() {
    let mut e = floor();
    let app = &mut e.app;
    let a = spawn(app, "rod_5", [-0.031, 0.006], 0);
    let b = spawn(app, "rod_5", [0.031, 0.006], 0);
    let welder = spawn(app, "welder", [0.0, 0.0045], 0);
    step(app, 30);
    // On another layer the welder finds nothing to weld.
    let far = spawn(app, "welder", [0.0, 0.005], 1);
    let err = app.call("build.use", json!({"item": far})).unwrap_err();
    assert!(err.message.contains("two bodies"), "{err}");
    call(app, "build.delete", json!({"entity": far}));
    // The hand holds the welder between the rod ends and uses it: the rods become one piece.
    pick(app, 1, welder);
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert!(note(app, 1).starts_with("use: weld"), "{}", note(app, 1));
    assert!(app.world.is_alive(welder), "the welder is not used up");
    assert_eq!(hand(app, 1)["grip"]["target"], json!(welder), "and still in the hand");
    let st = call(app, "build.state", json!({}));
    let fast = st["fasteners"].as_array().unwrap();
    assert_eq!((fast.len(), fast[0]["kind"].clone()), (1, json!("weld")), "{st}");
    let mut joined = [ent(&fast[0]["a"]), ent(&fast[0]["b"])];
    joined.sort();
    assert_eq!(joined, [a, b], "the rods, not the floor");
    // Again at the same spot: nothing new.
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert_eq!(note(app, 1), "use: these two are already welded");
    // Lift one rod: the other comes along, rigidly.
    go(app, 1, [0.0, 0.1], 60);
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
    // A hard pull (the hand's full 15 N on a chain of 8 g links) stretches it like a rubber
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
/// A motor, an anchor and two gears placed with the hand, then two seconds of running.
const GOLDEN_GEAR_TRAIN_HASH: &str = "fa41955d1be854a9";
/// `duo_session`: two players carry, hop, turn, snap, spawn and leave.
const GOLDEN_DUO_SESSION_HASH: &str = "e9e525476f81ca35";
/// The workshop scene after five seconds, then a player carries the wheel to layer 1.
const GOLDEN_WORKSHOP_HASH: &str = "b4fe16e4ac0ad036";

#[test]
fn golden_gear_train_built_by_hand_hash() {
    let mut e = floor();
    let app = &mut e.app;
    build_gear_train(app);
    step(app, 120);
    assert_eq!(app.state_hash_hex(), GOLDEN_GEAR_TRAIN_HASH, "gear train hash changed (native vs wasm drift, or a sim change)");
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
            count("screw"),
            count("welder")
        ],
        [1, 2, 1, 12, 2, 1, 2, 1]
    );
    step(app, 300);
    let st = call(app, "build.state", json!({}));
    for p in st["parts"].as_array().unwrap() {
        let (x, y) = (f(&p["pos"][0]), f(&p["pos"][1]));
        assert!(x.abs() < 0.25 && y > 0.0 && y < 0.1, "on the bench: {p}");
        assert_eq!(p["layer"], 0);
    }
    // A player can start right away: pick the motor item up from the bench.
    let motor = parts(app, "motor")[0];
    pick(app, 1, motor);
    go(app, 1, [0.0, 0.2], 60);
    assert!(pos(app, motor)[1] > 0.18);
    // The catalog says what there is.
    let cat = call(app, "build.catalog", json!({}));
    let kinds: Vec<&str> = cat["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["gear_12", "gear_20", "gear_32", "rod_5", "rod_7", "rod_11", "crank", "wheel", "rope", "screw", "anchor", "motor", "welder"]
    );
}

/// The catalog's sockets are the cooked parts' anchors (bores, holes, crank pins).
#[test]
fn catalog_sockets_match_the_cooked_parts() {
    let mut e = space();
    let app = &mut e.app;
    for k in gravivarg::build::CATALOG {
        let Some(stem) = k.cooked else { continue };
        let info = call(app, "scene.prefab_info", json!({"prefab": format!("core:/prefabs/parts/{stem}.prefab.json")}));
        let anchors: Vec<[f32; 2]> = info["anchors"].as_object().unwrap().values().map(|v| [f(&v[0]), f(&v[1])]).collect();
        for s in k.sockets {
            assert!(anchors.iter().any(|a| dist(*a, *s) < 1e-6), "{}: socket {s:?} is not an anchor of {stem}: {anchors:?}", k.name);
        }
        // The room a spawn asks for covers the collider, closely.
        let e = spawn(app, k.name, [0.0, 0.0], 3);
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
    for (kind, far) in [("screw", i32::MAX as i64), ("screw", i32::MIN as i64), ("anchor", i32::MIN as i64), ("welder", i32::MAX as i64)] {
        let tool = spawn(app, kind, [0.1, 0.1], 2);
        patch(app, tool, "physics.DepthLayer", "/index", far);
        let err = app.call("build.use", json!({"item": tool})).unwrap_err();
        assert!(err.message.starts_with("build.use:"), "{kind} on layer {far}: {}", err.message);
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
/// the lock then let go and left them inside each other.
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
    let err = app.call("build.snap", json!({"entity": rod, "delta": 1})).unwrap_err();
    assert_eq!(err.data["blocked_by"], json!([gear]), "{}", err.message);
    assert_eq!(app.state_hash_hex(), before, "refused snaps change nothing");
    // Away from each other they go: the gear up (off the pin), the rod down is the board.
    call(app, "build.snap", json!({"entity": gear, "delta": 1}));
    assert!(pin(app, pin_e)["lock"].is_null());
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
    step(app, 25);
    assert!(app.world.is_alive(rod) && pos(app, rod)[1] > 8.0, "on its way out (bodies move 20 m/s at most): {:?}", pos(app, rod));
    step(app, 8);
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
