//! The core kit and the tool plugin under the state lens (stage 7's review): a long session of
//! the torch and the screwdriver among bends under a hand and a motor and the editor's modes,
//! replayed with and without frames, restored at every tick and saved as a project; hostile
//! tables, scripts, calls and `tool.Tool` data; what a worked tool costs among resting bodies.
//! Natively and as wasm under node (`cargo wtest -p gravivarg --test tool_kit_state`).
mod stress;
mod tooling;
use gv_core::{App, Entity, Transform2D, json};
use gv_physics::Joint;
use stress::*;

// ------------------------------------------------------------------------------------ the session

/// The calls a session made between ticks, in order: (the tick they were made before, method,
/// params). Replayed, they make the same session.
#[derive(Default, Clone)]
struct Rec {
    log: Vec<(u64, String, gv_core::Value)>,
}

impl Rec {
    /// A call of the session (recorded, then made).
    fn act(&mut self, app: &mut App, m: &str, p: gv_core::Value) -> gv_core::Value {
        self.log.push((app.world.tick, m.to_string(), p.clone()));
        call(app, m, p)
    }
}

fn hand_of(app: &mut App, p: u32) -> gv_core::Value {
    call(app, "hand.state", json!({"player": p}))["hands"][0].clone()
}

fn layer_of(app: &App, e: Entity) -> i32 {
    app.world.get::<gv_physics::DepthLayer>(e).map(|d| d.index).unwrap_or_else(|| panic!("{e} is on every layer"))
}

/// Player `p`'s hand as a ghost on `layer`.
fn ghost_on(app: &mut App, r: &mut Rec, p: u32, layer: i32) {
    r.act(app, "hand.materialize", json!({"player": p, "on": false}));
    r.act(app, "hand.grab", json!({"player": p, "on": false}));
    step(app, 1);
    for _ in 0..12 {
        let now = hand_of(app, p)["layer"].as_i64().unwrap() as i32;
        if now == layer {
            return;
        }
        r.act(app, "hand.hop", json!({"player": p, "delta": (layer - now).signum()}));
        step(app, 1);
    }
    panic!("hand {p} did not reach layer {layer}: {}", hand_of(app, p));
}

