//! The devices as kind files (ADR 0009 stage 6, part C; docs/systems/power.md, "The devices"):
//! `battery`, `electric_motor`, `button`, `lamp` and `wire` of packages/core, made of data only,
//! as a player meets them: spawned from the parts panel, wired with the hand, a button pushed by
//! a hand and by a marble, a battery run down, a generator turned by hand, the Motors panel; a
//! cart that carries its own battery and motor as a machine, its wire riding with it (copied,
//! saved, moved); and the devices' session the same with and without frames, after a restore at
//! every tick and through a project. Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test devices`).
use gravivarg::power::{Load, Motor, Source, Switch};
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

mod stress;
use stress::*;

// ------------------------------------------------------------------------------------ helpers

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

/// The workshop's solver settings and gravity, the core packages only.
fn workshop() -> Engine {
    engine(Rig::Workshop)
}

/// A device of `kind` at `at` on `layer`: its entities as build.spawn made them, by the names
/// of the file (core.Name).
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
}

fn device(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Device {
    let r = call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}));
    Device { entities: ents(&r["entities"]) }
}

/// The workshop as the game opens it (its scene: the bench, the kit on layer 0, the camera
/// and the panels), paused, with the core packages and those of `extra`.
fn game(extra: &[&std::path::Path]) -> Engine {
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
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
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

/// Press a view of the panels (`ui.act`): what it called.
fn act(app: &mut App, p: Value) -> Value {
    let r = call(app, "ui.act", p.clone());
    assert_eq!(r["ok"], true, "{p}: {r}");
    r
}

/// A kind spawned from the parts panel on `layer` (its Layer slider, then a double click on its
/// name: `editor.spawn` in the middle of the view, selected), then dragged to `to` (`editor.move`,
/// what a drag in stasis does).
fn from_panel(app: &mut App, kind: &str, layer: i32, to: [f32; 2]) -> Device {
    act(app, json!({"id": "parts.layer", "value": layer}));
    let r = act(app, json!({"id": format!("parts.kind.{kind}"), "event": "double_click"}));
    let made = &r["calls"][0]["result"];
    assert_eq!(made["kind"], kind, "{r}");
    let d = Device { entities: ents(&made["entities"]) };
    let m = call(app, "editor.move", json!({"entity": d.entities[0], "to": to}));
    assert!(m["moved"].as_array().is_some_and(|v| !v.is_empty()), "{kind} moved to {to:?}: {m}");
    d
}

/// Player 1's hand (it appears on the tick after the player's first input).
fn hand(app: &mut App) -> Value {
    if app.call("hand.state", json!({"player": 1})).is_err() {
        call(app, "hand.move", json!({"player": 1, "to": [0.0, 0.1]}));
        step(app, 1);
    }
    call(app, "hand.state", json!({"player": 1}))["hands"][0].clone()
}

/// The (ghost) hand goes to `at` on `layer`.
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

/// The hand comes to `body`'s origin + `off` on its layer, turns solid there and grips it.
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

/// The hand lets go and turns to a ghost again.
fn let_go(app: &mut App) {
    call(app, "hand.grab", json!({"player": 1, "on": false}));
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    step(app, 10);
}

/// The socket a plug is docked in.
fn docked_in(app: &App, plug: Entity) -> Option<Entity> {
    app.world.get::<gravivarg::dock::Plug>(plug).and_then(|p| p.socket)
}

/// The hand takes `plug` by `grip` (from its origin), lifts it, turns it `turn` steps of 15°,
/// carries it over and down until the hand is at `to`, and waits there until it docks: the
/// ticks that took. It lets go.
fn plug_in(app: &mut App, plug: Entity, grip: [f32; 2], turn: i32, to: [f32; 2]) -> u32 {
    plug_in_from(app, plug, grip, turn, to, [0.0, 0.0])
}

/// [`plug_in`], coming down at `to + side` and moving in from there (past a socket in the way).
fn plug_in_from(app: &mut App, plug: Entity, grip: [f32; 2], turn: i32, to: [f32; 2], side: [f32; 2]) -> u32 {
    grab(app, plug, grip);
    let p = pos(app, plug);
    call(app, "hand.move", json!({"player": 1, "to": [p[0] + grip[0], 0.08]}));
    step(app, 25);
    for t in [turn.clamp(-6, 6), turn - turn.clamp(-6, 6)] {
        if t != 0 {
            call(app, "hand.turn", json!({"player": 1, "steps": t}));
            step(app, 25);
        }
    }
    call(app, "hand.move", json!({"player": 1, "to": [to[0] + side[0], 0.08]}));
    step(app, 40);
    if side != [0.0, 0.0] {
        call(app, "hand.move", json!({"player": 1, "to": [to[0] + side[0], to[1] + side[1]]}));
        step(app, 40);
    }
    call(app, "hand.move", json!({"player": 1, "to": to}));
    let mut n = 0;
    while docked_in(app, plug).is_none() {
        if n == 90 {
            let h = hand(app);
            let q = json!({"center": h["pos"].clone(), "radius": 0.012, "depth_layer": h["layer"].clone()});
            let near = call(app, "physics.query_circle", q);
            let named: Vec<String> = near["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| {
                    let e = ent(&x["entity"]);
                    format!(
                        "{e} {:?} at {:?}",
                        app.world.get::<gv_core::Name>(e).map(|n| n.0.clone()),
                        app.world.get::<gv_core::Transform2D>(e)
                    )
                })
                .collect();
            panic!("{plug} never docked: at {:?}, hand {h}, near {named:?}", tf(app, plug));
        }
        step(app, 1);
        n += 1;
    }
    let_go(app);
    n
}

/// The hand takes a docked `plug` by `grip`, pulls it `by` away and puts it down with the hand
/// at `down`: the ticks until it came out.
fn pull_out(app: &mut App, plug: Entity, grip: [f32; 2], by: [f32; 2], down: [f32; 2]) -> u32 {
    grab(app, plug, grip);
    let h = hand(app);
    call(app, "hand.move", json!({"player": 1, "to": [f(&h["pos"][0]) + by[0], f(&h["pos"][1]) + by[1]]}));
    let mut n = 0;
    while docked_in(app, plug).is_some() {
        assert!(n < 90, "{plug} stays in: at {:?}, hand {}", tf(app, plug), hand(app));
        step(app, 1);
        n += 1;
    }
    step(app, 20);
    let y = f(&hand(app)["pos"][1]);
    call(app, "hand.move", json!({"player": 1, "to": [down[0], y]}));
    step(app, 30);
    call(app, "hand.move", json!({"player": 1, "to": down}));
    step(app, 30);
    let_go(app);
    assert_eq!(docked_in(app, plug), None, "put down out of reach: {:?}", tf(app, plug));
    n
}

