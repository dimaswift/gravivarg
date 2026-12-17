//! The core kit (the torch, the screwdriver and what they use) in the workshop start scene,
//! driven the way a player drives it (`hand.move`, `hand.materialize`, `hand.grab`, `hand.turn`,
//! `hand.hop`, the F key through `input.press`), and what the player reads on the screen
//! (`ui.tree`): docs/systems/tool.md, "The core kit". Each test holds a defect stage 7's review
//! found (the player's lens). Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test tool_play`).
mod stress;
use gravivarg::hand::{HAND_RADIUS, WORK_KEY};
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use stress::*;

/// The layer the tests build on: in front of the kit (layer 0), on the bench (every layer).
const L: i32 = 3;

/// The workshop start scene as the game boots it, paused and loaded, its kit settled; with a
/// project store, so the status line's panel works (`ui.tree`).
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
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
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

fn tool_info(app: &mut App, tool: Entity) -> Value {
    call(app, "tool.info", json!({"tool": tool}))
}

fn note(app: &mut App, tool: Entity) -> String {
    tool_info(app, tool)["note"].as_str().unwrap().to_string()
}

fn loaded(app: &mut App, tool: Entity, kind: &str) -> u64 {
    tool_info(app, tool)["loaded"].get(kind).and_then(Value::as_u64).unwrap_or(0)
}

fn connectors(app: &mut App, kind: &str) -> Vec<Entity> {
    let r = call(app, "joint.list", json!({}));
    r["connectors"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).map(|c| ent(&c["connector"])).collect()
}

/// The two bodies a connector holds, sorted.
fn held_by(app: &mut App, c: Entity) -> Vec<Entity> {
    let ji = call(app, "joint.info", json!({"joint": c}));
    let mut v = vec![ent(&ji["a"]), ent(&ji["b"])];
    v.sort();
    v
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
    if call(app, "hand.state", json!({}))["hands"].as_array().unwrap().iter().all(|h| h["player"] != json!(p)) {
        call(app, "hand.move", json!({"player": p, "to": [x, 0.15]}));
        step(app, 2);
    }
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

fn hop(app: &mut App, p: u32, delta: i32) {
    for _ in 0..delta.abs() {
        call(app, "hand.hop", json!({"player": p, "delta": delta.signum()}));
        step(app, 1);
    }
}

/// Player `p` takes the tool named `name` from the shelf by its grip, lifts it 4 cm, turns it a
/// quarter turn clockwise (it points down) and carries it to layer `L`.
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
    hop(app, p, L - layer_of(app, tool));
    assert_eq!(layer_of(app, tool), L);
    tool
}

/// The world point of `tool`'s body frame point `local`.
fn on_tool(app: &App, tool: Entity, local: [f32; 2]) -> [f32; 2] {
    let t = tf(app, tool);
    let (s, c) = t.rot.sin_cos();
    [t.pos[0] + c * local[0] - s * local[1], t.pos[1] + s * local[0] + c * local[1]]
}

/// Player `p`, holding `tool`, brings the tool's body point `local` to `target` (within
/// 0.3 mm): like a player watching that point, it moves the cursor by what is still missing.
fn point_to(app: &mut App, p: u32, tool: Entity, local: [f32; 2], target: [f32; 2]) {
    for _ in 0..20 {
        let (cursor, t) = (hand_of(app, p)["cursor"].clone(), on_tool(app, tool, local));
        let to = [f(&cursor[0]) + target[0] - t[0], f(&cursor[1]) + target[1] - t[1]];
        call(app, "hand.move", json!({"player": p, "to": to}));
        step(app, 20);
        if dist(on_tool(app, tool, local), target) < 3.0e-4 {
            return;
        }
    }
    panic!("{local:?} of {tool} did not reach {target:?}: it is at {:?} ({})", on_tool(app, tool, local), hand_of(app, p));
}