/// The lowest height at which a hand at `x` is clear of `part` (on its layer), coming down.
fn clear_above(app: &mut App, part: Entity, x: f32) -> f32 {
    let (c, l) = (pos(app, part), layer_of(app, part));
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

/// Player `p` comes down over `part` at `x` on its layer, solid, and takes it.
fn take_at(app: &mut App, r: &mut Rec, p: u32, part: Entity, x: f32) {
    let l = layer_of(app, part);
    ghost_on(app, r, p, l);
    let y = clear_above(app, part, x);
    r.act(app, "hand.move", json!({"player": p, "to": [x, y + 0.02]}));
    step(app, 1);
    r.act(app, "hand.materialize", json!({"player": p, "on": true}));
    step(app, 2);
    assert_eq!(hand_of(app, p)["solid"], json!(true), "{}", hand_of(app, p));
    r.act(app, "hand.move", json!({"player": p, "to": [x, y]}));
    step(app, 30);
    r.act(app, "hand.grab", json!({"player": p, "on": true}));
    step(app, 1);
    assert_eq!(hand_of(app, p)["grip"]["target"], json!(part), "hand {p} takes {part}: {}", hand_of(app, p));
}

/// Player `p` takes `tool` (lying on its layer) by its grip, lifts it 4 cm and turns it to point
/// down.
fn tool_down(app: &mut App, r: &mut Rec, p: u32, tool: Entity) {
    let def = call(app, "tool.info", json!({"tool": tool}))["def"].as_str().unwrap().to_string();
    let grip = call(app, "tool.kit", json!({}))["tools"][&def]["grip"]["at"].clone();
    let x = pos(app, tool)[0] + f(&grip[0]);
    take_at(app, r, p, tool, x);
    step(app, 10);
    let c = hand_of(app, p)["cursor"].clone();
    r.act(app, "hand.move", json!({"player": p, "to": [f(&c[0]), f(&c[1]) + 0.04]}));
    step(app, 30);
    r.act(app, "hand.turn", json!({"player": p, "steps": -6}));
    step(app, 30);
    let rot = tf(app, tool).rot;
    assert!((rot + std::f32::consts::FRAC_PI_2).abs() < 0.05, "{def} points down: {rot}");
}

fn tip(app: &mut App, tool: Entity) -> [f32; 2] {
    let t = call(app, "tool.info", json!({"tool": tool}))["tip"].clone();
    [f(&t[0]), f(&t[1])]
}

/// Player `p`, holding `tool`, brings its tip to `target` (within 0.3 mm).
fn tip_to(app: &mut App, r: &mut Rec, p: u32, tool: Entity, target: [f32; 2]) {
    for _ in 0..20 {
        let (cursor, t) = (hand_of(app, p)["cursor"].clone(), tip(app, tool));
        let to = [f(&cursor[0]) + target[0] - t[0], f(&cursor[1]) + target[1] - t[1]];
        r.act(app, "hand.move", json!({"player": p, "to": to}));
        step(app, 20);
        if dist(tip(app, tool), target) < 3.0e-4 {
            return;
        }
    }
    panic!("the tip of {tool} did not reach {target:?}: it is at {:?} ({})", tip(app, tool), hand_of(app, p));
}

/// Player `p`, holding `tool`, brings its body point `local` (in the tool's frame) to `target`
/// (within 0.3 mm): the torch's jaw, where it takes a weld rod.
fn point_to(app: &mut App, r: &mut Rec, p: u32, tool: Entity, local: [f32; 2], target: [f32; 2]) {
    let on_tool = |app: &App| {
        let t = tf(app, tool);
        let (s, c) = t.rot.sin_cos();
        [t.pos[0] + c * local[0] - s * local[1], t.pos[1] + s * local[0] + c * local[1]]
    };
    for _ in 0..20 {
        let (cursor, t) = (hand_of(app, p)["cursor"].clone(), on_tool(app));
        let to = [f(&cursor[0]) + target[0] - t[0], f(&cursor[1]) + target[1] - t[1]];
        r.act(app, "hand.move", json!({"player": p, "to": to}));
        step(app, 20);
        if dist(on_tool(app), target) < 3.0e-4 {
            return;
        }
    }
    panic!("{local:?} of {tool} did not reach {target:?}: it is at {:?} ({})", on_tool(app), hand_of(app, p));
}

/// Player `p` holds work for `ticks` ticks (hand.work on, then off).
fn work_for(app: &mut App, r: &mut Rec, p: u32, ticks: u64) {
    r.act(app, "hand.work", json!({"player": p, "on": true}));
    step(app, ticks);
    r.act(app, "hand.work", json!({"player": p, "on": false}));
    step(app, 1);
}

fn loaded_n(app: &mut App, tool: Entity, kind: &str) -> u64 {
    call(app, "tool.info", json!({"tool": tool}))["loaded"].get(kind).and_then(gv_core::Value::as_u64).unwrap_or(0)
}

fn connectors_of(app: &mut App, kind: &str) -> usize {
    let r = call(app, "joint.list", json!({}));
    r["connectors"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).count()
}

/// The last tick of the session.
const SESSION_END: u64 = 1000;

/// The session, played once with its calls recorded (an empty workshop with gravity, the core
/// kit): on a floor, the torch, a weld rod, two steel rods end to end (layer 2), the screwdriver
/// and two screws (layer 4), two rod_11 stacked on layers 2 and 3; a rod welded to a post that
/// yields at three times its moment, which player 3's hand pushes up all session; an arm welded
/// to a hub that a motor turns (the weld yields at half the arm's moment); the editor's Bolt,
/// Slide and Spring modes clicked once each (with strengths). Player 1 takes the torch, loads
/// the rod, works at the seam 15 ticks, lets go (the progress lost), works again until welded;
/// player 2 takes the screwdriver, loads both screws, drives one through the stacked rods and
/// takes it out again; player 1 drops the torch. Returns the calls and what was made.
fn record_session() -> (Rec, String) {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let mut r = Rec::default();
    let floor_c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.6, 0.01]}}, "friction": 0.8},
    });
    r.act(app, "entity.spawn", json!({"name": "floor", "components": floor_c}));
    let camera = json!({
        "core.Transform2D": {"pos": [0.0, 0.12]},
        "render.Camera": {"projection": {"perspective": {"fov_y": 0.6}}, "position": [0.0, 0.17, 0.52], "target": [0.0, 0.125, 0.0]},
    });
    r.act(app, "entity.spawn", json!({"name": "camera", "components": camera}));
    let sp = |app: &mut App, r: &mut Rec, kind: &str, at: [f32; 2], layer: i32| -> Entity {
        ent(&r.act(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
    };
    let torch = sp(app, &mut r, "torch", [-0.2, 0.0051], 2);
    let weld_rod = sp(app, &mut r, "weld_rod", [-0.1, 0.0016], 2);
    let x = 0.05;
    sp(app, &mut r, "rod_7", [x - 0.0355, 0.0056], 2);
    sp(app, &mut r, "rod_5", [x + 0.0255, 0.0056], 2);
    let driver = sp(app, &mut r, "screwdriver", [0.32, 0.0056], 4);
    let s1 = sp(app, &mut r, "screw", [0.40, 0.0016], 4);
    let s2 = sp(app, &mut r, "screw", [0.44, 0.0016], 4);
    sp(app, &mut r, "rod_11", [0.2, 0.0056], 2);
    sp(app, &mut r, "rod_11", [0.2, 0.0056], 3);
    // The rod a hand bends up.
    let post_c = json!({
        "core.Transform2D": {"pos": [-0.0105, 0.3]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.01]}}, "friction": 0.8},
    });
    let post = ent(&r.act(app, "entity.spawn", json!({"name": "post", "components": post_c}))["entity"]);
    let rod = sp(app, &mut r, "rod_11", [HALF, 0.3], 0);
    let moment = mass(app, rod) * Rig::Workshop.g() * HALF;
    r.act(
        app,
        "joint.make",
        json!({"kind": "weld", "a": post, "b": rod, "at": [0.0, 0.3], "stress": {"yield_torque": 3.0 * moment, "bend_rate": 1.0}}),
    );
    // The motor lifting an arm through a yielding weld.
    let hub = sp(app, &mut r, "rod_11", [-0.4 + HALF, 0.6], 1);
    let arm = sp(app, &mut r, "rod_11", [-0.4 + 3.0 * HALF + 0.0005, 0.6], 1);
    r.act(
        app,
        "joint.make",
        json!({"kind": "weld", "a": hub, "b": arm, "at": [-0.4 + 2.0 * HALF + 0.00025, 0.6], "stress": {"yield_torque": 0.5 * moment, "bend_rate": 1.0, "quiet": 0}}),
    );
    r.act(
        app,
        "joint.make",
        json!({"kind": "hinge", "a": hub, "at": [-0.4 + 0.0055, 0.6], "motor": true, "speed": 1.0, "max_torque": 0.5}),
    );
    // The editor's modes (the engine is paused: stasis).
    sp(app, &mut r, "rod_7", [-0.1, 0.15], 5);
    sp(app, &mut r, "rod_7", [-0.09, 0.15], 6);
    r.act(app, "editor.mode", json!({"mode": "bolt", "strength": 0.5, "at": [-0.095, 0.15], "layer": 6}));
    sp(app, &mut r, "block", [0.1, 0.2], 5);
    r.act(app, "editor.mode", json!({"mode": "slide", "at": [0.1, 0.2], "layer": 5}));
    r.act(app, "editor.mode", json!({"at": [0.13, 0.22], "layer": 5}));
    sp(app, &mut r, "rod_5", [0.0, 0.2], 6);
    r.act(app, "editor.mode", json!({"mode": "spring", "strength": 0.2, "at": [0.0, 0.2], "layer": 6}));
    r.act(app, "editor.mode", json!({"at": [0.0, 0.25], "layer": 6}));
    step(app, 30);
    // Player 3 pushes the rod up.
    r.act(app, "hand.move", json!({"player": 3, "to": [0.075, 0.3 - 0.0055 - 0.006 - 0.0005]}));
    step(app, 1);
    r.act(app, "hand.materialize", json!({"player": 3}));
    step(app, 2);
    r.act(app, "hand.move", json!({"player": 3, "to": [0.075, 0.36]}));
    // Player 1: the torch.
    tool_down(app, &mut r, 1, torch);
    // Its jaw (the front end of its body) 1 mm over the rod.
    let at = pos(app, weld_rod);
    point_to(app, &mut r, 1, torch, [0.025, 0.0], [at[0], at[1] + 0.0025]);
    work_for(app, &mut r, 1, 2);
    assert_eq!(loaded_n(app, torch, "weld_rod"), 1, "the torch loaded its rod: {}", call(app, "tool.info", json!({"tool": torch})));
    let seam = [x, 0.0111 + 0.0005];
    tip_to(app, &mut r, 1, torch, seam);
    work_for(app, &mut r, 1, 15);
    work_for(app, &mut r, 1, 45);
    assert_eq!(connectors_of(app, "weld"), 3, "the torch welded: {}", call(app, "tool.info", json!({"tool": torch})));
    // Player 2: the screwdriver.
    tool_down(app, &mut r, 2, driver);
    for s in [s1, s2] {
        let at = pos(app, s);
        tip_to(app, &mut r, 2, driver, [at[0], at[1] + 0.002]);
        work_for(app, &mut r, 2, 2);
    }
    assert_eq!(loaded_n(app, driver, "screw"), 2, "{}", call(app, "tool.info", json!({"tool": driver})));
    tip_to(app, &mut r, 2, driver, [0.2, 0.0111 + 0.001]);
    work_for(app, &mut r, 2, 35);
    assert_eq!(connectors_of(app, "screw"), 1, "driven: {}", call(app, "tool.info", json!({"tool": driver})));
    work_for(app, &mut r, 2, 25);
    assert_eq!((connectors_of(app, "screw"), loaded_n(app, driver, "screw")), (0, 2), "taken out again");
    r.act(app, "hand.grab", json!({"player": 1, "on": false}));
    assert!(app.world.tick < SESSION_END, "the session fits: {}", app.world.tick);
    while app.world.tick < SESSION_END {
        step(app, 1);
    }
    let made = format!("{}", call(app, "joint.list", json!({}))["connectors"]);
    (r, made)
}