/// A part's spin, rad/s.
fn spin(app: &mut App, e: Entity) -> f32 {
    f(&call(app, "physics.body", json!({"entity": e}))["angvel"])
}

/// What the lamp's glow is multiplied by now (its stream's drive: its volts / 9 V).
fn glow(app: &mut App, lamp: Entity) -> f32 {
    let r = call(app, "effect.streams", json!({"entity": lamp}));
    f(&r["streams"][0]["drive"]["glow"])
}

fn load_of(app: &App, e: Entity) -> Load {
    app.world.get_cloned::<Load>(e).unwrap_or_else(|| panic!("{e} has no power.Load"))
}

fn motor_of(app: &App, e: Entity) -> Motor {
    app.world.get_cloned::<Motor>(e).unwrap_or_else(|| panic!("{e} has no power.Motor"))
}

fn source_of(app: &App, e: Entity) -> Source {
    app.world.get_cloned::<Source>(e).unwrap_or_else(|| panic!("{e} has no power.Source"))
}

fn switch_of(app: &App, e: Entity) -> Switch {
    app.world.get_cloned::<Switch>(e).unwrap_or_else(|| panic!("{e} has no power.Switch"))
}

// ------------------------------------------------------------------------------------ the kinds

/// The five devices are kinds of the core catalog, made of data only: each spawns whole from
/// build.spawn, is listed with a doc and an order, and is what its file says.
#[test]
fn the_five_devices_are_kinds_of_the_catalog() {
    let mut e = workshop();
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let cat = call(app, "build.catalog", json!({}));
    let kinds = cat["kinds"].as_array().unwrap();
    for k in ["battery", "electric_motor", "button", "lamp", "wire"] {
        let row = kinds.iter().find(|r| r["kind"] == k).unwrap_or_else(|| panic!("{k} is not in the catalog: {:?}", cat["skipped"]));
        assert!(row["doc"].as_str().is_some_and(|d| d.len() > 20), "{row}");
        assert_eq!(row["machine"]["root"], json!(false), "a device has no root: {row}");
    }
    // Each spawns whole (build.spawn {kind}) and comes to rest on the bench, unwired: the
    // battery's net stands at its 9 V, no motor or lamp is powered. The reply says which of its
    // entities is which (`names`; stage 8, the agent session over the use cases had to read
    // every entity of a motor to find its pin).
    let mut x = -0.4;
    let mut all = Vec::new();
    let names = [
        ("battery", vec!["battery", "terminal"]),
        ("electric_motor", vec!["housing", "pin", "socket"]),
        ("button", vec!["cap", "housing", "in", "out", "slide"]),
        ("lamp", vec!["base", "lamp"]),
        ("wire", vec!["cable", "cable_drawn", "plug_a", "plug_b"]),
    ];
    for (k, want) in names {
        let r = call(app, "build.spawn", json!({"kind": k, "pos": [x, 0.03], "layer": 0}));
        let d = Device { entities: ents(&r["entities"]) };
        assert_eq!(d.entities.len(), want.len(), "{k}: {:?}", d.entities);
        let got = r["names"].as_object().unwrap_or_else(|| panic!("{k}: no names in {r}"));
        assert_eq!(got.keys().collect::<Vec<_>>(), want.iter().collect::<Vec<_>>(), "{k}: {r}");
        for n in &want {
            assert_eq!(ent(&got[*n]), d.named(app, n), "{k}: {n}");
        }
        x += 0.15;
        all.push(d);
    }
    // A part kind has no roles to tell apart: one body, or a rope's segments of one name (and
    // its reply is the one tests/data/kinds_v0.json recorded).
    for (k, at) in [("gear_20", [0.4, 0.1]), ("rope", [0.3, 0.2])] {
        let r = call(app, "build.spawn", json!({"kind": k, "pos": at, "layer": 3}));
        assert!(r.get("names").is_none(), "{k}: {r}");
    }
    step(app, 60);
    let nets = call(app, "power.nets", json!({}));
    let nets_ = nets["nets"].as_array().unwrap();
    assert_eq!((nets["sources"].clone(), nets["motors"].clone(), nets["loads"].clone()), (json!(1), json!(1), json!(1)), "{nets}");
    assert!(nets_.iter().all(|n| n["sources"] != json!([]) || f(&n["volts"]) == 0.0), "{nets}");
    assert!(nets_.iter().any(|n| n["sources"] != json!([]) && (f(&n["volts"]) - 9.0).abs() < 1e-3), "{nets}");
    let _ = all;
}

// ------------------------------------------------------------------------------------ flows

/// The bench of the motor flows, all from the parts panel on layer 2 (the kit is on 0): the
/// electric motor on its block ([`motor_on_block`]) and a wheel on its pin (put over the pin on layer 4 and moved
/// one layer down: it locks there, as onto the motor item's pin), a battery welded to the bench
/// (the toolbar's Fix: a battery standing free comes along when its plug is pulled) and a wire
/// lying on the bench right of it (`plug_a` 30 mm from the battery, `plug_b` 80 mm further).
struct MotorBench {
    motor: Device,
    wheel: Entity,
    battery: Device,
    wire: Device,
}

impl MotorBench {
    fn pin(&self, app: &App) -> Entity {
        self.motor.named(app, "pin")
    }
}

/// The electric motor (its middle at x = -30 mm, its pin at -16 mm, 36 mm up) welded on a
/// block that is welded to the bench under its left half (the toolbar's Fix): the space under
/// the wheel stays free for a hand going round it.
fn motor_on_block(app: &mut App) -> (Device, Entity) {
    let motor = from_panel(app, "electric_motor", 2, [-0.03, 0.0363]);
    let block = from_panel(app, "block", 2, [-0.045, 0.0121]).entities[0];
    call(app, "build.fix", json!({"at": [-0.045, 0.0005], "part": block}));
    call(app, "build.fix", json!({"at": [-0.045, 0.0243], "part": motor.entities[0]}));
    (motor, block)
}

fn motor_bench(app: &mut App) -> MotorBench {
    let (motor, _) = motor_on_block(app);
    let pin = motor.named(app, "pin");
    let wheel = from_panel(app, "wheel", 4, pos(app, pin)).entities[0];
    act(app, json!({"id": "inspector.layer_down"}));
    let lock = component(app, pin, "build.Anchor")["lock"].clone();
    assert_eq!(lock["part"], json!(wheel), "the wheel locked onto the motor's pin: {lock}");
    let battery = from_panel(app, "battery", 2, [0.04, 0.0161]);
    call(app, "build.fix", json!({"at": [0.04, 0.0005], "part": battery.entities[0]}));
    let wire = from_panel(app, "wire", 2, [0.07, 0.0016]);
    MotorBench { motor, wheel, battery, wire }
}