/// The tip of `tool` in its body frame (its def's).
fn tip_local(app: &mut App, tool: Entity) -> [f32; 2] {
    let def = tool_info(app, tool)["def"].as_str().unwrap().to_string();
    let t = call(app, "tool.kit", json!({}))["tools"][&def]["tip"].clone();
    [f(&t[0]), f(&t[1])]
}

fn tip_to(app: &mut App, p: u32, tool: Entity, target: [f32; 2]) {
    let local = tip_local(app, tool);
    point_to(app, p, tool, local, target);
}

/// F held for `ticks` ticks (down before the first, up after the last).
fn hold_f(app: &mut App, ticks: u64) {
    call(app, "input.press", json!({"key": WORK_KEY}));
    step(app, ticks);
    call(app, "input.release", json!({"key": WORK_KEY}));
    step(app, 1);
}

/// Two steel rods end to end on the bench on `layer`: a rod_7 whose right end is at `x` and a
/// rod_5 from there on. Returns them and the top of their seam.
fn rods_end_to_end(app: &mut App, x: f32, layer: i32) -> (Entity, Entity, [f32; 2]) {
    let a = spawn(app, "rod_7", [x - 0.0355, 0.0056], layer);
    let b = spawn(app, "rod_5", [x + 0.0255, 0.0056], layer);
    step(app, 30);
    (a, b, [x, pos(app, a)[1] + 0.0055])
}

/// Every text a player can read in the panels: texts, labels, values and tooltips.
fn screen_text(app: &mut App) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        for k in ["text", "label", "tooltip", "value", "title"] {
            if let Some(s) = v.get(k).and_then(Value::as_str) {
                out.push(s.to_string());
            }
        }
        for k in ["children", "items"] {
            for c in v.get(k).and_then(Value::as_array).into_iter().flatten() {
                walk(c, out);
            }
        }
    }
    let t = call(app, "ui.tree", json!({}));
    let mut out = Vec::new();
    for v in t["views"].as_array().unwrap() {
        walk(v, &mut out);
    }
    out
}

/// The view `id` of the panels.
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

/// Has `s` an entity handle like "65v0" in it (what a player cannot read)?
fn names_an_entity(s: &str) -> bool {
    let b = s.as_bytes();
    (0..b.len()).any(|i| b[i] == b'v' && i > 0 && b[i - 1].is_ascii_digit() && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()))
}

// ------------------------------------------------------------------------------------ the torch

/// A player holds F with the torch at a seam and it refuses (its jaw is empty): the status line
/// says why ("torch: no weld rod loaded", `editor.state`'s `tool_note`). Stage 7's review: the
/// tool knew why, but nothing on the screen said so (the status line showed the editor's note
/// or the keys), so a refused torch and a torch held away from any seam looked the same.
#[test]
fn a_refused_torch_says_why_where_the_player_looks() {
    let mut e = shop();
    let torch = tool_down(&mut e.app, 1, "torch");
    let (_, _, seam) = rods_end_to_end(&mut e.app, 0.12, L);
    tip_to(&mut e.app, 1, torch, [seam[0], seam[1] + 0.0005]);
    // Start (the hand plays while the world runs), F held.
    let r = call(&mut e.app, "ui.act", json!({"id": "toolbar.run"}));
    assert_eq!(r["ok"], true, "{r}");
    call(&mut e.app, "input.press", json!({"key": WORK_KEY}));
    for _ in 0..30 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    assert_eq!(call(&mut e.app, "editor.state", json!({}))["mode"], "hand", "the world runs");
    let why = note(&mut e.app, torch);
    assert_eq!(why, "no weld rod loaded", "{}", tool_info(&mut e.app, torch));
    let texts = screen_text(&mut e.app);
    let shown = texts.iter().any(|t| t.contains(&why));
    assert!(shown, "the torch refuses ('{why}') and the screen does not say so; what the player reads: {texts:?}");
}

