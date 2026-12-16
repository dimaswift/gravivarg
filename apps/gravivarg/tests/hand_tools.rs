//! The core's tools in a player's hands (docs/systems/tool.md, "The torch and the
//! screwdriver"): the workshop start scene with its kit on the shelf, a player's hand driven as
//! a player drives it (`hand.move`, `hand.materialize`, `hand.grab`, `hand.hop`, `hand.turn`)
//! and the F key (`input.press` / `input.release`). The torch takes a rod and welds two steel
//! rods; it refuses wood and an empty jaw; the screwdriver takes screws, fixes two parts and
//! takes a screw out again; a bolt and a nut hold more than a screw; one hand holds a part while
//! the other welds it; old worlds that name the items that went load with a warning; the kit at
//! rest writes nothing. Natively and as wasm under node (`cargo wtest -p gravivarg --test
//! hand_tools`).
mod stress;
mod tooling;
use gravivarg::hand::{HAND_RADIUS, WORK_KEY};
use gravivarg::tool::{Kit, Shown, Spent, Tool};
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use stress::*;
use tooling::{TOOL_SIGNALS, connectors, ears, loaded, note, said, tool_info};

/// The layer the tests build on: in front of the kit (layer 0), on the bench (every layer).
const L: i32 = 3;

/// The workshop start scene as the game boots it, paused and loaded, its kit settled.
fn shop() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    assert_eq!(boots.as_deref(), Some(gravivarg::START_SCENE));
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0);
    step(&mut e.app, 30);
    e
}

/// The one entity of the scene named `name`.
fn named(app: &App, name: &str) -> Entity {
    let found = app.world.find_by_name(name);
    assert_eq!(found.len(), 1, "one {name}: {found:?}");
    found[0]
}

fn layer_of(app: &App, e: Entity) -> i32 {
    app.world.get::<gv_physics::DepthLayer>(e).map(|d| d.index).unwrap_or_else(|| panic!("{e} is on every layer"))
}

fn hand_of(app: &mut App, p: u32) -> Value {
    call(app, "hand.state", json!({"player": p}))["hands"][0].clone()
}

/// Player `p`'s hand as a ghost on `layer`.
fn ghost_on(app: &mut App, p: u32, layer: i32) {
    call(app, "hand.materialize", json!({"player": p, "on": false}));
    call(app, "hand.grab", json!({"player": p, "on": false}));
    step(app, 1);
    for _ in 0..8 {
        let now = hand_of(app, p)["layer"].as_i64().unwrap() as i32;
        if now == layer {
            return;
        }
        call(app, "hand.hop", json!({"player": p, "delta": (layer - now).signum()}));
        step(app, 1);
    }
    panic!("hand {p} did not reach layer {layer}: {}", hand_of(app, p));
}

/// The lowest height at which a hand at `x` is clear of `part` (on its layer), coming down.
fn clear_above(app: &mut App, part: Entity, x: f32) -> f32 {
    let (c, l) = (pos(app, part), layer_of(app, part));
    let mut y = c[1] + 0.08;
    while y > c[1] - 0.08 {
        let q = json!({"center": [x, y - 0.0005], "radius": HAND_RADIUS + 0.0005, "depth_layer": l});
        let hits = call(app, "physics.query_circle", q);
        if hits["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            return y;
        }
        y -= 0.0005;
    }
    panic!("nothing of {part} under x = {x}");
}