/// Spawned from the parts panel, a battery, an electric motor with a wheel and a wire; the hand
/// carries the wire's plugs into the motor's socket and the battery's terminal (lifted over
/// the bench, turned a quarter for the terminal on top): the motor runs its wheel at the
/// battery's volts (6 rad/s unloaded at 9 V), the cable hanging between them. The plug pulled
/// out of the battery by the hand, the motor stops and holds its wheel.
#[test]
fn wired_by_hand_a_motor_turns_its_wheel_and_unplugged_it_holds() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let b = motor_bench(app);
    let pin = b.pin(app);
    step(app, 30);
    let (plug_a, plug_b) = (b.wire.named(app, "plug_a"), b.wire.named(app, "plug_b"));
    let (socket, terminal) = (b.motor.named(app, "socket"), b.battery.named(app, "terminal"));
    assert!(spin(app, b.wheel).abs() < 1e-3, "unplugged, the wheel stands");
    let t = pos(app, terminal);
    let n1 = plug_in(app, plug_a, [0.0, 0.0085], 6, [t[0] - 0.0085, t[1] + 0.0035]);
    assert_eq!(docked_in(app, plug_a), Some(terminal));
    let s = pos(app, socket);
    let n2 = plug_in(app, plug_b, [-0.004, 0.0085], 0, [s[0] - 0.004, s[1] + 0.0085]);
    assert_eq!(docked_in(app, plug_b), Some(socket));
    step(app, 60);
    let m = motor_of(app, pin);
    let w = spin(app, b.wheel);
    let housing = b.motor.entities[0];
    eprintln!("MOTOR docked in {n1} and {n2} ticks: {m:?}, wheel {w} rad/s, housing {:?} {}", tf(app, housing), spin(app, housing));
    assert!((w - 6.0).abs() < 0.1, "the wheel turns at about 6 rad/s: {w}");
    assert!(m.volts > 8.9, "{m:?}");
    // The cable hangs between the plugs: a rope 150 mm long, slack, drawn straight from plug to
    // plug (its drawn stretch follows them: its middle between the ties, its length theirs).
    let cable = b.wire.named(app, "cable");
    let drawn = |app: &mut App| {
        let c = call(app, "build.cable", json!({"cable": cable}));
        let (a, z) = ([f(&c["ties"][0]["pos"][0]), f(&c["ties"][0]["pos"][1])], [f(&c["ties"][1]["pos"][0]), f(&c["ties"][1]["pos"][1])]);
        let d = tf(app, b.wire.named(app, "cable_drawn"));
        let mid = [(a[0] + z[0]) / 2.0, (a[1] + z[1]) / 2.0];
        assert!((d.pos[0] - mid[0]).hypot(d.pos[1] - mid[1]) < 1e-3, "drawn at {:?}, the ties' middle {mid:?}: {c}", d.pos);
        let span = (z[0] - a[0]).hypot(z[1] - a[1]);
        assert!(span < f(&c["length"]), "slack: {span} of {c}");
        mid
    };
    let before = drawn(app);
    // Pulled out of the battery: the motor stops and holds.
    let n3 = pull_out(app, plug_a, [0.0, 0.0095], [0.0, 0.08], [t[0] + 0.04, 0.012]);
    step(app, 30);
    let after = drawn(app);
    assert!((after[0] - before[0]).abs() > 0.01, "the cable followed its plug: {before:?} to {after:?}");
    let a0 = tf(app, b.wheel).rot;
    step(app, 60);
    let m = motor_of(app, pin);
    let w = spin(app, b.wheel);
    eprintln!("PULLED in {n3} ticks: {m:?}, wheel {w} rad/s");
    assert!(w.abs() < 1e-3 && (tf(app, b.wheel).rot - a0).abs() < 1e-3, "it holds its wheel");
    assert_eq!(call(app, "build.motor", json!({"anchor": pin}))["power"]["running"], json!(false));
}

/// `build.spawn {kind: "electric_motor"}` answers with `entity`, the housing, and
/// `build.motor` takes the housing for the one motor pin it hosts (as it takes the part a motor
/// drives): the same reply as by the pin. A body that hosts two motor pins stands for neither
/// and is refused with both named. Stage 8's review: the housing was refused with a hint that
/// sent the agent to `build.axle {at, motor: true}`, which, followed on the housing, made a
/// second, self-powered motor that turned the whole housing on the board.
#[test]
fn build_motor_takes_an_electric_motors_housing_for_its_pin() {
    let mut e = workshop();
    let app = &mut e.app;
    let m = device(app, "electric_motor", [-0.10, 0.10], 1);
    let (housing, pin) = (m.entities[0], m.named(app, "pin"));
    assert!(!app.world.has::<gravivarg::build::Anchor>(housing));
    let by_housing = call(app, "build.motor", json!({"anchor": housing, "throttle": 1.0}));
    assert_eq!(by_housing["entity"], json!(pin), "the housing stands for its pin: {by_housing}");
    assert_eq!(call(app, "build.motor", json!({"anchor": pin, "throttle": 1.0})), by_housing);
    assert!((motor_of(app, pin).throttle - 1.0).abs() < 1e-6, "{:?}", motor_of(app, pin));
    // A rod that hosts two motors (two wheels in front of it, each on a motor axle).
    let rod = spawn(app, "rod_11", [0.1, 0.2], 1);
    let pins: Vec<Value> = [0.07, 0.13]
        .into_iter()
        .map(|x| {
            let wheel = spawn(app, "wheel", [x, 0.2], 2);
            let r = call(app, "build.axle", json!({"at": [x, 0.2], "part": wheel, "motor": true}));
            assert_eq!(r["host"], json!(rod), "on the rod: {r}");
            r["pin"].clone()
        })
        .collect();
    let err = refused(app, "build.motor", json!({"anchor": rod, "on": true}), gv_core::codes::BAD_STATE);
    assert_eq!(err.data["pins"], json!(pins), "{err:?}");
    for p in &pins {
        assert!(err.message.contains(p.as_str().unwrap()), "{}", err.message);
    }
    // A body with no motor pin is refused as before, with the way to make one.
    let block = spawn(app, "block", [0.1, 0.3], 1);
    let err = refused(app, "build.motor", json!({"anchor": block, "on": true}), gv_core::codes::BAD_STATE);
    assert!(err.message.contains("is not a motor pin"), "{}", err.message);
}

/// The button bench, from the parts panel on layer 2: a battery welded to the bench, a button
/// and a lamp, wired by the hand (battery's terminal to the button's `in`, its `out` to the
/// lamp's base) with two wires lying in front of them.
struct ButtonBench {
    battery: Device,
    button: Device,
    lamp: Device,
}