/// The torch refuses while the editor's note says something too ("running"): the status line
/// keeps the two apart, and the note is written by the hand that holds the torch as well (the
/// hand panel, at `editor.state`'s `tool_note_at`). Stage 7's review: the status line read
/// "running torch: no weld rod loaded", one sentence of two.
#[test]
fn a_refused_torch_is_told_apart_from_the_note_and_by_the_hand() {
    let mut e = shop();
    let torch = tool_down(&mut e.app, 1, "torch");
    let (_, _, seam) = rods_end_to_end(&mut e.app, 0.12, L);
    tip_to(&mut e.app, 1, torch, [seam[0], seam[1] + 0.0005]);
    let r = call(&mut e.app, "ui.act", json!({"id": "toolbar.run"}));
    assert_eq!(r["ok"], true, "{r}");
    call(&mut e.app, "input.press", json!({"key": WORK_KEY}));
    for _ in 0..30 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    let app = &mut e.app;
    let st = call(app, "editor.state", json!({}));
    assert_eq!((&st["note"], &st["tool_note"]), (&json!("running"), &json!("torch: no weld rod loaded")), "{st}");
    // The status line as it reads, left to right.
    let row = view(app, "status").unwrap()["children"][0]["children"].clone();
    let line: Vec<&str> = row.as_array().unwrap().iter().filter_map(|v| v["text"].as_str()).collect();
    let line = line.join(" ");
    assert!(
        line.contains("running | torch: no weld rod loaded"),
        "the editor's note and the tool's run together: the status line reads '{line}'"
    );
    // By the hand: the hand panel writes it next to where the hand is drawn.
    let hand = hand_of(app, 1);
    let at = [f(&st["tool_note_at"][0]), f(&st["tool_note_at"][1])];
    let hp = [f(&hand["pos"][0]), f(&hand["pos"][1])];
    let layer = hand["layer"].as_i64().unwrap() as i32;
    let back = gravivarg::editor::screen_to_layer(&app.world, at, gravivarg::editor::aspect(app), layer);
    assert!(back.is_some_and(|b| dist(b, hp) < 1e-4), "tool_note_at {at:?} is where the hand {hp:?} is drawn: under it is {back:?}");
    let shapes = view(app, "hand").expect("the hand panel is shown while the tool has something to say");
    let size = call(app, "ui.tree", json!({"panel": "hand"}))["viewport"].clone();
    let (w, h) = (f(&size["width"]), f(&size["height"]));
    let note = shapes["items"].as_array().unwrap().iter().find(|i| i["text"] == "torch: no weld rod loaded").cloned();
    let note = note.unwrap_or_else(|| panic!("the hand panel does not write the note: {shapes}"));
    let (x, y) = (f(&note["at"][0]), f(&note["at"][1]));
    assert!(
        (x - at[0] * w).abs() < 40.0 && (y - at[1] * h).abs() < 40.0,
        "the note is written at ({x}, {y}), the hand is at ({}, {})",
        at[0] * w,
        at[1] * h
    );
}

