//! A machine's riders (docs/systems/machine.md, "Riders": a wire with both plugs in its
//! sockets) go where the machine goes: the hop of a wired cart (the editor's, the hand's,
//! `machine.shift`) takes its wire, the hopped cart drives past what stands on the layer it
//! left, and a copy and a save of it are wired and run. Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test machine_riders`).
use gravivarg::power::Motor;
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

mod stress;
use stress::*;

// ------------------------------------------------------------------------------------ helpers

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

struct Device {
    entities: Vec<Entity>,
}

impl Device {
    fn named(&self, app: &App, name: &str) -> Entity {
        *self
            .entities
            .iter()
            .find(|e| app.world.get::<gv_core::Name>(**e).is_some_and(|n| n.0 == name))
            .unwrap_or_else(|| panic!("no entity named {name} among {:?}", self.entities))
    }
    fn body(&self) -> Entity {
        self.entities[0]
    }
}

fn device(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Device {
    let r = call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}));
    Device { entities: ents(&r["entities"]) }
}

/// The workshop as the game opens it (bench, kit, camera, panels), paused, with the core
/// packages and the folder packages under `extra`.
fn game_with(extra: &[&std::path::Path]) -> Engine {
    let mut roots = vec![packages().display().to_string()];
    roots.extend(extra.iter().map(|r| r.display().to_string()));
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", roots.join(","))]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2
            && !e.app.world.find_by_name("bench").is_empty()
            && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0)
        {
            break;
        }
    }
    call(&mut e.app, "ui.tree", json!({}));
    for _ in 0..3 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    e
}

fn game() -> Engine {
    game_with(&[])
}

fn act(app: &mut App, p: Value) -> Value {
    let r = call(app, "ui.act", p.clone());
    assert_eq!(r["ok"], true, "{p}: {r}");
    r
}

fn hand(app: &mut App) -> Value {
    if app.call("hand.state", json!({"player": 1})).is_err() {
        call(app, "hand.move", json!({"player": 1, "to": [0.0, 0.1]}));
        step(app, 1);
    }
    call(app, "hand.state", json!({"player": 1}))["hands"][0].clone()
}

fn hand_to(app: &mut App, at: [f32; 2], layer: i32) {
    let h = hand(app);
    let now = h["layer"].as_i64().unwrap() as i32;
    let up = [f(&h["pos"][0]), at[1].max(f(&h["pos"][1])).max(0.1)];
    call(app, "hand.move", json!({"player": 1, "to": up}));
    step(app, 4);
    for _ in 0..(layer - now).abs() {
        call(app, "hand.hop", json!({"player": 1, "delta": (layer - now).signum()}));
    }
    call(app, "hand.move", json!({"player": 1, "to": at}));
    step(app, 8);
}

fn grab(app: &mut App, body: Entity, off: [f32; 2]) {
    let p = pos(app, body);
    let layer = app.world.get::<gv_physics::DepthLayer>(body).unwrap().index;
    hand_to(app, [p[0] + off[0], p[1] + off[1]], layer);
    call(app, "hand.materialize", json!({"player": 1}));
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 6);
    let h = hand(app);
    assert_eq!(h["grip"]["target"], json!(body), "the hand grips {body}: {h}");
}

fn docked_in(app: &App, plug: Entity) -> Option<Entity> {
    app.world.get::<gravivarg::dock::Plug>(plug).and_then(|p| p.socket)
}

fn layer_of(app: &App, e: Entity) -> i32 {
    app.world.get::<gv_physics::DepthLayer>(e).unwrap_or_else(|| panic!("{e} has no layer")).index
}

fn motor_of(app: &App, e: Entity) -> Motor {
    app.world.get_cloned::<Motor>(e).unwrap_or_else(|| panic!("{e} has no power.Motor"))
}