fn button_bench(app: &mut App) -> ButtonBench {
    let battery = from_panel(app, "battery", 2, [-0.14, 0.0161]);
    call(app, "build.fix", json!({"at": [-0.14, 0.0005], "part": battery.entities[0]}));
    let button = from_panel(app, "button", 2, [0.0, 0.0061]);
    let lamp = from_panel(app, "lamp", 2, [0.16, 0.0151]);
    // A wire is dragged by its first plug: plug_a there, plug_b 80 mm right of it.
    let w1 = from_panel(app, "wire", 2, [-0.12, 0.0016]);
    let w2 = from_panel(app, "wire", 2, [0.03, 0.0016]);
    step(app, 20);
    let t = pos(app, battery.named(app, "terminal"));
    plug_in(app, w1.named(app, "plug_a"), [0.0, 0.0085], 6, [t[0] - 0.0085, t[1] + 0.0035]);
    let s = pos(app, button.named(app, "in"));
    plug_in(app, w1.named(app, "plug_b"), [-0.005, 0.0085], 0, [s[0] - 0.005, s[1] + 0.0085]);
    let s = pos(app, button.named(app, "out"));
    plug_in(app, w2.named(app, "plug_a"), [0.005, 0.0085], 0, [s[0] + 0.005, s[1] + 0.0085]);
    let s = pos(app, lamp.named(app, "base"));
    plug_in(app, w2.named(app, "plug_b"), [-0.005, 0.0085], 0, [s[0] - 0.005, s[1] + 0.0085]);
    step(app, 30);
    ButtonBench { battery, button, lamp }
}

/// A battery, a button and a lamp wired by hand: the lamp is dark until the button is pushed
/// down past 1.5 mm (its sense.Watch closes its power.Switch and says `pressed`), lit while it
/// is held down (by a hand pressing on its cap, by a marble dropped on it), dark again once it
/// is let up (`released`).
#[test]
fn a_button_pushed_by_a_hand_or_a_marble_lights_the_lamp_while_held_down() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let b = button_bench(app);
    let (slide, lamp) = (b.button.named(app, "slide"), b.lamp.entities[0]);
    let lit = |app: &mut App| (switch_of(app, slide).closed, load_of(app, lamp).volts, glow(app, lamp));
    let dark = lit(app);
    eprintln!("BUTTON up: {dark:?}, battery {:?}", source_of(app, b.battery.entities[0]));
    assert!(!dark.0 && dark.1 == 0.0 && dark.2 == 0.0, "up, the lamp is dark: {dark:?}");
    // A hand presses on the cap.
    let cap = b.button.named(app, "cap");
    let c = pos(app, cap);
    hand_to(app, [c[0], c[1] + 0.03], 2);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    call(app, "hand.move", json!({"player": 1, "to": [c[0], c[1] - 0.01]}));
    let mut n = 0;
    while !switch_of(app, slide).closed {
        assert!(n < 60, "the hand never pressed it: cap {:?}, {}", pos(app, cap), component(app, slide, "sense.Watch"));
        step(app, 1);
        n += 1;
    }
    step(app, 10);
    let on = lit(app);
    eprintln!("BUTTON pressed by hand in {n} ticks: {on:?}, cap at {:?}", pos(app, cap));
    assert!(on.0 && on.1 > 8.8 && on.2 > 0.95, "pressed, the lamp is lit: {on:?}");
    call(app, "hand.move", json!({"player": 1, "to": [c[0], c[1] + 0.04]}));
    step(app, 30);
    let off = lit(app);
    assert!(!off.0 && off.1 == 0.0 && off.2 == 0.0, "let up, the lamp is dark: {off:?}");
    call(app, "hand.materialize", json!({"player": 1, "on": false}));
    hand_to(app, [c[0] + 0.06, 0.1], 2);
    // A marble dropped on it.
    let marble = from_panel(app, "marble", 2, [c[0], c[1] + 0.04]).entities[0];
    let mut n = 0;
    while !switch_of(app, slide).closed {
        assert!(n < 120, "the marble never pressed it: marble {:?}, cap {:?}", pos(app, marble), pos(app, cap));
        step(app, 1);
        n += 1;
    }
    step(app, 60);
    let on = lit(app);
    eprintln!("BUTTON pressed by a marble in {n} ticks: {on:?}, cap at {:?}, marble {:?}", pos(app, cap), pos(app, marble));
    assert!(on.0 && on.1 > 8.8 && on.2 > 0.95, "the marble on it, the lamp is lit: {on:?}");
    // The hand takes the marble away.
    grab(app, marble, [0.0, 0.0145]);
    call(app, "hand.move", json!({"player": 1, "to": [c[0], c[1] + 0.06]}));
    step(app, 40);
    let off = lit(app);
    assert!(!off.0 && off.1 == 0.0 && off.2 == 0.0, "the marble taken off, the lamp is dark: {off:?}");
}