/// The torch is empty and the player puts its jaw (the front end of the red body, where a rod
/// is clamped and drawn) on a weld rod lying on the bench and presses F, as its kind doc says:
/// the rod is clamped (its `load` takes at `at` [0.025, 0], the jaw). Stage 7's review: it
/// loaded at the tip, 30 mm beyond the jaw in empty air (tip 55 mm along the 50 mm body), and
/// nothing showed it. The control: the screwdriver's end on a screw loads it.
#[test]
fn an_empty_torch_takes_the_rod_its_jaw_is_put_on() {
    let mut e = shop();
    let app = &mut e.app;
    // The control: the screwdriver's end on a screw loads it.
    let sd = tool_down(app, 2, "screwdriver");
    let screw = spawn(app, "screw", [0.2, 0.0016], L);
    step(app, 30);
    let top = clear_above(app, screw, pos(app, screw)[0]) - HAND_RADIUS;
    point_to(app, 2, sd, [0.0225, 0.0], [pos(app, screw)[0], top + 0.001]);
    call(app, "hand.work", json!({"player": 2, "on": true}));
    step(app, 2);
    call(app, "hand.work", json!({"player": 2, "on": false}));
    step(app, 1);
    assert_eq!(loaded(app, sd, "screw"), 1, "the screwdriver's end on a screw takes it: {}", tool_info(app, sd));
    call(app, "hand.move", json!({"player": 2, "to": [0.25, 0.15]}));
    step(app, 30);
    // The torch: its jaw end 1 mm over a rod lying on the bench, F pressed.
    let torch = tool_down(app, 1, "torch");
    assert_eq!(loaded(app, torch, "weld_rod"), 0);
    let rod = spawn(app, "weld_rod", [-0.05, 0.0016], L);
    step(app, 30);
    let top = clear_above(app, rod, pos(app, rod)[0]) - HAND_RADIUS;
    point_to(app, 1, torch, [0.025, 0.0], [pos(app, rod)[0], top + 0.001]);
    let jaw = on_tool(app, torch, [0.025, 0.0]);
    assert!(dist(jaw, [pos(app, rod)[0], top]) < 0.0015, "the jaw rests on the rod: {jaw:?}, its top {top}");
    // tool.info says where it takes a rod (stage 8: an agent read only the tip's place).
    let at = tool_info(app, torch)["load_at"]["weld_rod"].clone();
    assert!(dist([f(&at[0]), f(&at[1])], jaw) < 1e-4, "tool.info's load_at.weld_rod {at} is the jaw {jaw:?}");
    call(app, "input.press", json!({"key": WORK_KEY, "ticks": 1}));
    step(app, 3);
    assert!(
        loaded(app, torch, "weld_rod") == 1 && !alive(app, rod),
        "the jaw is on the rod and F does not clamp it: '{}', the tip at {:?}, 30 mm below the jaw {jaw:?}",
        note(app, torch),
        tool_info(app, torch)["tip"]
    );
}

/// The empty torch held tip down with its tip right on a loose weld rod, worked (`tool.use`, as
/// F held): nothing is loaded, because the torch takes a rod at its jaw, 30 mm behind the tip,
/// and `tool.info` says where that is (`load_at.weld_rod`: the jaw, in the world). Stage 8's
/// review: tool.info gave the tip's place but not the jaw's, the note said only "no weld rod
/// loaded", and agent.md's worked example said "F over `weld_rod_c` loads one" right after
/// saying where the tip is: the cold agent put the tip on the rod.
#[test]
fn an_empty_torch_with_its_tip_on_a_weld_rod_says_where_it_takes_one() {
    let mut e = shop();
    let app = &mut e.app;
    spawn(app, "rod_11", [0.0, 0.006], 1);
    let rod = spawn(app, "weld_rod", [0.0, 0.013], 1);
    step(app, 20);
    let [x, y] = pos(app, rod);
    let torch = spawn_turned(app, "torch", [x, y + 0.055], 1, -std::f32::consts::FRAC_PI_2);
    let info = tool_info(app, torch);
    let tip = [f(&info["tip"][0]), f(&info["tip"][1])];
    assert!(dist(tip, [x, y]) < 0.001, "the tip is on the weld rod: {tip:?}, the rod at {:?}", [x, y]);
    let jaw = [f(&info["load_at"]["weld_rod"][0]), f(&info["load_at"]["weld_rod"][1])];
    assert!(dist(jaw, [x, y + 0.030]) < 0.001, "the jaw is 30 mm behind the tip (above it): {jaw:?}: {info}");
    assert!(dist(jaw, on_tool(app, torch, [0.025, 0.0])) < 1e-6, "load_at is the load verb's `at` in the world");
    let ticks = u(&call(app, "tool.use", json!({"tool": torch}))["ticks"]);
    step(app, ticks + 1);
    let info = tool_info(app, torch);
    assert_eq!(info["loaded"], json!({}), "nothing loaded: the rod is at the tip, not the jaw: {info}");
    assert!(alive(app, rod));
    assert_eq!(info["note"], "no weld rod loaded", "{info}");
}