fn session_engine() -> gv_engine::Engine {
    let mut e = engine(Rig::Workshop);
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    e
}

/// Play the calls of `rec` from the engine's tick to `to`, a tick at a time (a frame after each
/// with `frames`), `each` after every tick.
fn replay(e: &mut gv_engine::Engine, rec: &Rec, to: u64, frames: bool, mut each: impl FnMut(&mut App)) {
    while e.app.world.tick < to {
        let t = e.app.world.tick;
        for (at, m, p) in &rec.log {
            if *at == t {
                call(&mut e.app, m, p.clone());
            }
        }
        step(&mut e.app, 1);
        assert_eq!(e.app.last_panic, None, "a system panicked at tick {}", e.app.world.tick);
        if frames {
            assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        }
        each(&mut e.app);
    }
}

/// The session's state hash at every 50th tick, natively and as wasm under node. They change
/// with the core kit (packages/core/tables/tools.json) and with what the session's calls do.
/// Recorded with stage 7's review fixes (the review's own run, before them, gave
/// f19d15f2f177b1de, ccd4e7381e7f24ba, ... ece8df4d06cde0c7: its tools were not held still by
/// `tool.use`, the torch loaded at its tip and the kit's table was the one before).
const GOLDEN_SESSION_HASHES: &[&str] = &[
    "c6a662ff8fc465b4",
    "a8e56a8c82a46ef8",
    "1edd3b0387fd756b",
    "232f69cb4d3a43df",
    "4f79a6ef29854bb7",
    "9a303007349df367",
    "911951c6e274dd65",
    "c5fea4286ff8757d",
    "cfcf1b4b8570e7c0",
    "dabfaea77ad73779",
    "963f755c99fdc1e6",
    "021a438ceac2e6d3",
    "e2f727e7794c2267",
    "7a8f392e2331eee2",
    "41ff86d5819099af",
    "b586a49bd3c3554b",
    "0722b2b5160540fe",
    "34d5fe185d30f172",
    "47fdfe8d0a51327b",
    "a356df6416472c27",
];