/// A battery run down. A small one (1.5 C) lights a lamp: 0.1 A, its EMF falling as it drains
/// (85 % of 9 V at a tenth of its charge, linear between; to 0 below), the lamp dims a little
/// every second. Its plug moved by the hand from the lamp to the motor, the wheel turns at the
/// EMF left / k: slower than on a fresh battery (6 rad/s). An unloaded motor draws nothing; the
/// hand holding the wheel back loads it (the drain goes on), and let go the wheel turns slower
/// still.
#[test]
fn a_battery_run_down_dims_the_lamp_and_slows_the_motor() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let b = motor_bench(app);
    let cell = b.battery.entities[0];
    call(app, "entity.patch", json!({"entity": cell, "component": "power.Source", "pointer": "/charge", "value": 1.5}));
    call(app, "entity.patch", json!({"entity": cell, "component": "power.Source", "pointer": "/capacity", "value": 1.5}));
    let lamp = from_panel(app, "lamp", 2, [0.1, 0.0151]);
    call(app, "build.fix", json!({"at": [0.1, 0.0005], "part": lamp.entities[0]}));
    let l = lamp.entities[0];
    let (plug_a, plug_b) = (b.wire.named(app, "plug_a"), b.wire.named(app, "plug_b"));
    // The wire is moved off the lamp's foot: plug_a 30 mm right of it.
    call(app, "editor.move", json!({"entity": plug_a, "to": [0.14, 0.0016]}));
    step(app, 20);
    let t = pos(app, b.battery.named(app, "terminal"));
    plug_in(app, plug_a, [0.0, 0.0085], 6, [t[0] - 0.0085, t[1] + 0.0035]);
    let s = pos(app, lamp.named(app, "base"));
    plug_in_from(app, plug_b, [-0.005, 0.0085], 0, [s[0] - 0.005, s[1] + 0.0085], [-0.02, 0.0]);
    step(app, 2);
    let mut last = (glow(app, l), source_of(app, cell));
    eprintln!("DRAIN lit {last:?}");
    assert!(last.0 > 0.97, "a fresh battery lights it: {last:?}");
    for i in 0..10 {
        step(app, 60);
        let now = (glow(app, l), source_of(app, cell));
        eprintln!("DRAIN {i}: glow {:.4} charge {:.4} volts {:.4}", now.0, now.1.charge, now.1.volts);
        assert!(now.0 < last.0 && now.1.charge < last.1.charge, "it dims every second: {last:?} then {now:?}");
        last = now;
    }
    assert!(last.0 < 0.9, "dimmed: {last:?}");
    // The plug from the lamp to the motor.
    let s = pos(app, b.motor.named(app, "socket"));
    pull_out(app, plug_b, [-0.005, 0.0085], [-0.02, 0.05], [0.012, 0.012]);
    plug_in_from(app, plug_b, [-0.004, 0.0085], 0, [s[0] - 0.004, s[1] + 0.0085], [-0.02, 0.0]);
    step(app, 90);
    // The pin keeps the name its file gives it as the power system drives it (it was renamed
    // "motor" when its drive was first set).
    let pin = b.pin(app);
    let (m, src) = (motor_of(app, pin), source_of(app, cell));
    let emf = src.volts + src.current * src.resistance;
    eprintln!("DRAIN motor {m:?} on {src:?}: EMF {emf}");
    assert!(emf < 8.2 && (m.speed - emf / 1.5).abs() < 0.05, "the wheel turns at EMF / k, slower than 6: {m:?} {src:?}");
    let free = m.speed;
    // The hand holds the wheel back.
    grab(app, b.wheel, [0.0, 0.0265]);
    step(app, 480);
    let (held, src) = (motor_of(app, pin), source_of(app, cell));
    eprintln!("DRAIN held {held:?} on {src:?}");
    let_go(app);
    hand_to(app, [0.0, 0.15], 2);
    step(app, 90);
    let (m, src) = (motor_of(app, pin), source_of(app, cell));
    eprintln!("DRAIN let go {m:?} on {src:?}");
    let emf = src.volts + src.current * src.resistance;
    assert!(held.current > 0.01, "held back it draws: {held:?}");
    assert!(m.speed < free - 0.1 && (m.speed - emf / 1.5).abs() < 0.05, "let go, slower: {free} then {} at {emf} V", m.speed);
}

/// A generator: an electric motor and a lamp wired together, no battery. The motor holds when
/// it has nothing to drive, but on a net without a source it is not held: turned, it is a
/// generator braked by what it powers. The hand turns its wheel round (its cursor going round
/// the pin at 6 rad/s): the lamp glows at the motor's EMF (k × speed) shared with its winding,
/// 90 / (90 + 66.5) of it; let go, the wheel stops and the lamp goes dark.
#[test]
fn a_motor_turned_by_hand_lights_a_lamp_as_a_generator() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let (motor, _) = motor_on_block(app);
    let pin = motor.named(app, "pin");
    let wheel = from_panel(app, "wheel", 4, pos(app, pin)).entities[0];
    act(app, json!({"id": "inspector.layer_down"}));
    let lamp = from_panel(app, "lamp", 2, [0.06, 0.0151]);
    call(app, "build.fix", json!({"at": [0.06, 0.0005], "part": lamp.entities[0]}));
    let wire = from_panel(app, "wire", 2, [0.1, 0.0016]);
    step(app, 20);
    let s = pos(app, lamp.named(app, "base"));
    plug_in_from(app, wire.named(app, "plug_b"), [-0.005, 0.0085], 0, [s[0] - 0.005, s[1] + 0.0085], [-0.02, 0.0]);
    let s = pos(app, motor.named(app, "socket"));
    plug_in_from(app, wire.named(app, "plug_a"), [0.005, 0.0085], 12, [s[0] - 0.005, s[1] - 0.0085], [-0.025, 0.0]);
    step(app, 30);
    let l = lamp.entities[0];
    assert_eq!((load_of(app, l).volts, glow(app, l)), (0.0, 0.0), "standing, it gives nothing");
    // The hand takes the wheel at its top and goes round the pin.
    let c = pos(app, pin);
    grab(app, wheel, [0.0, 0.0265]);
    let (mut sum, mut n) = ((0.0f64, 0.0f64, 0.0f32), 0);
    // The cursor goes round at 15° every 3 ticks (5.2 rad/s) and the grip is turned along
    // (`hand.turn`, a step of 15° every 3 ticks: the wrist would hold the wheel's angle).
    for i in 0..240u32 {
        let a = std::f32::consts::FRAC_PI_2 + gravivarg::hand::TURN_STEP / 3.0 * i as f32;
        call(app, "hand.move", json!({"player": 1, "to": [c[0] + 0.0265 * a.cos(), c[1] + 0.0265 * a.sin()]}));
        if i % 3 == 0 {
            call(app, "hand.turn", json!({"player": 1, "steps": 1}));
        }
        step(app, 1);
        if i >= 120 {
            let (m, ld) = (motor_of(app, pin), load_of(app, l));
            sum = (sum.0 + m.speed, sum.1 + ld.volts, sum.2 + glow(app, l));
            n += 1;
        }
    }
    let (speed, volts, glow_) = (sum.0 / n as f64, sum.1 / n as f64, sum.2 / n as f32);
    eprintln!("GENERATOR turned: {speed} rad/s, lamp {volts} V, glow {glow_}; {:?}", motor_of(app, pin));
    // Measured: 2.83 rad/s (the wheel goes round at 5.2 rad/s, the hand's pull partly by
    // position, and the weld under the motor gives), the lamp 2.44 V, its glow 0.27.
    assert!(speed > 2.0, "the hand turns it: {speed} rad/s");
    assert!((volts - 1.5 * speed * 90.0 / 156.5).abs() < 0.05 * volts, "the lamp at its share of k × speed: {volts} V at {speed} rad/s");
    assert!(glow_ > 0.2, "it glows: {glow_}");
    let_go(app);
    hand_to(app, [0.0, 0.15], 2);
    step(app, 120);
    let (m, ld) = (motor_of(app, pin), load_of(app, l));
    assert!(m.speed.abs() < 0.05 && ld.volts < 0.1, "let go, it runs down and stops: {m:?} {ld:?}");
}

/// The view of `id` in the panels, if it is shown.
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