/// A weld rod is a steel part: a player welds one into a frame (end to end with a rod_5, the
/// torch's own weld). Then, the jaw empty, a tap of F with the tip at that rod leaves it in the
/// frame: `load` takes a loose part only (no fastener, pin or grip on it). Stage 7's review: it
/// took any weld rod at the tip, and `build.delete` took its weld with it.
#[test]
fn a_weld_rod_welded_into_a_frame_stays_in_it() {
    let mut e = shop();
    let app = &mut e.app;
    let torch = tool_down(app, 1, "torch");
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 1}));
    let frame = spawn(app, "rod_5", [0.12, 0.0056], L);
    let rod = spawn(app, "weld_rod", [0.12 + 0.0255 + 0.015 + 0.0003, 0.0016], L);
    step(app, 30);
    tip_to(app, 1, torch, [0.1456, 0.003]);
    hold_f(app, 45);
    let welds = connectors(app, "weld");
    assert_eq!(welds.len(), 1, "welded: {}", tool_info(app, torch));
    let weld = welds[0];
    let mut both = vec![frame, rod];
    both.sort();
    assert_eq!(held_by(app, weld), both, "the weld rod is welded to the frame");
    assert_eq!(loaded(app, torch, "weld_rod"), 0, "the jaw is empty");
    // A tap of F with the tip at the welded rod.
    let at = pos(app, rod);
    tip_to(app, 1, torch, [at[0], at[1] + 0.002]);
    call(app, "input.press", json!({"key": WORK_KEY, "ticks": 1}));
    step(app, 3);
    assert!(
        alive(app, rod) && alive(app, weld),
        "a tap of F pulled the welded rod out of its frame: rod alive {}, weld alive {}, the torch holds {} ({})",
        alive(app, rod),
        alive(app, weld),
        loaded(app, torch, "weld_rod"),
        tool_info(app, torch)
    );
}

/// Two steel rods end to end on the layer right behind the torch's, their seam right under its
/// tip: F held, the torch says there are parts under it one layer back (hop back: Q). Stage 7's
/// review: it said "nothing at the tip".
#[test]
fn a_seam_one_layer_back_is_not_nothing_at_the_tip() {
    let mut e = shop();
    let app = &mut e.app;
    let torch = tool_down(app, 1, "torch");
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 1}));
    let (a, b, seam) = rods_end_to_end(app, 0.12, L - 1);
    tip_to(app, 1, torch, [seam[0], seam[1] + 0.0005]);
    // The rods are under the tip on the layer behind.
    let q = call(app, "physics.query_circle", json!({"center": seam, "radius": 0.003, "depth_layer": L - 1}));
    let under: Vec<Entity> = q["hits"].as_array().unwrap().iter().map(|h| ent(&h["entity"])).collect();
    assert!(under.contains(&a) && under.contains(&b), "{under:?}");
    hold_f(app, 20);
    let why = note(app, torch);
    assert!(
        why != "nothing at the tip" && why.contains("layer"),
        "two weldable rods lie under the tip one layer back and the torch says '{why}'"
    );
}

// ------------------------------------------------------------------------------------ the screwdriver