/// The recorded session replayed from a new engine gives the hashes the recording gave at every
/// tick, and the same with a frame after every tick; its hashes at every 50th tick are
/// [`GOLDEN_SESSION_HASHES`] natively and in wasm.
#[test]
fn golden_the_long_kit_session_is_the_same_replayed_with_and_without_frames() {
    let (rec, made) = record_session();
    eprintln!("SESSION {} calls; made {made}", rec.log.len());
    let mut runs = Vec::new();
    for frames in [false, true] {
        let mut e = session_engine();
        let mut hashes = Vec::new();
        replay(&mut e, &rec, SESSION_END, frames, |app| hashes.push(app.state_hash_hex()));
        runs.push(hashes);
    }
    assert_eq!(runs[0], runs[1], "frames change nothing");
    let every: Vec<&str> = runs[0].iter().skip(49).step_by(50).map(String::as_str).collect();
    eprintln!("GOLDEN_SESSION_HASHES {every:?}");
    assert_eq!(every, GOLDEN_SESSION_HASHES, "natively and in wasm");
}

/// The session snapshotted after every tick (mid-load, mid-weld, mid-drive,
/// mid-bend under the hand and the motor); each image restored runs the next 20 ticks of the
/// session with the hashes of the uninterrupted run, and every 50th runs to its end; a
/// `project.save` / `project.open` at every 50th tick runs to the end with the same hashes.
#[test]
fn the_long_kit_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let (rec, _) = record_session();
    let mut e = session_engine();
    let mut images: Vec<(u64, Vec<u8>, String)> = vec![(0, e.app.snapshot().unwrap(), e.app.state_hash_hex())];
    replay(&mut e, &rec, SESSION_END, false, |app| images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex())));
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    let mut bad = Vec::new();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        e.app.restore(&image.1).unwrap();
        assert_eq!(e.app.world.tick, image.0);
        let to = if k % 50 == 0 { SESSION_END } else { (image.0 + 20).min(SESSION_END) };
        let mut i = k;
        let mut wrong = None;
        replay(&mut e, &rec, to, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("restored at tick {}: tick {t} has another hash", image.0));
        }
    }
    for at in (50..SESSION_END as usize).step_by(50) {
        e.app.restore(&images[at].1).unwrap();
        let name = format!("kit{at}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0].1).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        if e.app.world.tick != images[at].0 || e.app.state_hash_hex() != hashes[at] {
            bad.push(format!("project saved and opened at tick {at}: tick {} hash {}", e.app.world.tick, e.app.state_hash_hex()));
            continue;
        }
        let mut i = at;
        let mut wrong = None;
        replay(&mut e, &rec, SESSION_END, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("project saved and opened at tick {at}: tick {t} has another hash"));
        }
    }
    eprintln!("RESTORE {} images; {} differ", images.len(), bad.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ hostile input

/// The call is refused with a hint and leaves the state hash as it was.
fn refused_any(app: &mut App, m: &str, p: gv_core::Value) -> gv_core::ApiError {
    let before = app.state_hash_hex();
    let e = app.call(m, p.clone()).expect_err(&format!("{m} {p} should be refused"));
    assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint in {e:?}");
    assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refusal changed the state");
    e
}

/// Every pose, velocity and joint of the world is finite.
fn all_finite(app: &App) -> Result<(), String> {
    for (e, t) in app.world.store::<Transform2D>().iter() {
        if !(t.pos.iter().all(|x| x.is_finite()) && t.rot.is_finite()) {
            return Err(format!("{e}: pose {t:?}"));
        }
    }
    for (e, v) in app.world.store::<gv_physics::Velocity>().iter() {
        if !(v.linvel.iter().all(|x| x.is_finite()) && v.angvel.is_finite()) {
            return Err(format!("{e}: velocity {v:?}"));
        }
    }
    for (e, j) in app.world.store::<Joint>().iter() {
        let s = serde_json::to_string(j).unwrap();
        if s.contains("null") && !s.contains("\"limits\":null") && !s.contains("\"motor\":null") {
            return Err(format!("{e}: joint {s}"));
        }
    }
    Ok(())
}

/// A package with one `tables/tools.json` whose row `name` is `row`.
fn bad_table(root: &std::path::Path, id: &str, name: &str, row: &str) {
    let table = format!(r#"{{"doc": "a hostile row", "tools": {{"{name}": {row}}}}}"#);
    package(root, id, &[("tables/tools.json", table)]);
}

/// Packages whose `tables/tools.json` has a row with an unknown verb, a missing
/// tip, a tip that is no finite number, a negative or zero capacity, a join that makes a dock
/// or a rope, an unjoin of a rope, a signal without a name, a bad tool name, 17 verbs, a join
/// that uses 100: each file is left out with its reason, the core kit is whole, a torch spawned
/// works, nothing panics.
#[test]
fn hostile_tool_tables_are_left_out_with_a_reason() {
    let root = tmp("kit_hostile_tables");
    let tip = r#""tip": [0.02, 0.0], "reach": 0.005"#;
    let rows: Vec<(&str, String)> = vec![
        ("unknown_verb", format!(r#"{{{tip}, "verbs": [{{"weld": {{"ticks": 3}}}}]}}"#)),
        ("missing_tip", r#"{"reach": 0.005, "verbs": [{"signal": {"name": "x"}}]}"#.to_string()),
        ("inf_tip", r#"{"tip": [1e39, 0.0], "reach": 0.005, "verbs": [{"signal": {"name": "x"}}]}"#.to_string()),
        ("negative_holds", format!(r#"{{{tip}, "holds": {{"screw": -1}}, "verbs": [{{"load": {{"kinds": ["screw"]}}}}]}}"#)),
        ("zero_holds", format!(r#"{{{tip}, "holds": {{"screw": 0}}, "verbs": [{{"load": {{"kinds": ["screw"]}}}}]}}"#)),
        ("makes_dock", format!(r#"{{{tip}, "verbs": [{{"join": {{"targets": "touching", "makes": {{"kind": "dock"}}}}}}]}}"#)),
        ("makes_rope", format!(r#"{{{tip}, "verbs": [{{"join": {{"targets": "stacked", "makes": {{"kind": "rope"}}}}}}]}}"#)),
        ("unjoins_rope", format!(r#"{{{tip}, "verbs": [{{"unjoin": {{"kinds": ["rope"]}}}}]}}"#)),
        ("unnamed_signal", format!(r#"{{{tip}, "verbs": [{{"signal": {{"name": ""}}}}]}}"#)),
        ("Bad Name", format!(r#"{{{tip}, "verbs": [{{"signal": {{"name": "x"}}}}]}}"#)),
        ("seventeen_verbs", format!(r#"{{{tip}, "verbs": [{}]}}"#, vec![r#"{"signal": {"name": "x"}}"#; 17].join(", "))),
        (
            "uses_too_many",
            format!(
                r#"{{{tip}, "holds": {{"screw": 999}}, "verbs": [{{"join": {{"targets": "stacked", "uses": {{"screw": 100}}, "makes": {{"kind": "screw"}}}}}}]}}"#
            ),
        ),
        ("nan_reach", r#"{"tip": [0.02, 0.0], "reach": -0.0, "verbs": [{"signal": {"name": "x"}}]}"#.to_string()),
        ("ticks_zero", format!(r#"{{{tip}, "verbs": [{{"signal": {{"name": "x", "ticks": 0}}}}]}}"#)),
    ];
    for (i, (name, row)) in rows.iter().enumerate() {
        bad_table(&root, &format!("bad{i}"), name, row);
    }
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let app = &mut e.app;
    let kit = call(app, "tool.kit", json!({}));
    let skipped = kit["skipped"].as_array().unwrap();
    eprintln!("KIT packaged {} skipped:", kit["packaged"]);
    for s in skipped {
        eprintln!("  {} : {}", s["file"], s["reason"]);
    }
    let mut bad = Vec::new();
    for (i, (name, _)) in rows.iter().enumerate() {
        let file = format!("bad{i}:/tables/tools.json");
        if !skipped.iter().any(|s| s["file"] == json!(file) && s["reason"].as_str().is_some_and(|r| !r.is_empty())) {
            bad.push(format!("{name} ({file}) is not left out"));
        }
    }
    let packaged: Vec<String> = kit["packaged"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(packaged, ["screwdriver", "torch"], "the core kit is whole");
    // A torch works in such a world.
    let torch = spawn(app, "torch", [0.0, 0.2], 1);
    step(app, 2);
    assert_eq!(call(app, "tool.info", json!({"tool": torch}))["known"], json!(true));
    // Bad defs written to the kit are refused whole.
    for (what, pointer, value) in [
        ("a reach of 1 m", "/tools/torch/reach", json!(1.0)),
        ("a NaN-like reach", "/tools/torch/reach", json!(-0.0)),
        ("a tip far away", "/tools/torch/tip", json!([1e30, 0.0])),
        ("a dock made", "/tools/torch/verbs/1", json!({"join": {"targets": "touching", "makes": {"kind": "dock"}}})),
        ("holds 1000", "/tools/torch/holds/weld_rod", json!(1000)),
        ("holds -1", "/tools/torch/holds/weld_rod", json!(-1)),
    ] {
        let before = app.state_hash_hex();
        match app.call("world.set_resource", json!({"name": "tool.Kit", "pointer": pointer, "value": value})) {
            Ok(_) => bad.push(format!("world.set_resource tool.Kit with {what} was taken")),
            Err(err) => {
                if app.state_hash_hex() != before {
                    bad.push(format!("{what}: refused ({err}) but the state changed"));
                }
            }
        }
    }
    let mut kit_now = call(app, "world.resource", json!({"name": "tool.Kit"}));
    assert!(kit_now["tools"]["torch"]["reach"].as_f64().unwrap() < 0.05, "{kit_now}");
    kit_now = call(app, "tool.kit", json!({}));
    assert!(kit_now["tools"]["torch"]["reach"].as_f64().unwrap() < 0.05);
    all_finite(app).unwrap();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A package with a tool def `hostile_wand` (a signal verb, 5 ticks) and three kinds of it whose
/// scripts, on `tool_work`, raise an error, loop forever, or delete their own tool.
fn hostile_wands(root: &std::path::Path) {
    let table = r#"{"tools": {"hostile_wand": {"tip": [0.02, 0.0], "reach": 0.01, "verbs": [{"signal": {"name": "probe", "ticks": 5}}]}}}"#;
    let kind = |script: &str| {
        tooling::tool_kind("hostile_wand", 990, "#8c2cc8", &format!(",\n    \"script.Script\": {{\"src\": \"rw:/scripts/{script}.lua\"}}"))
    };
    package(
        root,
        "rw",
        &[
            ("tables/tools.json", table.to_string()),
            ("prefabs/kinds/wand_error.prefab.json", kind("error")),
            ("prefabs/kinds/wand_loop.prefab.json", kind("loop")),
            ("prefabs/kinds/wand_delete.prefab.json", kind("delete")),
            ("prefabs/kinds/wand_again.prefab.json", kind("again")),
            ("scripts/error.lua", "function on_tool_work(self, data) error(\"boom\") end\n".to_string()),
            ("scripts/loop.lua", "function on_tool_work(self, data) while true do end end\n".to_string()),
            ("scripts/delete.lua", "function on_tool_work(self, data) gv.call(\"build.delete\", {entity = self.entity}) end\n".to_string()),
            (
                "scripts/again.lua",
                "function on_tool_work(self, data) gv.call(\"tool.use\", {tool = self.entity, ticks = 600}) end\n".to_string(),
            ),
        ],
    );
}

/// A signal verb whose script errors, loops, deletes its tool, or asks
/// for more work every tick: worked by `tool.use`, nothing panics, every pose stays finite, and
/// the same after a restore (the hashes of 60 ticks).
#[test]
fn a_signal_verb_with_a_hostile_script_breaks_nothing() {
    let root = tmp("kit_hostile_wands");
    hostile_wands(&root);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let mut wands = Vec::new();
    for (i, k) in ["wand_error", "wand_loop", "wand_delete", "wand_again"].iter().enumerate() {
        let w = spawn(app, k, [0.1 * i as f32, 0.2], 1);
        spawn(app, "rod_5", [0.1 * i as f32 + 0.02 + 0.0255, 0.2], 1);
        wands.push(w);
    }
    step(app, 2);
    for w in &wands {
        call(app, "tool.use", json!({"tool": w}));
    }
    let image = app.snapshot().unwrap();
    let mut hashes = Vec::new();
    for _ in 0..60 {
        step(app, 1);
        assert_eq!(app.last_panic, None);
        hashes.push(app.state_hash_hex());
    }
    all_finite(app).unwrap();
    let states: Vec<String> = wands
        .iter()
        .map(|w| app.call("tool.info", json!({"tool": w})).map_or_else(|e| format!("gone ({})", e.message), |v| format!("{}", v["note"])))
        .collect();
    eprintln!("WANDS after 60 ticks: {states:?}");
    app.restore(&image).unwrap();
    for (k, h) in hashes.iter().enumerate() {
        step(app, 1);
        assert_eq!(&app.state_hash_hex(), h, "tick {k} after the restore");
    }
}

/// Hostile calls of the tool methods: dead entities, a body that is no tool, ticks and counts
/// out of range, unknown fields, a consumable it does not hold, more than it has room for:
/// each refused with a hint, the state as it was.
#[test]
fn tool_methods_refuse_hostile_input_with_a_hint() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let torch = spawn(app, "torch", [0.0, 0.2], 1);
    let rod = spawn(app, "rod_5", [0.2, 0.2], 1);
    let gone = spawn(app, "rod_5", [0.3, 0.2], 1);
    call(app, "build.delete", json!({"entity": gone}));
    step(app, 1);
    for (m, p) in [
        ("tool.use", json!({"tool": gone})),
        ("tool.use", json!({"tool": rod})),
        ("tool.use", json!({"tool": torch, "on": gone})),
        ("tool.use", json!({"tool": torch, "ticks": 0})),
        ("tool.use", json!({"tool": torch, "ticks": 601})),
        ("tool.use", json!({"tool": torch, "ticks": -1})),
        ("tool.use", json!({"tool": torch, "hand": 1})),
        ("tool.load", json!({"tool": gone, "kind": "weld_rod"})),
        ("tool.load", json!({"tool": torch, "kind": "screw"})),
        ("tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 0})),
        ("tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 1000})),
        ("tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 2})),
        ("tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 4294967295u64})),
        ("tool.info", json!({"tool": gone})),
        ("tool.info", json!({"tool": rod})),
        ("tool.list", json!({"limit": 0})),
        ("tool.list", json!({"limit": 2049})),
        ("tool.kit", json!({"name": "torch"})),
        ("hand.work", json!({"player": 1, "on": true, "hand": 2})),
        ("hand.work", json!({"player": -1})),
    ] {
        let err = refused_any(app, m, p.clone());
        eprintln!("REFUSED {m} {p}: [{}] {}", err.code, err.message);
    }
    // Loaded twice: one rod, two torches with their jaws (25 mm from their middles) a
    // millimetre off its ends, worked in the same tick: one takes it.
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let weld_rod = spawn(app, "weld_rod", [0.0, -0.2], 1);
    let t1 = spawn(app, "torch", [-0.025 - 0.016, -0.2], 1);
    let t2 = spawn_turned(app, "torch", [0.025 + 0.016, -0.2], 1, std::f32::consts::PI);
    step(app, 1);
    call(app, "tool.use", json!({"tool": t1, "ticks": 3}));
    call(app, "tool.use", json!({"tool": t2, "ticks": 3}));
    step(app, 3);
    let n = loaded_n(app, t1, "weld_rod") + loaded_n(app, t2, "weld_rod");
    assert!(!alive(app, weld_rod), "loaded");
    assert_eq!(
        n,
        1,
        "one rod, loaded once: {} {}",
        call(app, "tool.info", json!({"tool": t1})),
        call(app, "tool.info", json!({"tool": t2}))
    );
    all_finite(app).unwrap();
}

/// Hostile tool.Tool data (`entity.patch`, as an agent, a save or a mod may write it): counts and
/// ticks out of range, a bad def name, an unknown field, a long note — refused with the field
/// named and the state as it was; in range but odd (a def the kit lacks, a stale target with a
/// dead body and a verb index the def has not, `on` a dead entity, more loaded than it holds,
/// a kind it does not hold) — taken, and worked 10 ticks: nothing panics, nothing goes
/// non-finite.
#[test]
fn hostile_tool_data_is_refused_or_worked_cleanly() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -0.5, 0.5, 0.0);
    let torch = spawn(app, "torch", [0.0, 0.0051], 2);
    let dead = spawn(app, "rod_5", [0.3, 0.0056], 2);
    call(app, "build.delete", json!({"entity": dead}));
    step(app, 2);
    let patch = |app: &mut App, pointer: &str, value: gv_core::Value| {
        app.call("entity.patch", json!({"entity": torch, "component": "tool.Tool", "pointer": pointer, "value": value}))
    };
    let mut bad = Vec::new();
    for (pointer, value) in [
        ("/loaded", json!({"weld_rod": 1000})),
        ("/loaded", json!({"Weld Rod": 1})),
        ("/progress", json!(601)),
        ("/left", json!(4294967296u64)),
        ("/left", json!(-1)),
        ("/def", json!("")),
        ("/def", json!("x".repeat(65))),
        ("/note", json!("n".repeat(257))),
        ("/target", json!({"verb": 16, "bodies": []})),
        ("/target", json!({"verb": 0, "bodies": vec![dead; 9]})),
        ("/working", json!("yes")),
        ("/nonsense", json!(1)),
    ] {
        let hash = app.state_hash_hex();
        match patch(app, pointer, value.clone()) {
            Ok(v) => bad.push(format!("{pointer} = {value}: taken ({v})")),
            Err(err) => {
                if app.state_hash_hex() != hash {
                    bad.push(format!("{pointer} = {value}: refused ({err}) but the state changed"));
                }
                eprintln!("REFUSED tool.Tool {pointer} = {}: {}", value.to_string().chars().take(40).collect::<String>(), err.message);
            }
        }
    }
    let image = app.snapshot().unwrap();
    for (what, writes) in [
        ("a def the kit lacks, working", vec![("/def", json!("plasma_cutter")), ("/working", json!(true))]),
        (
            "a stale target",
            vec![
                ("/target", json!({"verb": 15, "bodies": [dead, dead]})),
                ("/progress", json!(600)),
                ("/working", json!(true)),
                ("/left", json!(600)),
            ],
        ),
        ("on a dead entity", vec![("/on", json!(dead)), ("/working", json!(true)), ("/left", json!(30))]),
        ("999 loaded of 1", vec![("/loaded", json!({"weld_rod": 999, "screw": 5})), ("/working", json!(true)), ("/left", json!(30))]),
    ] {
        app.restore(&image).unwrap();
        for (p, v) in writes {
            if let Err(err) = patch(app, p, v.clone()) {
                bad.push(format!("{what}: {p} = {v} refused: {err}"));
            }
        }
        step(app, 10);
        assert_eq!(app.last_panic, None, "{what}");
        all_finite(app).unwrap_or_else(|e| bad.push(format!("{what}: {e}")));
        let i = call(app, "tool.info", json!({"tool": torch}));
        eprintln!("WORKED {what}: working {} note {} loaded {}", i["working"], i["note"], i["loaded"]);
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

// ------------------------------------------------------------------------------------ cost

/// `bodies` bodies at rest on ten fixed shelves 1 m apart: workshop blocks (parts, layer 1; the
/// workshop holds 1024 parts) up to 1 000, loose 24 mm boxes (`entity.spawn`) for the rest,
/// settled until they sleep.
fn resting_blocks(app: &mut App, bodies: usize) {
    let per_shelf = bodies.div_ceil(10).max(1);
    let mut n = 0;
    for shelf in 0..10 {
        let top = -8.0 + 1.0 * shelf as f32;
        floor(app, -9.8, 9.8, top);
        for i in 0..per_shelf {
            if n == bodies {
                break;
            }
            let x = -9.6 + 19.0 * i as f32 / per_shelf as f32;
            let y = top + 0.0005 + 0.012;
            if n < 1000 && (i % 2 == 0 || bodies - n <= 1000 - n.min(1000)) {
                spawn(app, "block", [x, y], 1);
            } else {
                let c = json!({
                    "core.Transform2D": {"pos": [x, y]},
                    "physics.RigidBody": {"kind": "dynamic"},
                    "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.012, 0.012]}}, "friction": 0.8},
                });
                call(app, "entity.spawn", json!({"name": "box", "components": c}));
            }
            n += 1;
        }
    }
    for _ in 0..40 {
        step(app, 30);
        if app.perf.gauges.get("physics.awake").copied() == Some(0.0) {
            break;
        }
    }
}

/// The least of three medians of 60 running frames of `system`'s own time and of the whole
/// tick, ms (the per-system clock; a busy machine slows frames, never speeds one up).
fn system_cost(e: &mut gv_engine::Engine, system: &str) -> (f64, f64) {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    call(&mut e.app, "sim.resume", json!({}));
    for _ in 0..3 {
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
    }
    let (mut own, mut all) = (f64::MAX, f64::MAX);
    for _ in 0..3 {
        let (mut o, mut a) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            assert_eq!(e.frame(DT), gv_engine::Step::Continue);
            o.push(e.app.perf.systems.get(system).map_or(0.0, |p| p.last_ms));
            a.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
        }
        (own, all) = (own.min(median(o)), all.min(median(a)));
    }
    call(&mut e.app, "sim.pause", json!({}));
    (own, all)
}

/// The screwdriver of the core kit worked (`tool.use`, over nothing it can work: every verb
/// asks for its targets every tick), 1 and 10 of them, among 0 and 1 000 resting blocks:
/// `tool.work`'s own time by the per-system clock (the test profile). A worked tool costs what
/// is near its tip, not the world: ten among 1 000 blocks take about what they take among none
/// (measured 0.138 against 0.125 ms, 3.5 % of the tick), where the review measured 9.32 ms,
/// 71 % of a 13.1 ms tick (every verb synced the physics world and queried every body). The
/// bounds: a share of the tick ten times the measured one (35 %), and five times the cost
/// among none (measured 1.11 times; the review's 43). docs/systems/tool.md, "Cost".
#[test]
fn a_worked_tool_costs_what_is_at_its_tip_not_the_world() {
    let mut rows = Vec::new();
    for bodies in [0usize, 1000] {
        for tools in [1usize, 10] {
            let mut e = engine(Rig::Workshop);
            let app = &mut e.app;
            resting_blocks(app, bodies);
            floor(app, -9.8, 9.8, 9.0);
            let mut drivers = Vec::new();
            for i in 0..tools {
                drivers.push(spawn(app, "screwdriver", [-4.5 + i as f32, 9.0 + 0.0056], 2));
            }
            step(app, 30);
            for d in &drivers {
                call(app, "tool.use", json!({"tool": d, "ticks": 600}));
            }
            let (own, all) = system_cost(&mut e, "tool.work");
            let working = call(&mut e.app, "tool.list", json!({"working": true}))["count"].as_u64().unwrap();
            eprintln!(
                "COST {tools} screwdrivers worked among {bodies} resting blocks: tool.work {own:.4} ms of a tick of {all:.3} ms ({working} working)"
            );
            assert_eq!(working as usize, tools);
            rows.push((bodies, tools, own, all));
        }
    }
    let (ten_small, (ten_big, tick)) = (rows[1].2, (rows[3].2, rows[3].3));
    let share = ten_big / tick;
    assert!(share < 0.35, "10 worked among 1 000 blocks: tool.work {ten_big:.3} ms, {:.1} % of the tick of {tick:.3} ms", share * 100.0);
    assert!(ten_big < 5.0 * ten_small, "10 worked among 1 000 blocks: {ten_big:.4} ms, among none {ten_small:.4} ms");
}