/// The editor's Motors panel drives a powered electric motor by its throttle: its row shows the
/// net's volts and its speed, `>` runs it (throttle 1: 6 rad/s at 9 V), `<` the other way, `Off`
/// holds its wheel (throttle 0).
#[test]
fn the_motors_panel_sets_a_powered_motors_throttle() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let b = motor_bench(app);
    let pin = b.pin(app);
    step(app, 20);
    let t = pos(app, b.battery.named(app, "terminal"));
    plug_in(app, b.wire.named(app, "plug_a"), [0.0, 0.0085], 6, [t[0] - 0.0085, t[1] + 0.0035]);
    let s = pos(app, b.motor.named(app, "socket"));
    plug_in(app, b.wire.named(app, "plug_b"), [-0.004, 0.0085], 0, [s[0] - 0.004, s[1] + 0.0085]);
    step(app, 60);
    let row = view(app, &format!("motors.{pin}.pick")).expect("the motor's row in the Motors panel");
    assert!(row["label"].as_str().is_some_and(|l| l.contains("9.0 V 6.0")), "{row}");
    for (button, throttle, speed) in [("off", 0.0, 0.0), ("rev", -1.0, -6.0), ("run", 1.0, 6.0)] {
        act(app, json!({"id": format!("motors.{pin}.{button}")}));
        step(app, 60);
        let m = motor_of(app, pin);
        eprintln!("MOTORS {button}: {m:?}, wheel {}", spin(app, b.wheel));
        assert_eq!(m.throttle, throttle);
        assert!((m.speed - speed).abs() < 0.05, "{button}: {m:?}");
        assert_eq!(view(app, &format!("motors.{pin}.{button}")).unwrap()["active"], json!(true));
    }
}

// ------------------------------------------------------------------------------------ machines

/// An electric cart on layer 2, its chassis' (`rod_11`) middle at `x`: the electric motor
/// welded to the chassis' left end, end to end, a wheel on its pin (layer 3), a free wheel on
/// an axle in the chassis' right-hand hole, the battery welded on top of the chassis; rooted,
/// named "ecart". Wired by `wired`: a wire from the battery's terminal to the motor's socket
/// (its plugs docked with `dock.plug`: one tick runs), else none.
struct Cart {
    chassis: Entity,
    motor: Device,
    battery: Device,
    wheels: [Entity; 2],
    root: Entity,
    wire: Option<Device>,
}

const AXLE_Y: f32 = 0.0205;

fn ecart(app: &mut App, x: f32, wired: bool) -> Cart {
    let chassis = spawn(app, "rod_11", [x, AXLE_Y], 2);
    let motor = device(app, "electric_motor", [x - 0.0555 - 0.026, AXLE_Y], 2);
    let w = call(app, "build.fix", json!({"at": [x - 0.0555, AXLE_Y], "part": motor.entities[0]}));
    assert_eq!(w["made"], "weld", "{w}");
    let pin = motor.named(app, "pin");
    let front = spawn(app, "wheel", pos(app, pin), 4);
    call(app, "build.snap", json!({"entity": front, "delta": -1}));
    assert_eq!(component(app, pin, "build.Anchor")["lock"]["part"], json!(front));
    let back = spawn(app, "wheel", [x + 0.05, AXLE_Y], 3);
    let r = call(app, "build.axle", json!({"at": [x + 0.05, AXLE_Y]}));
    assert_eq!((ent(&r["part"]), ent(&r["host"])), (back, chassis), "{r}");
    let battery = device(app, "battery", [x, AXLE_Y + 0.0055 + 0.0161], 2);
    let w = call(app, "build.fix", json!({"at": [x, AXLE_Y + 0.0055], "part": battery.entities[0]}));
    assert_eq!(w["made"], "weld", "{w}");
    let root = ent(&call(app, "machine.root", json!({"entity": chassis, "name": "ecart", "pivot": chassis}))["root"]);
    let wire = wired.then(|| {
        let wire = device(app, "wire", [x + 0.03, 0.1], 2);
        let (a, b) = (wire.named(app, "plug_a"), wire.named(app, "plug_b"));
        let (t, s) = (battery.named(app, "terminal"), motor.named(app, "socket"));
        for (p, s) in [(a, t), (b, s)] {
            let at = pos(app, s);
            call(app, "entity.set", json!({"entity": p, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
            call(app, "dock.plug", json!({"plug": p, "socket": s}));
        }
        step(app, 1);
        assert_eq!((docked_in(app, a), docked_in(app, b)), (Some(t), Some(s)), "docked in the next tick");
        wire
    });
    Cart { chassis, motor, battery, wheels: [front, back], root, wire }
}

/// A cart with a battery and an electric motor welded on and wired is one machine (its five
/// bodies: chassis, motor, battery, two wheels) plus a wire: `machine.info` lists the wire's
/// plugs as its riders (docked in its sockets, bound to nothing, their cable tying only them).
/// On the bench it drives itself: the motor turns its wheel at 6 rad/s and the cart goes left.
#[test]
fn a_cart_carries_its_battery_and_motor_and_drives_itself() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let c = ecart(app, 0.1, true);
    let wire = c.wire.as_ref().unwrap();
    let info = call(app, "machine.info", json!({"entity": c.chassis}));
    eprintln!("CART info {info}");
    let mut bodies = vec![c.chassis, c.motor.entities[0], c.battery.entities[0], c.wheels[0], c.wheels[1]];
    bodies.sort();
    assert_eq!(ents(&info["bodies"]), bodies, "{info}");
    let mut plugs = vec![wire.named(app, "plug_a"), wire.named(app, "plug_b")];
    plugs.sort();
    assert_eq!(ents(&info["riders"]), plugs, "{info}");
    let x0 = pos(app, c.chassis)[0];
    step(app, 120);
    let m = motor_of(app, c.motor.named(app, "pin"));
    let x1 = pos(app, c.chassis)[0];
    eprintln!("CART drove {} m in 2 s: {m:?}", x1 - x0);
    assert!(m.volts > 8.9 && m.speed > 5.0, "{m:?}");
    assert!(x1 < x0 - 0.15, "it drove left: {x0} to {x1}");
    // Moved as a whole (machine.move), it carries its wire: the plugs stay docked, it runs on.
    let plug = wire.named(app, "plug_a");
    let p0 = pos(app, plug);
    let r = call(app, "machine.move", json!({"entity": c.root, "by": [0.2, 0.0]}));
    let p1 = pos(app, plug);
    assert!((p1[0] - p0[0] - 0.2).abs() < 2e-3, "the plug came along: {p0:?} to {p1:?}: {r}");
    step(app, 30);
    assert_eq!((docked_in(app, plugs[0]).is_some(), docked_in(app, plugs[1]).is_some()), (true, true));
    assert!(motor_of(app, c.motor.named(app, "pin")).speed > 5.0);
}

/// `machine.copy` of the wired cart copies its wire with it (both plugs ride in its sockets):
/// the copy's plugs are made free at their seats and dock in the copy's sockets in the next
/// tick, and the copy runs on its own battery. With one plug pulled out and put in another
/// battery, the wire rides no more: the copy has none, and the dock that stays in its socket is
/// what it leaves (`left`).
#[test]
fn a_copy_of_the_cart_takes_its_wire_when_both_plugs_are_in_its_sockets() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let c = ecart(app, 0.1, true);
    let wire = c.wire.as_ref().unwrap();
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.0, 0.0], "layer": 4}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let copy_of = |e: Entity| map.iter().find(|(o, _)| *o == e).map(|(_, c)| *c);
    for e in &wire.entities {
        assert!(copy_of(*e).is_some(), "{e} of the wire is copied: {r}");
    }
    assert_eq!(r["left"], json!([]), "{r}");
    let (pa, pb) = (copy_of(wire.named(app, "plug_a")).unwrap(), copy_of(wire.named(app, "plug_b")).unwrap());
    let (t, s) = (copy_of(c.battery.named(app, "terminal")).unwrap(), copy_of(c.motor.named(app, "socket")).unwrap());
    assert_eq!((docked_in(app, pa), docked_in(app, pb)), (None, None), "made free");
    step(app, 1);
    assert_eq!((docked_in(app, pa), docked_in(app, pb)), (Some(t), Some(s)), "docked in the next tick");
    step(app, 60);
    let pin = copy_of(c.motor.named(app, "pin")).unwrap();
    let m = motor_of(app, pin);
    assert!(m.volts > 8.9 && m.speed > 5.0, "the copy runs: {m:?}");
    let info = call(app, "machine.info", json!({"entity": copy_of(c.chassis).unwrap()}));
    assert_eq!(ents(&info["riders"]).len(), 2, "{info}");
    // One plug in another battery beside it (the cart stopped: throttle 0): the wire rides
    // no more.
    call(app, "build.motor", json!({"anchor": c.motor.named(app, "pin"), "throttle": 0.0}));
    step(app, 10);
    let other = device(app, "battery", [pos(app, c.chassis)[0] + 0.075, 0.0161], 2);
    let a = wire.named(app, "plug_a");
    call(app, "dock.unplug", json!({"plug": a}));
    step(app, 1);
    let ot = other.named(app, "terminal");
    let at = pos(app, ot);
    call(app, "entity.set", json!({"entity": a, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
    call(app, "dock.plug", json!({"plug": a, "socket": ot}));
    step(app, 1);
    assert_eq!(docked_in(app, a), Some(ot));
    let info = call(app, "machine.info", json!({"entity": c.chassis}));
    assert_eq!(info["riders"], json!([]), "{info}");
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.0, 0.0], "layer": 6}));
    let copied: Vec<Entity> = r["map"].as_array().unwrap().iter().map(|p| ent(&p[0])).collect();
    assert!(wire.entities.iter().all(|e| !copied.contains(e)), "no wire with the copy: {r}");
    let dock_b = component(app, c.motor.named(app, "socket"), "dock.Socket")["joint"].clone();
    assert_eq!(r["left"], json!([dock_b]), "the dock in its socket is left: {r}");
}