/// The screwdriver drives a screw: F held for its 30 ticks, its `screw_drive` stream is on (a
/// ratchet heard, flecks of steel seen) while it works. Stage 7's review: nothing was seen or
/// heard, so a screwdriver that worked and one that was refused looked and sounded the same.
#[test]
fn a_screwdriver_at_work_is_seen_or_heard() {
    let mut e = shop();
    let app = &mut e.app;
    let a = spawn(app, "rod_7", [-0.1, 0.0056], 1);
    let b = spawn(app, "rod_5", [-0.06, 0.0056], 2);
    let sd = tool_down(app, 1, "screwdriver");
    call(app, "tool.load", json!({"tool": sd, "kind": "screw", "count": 1}));
    let top = pos(app, a)[1] + 0.0055 + 0.001;
    tip_to(app, 1, sd, [-0.08, top]);
    step(app, 60);
    let emitted = |app: &mut App| u(&call(app, "effect.stats", json!({}))["total"]["emitted"]);
    let before = emitted(app);
    call(app, "input.press", json!({"key": WORK_KEY}));
    step(app, 15);
    let i = tool_info(app, sd);
    assert_eq!((i["verb"].clone(), i["working"].clone()), (json!("join"), json!(true)), "it works: {i}");
    let streams = call(app, "effect.streams", json!({}));
    let on_tool = streams["streams"].as_array().unwrap().iter().any(|s| s["entity"] == json!(sd) && s["on"] == json!(true));
    step(app, 20);
    call(app, "input.release", json!({"key": WORK_KEY}));
    step(app, 1);
    let screws = connectors(app, "screw");
    assert_eq!(screws.len(), 1, "screwed: {}", tool_info(app, sd));
    let mut both = vec![a, b];
    both.sort();
    assert_eq!(held_by(app, screws[0]), both);
    let after = emitted(app);
    assert!(on_tool || after > before, "35 ticks of driving a screw in: no stream on the screwdriver, {} effects emitted", after - before);
}

/// The screwdriver is full (4 screws) and its tip is on a screw it drove: F held cannot take
/// the screw out, and the note says why in words a player reads ("no room in the tool for 1
/// screw"). Stage 7's review: it said "<id> and <id> are already fixed together here"
/// (joint.make's refusal of the next verb, a second screw, at its 30th tick).
#[test]
fn a_full_screwdriver_at_a_screw_says_it_is_full() {
    let mut e = shop();
    let app = &mut e.app;
    let a = spawn(app, "rod_7", [-0.1, 0.0056], 1);
    spawn(app, "rod_5", [-0.06, 0.0056], 2);
    let sd = tool_down(app, 1, "screwdriver");
    call(app, "tool.load", json!({"tool": sd, "kind": "screw", "count": 1}));
    let top = pos(app, a)[1] + 0.0055 + 0.001;
    tip_to(app, 1, sd, [-0.08, top]);
    hold_f(app, 35);
    assert_eq!(connectors(app, "screw").len(), 1, "screwed: {}", tool_info(app, sd));
    call(app, "tool.load", json!({"tool": sd, "kind": "screw", "count": 4}));
    assert_eq!(loaded(app, sd, "screw"), 4);
    hold_f(app, 45);
    assert_eq!(connectors(app, "screw").len(), 1, "the screw stays (no room for it in the tool)");
    let why = note(app, sd);
    assert!((why.contains("room") || why.contains("full")) && !names_an_entity(&why), "a full screwdriver at a screw says '{why}'");
}

// ------------------------------------------------------------------------------------ words

/// What the player reads calls a tool only what a hand holds and works, and names every edit
/// mode where it lists them. Stage 7's review: the Parts panel's "Hand tools" tooltip listed
/// the modes "Axle, Motor, Fix, Rope" (not Bolt, Slide and Spring); the anchor's and the
/// motor's tooltips began "Tool item."; the torch's and the screwdriver's said "(tool.Kit
/// 'torch')", a resource name.
#[test]
fn the_parts_panel_words_follow_the_stage() {
    let mut e = shop();
    for _ in 0..3 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    let app = &mut e.app;
    let hint = view(app, "parts.hand_tools").expect("the Parts panel's Hand tools text");
    let tip = hint["tooltip"].as_str().unwrap_or("").to_string();
    let mut wrong = Vec::new();
    for m in ["Axle", "Motor", "Fix", "Bolt", "Slide", "Spring", "Rope"] {
        if !tip.contains(m) {
            wrong.push(format!("the Hand tools tooltip lists the modes without {m}: '{tip}'"));
        }
    }
    for kind in ["anchor", "motor", "torch", "screwdriver"] {
        let v = view(app, &format!("parts.kind.{kind}")).unwrap_or_else(|| panic!("{kind} in the Parts panel"));
        let t = v["tooltip"].as_str().unwrap_or("").to_string();
        if t.starts_with("Tool item") || t.contains("tool.Kit") {
            wrong.push(format!("{kind}: '{t}'"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