/// Player `p` comes down over `part` at `x` on its layer, solid, and takes it.
fn take_at(app: &mut App, p: u32, part: Entity, x: f32) {
    let l = layer_of(app, part);
    ghost_on(app, p, l);
    let y = clear_above(app, part, x);
    call(app, "hand.move", json!({"player": p, "to": [x, y + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p, "on": true}));
    step(app, 2);
    assert_eq!(hand_of(app, p)["solid"], json!(true), "{}", hand_of(app, p));
    call(app, "hand.move", json!({"player": p, "to": [x, y]}));
    step(app, 30);
    call(app, "hand.grab", json!({"player": p, "on": true}));
    step(app, 1);
    assert_eq!(hand_of(app, p)["grip"]["target"], json!(part), "hand {p} takes {part}: {}", hand_of(app, p));
}

/// Player `p`'s hand hops `delta` layers with what it holds.
fn hop(app: &mut App, p: u32, delta: i32) {
    for _ in 0..delta.abs() {
        call(app, "hand.hop", json!({"player": p, "delta": delta.signum()}));
        step(app, 1);
    }
}

/// Player `p` takes the tool named `name` from the shelf by its grip, lifts it 4 cm and turns
/// it a quarter turn clockwise: it points down, its tip below the hand.
fn tool_down(app: &mut App, p: u32, name: &str) -> Entity {
    let tool = named(app, name);
    let def = tool_info(app, tool)["def"].as_str().unwrap().to_string();
    let grip = call(app, "tool.kit", json!({}))["tools"][&def]["grip"]["at"].clone();
    let x = pos(app, tool)[0] + f(&grip[0]);
    take_at(app, p, tool, x);
    step(app, 10);
    let c = hand_of(app, p)["cursor"].clone();
    call(app, "hand.move", json!({"player": p, "to": [f(&c[0]), f(&c[1]) + 0.04]}));
    step(app, 30);
    call(app, "hand.turn", json!({"player": p, "steps": -6}));
    step(app, 30);
    let rot = tf(app, tool).rot;
    assert!((rot + std::f32::consts::FRAC_PI_2).abs() < 0.05, "{name} points down: {rot}");
    tool
}

fn tip(app: &mut App, tool: Entity) -> [f32; 2] {
    let t = tool_info(app, tool)["tip"].clone();
    [f(&t[0]), f(&t[1])]
}

/// Player `p`, holding `tool`, brings its tip to `target` (within 0.3 mm): like a player
/// watching the tip, it moves the cursor by what is still missing.
fn tip_to(app: &mut App, p: u32, tool: Entity, target: [f32; 2]) {
    for _ in 0..20 {
        let (cursor, t) = (hand_of(app, p)["cursor"].clone(), tip(app, tool));
        let to = [f(&cursor[0]) + target[0] - t[0], f(&cursor[1]) + target[1] - t[1]];
        call(app, "hand.move", json!({"player": p, "to": to}));
        step(app, 20);
        if dist(tip(app, tool), target) < 3.0e-4 {
            return;
        }
    }
    panic!("the tip of {tool} did not reach {target:?}: it is at {:?} ({})", tip(app, tool), hand_of(app, p));
}

/// Player `p`, holding `part`, brings the part's origin to `target` (within 0.3 mm).
fn carry(app: &mut App, p: u32, part: Entity, target: [f32; 2]) {
    for _ in 0..16 {
        let (cursor, c) = (hand_of(app, p)["cursor"].clone(), pos(app, part));
        call(app, "hand.move", json!({"player": p, "to": [f(&cursor[0]) + target[0] - c[0], f(&cursor[1]) + target[1] - c[1]]}));
        step(app, 30);
        if dist(pos(app, part), target) < 3.0e-4 {
            return;
        }
    }
    panic!("{part} did not reach {target:?}: it is at {:?}", pos(app, part));
}

/// F held for `ticks` ticks (down before the first, up after the last).
fn hold_f(app: &mut App, ticks: u64) {
    call(app, "input.press", json!({"key": WORK_KEY}));
    step(app, ticks);
    call(app, "input.release", json!({"key": WORK_KEY}));
    step(app, 1);
}

/// Where `tool` loads, in its own frame: its `load` verb's `at` (the torch's jaw), else its
/// tip (the screwdriver's end).
fn load_point(app: &mut App, tool: Entity) -> [f32; 2] {
    let def = tool_info(app, tool)["def"].as_str().unwrap().to_string();
    let d = call(app, "tool.kit", json!({}))["tools"][&def].clone();
    let load = d["verbs"].as_array().unwrap().iter().find_map(|v| v.get("load").cloned()).expect("a tool that loads");
    let at = if load["at"].is_array() { &load["at"] } else { &d["tip"] };
    [f(&at[0]), f(&at[1])]
}

/// Player `p` loads `part` into `tool` (pointing down): the point it loads at (the torch's jaw,
/// the screwdriver's tip) over it, F pressed once.
fn load_from(app: &mut App, p: u32, tool: Entity, part: Entity) {
    let kind = component(app, part, "build.Part")["kind"].as_str().unwrap().to_string();
    let had = loaded(app, tool, &kind);
    let at = pos(app, part);
    // The tip goes where it is when the load point is over the part (the tool keeps its turn).
    let (local, t) = (load_point(app, tool), tf(app, tool));
    let (sn, cs) = t.rot.sin_cos();
    let load = [t.pos[0] + cs * local[0] - sn * local[1], t.pos[1] + sn * local[0] + cs * local[1]];
    let now = tip(app, tool);
    tip_to(app, p, tool, [at[0] + now[0] - load[0], at[1] + 0.002 + now[1] - load[1]]);
    call(app, "input.press", json!({"key": WORK_KEY, "ticks": 1}));
    step(app, 2);
    assert!(!alive(app, part), "{part} loaded: {}", tool_info(app, tool));
    assert_eq!(loaded(app, tool, &kind), had + 1, "{}", tool_info(app, tool));
    // Lifted 4 cm, as a player does before carrying it on: with the torch's jaw down at a rod
    // on the bench its body hangs low, and carried sideways from there it sweeps what lies on
    // its layer.
    let c = hand_of(app, p)["cursor"].clone();
    call(app, "hand.move", json!({"player": p, "to": [f(&c[0]), f(&c[1]) + 0.04]}));
    step(app, 30);
}

/// What is drawn on `tool` (its `tool.Shown` entities' kinds).
fn shown_on(app: &App, tool: Entity) -> Vec<String> {
    app.world.store::<Shown>().iter().filter(|(_, s)| s.tool == tool).map(|(_, s)| s.kind.clone()).collect()
}

/// Two steel rods end to end on the bench on layer `layer`: a rod_7 whose right end is at `x`
/// and a rod_5 from there on. Returns them and the top of their seam.
fn rods_end_to_end(app: &mut App, x: f32, layer: i32) -> (Entity, Entity, [f32; 2]) {
    let a = spawn(app, "rod_7", [x - 0.0355, 0.0056], layer);
    let b = spawn(app, "rod_5", [x + 0.0255, 0.0056], layer);
    step(app, 30);
    (a, b, [x, pos(app, a)[1] + 0.0055])
}

/// The emissions of the torch's arc so far (`effect.streams`).
fn arc_emissions(app: &mut App, torch: Entity) -> u64 {
    let s = call(app, "effect.streams", json!({}));
    let mine = s["streams"].as_array().unwrap().iter().find(|x| x["entity"] == json!(torch)).cloned();
    let mine = mine.unwrap_or_else(|| panic!("no stream on the torch: {s}"));
    assert_eq!(mine["effect"], json!("arc"));
    mine["emissions"].as_u64().unwrap()
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort();
    v
}

/// The two bodies a connector holds.
fn held_by(app: &mut App, c: Entity) -> Vec<Entity> {
    let ji = call(app, "joint.info", json!({"joint": c}));
    sorted(vec![ent(&ji["a"]), ent(&ji["b"])])
}

// ------------------------------------------------------------------------------------ the torch

/// The torch from the shelf: player 1 takes it by its grip, turns it to point down, loads the
/// top weld rod of the shelf's stack (F pressed at it: it is clamped in the jaw and drawn
/// there), carries it to the building layer and holds F at the seam of two steel rods: the arc
/// burns (its stream on, sparks emitted) and at the 40th tick the rods are welded at the row's
/// strength, the rod burnt. With the jaw empty F says so and makes nothing. A rod from the
/// bench, then a seam of steel and wood: refused with a note, the rod still in the jaw.
#[test]
fn the_torch_from_the_shelf_welds_two_steel_rods_with_f_held() {
    let mut e = shop();
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let (a, b, seam) = rods_end_to_end(app, 0.12, L);
    let torch = tool_down(app, 1, "torch");
    assert_eq!((tool_info(app, torch)["holder"].is_null(), shown_on(app, torch)), (false, Vec::<String>::new()));
    load_from(app, 1, torch, named(app, "weld_rod_c"));
    assert_eq!(shown_on(app, torch), ["weld_rod"], "the rod is drawn in the jaw");
    hop(app, 1, L);
    assert_eq!(layer_of(app, torch), L);
    // At the seam, F held: the arc burns, sparks fly, the work goes on.
    tip_to(app, 1, torch, [seam[0], seam[1] + 0.0005]);
    let before = arc_emissions(app, torch);
    call(app, "input.press", json!({"key": WORK_KEY}));
    step(app, 20);
    let i = tool_info(app, torch);
    assert_eq!((i["verb"].clone(), i["progress"].clone(), i["ticks"].clone()), (json!("join"), json!(20), json!(40)), "{i}");
    let target: Vec<Entity> = i["target"].as_array().unwrap().iter().map(ent).collect();
    assert_eq!(sorted(target), sorted(vec![a, b]), "the two rods: {i}");
    assert_eq!(component(app, torch, "effect.Stream")["on"], json!(true), "the arc burns");
    let sparks = arc_emissions(app, torch) - before;
    assert!(sparks >= 15, "sparks: {sparks} emissions in 20 ticks at 60 a second");
    assert!(connectors(app, "weld").is_empty(), "not yet");
    step(app, 20);
    let welds = connectors(app, "weld");
    assert_eq!(welds.len(), 1, "welded at the 40th tick: {}", tool_info(app, torch));
    assert_eq!(held_by(app, welds[0]), sorted(vec![a, b]));
    let s = stress_of(app, welds[0]).unwrap();
    assert_eq!((s.break_force, s.max_bend), (Some(10.0), Some(0.5)), "the row's strength; a weld bends, then breaks");
    assert_eq!(app.world.get_cloned::<Spent>(welds[0]).map(|s| s.uses), Some([("weld_rod".to_string(), 1)].into()));
    assert_eq!(loaded(app, torch, "weld_rod"), 0, "the rod burnt");
    assert!(shown_on(app, torch).is_empty(), "and no longer drawn");
    assert_eq!(component(app, torch, "effect.Stream")["on"], json!(false), "the arc is out");
    let done = said(&heard, "tool_done");
    assert_eq!(done.last().map(|d| d.2["made"].clone()), Some(json!(welds[0])), "{done:?}");
    // F still held: the work is done until it is pressed again.
    step(app, 30);
    assert_eq!((connectors(app, "weld").len(), tool_info(app, torch)["working"].clone()), (1, json!(false)));
    call(app, "input.release", json!({"key": WORK_KEY}));
    step(app, 1);
    // The jaw is empty: F at another seam says so and makes nothing.
    let (c, d, seam2) = rods_end_to_end(app, -0.03, L);
    tip_to(app, 1, torch, [seam2[0], seam2[1] + 0.0005]);
    hold_f(app, 45);
    assert_eq!(note(app, torch), "no weld rod loaded");
    assert_eq!(connectors(app, "weld").len(), 1, "nothing welded without a rod");
    assert!(alive(app, c) && alive(app, d));
    // A rod lying on the bench, loaded; a wooden block against a steel rod: F held at their
    // seam refuses, and the rod stays in the jaw.
    let rod = spawn(app, "weld_rod", [0.2, 0.0016], L);
    step(app, 30);
    load_from(app, 1, torch, rod);
    let block = spawn(app, "block", [-0.2, 0.0121], L);
    let steel = spawn(app, "rod_5", [-0.188 + 0.0256, 0.0056], L);
    step(app, 30);
    let wood_seam = [pos(app, block)[0] + 0.012, pos(app, steel)[1] + 0.0055];
    tip_to(app, 1, torch, [wood_seam[0], wood_seam[1] + 0.0005]);
    hold_f(app, 45);
    assert_eq!(note(app, torch), "the parts are not weldable");
    assert_eq!(loaded(app, torch, "weld_rod"), 1, "nothing used up");
    assert_eq!(connectors(app, "weld").len(), 1, "no weld of wood");
    let refused: Vec<String> = said(&heard, "tool_refused").iter().map(|x| x.2["note"].as_str().unwrap().to_string()).collect();
    assert!(refused.contains(&"no weld rod loaded".into()) && refused.contains(&"the parts are not weldable".into()), "{refused:?}");
}

/// Two hands: player 2 holds a rod in the air, its end against the end of a rod lying on the
/// bench; player 1 welds the seam with the torch (one hand is enough for it). Player 2 lifts
/// its rod: the other comes with it.
#[test]
fn one_hand_holds_a_part_while_the_other_welds_it() {
    let mut e = shop();
    let app = &mut e.app;
    let torch = tool_down(app, 1, "torch");
    load_from(app, 1, torch, named(app, "weld_rod_c"));
    hop(app, 1, L);
    let a = spawn(app, "rod_7", [0.03, 0.0056], L);
    let b = spawn(app, "rod_5", [0.16, 0.0056], L);
    step(app, 30);
    take_at(app, 2, b, 0.17);
    carry(app, 2, b, [0.16, 0.03]);
    carry(app, 2, b, [0.03 + 0.0355 + 0.0255 + 0.0002, 0.0058]);
    assert!(pos(app, b)[1] > 0.0057, "held up: it is off the bench: {:?}", pos(app, b));
    let seam = [0.03 + 0.0355 + 0.0001, pos(app, a)[1] + 0.0055 + 0.0005];
    tip_to(app, 1, torch, seam);
    hold_f(app, 40);
    let welds = connectors(app, "weld");
    assert_eq!(welds.len(), 1, "{}", tool_info(app, torch));
    assert_eq!(held_by(app, welds[0]), sorted(vec![a, b]));
    assert_eq!(hand_of(app, 2)["grip"]["target"], json!(b), "still held");
    let c = hand_of(app, 2)["cursor"].clone();
    call(app, "hand.move", json!({"player": 2, "to": [f(&c[0]), f(&c[1]) + 0.05]}));
    step(app, 60);
    assert!(pos(app, a)[1] > 0.02, "the rod welded to it came up: {:?}", pos(app, a));
    assert_eq!(connectors(app, "weld"), welds, "the weld held");
}

// ------------------------------------------------------------------------------------ the screwdriver

/// The screwdriver from the shelf: player 1 loads two screws from the shelf's pile (F at each),
/// carries it in front of two rods on adjacent layers (1 and 2) and holds F over where they
/// overlap: a screw in 30 ticks, at the row's strength; again 10 mm on, the second. F held
/// over the first screw takes it out in 20 ticks, back into the tool; the other stays.
#[test]
fn the_screwdriver_drives_two_screws_and_takes_one_out() {
    let mut e = shop();
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let ra = spawn(app, "rod_7", [-0.1, 0.0056], 1);
    let rb = spawn(app, "rod_5", [-0.06, 0.0056], 2);
    step(app, 30);
    let sd = tool_down(app, 1, "screwdriver");
    load_from(app, 1, sd, named(app, "screw_c"));
    load_from(app, 1, sd, named(app, "screw_d"));
    assert_eq!(shown_on(app, sd), ["screw"], "a screw drawn on its tip");
    hop(app, 1, L);
    let top = pos(app, ra)[1] + 0.0055 + 0.001;
    tip_to(app, 1, sd, [-0.08, top]);
    call(app, "input.press", json!({"key": WORK_KEY}));
    step(app, 29);
    assert_eq!((tool_info(app, sd)["progress"].clone(), connectors(app, "screw").len()), (json!(29), 0));
    step(app, 1);
    call(app, "input.release", json!({"key": WORK_KEY}));
    step(app, 1);
    let first = connectors(app, "screw");
    assert_eq!(first.len(), 1, "screwed at the 30th tick: {}", tool_info(app, sd));
    assert_eq!(held_by(app, first[0]), sorted(vec![ra, rb]));
    assert_eq!(stress_of(app, first[0]).and_then(|s| s.break_force), Some(16.0), "the row's strength");
    assert_eq!(loaded(app, sd, "screw"), 1);
    tip_to(app, 1, sd, [-0.07, top]);
    hold_f(app, 30);
    let both = connectors(app, "screw");
    assert_eq!((both.len(), loaded(app, sd, "screw")), (2, 0), "{}", tool_info(app, sd));
    assert!(shown_on(app, sd).is_empty());
    // Back over the first: F held takes it out, into the tool.
    tip_to(app, 1, sd, [-0.08, top]);
    hold_f(app, 20);
    let left = connectors(app, "screw");
    assert_eq!(left.len(), 1, "{}", tool_info(app, sd));
    assert!(!left.contains(&first[0]), "the first went");
    assert_eq!(loaded(app, sd, "screw"), 1, "back into the tool");
    assert_eq!(shown_on(app, sd), ["screw"]);
    let done = said(&heard, "tool_done");
    assert_eq!(done.last().map(|d| d.2["verb"].clone()), Some(json!("unjoin")), "{done:?}");
}

/// A fixed ledge on `layer` only, its middle at `at`, half extents `half`.
fn ledge(app: &mut App, at: [f32; 2], half: [f32; 2], layer: i32) -> Entity {
    let c = json!({
        "core.Transform2D": {"pos": at},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": half}}, "friction": 0.8},
        "physics.DepthLayer": {"index": layer},
    });
    ent(&call(app, "entity.spawn", json!({"name": "ledge", "components": c}))["entity"])
}

/// The load a fastener let go at: player 1, holding the screwdriver on layer 3, fixes a rod_7
/// on layer 2 by its first hole to a fixed ledge on layer 1 (the rod lies on a support until
/// then) and lifts the tool away; the support goes and the rod hangs from the fastener. Then a
/// force pulls its last hole down, 0.005 N more every tick, until the fastener breaks. Returns
/// the fastener's kind, its strength and the force it broke at, N.
fn break_under_load(app: &mut App, sd: Entity, x: f32, heard: &Heard) -> (String, f32, f32) {
    const Y: f32 = 0.05;
    ledge(app, [x - 0.02, Y], [0.02, 0.005], 1);
    let support = ledge(app, [x + 0.0255, Y - 0.0105], [0.03, 0.005], 2);
    let rod = spawn(app, "rod_7", [x + 0.0255, Y + 0.0001], 2);
    step(app, 30);
    let had: Vec<Entity> = [connectors(app, "screw"), connectors(app, "bolt")].concat();
    tip_to(app, 1, sd, [x - 0.005, pos(app, rod)[1]]);
    hold_f(app, 40);
    let made: Vec<Entity> = [connectors(app, "screw"), connectors(app, "bolt")].concat().into_iter().filter(|c| !had.contains(c)).collect();
    assert_eq!(made.len(), 1, "{}", tool_info(app, sd));
    let c = made[0];
    let kind = call(app, "joint.info", json!({"joint": c}))["kind"].as_str().unwrap().to_string();
    let strength = stress_of(app, c).and_then(|s| s.break_force).unwrap();
    tip_to(app, 1, sd, [x - 0.005, Y + 0.05]);
    call(app, "entity.despawn", json!({"entity": support}));
    step(app, 30);
    assert!(alive(app, c) && tf(app, rod).rot.abs() < 0.01, "the rod hangs level from the {kind}: {}", tf(app, rod).rot);
    heard.borrow_mut().clear();
    let mut force = 0.0f32;
    for _ in 0..1000 {
        force += 0.005;
        let t = tf(app, rod);
        let end = [t.pos[0] + 0.0305 * t.rot.cos(), t.pos[1] + 0.0305 * t.rot.sin()];
        call(app, "physics.apply_impulse", json!({"entity": rod, "impulse": [0.0, -force * DT as f32], "point": end}));
        step(app, 1);
        if heard.borrow().iter().any(|(_, _, d)| d["joint"] == json!(c)) {
            return (kind, strength, force);
        }
    }
    panic!("the {kind} held {force} N");
}

/// A bolt and a nut hold more than a screw: the screwdriver loaded with a screw, a bolt and a
/// nut (from the shelf) fixes two hanging rods, the first with the bolt and the nut (its first
/// join), the second with the screw; each is pulled down at its end until it lets go. Each
/// breaks where its strength says (torque = strength × its arm: screw 2.8 mm, bolt 3.4 mm,
/// over the 61 mm from the fastener to the pull, less the rod's own weight), the bolt at about
/// three times the screw's load.
#[test]
fn a_bolt_and_a_nut_hold_more_than_a_screw() {
    let mut e = shop();
    let app = &mut e.app;
    let heard = ear(app);
    let sd = tool_down(app, 1, "screwdriver");
    for name in ["screw_c", "bolt_b", "nut_a"] {
        load_from(app, 1, sd, named(app, name));
    }
    hop(app, 1, L);
    let (bolt, bolt_strength, bolt_load) = break_under_load(app, sd, 0.0, &heard);
    assert_eq!((bolt.as_str(), loaded(app, sd, "bolt"), loaded(app, sd, "nut")), ("bolt", 0, 0));
    let (screw, screw_strength, screw_load) = break_under_load(app, sd, -0.12, &heard);
    assert_eq!((screw.as_str(), loaded(app, sd, "screw")), ("screw", 0));
    eprintln!("BREAK screw {screw_strength} N: let go at {screw_load:.3} N; bolt {bolt_strength} N: at {bolt_load:.3} N");
    let weight = 0.013695712 * 0.981 * 0.0305;
    for (what, strength, arm, got) in [("screw", screw_strength, 0.0028, screw_load), ("bolt", bolt_strength, 0.0034, bolt_load)] {
        near(&format!("{what} breaks"), got, (strength * arm - weight) / 0.061, 0.1);
    }
    assert!(bolt_load > 2.5 * screw_load, "the bolt holds more: {bolt_load} N against {screw_load} N");
}

// ------------------------------------------------------------------------------------ old worlds

/// A solid hand makes a part (its key, `hand.spawn`) beside itself within its grab reach, and a
/// grab takes it: every kind of one body, the tools and what they use included. A box-shaped
/// kind used to be put as far off as its corners reach: a screw's top 4.8 mm under the hand,
/// a torch's 22.5 mm, which the hand could not grab.
#[test]
fn a_hand_makes_every_part_within_its_grab_reach() {
    let mut e = shop();
    let app = &mut e.app;
    let kinds: Vec<String> = call(app, "build.catalog", json!({}))["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| k.get("machine").is_none_or(|m| m.is_null()))
        .map(|k| k["kind"].as_str().unwrap().to_string())
        .collect();
    for kit in ["torch", "screwdriver", "weld_rod", "screw", "bolt", "nut", "block", "gear_32", "rod_11", "rope"] {
        assert!(kinds.iter().any(|k| k == kit), "{kit} is one of {kinds:?}");
    }
    ghost_on(app, 1, L);
    call(app, "hand.move", json!({"player": 1, "to": [-0.1, 0.2]}));
    step(app, 30);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    for kind in &kinds {
        let before: Vec<Entity> = parts_of(app, kind);
        call(app, "hand.spawn", json!({"player": 1, "kind": kind}));
        step(app, 1);
        let made: Vec<Entity> = parts_of(app, kind).into_iter().filter(|p| !before.contains(p)).collect();
        assert!(!made.is_empty(), "{kind}: {}", hand_of(app, 1)["note"]);
        call(app, "hand.grab", json!({"player": 1}));
        step(app, 1);
        let h = hand_of(app, 1);
        assert!(h["grip"]["target"].as_str().is_some_and(|t| made.iter().any(|m| m.to_string() == t)), "{kind}: {h}");
        call(app, "hand.grab", json!({"player": 1, "on": false}));
        step(app, 1);
        // A rope's segments go with the first.
        for part in made {
            if app.world.is_alive(part) {
                call(app, "build.delete", json!({"entity": part}));
            }
        }
        step(app, 1);
    }
}

/// Every part of `kind` there is.
fn parts_of(app: &mut App, kind: &str) -> Vec<Entity> {
    call(app, "build.state", json!({}))["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kind"] == kind)
        .map(|p| serde_json::from_value(p["entity"].clone()).unwrap())
        .collect()
}

/// The `welder` and the self-applying `screw` items went in stage 7. A scene that names a
/// welder kit loads with a warning (the catalog's unknown kind) and the rest of it; a project
/// saved with an old welder part opens with it lying there, a body of a kind the catalog does
/// not know: `build.use` refuses it with a hint, a hand takes it and F does nothing with it,
/// `build.spawn` of it is an unknown kind. (An old screw item is a `screw` by name, now a
/// consumable: the screwdriver loads it.)
#[test]
fn old_worlds_that_name_the_items_that_went_load_with_a_warning() {
    let root = tmp("old_items");
    let scene = json!({
        "format": "gv-scene/1",
        "entities": [
            {"name": "old_welder", "components": {"core.Transform2D": {"pos": [0.0, 0.05]}, "build.Kit": {"kind": "welder", "layer": 0}}},
            {"name": "a_rod", "components": {"core.Transform2D": {"pos": [0.06, 0.05]}, "build.Kit": {"kind": "rod_7", "layer": 0}}},
        ],
    });
    package(&root, "old", &[("scenes/old.scene.json", scene.to_string())]);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let app = &mut e.app;
    // Projects are saved in memory: a test leaves no file behind (natively they would go to
    // `.gravivarg/saves/` under the working folder, the crate's sources).
    app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    floor(app, -0.3, 0.3, 0.0);
    let cursor = call(app, "log.tail", json!({"limit": 1}))["cursor"].as_u64().unwrap_or(0);
    call(app, "scene.load", json!({"path": "old:/scenes/old.scene.json"}));
    step(app, 10);
    let tail = call(app, "log.tail", json!({"after": cursor, "level": "warn", "target": "build", "limit": 100}));
    let warned: Vec<&str> = tail["records"].as_array().unwrap().iter().filter_map(|r| r["msg"].as_str()).collect();
    assert!(warned.iter().any(|m| m.contains("unknown kind 'welder'")), "{warned:?}");
    assert!(app.world.find_by_name("old_welder").is_empty(), "no welder");
    let rod = named(app, "a_rod");
    assert_eq!(component(app, rod, "build.Part")["kind"], json!("rod_7"), "the rest of the scene is there");
    // A project saved before: an old welder and an old screw item, as the old kind files made
    // them.
    let old = |kind: &str, at: [f32; 2], shape: Value, mass: f32| {
        json!({
            "core.Transform2D": {"pos": at},
            "body.Body": {"material": "steel"},
            "build.Part": {"kind": kind, "sockets": []},
            "physics.Collider": {"shape": shape, "friction": 0.5, "layer": 1, "mask": 4294967295u32},
            "physics.MassProps": {"mass": mass, "center": [0.0, 0.0]},
            "physics.RigidBody": {"kind": "dynamic"},
            "physics.DepthLayer": {"index": 0},
            "render.Visual": {"mesh": "builtin:/prim/box?w=0.008&h=0.008&d=0.006", "material": "pm/steel_painted?tint=#c8382c"},
        })
    };
    let w = old("welder", [-0.1, 0.0041], json!({"cuboid": {"half_extents": [0.004, 0.004]}}), 0.02);
    let welder = ent(&call(app, "entity.spawn", json!({"name": "welder", "components": w}))["entity"]);
    let s = old("screw", [-0.15, 0.0031], json!({"circle": {"radius": 0.003}}), 0.002);
    let screw = ent(&call(app, "entity.spawn", json!({"name": "screw", "components": s}))["entity"]);
    step(app, 30);
    call(app, "project.save", json!({"name": "stage7_old_items"}));
    // Gone from the world, back from the project.
    call(app, "entity.despawn", json!({"entity": welder}));
    call(app, "entity.despawn", json!({"entity": screw}));
    assert!(!alive(app, welder) && !alive(app, screw));
    let opened = call(app, "project.open", json!({"name": "stage7_old_items"}));
    // Found again by name (ids may change when a save is loaded).
    let (welder, screw) = (named(app, "welder"), named(app, "screw"));
    assert!(alive(app, welder) && alive(app, screw), "{opened}");
    assert_eq!(component(app, welder, "build.Part")["kind"], json!("welder"));
    let kinds: Vec<Value> = call(app, "build.catalog", json!({}))["kinds"].as_array().unwrap().iter().map(|k| k["kind"].clone()).collect();
    assert!(!kinds.contains(&json!("welder")) && kinds.contains(&json!("screw")), "{kinds:?}");
    let err = refused(app, "build.use", json!({"item": welder}), gv_core::codes::BAD_STATE);
    assert!(err.message.contains("a welder is not an item"), "{err}");
    let err = refused(app, "build.use", json!({"item": screw}), gv_core::codes::BAD_STATE);
    assert!(err.message.contains("a screw is not an item"), "{err}");
    let err = refused(app, "build.spawn", json!({"kind": "welder", "pos": [0.0, 0.05], "layer": 0}), -32602);
    assert!(err.message.contains("unknown kind 'welder'"), "{err}");
    // A hand takes the welder and presses F: nothing happens, nothing breaks.
    take_at(app, 1, welder, -0.1);
    call(app, "input.press", json!({"key": WORK_KEY, "ticks": 1}));
    step(app, 30);
    assert_eq!(hand_of(app, 1)["grip"]["target"], json!(welder), "{}", hand_of(app, 1));
    assert_eq!(connectors(app, "weld"), Vec::<Entity>::new());
    // The old screw is a screw now: a screwdriver pointing down at it loads it.
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let at = pos(app, screw);
    let sd = spawn_turned(app, "screwdriver", [at[0], at[1] + 0.002 + 0.03], 0, -std::f32::consts::FRAC_PI_2);
    step(app, 1);
    let used = call(app, "tool.use", json!({"tool": sd, "ticks": 2}));
    step(app, 3);
    assert_eq!((loaded(app, sd, "screw"), alive(app, screw)), (1, false), "{used} {}", tool_info(app, sd));
}

// ------------------------------------------------------------------------------------ at rest

/// The write version of the columns tools touch, and of the kit.
fn versions(app: &App) -> Vec<(&'static str, u64)> {
    let w = &app.world;
    vec![
        ("tool.Tool", w.store_version::<Tool>()),
        ("tool.Shown", w.store_version::<Shown>()),
        ("tool.Spent", w.store_version::<Spent>()),
        ("tool.Steady", w.store_version::<gravivarg::tool::Steady>()),
        ("tool.Kit", w.resource_version::<Kit>()),
        ("effect.Stream", w.store_version::<gravivarg::effect::Stream>()),
        ("build.Fastener", w.store_version::<gravivarg::build::Fastener>()),
    ]
}

/// The start scene's kit at rest: once it sleeps on the shelf, 600 ticks write none of the
/// columns tools touch; `tool.work` and `tool.follow` cost next to nothing then (the per-system
/// clock, the test profile; the bound is about ten times the largest measured).
#[test]
fn the_starter_kit_at_rest_writes_nothing() {
    let mut e = shop();
    let kit: Vec<Entity> = ["torch", "screwdriver", "weld_rod_a", "screw_a", "bolt_a", "nut_a"].iter().map(|n| named(&e.app, n)).collect();
    let mut t = 0;
    while !kit.iter().all(|b| sleeping(&e.app, *b)) {
        step(&mut e.app, 10);
        t += 10;
        assert!(t <= 1200, "the kit sleeps");
    }
    step(&mut e.app, 2);
    let before = versions(&e.app);
    step(&mut e.app, 600);
    let after = versions(&e.app);
    let written: Vec<&str> = before.iter().zip(&after).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect();
    assert!(written.is_empty(), "written at rest: {written:?}");
    call(&mut e.app, "sim.resume", json!({}));
    let mut ms = [0.0f64; 3];
    for _ in 0..60 {
        assert_eq!(e.frame(DT), Step::Continue);
        for (i, n) in ["tool.work", "tool.follow"].iter().enumerate() {
            ms[i] += e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms) / 60.0;
        }
        ms[2] += e.app.perf.tick.last_ms / 60.0;
    }
    eprintln!("COST the kit at rest: tool.work {:.5} ms, tool.follow {:.5} ms, tick {:.3} ms", ms[0], ms[1], ms[2]);
    assert!(ms[0] + ms[1] < 0.05, "tool.work + tool.follow at rest: {:.5} ms", ms[0] + ms[1]);
}