/// `machine.save` of the wired cart writes a kind with its wire (the plugs standing at the
/// sockets): spawned, its plugs dock in the next tick and it runs, powered by its own battery.
#[test]
fn a_saved_cart_spawns_wired_powered_and_running() {
    let root = tmp("devices_cart");
    package(&root, "mtest", &[]);
    let mut e = game(&[&root]);
    let app = &mut e.app;
    let c = ecart(app, 0.1, true);
    let r = call(app, "machine.save", json!({"entity": c.chassis, "name": "ecart", "package": "mtest"}));
    eprintln!("SAVED {}", serde_json::to_string(&r["file"]).unwrap().len());
    assert_eq!((r["bodies"].clone(), r["left"].clone()), (json!(5), json!([])), "{r}");
    let cat = call(app, "build.catalog", json!({}));
    let row = cat["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == "ecart").cloned();
    let row = row.unwrap_or_else(|| panic!("the saved cart is a kind: {:?}", cat["skipped"]));
    assert_eq!((row["machine"]["root"].clone(), row["machine"]["bodies"].clone()), (json!(true), json!(7)), "{row}");
    call(app, "machine.delete", json!({"entity": c.chassis}));
    for e in &c.wire.as_ref().unwrap().entities {
        if alive(app, *e) && app.world.has::<gravivarg::dock::Plug>(*e) {
            call(app, "build.delete", json!({"entity": e}));
        }
    }
    step(app, 2);
    let s = call(app, "build.spawn", json!({"kind": "ecart", "pos": [0.1, AXLE_Y], "layer": 2}));
    let made = ents(&s["entities"]);
    step(app, 1);
    let plugs: Vec<Entity> = made.iter().copied().filter(|e| app.world.has::<gravivarg::dock::Plug>(*e)).collect();
    assert_eq!(plugs.len(), 2, "{s}");
    assert!(plugs.iter().all(|p| docked_in(app, *p).is_some()), "its plugs dock in the next tick");
    let pin = made.iter().copied().find(|e| app.world.has::<Motor>(*e)).unwrap();
    let x0 = pos(app, made[0])[0];
    step(app, 60);
    let m = motor_of(app, pin);
    let x1 = pos(app, made[0])[0];
    eprintln!("SPAWNED {m:?}, moved {}", x1 - x0);
    assert!(m.volts > 8.9 && m.speed > 5.0 && x1 < x0 - 0.05, "it runs: {m:?}, {x0} to {x1}");
}

// ------------------------------------------------------------------------------------ state

/// Dock `wire`'s plugs in `sockets` ([plug_a's, plug_b's]) by the API (each put 10 mm off its
/// socket, then `dock.plug`); they dock in the next tick.
fn wire_up(app: &mut App, wire: &Device, sockets: [Entity; 2]) {
    for (p, s) in [(wire.named(app, "plug_a"), sockets[0]), (wire.named(app, "plug_b"), sockets[1])] {
        let at = pos(app, s);
        call(app, "entity.set", json!({"entity": p, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
        call(app, "dock.plug", json!({"plug": p, "socket": s}));
    }
}

type Heard = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

/// What the devices say, tick by tick.
fn ears(app: &mut App) -> Heard {
    const NAMES: &[&str] = &["power_on", "power_off", "switched", "pressed", "released", "docked", "undocked"];
    let heard: Heard = Default::default();
    let into = heard.clone();
    app.add_system(gv_core::Stage::PostTick, "test.ears", 1, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<gv_core::Signal>().iter().filter(|s| NAMES.contains(&s.name.as_ref())) {
            into.borrow_mut().push(format!("{tick} {} {} {}", s.entity, s.name, s.data));
        }
    });
    heard
}

type Action = Box<dyn Fn(&mut App)>;

/// The devices' session in the workshop: the wired cart driving (copied with its wire onto
/// layer 4 at 30, `machine.copy`: the copy drives too; the original stopped at 50 by its
/// throttle, run back at 70), a battery wired through a button to a lamp, a marble dropped on the button
/// at 5 (it bounces: pressed, released, pressed) and deleted at 40, the lamp's plug pulled out
/// at 60 (`dock.unplug`) and put back at 80. The cables hang where they fall (one lies on the
/// cap for a while: it is pressed again from 52 to 67).
fn session(app: &mut App) -> Vec<(u64, Action)> {
    let c = ecart(app, 0.15, true);
    let battery = device(app, "battery", [-0.12, 0.0161], 2);
    let button = device(app, "button", [-0.06, 0.0061], 2);
    let lamp = device(app, "lamp", [0.0, 0.0151], 2);
    let w1 = device(app, "wire", [-0.1, 0.1], 2);
    let w2 = device(app, "wire", [-0.1, 0.13], 2);
    wire_up(app, &w1, [battery.named(app, "terminal"), button.named(app, "in")]);
    wire_up(app, &w2, [button.named(app, "out"), lamp.named(app, "base")]);
    let pin = c.motor.named(app, "pin");
    let cap = button.named(app, "cap");
    let (plug, base) = (w2.named(app, "plug_b"), lamp.named(app, "base"));
    let mut plan: Vec<(u64, Action)> = Vec::new();
    plan.push((
        5,
        Box::new(move |app: &mut App| {
            let c = pos(app, cap);
            call(app, "build.spawn", json!({"kind": "marble", "pos": [c[0], c[1] + 0.03], "layer": 2, "name": "dropped"}));
        }),
    ));
    plan.push((
        40,
        Box::new(|app: &mut App| {
            let m = app.world.find_by_name("dropped")[0];
            call(app, "build.delete", json!({"entity": m}));
        }),
    ));
    let chassis = c.chassis;
    plan.push((
        30,
        Box::new(move |app: &mut App| drop(call(app, "machine.copy", json!({"entity": chassis, "by": [0.0, 0.0], "layer": 4})))),
    ));
    plan.push((50, Box::new(move |app: &mut App| drop(call(app, "build.motor", json!({"anchor": pin, "throttle": 0.0}))))));
    plan.push((60, Box::new(move |app: &mut App| drop(call(app, "dock.unplug", json!({"plug": plug}))))));
    plan.push((70, Box::new(move |app: &mut App| drop(call(app, "build.motor", json!({"anchor": pin, "throttle": 1.0}))))));
    plan.push((80, Box::new(move |app: &mut App| drop(call(app, "dock.plug", json!({"plug": plug, "socket": base}))))));
    plan
}

const SESSION_TICKS: u64 = 100;

fn run_plan(e: &mut Engine, plan: &[(u64, Action)], to: u64, frames: bool, mut each: impl FnMut(&mut App)) {
    while e.app.world.tick < to {
        let t = e.app.world.tick;
        for (at, act) in plan {
            if *at == t {
                act(&mut e.app);
            }
        }
        step(&mut e.app, 1);
        assert_eq!(e.app.last_panic, None, "a system panicked at tick {}", e.app.world.tick);
        if frames {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        each(&mut e.app);
    }
}

/// The session's state hashes and what it said.
fn session_run(frames: bool) -> (Vec<String>, Vec<String>) {
    let mut e = game(&[]);
    let heard = ears(&mut e.app);
    let plan = session(&mut e.app);
    let mut hashes = vec![e.app.state_hash_hex()];
    run_plan(&mut e, &plan, SESSION_TICKS, frames, |app| hashes.push(app.state_hash_hex()));
    let said = heard.borrow().clone();
    (hashes, said)
}

/// The devices' session says what it should (the button pressed and released, the lamp on and
/// off, the plug out and in) and is the same with frames between its ticks.
#[test]
fn the_devices_session_is_the_same_with_and_without_frames() {
    let (hashes, said) = session_run(false);
    let (with_frames, said_f) = session_run(true);
    assert_eq!(hashes, with_frames, "frames change nothing");
    assert_eq!(said, said_f);
    eprintln!("DEVICES said:\n  {}", said.join("\n  "));
    for what in [" pressed ", " released ", " power_on ", " power_off ", " undocked ", " docked "] {
        assert!(said.iter().any(|s| s.contains(what)), "{what}:\n{}", said.join("\n"));
    }
    eprintln!("DEVICES final hash {}", hashes.last().unwrap());
}

/// The devices' session restored at every tick runs on with the same hashes and says the same;
/// the same through `project.save` / `project.open` at every 10th tick.
#[test]
fn the_devices_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let mut e = game(&[]);
    let heard = ears(&mut e.app);
    let plan = session(&mut e.app);
    let mut images: Vec<(u64, Vec<u8>, String)> = vec![(e.app.world.tick, e.app.snapshot().unwrap(), e.app.state_hash_hex())];
    let t0 = e.app.world.tick;
    run_plan(&mut e, &plan, SESSION_TICKS, false, |app| images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex())));
    let said_all = heard.borrow().clone();
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    let tick_of = |s: &String| s.split(' ').next().unwrap().parse::<u64>().unwrap();
    let mut bad = Vec::new();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        heard.borrow_mut().clear();
        e.app.restore(&image.1).unwrap();
        let mut i = k;
        let mut wrong = None;
        run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("restored at tick {}: tick {t} has another hash", image.0));
        }
        let expected: Vec<String> = said_all.iter().filter(|s| tick_of(s) > image.0).cloned().collect();
        if *heard.borrow() != expected {
            bad.push(format!("restored at tick {}: something else was said", image.0));
        }
    }
    for k in (1..images.len() - 1).step_by(10) {
        let at = images[k].0;
        e.app.restore(&images[k].1).unwrap();
        let name = format!("devices{at}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0].1).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        assert_eq!(e.app.world.tick, at, "project opened at {at}");
        if e.app.state_hash_hex() != hashes[k] {
            bad.push(format!("project saved and opened at tick {at}: another hash"));
        }
        let mut i = k;
        let mut wrong = None;
        run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("project saved and opened at tick {at}: tick {t} has another hash"));
        }
    }
    eprintln!("DEVICES restore: from tick {t0}, {} images, {} signals", images.len(), said_all.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