/// Dock `plug` in `socket` by the API (10 mm off, then `dock.plug`): it docks in the next tick.
fn api_plug(app: &mut App, plug: Entity, socket: Entity) {
    let at = pos(app, socket);
    call(app, "entity.set", json!({"entity": plug, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
    call(app, "dock.plug", json!({"plug": plug, "socket": socket}));
}

// ------------------------------------------------------------------------------------ cart

struct Cart {
    chassis: Entity,
    motor: Device,
    battery: Device,
    wire: Device,
}

const AXLE_Y: f32 = 0.0205;

/// The electric cart of tests/devices.rs on `layer` (wheels on `layer + 1`), wired by the API.
fn ecart(app: &mut App, x: f32, layer: i32) -> Cart {
    let chassis = spawn(app, "rod_11", [x, AXLE_Y], layer);
    let motor = device(app, "electric_motor", [x - 0.0555 - 0.026, AXLE_Y], layer);
    let w = call(app, "build.fix", json!({"at": [x - 0.0555, AXLE_Y], "part": motor.body()}));
    assert_eq!(w["made"], "weld", "{w}");
    let pin = motor.named(app, "pin");
    let front = spawn(app, "wheel", pos(app, pin), layer + 2);
    call(app, "build.snap", json!({"entity": front, "delta": -1}));
    assert_eq!(component(app, pin, "build.Anchor")["lock"]["part"], json!(front));
    spawn(app, "wheel", [x + 0.05, AXLE_Y], layer + 1);
    call(app, "build.axle", json!({"at": [x + 0.05, AXLE_Y]}));
    let battery = device(app, "battery", [x, AXLE_Y + 0.0055 + 0.0161], layer);
    let w = call(app, "build.fix", json!({"at": [x, AXLE_Y + 0.0055], "part": battery.body()}));
    assert_eq!(w["made"], "weld", "{w}");
    call(app, "machine.root", json!({"entity": chassis, "name": "ecart", "pivot": chassis}));
    let wire = device(app, "wire", [x + 0.03, 0.1], layer);
    let (a, b) = (wire.named(app, "plug_a"), wire.named(app, "plug_b"));
    let (t, s) = (battery.named(app, "terminal"), motor.named(app, "socket"));
    api_plug(app, a, t);
    api_plug(app, b, s);
    step(app, 1);
    assert_eq!((docked_in(app, a), docked_in(app, b)), (Some(t), Some(s)), "docked in the next tick");
    Cart { chassis, motor, battery, wire }
}

// ------------------------------------------------------------------------------------ hop

/// The wired cart hopped one layer forward in the editor (selected as a machine, the
/// inspector's `+`, what E does): the player expects the whole of it there, its wire too.
/// (Stage 6 review: `machine.shift`, the editor's hop, left the riders, so the wire's plugs
/// stayed on layer 2, docked in sockets on layer 3.)
#[test]
fn the_editors_hop_of_a_wired_cart_takes_its_wire_along() {
    let mut e = game();
    let app = &mut e.app;
    let c = ecart(app, 0.12, 2);
    let (a, b) = (c.wire.named(app, "plug_a"), c.wire.named(app, "plug_b"));
    call(app, "build.motor", json!({"anchor": c.motor.named(app, "pin"), "throttle": 0.0}));
    step(app, 10);
    call(app, "editor.select", json!({"entity": c.chassis, "machine": true}));
    act(app, json!({"id": "inspector.layer_up"}));
    step(app, 1);
    assert_eq!(layer_of(app, c.chassis), 3, "the cart hopped");
    let (t, s) = (c.battery.named(app, "terminal"), c.motor.named(app, "socket"));
    assert_eq!((docked_in(app, a), docked_in(app, b)), (Some(t), Some(s)), "still wired");
    assert_eq!(
        (layer_of(app, a), layer_of(app, b)),
        (layer_of(app, c.battery.body()), layer_of(app, c.motor.body())),
        "the wire's plugs hopped with the sockets they are docked in"
    );
}

/// The same with the hand: it holds the cart's chassis and hops a layer (the wheel). (Stage 6
/// review: the hand's hop took the five bodies and left the wire's plugs on layer 2.)
#[test]
fn a_cart_hopped_by_the_hand_takes_its_wire_along() {
    let mut e = game();
    let app = &mut e.app;
    let c = ecart(app, 0.12, 2);
    let (a, b) = (c.wire.named(app, "plug_a"), c.wire.named(app, "plug_b"));
    call(app, "build.motor", json!({"anchor": c.motor.named(app, "pin"), "throttle": 0.0}));
    step(app, 30);
    grab(app, c.chassis, [0.02, 0.012]);
    call(app, "hand.hop", json!({"player": 1, "delta": 1}));
    step(app, 10);
    assert_eq!(layer_of(app, c.chassis), 3, "the hand hopped the cart: {}", hand(app));
    assert!(docked_in(app, a).is_some() && docked_in(app, b).is_some(), "still wired");
    assert_eq!((layer_of(app, a), layer_of(app, b)), (3, 3), "the wire's plugs hopped with the cart");
}

/// A player hops a running cart to the layer in front to drive it past a block on its own layer.
/// (Stage 6 review: the wire's plug at the motor's socket stayed on the old layer, caught on the
/// block and held the cart there for 4 s, its wheel spinning at 6 rad/s.)
#[test]
fn a_hopped_cart_drives_past_a_block_on_the_layer_it_left() {
    let mut e = game();
    let app = &mut e.app;
    let c = ecart(app, 0.12, 2);
    step(app, 30);
    let s = pos(app, c.motor.named(app, "socket"));
    let bx = s[0] - 0.06;
    let block = spawn(app, "block", [bx, 0.0121], 2);
    call(app, "build.fix", json!({"at": [bx, 0.0005], "part": block}));
    call(app, "machine.shift", json!({"entity": c.chassis, "delta": 1}));
    step(app, 240);
    let m = motor_of(app, c.motor.named(app, "pin"));
    let s1 = pos(app, c.motor.named(app, "socket"));
    assert!(m.volts > 8.9 && m.speed > 5.0, "it runs: {m:?}");
    assert!(
        s1[0] < bx - 0.03,
        "the cart (on layers 3-4) drove past the block on layer 2 at x {bx}: its socket at {s1:?}, its wire's plugs on layers {} {}",
        layer_of(app, c.wire.named(app, "plug_a")),
        layer_of(app, c.wire.named(app, "plug_b"))
    );
}

/// A hopped cart copied (`machine.copy`, the editor's Duplicate): the copy runs on its own
/// battery, as a copy of the cart does before the hop. (Stage 6 review: the copied plugs landed
/// a layer below the copy's sockets, never docked, and the copy stood dead at 0 V.)
#[test]
fn a_copy_of_a_hopped_cart_runs_on_its_own_battery() {
    let mut e = game();
    let app = &mut e.app;
    let c = ecart(app, 0.12, 2);
    let (a, b) = (c.wire.named(app, "plug_a"), c.wire.named(app, "plug_b"));
    step(app, 10);
    call(app, "machine.shift", json!({"entity": c.chassis, "delta": 1}));
    step(app, 1);
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.0, 0.0], "layer": 5}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let copy_of = |e: Entity| map.iter().find(|(o, _)| *o == e).map(|(_, c)| *c).unwrap_or_else(|| panic!("{e} not copied: {r}"));
    step(app, 30);
    let (ca, cb, pin) = (copy_of(a), copy_of(b), copy_of(c.motor.named(app, "pin")));
    let m = motor_of(app, pin);
    assert!(
        docked_in(app, ca).is_some() && docked_in(app, cb).is_some() && m.volts > 8.9,
        "the copy is wired and powered: plugs on layers {} {} docked {:?} {:?}, chassis on {}, motor {m:?}",
        layer_of(app, ca),
        layer_of(app, cb),
        docked_in(app, ca),
        docked_in(app, cb),
        layer_of(app, copy_of(c.chassis))
    );
}

/// A hopped cart saved as a kind (`machine.save`) spawns wired, powered and running, as the
/// cart saved before the hop does (tests/devices.rs). (Stage 6 review: the kind wrote the
/// plugs on their old layer, off the sockets, and the catalog skipped it.)
#[test]
fn a_saved_hopped_cart_spawns_wired_and_running() {
    let root = tmp("riders_hopped_cart");
    package(&root, "ptest", &[]);
    let mut e = game_with(&[&root]);
    let app = &mut e.app;
    let c = ecart(app, 0.12, 2);
    call(app, "build.motor", json!({"anchor": c.motor.named(app, "pin"), "throttle": 0.0}));
    step(app, 10);
    call(app, "machine.shift", json!({"entity": c.chassis, "delta": 1}));
    step(app, 1);
    let r = call(app, "machine.save", json!({"entity": c.chassis, "name": "hcart", "package": "ptest"}));
    eprintln!("saved {}", r["left"]);
    let cat = call(app, "build.catalog", json!({}));
    let row = cat["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == "hcart").cloned();
    let row = row.unwrap_or_else(|| panic!("the saved cart is a kind: skipped {:?}", cat["skipped"]));
    eprintln!("row {row}");
    let s = call(app, "build.spawn", json!({"kind": "hcart", "pos": [-0.1, AXLE_Y], "layer": 4}));
    let made = ents(&s["entities"]);
    step(app, 2);
    let plugs: Vec<Entity> = made.iter().copied().filter(|e| app.world.has::<gravivarg::dock::Plug>(*e)).collect();
    let pin = made.iter().copied().find(|e| app.world.has::<Motor>(*e)).unwrap();
    call(app, "build.motor", json!({"anchor": pin, "throttle": 1.0}));
    step(app, 30);
    let m = motor_of(app, pin);
    let layers: Vec<i32> = plugs.iter().map(|p| layer_of(app, *p)).collect();
    assert!(
        plugs.len() == 2 && plugs.iter().all(|p| docked_in(app, *p).is_some()) && m.volts > 8.9,
        "the spawned cart is wired and powered: plugs {plugs:?} on layers {layers:?}, chassis on {}, motor {m:?}",
        layer_of(app, made[0])
    );
}

/// The cart with its wire's two plugs put a layer in front of the sockets they are docked in
/// (an edit: `entity.set` of their `physics.DepthLayer`; they stay docked): a copy puts each
/// plug on the layer of the copy's socket it is docked in, so the copy's plugs dock and it
/// runs on its own battery; a save writes them there, so the kind is one tied thing the catalog
/// takes. Without that, a copy and a save put them a layer off the sockets (their own layer).
#[test]
fn a_copy_and_a_save_put_a_plug_docked_across_layers_on_its_sockets_layer() {
    let root = tmp("riders_across");
    package(&root, "ptest", &[]);
    let mut e = game_with(&[&root]);
    let app = &mut e.app;
    let c = ecart(app, 0.12, 2);
    let (a, b) = (c.wire.named(app, "plug_a"), c.wire.named(app, "plug_b"));
    step(app, 10);
    for p in [a, b] {
        call(app, "entity.set", json!({"entity": p, "components": {"physics.DepthLayer": {"index": 3}}}));
    }
    step(app, 2);
    assert_eq!((layer_of(app, a), layer_of(app, b)), (3, 3), "the plugs a layer in front");
    assert!(docked_in(app, a).is_some() && docked_in(app, b).is_some(), "still docked");
    let info = call(app, "machine.info", json!({"entity": c.chassis}));
    assert_eq!(info["riders"].as_array().map(Vec::len), Some(2), "{info}");
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.0, 0.0], "layer": 5}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let copy_of = |e: Entity| map.iter().find(|(o, _)| *o == e).map(|(_, c)| *c).unwrap_or_else(|| panic!("{e} not copied: {r}"));
    let (ca, cb) = (copy_of(a), copy_of(b));
    let (bat, mot) = (copy_of(c.battery.body()), copy_of(c.motor.body()));
    assert_eq!((layer_of(app, ca), layer_of(app, cb)), (layer_of(app, bat), layer_of(app, mot)), "the copy's plugs on its sockets' layer");
    step(app, 30);
    let m = motor_of(app, copy_of(c.motor.named(app, "pin")));
    assert!(docked_in(app, ca).is_some() && docked_in(app, cb).is_some() && m.volts > 8.9, "the copy runs: {m:?}");
    let s = call(app, "machine.save", json!({"entity": c.chassis, "name": "across", "package": "ptest"}));
    let file = &s["file"]["entities"];
    let layer_in_file = |name: &str| {
        file.as_array().unwrap().iter().find(|x| x["name"] == name).map(|x| x["components"]["physics.DepthLayer"]["index"].clone())
    };
    assert_eq!(layer_in_file("plug_a"), layer_in_file("battery"), "{file}");
    assert_eq!(layer_in_file("plug_b"), layer_in_file("housing"), "{file}");
    assert!(layer_in_file("plug_a").is_some() && layer_in_file("housing").is_some(), "{file}");
    let cat = call(app, "build.catalog", json!({}));
    assert!(cat["kinds"].as_array().unwrap().iter().any(|k| k["kind"] == "across"), "skipped {:?}", cat["skipped"]);
}
