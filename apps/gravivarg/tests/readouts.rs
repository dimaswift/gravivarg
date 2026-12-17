//! The inspector's read-outs (docs/systems/editor.md, "Read-outs"; ADR 0009 stage 8): what a
//! player reads about what holds, what strains, what is powered and why a tool refuses, and
//! that an agent reads the same through the methods. Every read-out is checked twice: in
//! `editor.state {inspect: true}` (each one a plugin's own reply) and on the panel (`ui.tree`
//! of the inspector), in stasis and while the world runs. A read-out writes nothing (no state
//! hash moves), a hidden inspector builds none, and the hint drawn on a strained connector is
//! found where the camera sees it. Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test readouts`).
mod stress;
mod tooling;
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::Path;
use stress::*;

// ------------------------------------------------------------------------------------ helpers

/// The workshop as the game opens it (the bench, the kit, the camera and the panels), paused
/// and loaded, with the core packages and those of `extra`.
fn game(extra: &[&Path]) -> Engine {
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
    assert_eq!(e.app.world.tick, 0);
    step(&mut e.app, 10);
    e
}

fn select(app: &mut App, e: Entity) {
    call(app, "editor.select", json!({"entity": e}));
}

/// `editor.state {inspect: true}`'s `inspect`.
fn inspect(app: &mut App) -> Value {
    call(app, "editor.state", json!({"inspect": true}))["inspect"].clone()
}

/// The read-out of `e` among the selection's.
fn read_of(app: &mut App, e: Entity) -> Value {
    let i = inspect(app);
    let found = i["reads"].as_array().and_then(|r| r.iter().find(|r| r["entity"] == json!(e)).cloned());
    found.unwrap_or_else(|| panic!("no read-out of {e}: {i}"))
}

/// The inspector's view `id` (None: not shown).
fn view(app: &mut App, id: &str) -> Option<Value> {
    fn find(v: &Value, id: &str) -> Option<Value> {
        if v["id"] == id {
            return Some(v.clone());
        }
        v["children"].as_array().into_iter().flatten().find_map(|c| find(c, id))
    }
    let t = call(app, "ui.tree", json!({"panel": "inspector"}));
    t["views"].as_array().unwrap().iter().find_map(|v| find(v, id))
}

fn shown(app: &mut App, id: &str) -> Value {
    view(app, id).unwrap_or_else(|| {
        let t = call(app, "ui.tree", json!({"panel": "inspector"}));
        panic!("the inspector shows no {id}: {}", ids(&t).join(", "))
    })
}

/// Every id of a tree.
fn ids(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = v["id"].as_str() {
        out.push(s.to_string());
    }
    for k in ["views", "children"] {
        for c in v[k].as_array().into_iter().flatten() {
            out.extend(ids(c));
        }
    }
    out
}

fn text(app: &mut App, id: &str) -> String {
    let v = shown(app, id);
    v["text"].as_str().unwrap_or_else(|| panic!("{id} has no text: {v}")).to_string()
}

/// The colour a gauge of how near a limit is shows at `x` of it: ok under half (no hint in the
/// world), warn from half (the hint), danger from 0.9.
fn level(x: f64) -> &'static str {
    if x < 0.5 {
        "ok"
    } else if x < 0.9 {
        "warn"
    } else {
        "danger"
    }
}

/// A progress bar's value and its text.
fn bar(app: &mut App, id: &str) -> (f64, String) {
    let v = shown(app, id);
    (v["value"].as_f64().unwrap_or_else(|| panic!("{id} has no value: {v}")), v["text"].as_str().unwrap_or_default().to_string())
}

/// A device of `kind` spawned whole: its entities by the names of its file.
struct Device(Vec<Entity>);

impl Device {
    fn named(&self, app: &App, name: &str) -> Entity {
        *self
            .0
            .iter()
            .find(|e| app.world.get::<gv_core::Name>(**e).is_some_and(|n| n.0 == name))
            .unwrap_or_else(|| panic!("no entity named {name} among {:?}", self.0))
    }
    fn part(&self) -> Entity {
        self.0[0]
    }
}

fn device(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Device {
    let r = call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}));
    Device(r["entities"].as_array().unwrap().iter().map(ent).collect())
}

/// Dock a wire's plugs in two sockets by the API; they dock in the next tick.
fn wire_up(app: &mut App, wire: &Device, sockets: [Entity; 2]) {
    for (p, s) in [(wire.named(app, "plug_a"), sockets[0]), (wire.named(app, "plug_b"), sockets[1])] {
        let at = pos(app, s);
        call(app, "entity.set", json!({"entity": p, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
        call(app, "dock.plug", json!({"plug": p, "socket": s}));
    }
    step(app, 2);
}

/// A rod_11 welded to a fixed block on layer 1, 17 cm up (where the workshop's camera looks),
/// the weld with `stress`: (block, rod, weld).
fn welded_rod(app: &mut App, stress: Value) -> (Entity, Entity, Entity) {
    let post = spawn(app, "block", [-0.08, 0.17], 1);
    call(app, "entity.patch", json!({"entity": post, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let rod = spawn(app, "rod_11", [-0.012, 0.17], 1);
    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [-0.0675, 0.17], "stress": stress}));
    (post, rod, weld)
}

/// A 40 g weight on the layer in front, screwed to the end of the rod of [`welded_rod`].
fn hang_weight(app: &mut App, rod: Entity) -> Entity {
    let weight = spawn(app, "weight", [0.04, 0.17], 2);
    make(app, json!({"kind": "screw", "a": weight, "b": rod, "at": [0.038, 0.17]}));
    weight
}

fn hints(app: &App) -> Vec<gravivarg::joint::hint::Hint> {
    gravivarg::joint::hint::hints(&app.world, gravivarg::editor::aspect(app))
}

// ------------------------------------------------------------------------------------ parts

/// A part reads its kind, its material (what it weighs, how it slides, bounces and sounds: the
/// reply of body.info), its machine, and how it is held: each row the kind and what it holds to,
/// a gauge of how near the connector is to breaking (joint.info's `stress.strain`), and a
/// button that selects the connector.
#[test]
fn a_part_reads_its_material_its_machine_and_how_it_is_held() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let (post, rod, weld) = welded_rod(app, json!({"break_force": 4.0, "break_torque": 0.01}));
    step(app, 10);
    select(app, rod);
    let r = read_of(app, rod);
    assert_eq!(r["role"], "self");
    let body = call(app, "body.info", json!({"entity": rod}));
    assert_eq!(r["body"], body, "the read-out is body.info's reply");
    assert_eq!(body["resolved"], "steel", "{body}");
    assert!(body["effects"].as_object().is_some_and(|m| !m.is_empty()), "steel sounds: {body}");
    let material = text(app, &format!("inspector.read.{rod}.material"));
    let grams = f(&body["mass"]) * 1000.0;
    assert!(material.starts_with("steel: ") && material.contains(&format!("{grams:.1} g")), "{material}");
    let surface = text(app, &format!("inspector.read.{rod}.surface"));
    assert!(surface.contains(&format!("friction {:.2}", f(&body["friction"]))) && surface.contains("sounds "), "{surface}");
    // How it is held: the weld, its gauge and the button that selects it.
    let row = shown(app, &format!("inspector.fixed.{weld}.show"));
    assert_eq!(row["label"], format!("Welded to block {post}"), "the kind of what it holds to, and which");
    let strain = f(&info(app, weld)["stress"]["strain"]) as f64;
    assert!(strain > 0.05 && strain < 0.5, "the rod's weight on the weld: {strain}");
    let (v, t) = bar(app, &format!("inspector.fixed.{weld}.strain"));
    assert!((v - strain).abs() < 1e-6 && t == format!("{:.0} %", 100.0 * strain), "{v} {t}");
    assert_eq!(shown(app, &format!("inspector.fixed.{weld}.strain"))["color"], level(strain), "the gauge's colour");
    let r = call(app, "ui.act", json!({"id": format!("inspector.fixed.{weld}.show")}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(call(app, "editor.state", json!({}))["selected"]["entity"], json!(weld), "the row selects its weld");
    // Its machine: a button is spawned as one.
    let button = device(app, "button", [0.1, 0.0061], 2);
    let cap = button.named(app, "cap");
    select(app, cap);
    assert_eq!(inspect(app)["member"], Value::Null, "a device without a root is no machine yet");
    assert!(view(app, "inspector.member").is_none());
    call(app, "machine.root", json!({"entity": cap, "name": "doorbell"}));
    let member = inspect(app)["member"].clone();
    let info = call(app, "machine.info", json!({"entity": cap}));
    assert_eq!((&member["root"], &member["name"]), (&info["root"], &json!("doorbell")), "machine.info says the same: {info}");
    assert_eq!(text(app, "inspector.member"), "in machine doorbell");
}

/// A weld's gauges rise while a load is hung on it as the world runs (its twist against the
/// torque it breaks at, its bend against the bend it breaks at), and when it breaks the
/// inspector says why: the last `joint_broke` with the load and the limit it went over. Agents
/// read the same: joint.info and `editor.state`'s `broke`.
#[test]
fn a_weld_gauge_rises_as_a_load_is_hung_on_it_and_the_note_says_why_it_broke() {
    let mut e = game(&[]);
    let (post, rod, weld) = welded_rod(&mut e.app, json!({"break_force": 4.0, "break_torque": 0.009}));
    select(&mut e.app, weld);
    // It runs (the toolbar's Start), frames go by.
    let r = call(&mut e.app, "ui.act", json!({"id": "toolbar.run"}));
    assert_eq!(r["ok"], true, "{r}");
    let frames = |e: &mut Engine, n: usize| {
        for _ in 0..n {
            assert_eq!(e.frame(DT), Step::Continue);
        }
    };
    frames(&mut e, 20);
    let app = &mut e.app;
    assert_eq!(call(app, "editor.state", json!({}))["mode"], "hand");
    let id = format!("inspector.read.{weld}.torque");
    let (before, t) = bar(app, &id);
    let s = read_of(app, weld)["joint"]["stress"].clone();
    assert_eq!(s, info(app, weld)["stress"], "the read-out is joint.info's");
    assert!((before - f(&s["load"]["torque"]) as f64 / 0.009).abs() < 1e-5 && t.starts_with("twist "), "{before} {t} {s}");
    assert_eq!((shown(app, &id)["color"].clone(), level(before)), (json!("ok"), "ok"), "the rod alone: {before}");
    let force = bar(app, &format!("inspector.read.{weld}.force"));
    assert!(force.1.starts_with("pull ") && force.1.ends_with("of 4.000 N"), "{force:?}");
    assert!(view(app, &format!("inspector.read.{weld}.bend")).is_none(), "no bend gauge: it does not bend");
    // The weight hung on it while it runs: the gauge rises.
    hang_weight(app, rod);
    frames(&mut e, 20);
    let app = &mut e.app;
    let (after, t) = bar(app, &id);
    eprintln!("WELD gauge {before:.3} then {after:.3} ({t})");
    assert!(after > before + 0.3 && after < 1.0, "a 40 g weight hung on the rod: {before} then {after}");
    assert_eq!(shown(app, &id)["color"], level(after), "its colour follows: {after}");
    assert_ne!(level(after), "ok", "past half its limit: {after}");
    // It yields now (joint.set, as an agent would): it bends, and the bend gauge says so.
    let moment = f(&info(app, weld)["stress"]["load"]["torque"]);
    call(
        app,
        "joint.set",
        json!({"joint": weld, "stress": {"break_force": 4.0, "break_torque": 0.009, "yield_torque": 0.8 * moment, "bend_rate": 1.0, "max_bend": 0.6}}),
    );
    frames(&mut e, 10);
    let app = &mut e.app;
    let (bend, t) = bar(app, &format!("inspector.read.{weld}.bend"));
    assert!(bend > 0.0 && t.ends_with(", bending"), "{bend} {t}");
    // Its limit set under its load: it breaks by torque, and the inspector says why.
    call(app, "joint.set", json!({"joint": weld, "stress": {"break_force": 4.0, "break_torque": 0.5 * moment}}));
    inspect(app);
    frames(&mut e, 10);
    let app = &mut e.app;
    assert!(!alive(app, weld), "broken");
    let st = call(app, "editor.state", json!({}));
    assert_eq!(st["selected"]["entity"], json!(rod), "the weld is gone: the part it held is selected");
    let broke = &st["broke"];
    assert_eq!((&broke["joint"], &broke["kind"], &broke["why"]), (&json!(weld), &json!("weld"), &json!("torque")), "{st}");
    assert!((f(&broke["limits"]["break_torque"]) - 0.5 * moment).abs() < 1e-7, "the limit it went over: {broke}");
    let note = call(app, "ui.tree", json!({"panel": "inspector"})).to_string();
    let words = format!("weld {weld} broke: a twist of ");
    assert!(note.contains(&words) && note.contains("over its"), "the inspector says why: {note}");
    // Another selection: a part the weld did not hold says nothing; the post it held to says
    // why too (it was one of the weld's two parts). Back on the rod, it says it again, until the
    // weld is made again.
    let other = spawn(app, "block", [0.1, 0.17], 1);
    select(app, other);
    assert_eq!(call(app, "editor.state", json!({}))["broke"], Value::Null);
    select(app, post);
    assert_eq!(call(app, "editor.state", json!({}))["broke"]["joint"], json!(weld), "the post it held to");
    select(app, rod);
    assert_eq!(call(app, "editor.state", json!({}))["broke"]["joint"], json!(weld));
    make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [-0.0675, 0.17]}));
    assert_eq!(call(app, "editor.state", json!({}))["broke"], Value::Null, "welded again: nothing is broken");
}

/// A part held by more connectors than the inspector reads ([`gravivarg::editor::MAX_ATTACHED`])
/// reads the first by entity and says how many more there are; each row still has its gauge.
#[test]
fn a_part_held_by_many_reads_the_first_and_says_how_many_more() {
    let mut e = game(&[]);
    let app = &mut e.app;
    // A rod screwed to a rod in front of it and to one behind it, 7.5 mm apart along each.
    let back = spawn(app, "rod_11", [0.0, 0.17], 1);
    let front = spawn(app, "rod_11", [0.0, 0.17], 2);
    let behind = spawn(app, "rod_11", [0.0, 0.17], 0);
    let n = gravivarg::editor::MAX_ATTACHED + 3;
    let mut screws: Vec<Entity> = (0..n)
        .map(|i| {
            let (other, x) = if i % 2 == 0 { (front, -0.05 + 0.0075 * (i / 2) as f32) } else { (behind, -0.046 + 0.0075 * (i / 2) as f32) };
            make(app, json!({"kind": "screw", "a": other, "b": back, "at": [x, 0.17], "stress": {"break_force": 10.0}}))
        })
        .collect();
    screws.sort();
    select(app, back);
    let i = inspect(app);
    let read: Vec<Value> = i["reads"].as_array().unwrap().iter().filter(|r| r["role"] == "fixed").map(|r| r["entity"].clone()).collect();
    assert_eq!(read, screws[..gravivarg::editor::MAX_ATTACHED].iter().map(|s| json!(s)).collect::<Vec<_>>());
    assert_eq!(i["more"], json!(3));
    assert_eq!(text(app, "inspector.more"), "3 more pins, sockets and connectors are not read here: select one");
    let (first, last) = (screws[0], screws[n - 1]);
    assert!(view(app, &format!("inspector.fixed.{first}.strain")).is_some(), "read: its gauge");
    assert!(view(app, &format!("inspector.fixed.{last}.show")).is_some(), "its row is there");
    assert!(view(app, &format!("inspector.fixed.{last}.strain")).is_none(), "without a gauge: not read");
}

// ------------------------------------------------------------------------------------ power

/// A battery lights a lamp and another drives a motor: the battery reads its volts, current and
/// charge (a bar that falls while it lights the lamp), the lamp its brightness, the motor (its
/// pin, on its housing and under the wheel's axle) its current, speed and throttle, and each the
/// net it is on: power.info's replies. The battery's terminal reads what is docked in it.
#[test]
fn a_battery_driving_a_motor_reads_its_charge_falling_and_each_device_its_net() {
    let mut e = game(&[]);
    let app = &mut e.app;
    // A small battery and a lamp, wired.
    let cell = device(app, "battery", [-0.16, 0.0161], 2);
    let c = cell.part();
    call(app, "entity.patch", json!({"entity": c, "component": "power.Source", "pointer": "/charge", "value": 1.5}));
    call(app, "entity.patch", json!({"entity": c, "component": "power.Source", "pointer": "/capacity", "value": 1.5}));
    let lamp = device(app, "lamp", [-0.08, 0.0151], 2);
    let wire = device(app, "wire", [-0.12, 0.1], 2);
    wire_up(app, &wire, [cell.named(app, "terminal"), lamp.named(app, "base")]);
    step(app, 10);
    select(app, c);
    let r = read_of(app, c);
    assert_eq!(r["power"], call(app, "power.info", json!({"entity": c})), "the read-out is power.info's");
    let (charge0, t0) = bar(app, &format!("inspector.read.{c}.charge"));
    assert!(charge0 < 1.0 && charge0 > 0.9, "{charge0} {t0}");
    assert_eq!(shown(app, &format!("inspector.read.{c}.charge"))["color"], "ok", "a full battery");
    let battery = text(app, &format!("inspector.read.{c}.source"));
    assert!(battery.starts_with("Battery: 8.") && battery.contains(" mA"), "{battery}");
    // The battery's terminal: the plug in it and its pull against the socket's hold.
    let terminal = cell.named(app, "terminal");
    let held = text(app, &format!("inspector.read.{terminal}.socket"));
    assert!(held.starts_with(&format!("holds plug {}", wire.named(app, "plug_a"))), "{held}");
    let pull = bar(app, &format!("inspector.read.{terminal}.hold"));
    assert!(pull.1.starts_with("pull ") && pull.1.ends_with("of 2.00 N"), "{pull:?}");
    // The net, once: on the battery, not again on its terminal (the same net).
    let net = text(app, &format!("inspector.read.{c}.net"));
    assert!(net.contains("sources 1, loads 1"), "{net}");
    assert!(view(app, &format!("inspector.read.{terminal}.net")).is_none(), "the battery's net is not said twice");
    // It runs: the charge falls, frame by frame.
    call(app, "editor.start", json!({}));
    let mut last = charge0;
    for _ in 0..3 {
        for _ in 0..30 {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        let (now, t) = bar(&mut e.app, &format!("inspector.read.{c}.charge"));
        assert!(now < last - 0.01, "the charge falls: {last} then {now} ({t})");
        last = now;
    }
    let app = &mut e.app;
    // The lamp: its brightness, volts over its rating.
    let l = lamp.part();
    select(app, l);
    let load = read_of(app, l)["power"]["load"].clone();
    let (bright, t) = bar(app, &format!("inspector.read.{l}.brightness"));
    assert!((bright - f(&load["volts"]) as f64 / f(&load["rated"]) as f64).abs() < 1e-6 && bright > 0.8, "{bright} {t} {load}");
    assert!(t.starts_with("brightness ") && t.ends_with(" %"), "{t}");
    // A motor on a block welded to the bench, a wheel on its pin, a battery, wired.
    call(app, "editor.pause", json!({}));
    let motor = device(app, "electric_motor", [0.06, 0.0363], 2);
    let block = spawn(app, "block", [0.045, 0.0121], 2);
    call(app, "build.fix", json!({"at": [0.045, 0.0005], "part": block}));
    call(app, "build.fix", json!({"at": [0.045, 0.0243], "part": motor.part()}));
    let pin = motor.named(app, "pin");
    let wheel = spawn(app, "wheel", pos(app, pin), 4);
    select(app, wheel);
    call(app, "editor.layer", json!({"delta": -1}));
    assert_eq!(component(app, pin, "build.Anchor")["lock"]["part"], json!(wheel), "the wheel on the pin");
    let cell2 = device(app, "battery", [0.16, 0.0161], 2);
    call(app, "build.fix", json!({"at": [0.16, 0.0005], "part": cell2.part()}));
    let wire2 = device(app, "wire", [0.12, 0.1], 2);
    wire_up(app, &wire2, [cell2.named(app, "terminal"), motor.named(app, "socket")]);
    call(app, "editor.start", json!({}));
    for _ in 0..60 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    let app = &mut e.app;
    // The housing: its pin's motor.
    select(app, motor.part());
    let m = read_of(app, pin)["power"].clone();
    assert_eq!(m, call(app, "power.info", json!({"entity": pin})));
    let said = text(app, &format!("inspector.read.{pin}.motor"));
    assert!(said.starts_with("Motor: 9.00 V, ") && said.contains(" rad/s, throttle 1.00") && !said.contains("no power"), "{said}");
    assert!((f(&m["motor"]["speed"]) - 6.0).abs() < 0.3, "{m}");
    // The wheel: the axle's line and its net.
    select(app, wheel);
    let net = text(app, &format!("inspector.axle.{pin}.net"));
    assert!(net.contains("sources 1, loads 0, motors 1"), "{net}");
    // The plug of the wire reads its wire: where both ends are.
    let plug = wire2.named(app, "plug_b");
    select(app, plug);
    let w = text(app, &format!("inspector.read.{plug}.wire"));
    let ports = call(app, "power.info", json!({"entity": plug}))["plug_ports"].clone();
    assert_eq!((&ports[0], &ports[1]), (&json!(cell2.part()), &json!(motor.part())), "the battery's node and the motor's");
    assert!(w.starts_with(&format!("Wire {}: from {} to {}, ", wire2.named(app, "cable"), cell2.part(), motor.part())), "{w}");
    let p = text(app, &format!("inspector.read.{plug}.plug"));
    assert_eq!(p, format!("Plug (power): docked in {} on {}", motor.named(app, "socket"), motor.part()));
}

/// The button's slide reads its switch and its watch: what the watch reads against what it
/// compares with, and whether it is on (sense.info and power.info); its cap shows them under
/// the slide that holds it.
#[test]
fn a_button_reads_its_switch_and_its_watch() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let button = device(app, "button", [0.1, 0.0061], 2);
    step(app, 10);
    let slide = button.named(app, "slide");
    select(app, slide);
    let r = read_of(app, slide);
    assert_eq!(r["watch"], call(app, "sense.info", json!({"entity": slide})), "the read-out is sense.info's");
    let w = text(app, &format!("inspector.read.{slide}.watch"));
    let watch = &r["watch"];
    let expect = format!("is {:.4}, {} {:.4}: off", f(&watch["reading"]), watch["op"].as_str().unwrap(), f(&watch["value"]));
    assert!(w.starts_with("Watch: joint ") && w.ends_with(&expect), "{w} / {expect}");
    let s = text(app, &format!("inspector.read.{slide}.switch"));
    assert!(s.starts_with("Switch: open (its watch sets it)"), "{s}");
    // The cap: the slide that holds it, with its switch and its watch.
    let cap = button.named(app, "cap");
    select(app, cap);
    assert_eq!(text(app, &format!("inspector.read.{slide}.what")), format!("slide {slide}"));
    assert!(text(app, &format!("inspector.read.{slide}.watch")).starts_with("Watch: "));
}

// ------------------------------------------------------------------------------------ tools

/// A tool reads what it holds against what it can hold, its verbs, its work while it works,
/// and why it refuses (tool.info's reply); the connector it made reads what it spent on it
/// (`tool.Spent`).
#[test]
fn a_tool_reads_its_loads_its_verbs_its_work_and_why_it_refuses() {
    use tooling::*;
    let mut e = tool_engine("readouts_welder");
    let app = &mut e.app;
    let (_p, _q) = plates(app, [0.1, 0.1], 2);
    let rod = spawn(app, "test_rod", [0.1, 0.5], 2);
    let w = tool_at(app, "test_welder", [0.5, 0.5], 2, 0.0);
    step(app, 1);
    select(app, w);
    let r = read_of(app, w);
    assert_eq!(r["tool"], tool_info(app, w), "the read-out is tool.info's");
    let verbs = text(app, &format!("inspector.read.{w}.verbs"));
    assert!(verbs.starts_with("test_welder: ") && verbs.contains("join"), "{verbs}");
    let holds = r["tool"]["holds"]["test_rod"].as_u64().unwrap();
    let (v, t) = bar(app, &format!("inspector.read.{w}.loaded.test_rod"));
    assert_eq!((v, t), (0.0, format!("test_rod: 0 of {holds}")));
    // Worked with nothing at its tip: it says why, in the warning colour.
    work(app, w, 3);
    let note = shown(app, &format!("inspector.read.{w}.note"));
    assert_eq!((&note["text"], &note["color"]), (&json!("nothing at the tip"), &json!("warn")), "{note}");
    // Loaded, at a seam: the work's bar while it works.
    move_tip(app, w, [0.09, 0.5]);
    call(app, "tool.use", json!({"tool": w}));
    step(app, 1);
    assert!(!alive(app, rod));
    assert_eq!(bar(app, &format!("inspector.read.{w}.loaded.test_rod")), (1.0 / holds as f64, format!("test_rod: 1 of {holds}")));
    assert_eq!(shown(app, &format!("inspector.read.{w}.loaded.test_rod"))["color"], "ok");
    move_tip(app, w, seam_tip([0.1, 0.1]));
    call(app, "tool.use", json!({"tool": w}));
    step(app, 15);
    assert_eq!(bar(app, &format!("inspector.read.{w}.work")), (0.5, "join: 15 of 30 ticks".to_string()));
    assert!(view(app, &format!("inspector.read.{w}.note")).is_none(), "it works: nothing to say");
    step(app, 15);
    // The weld it made: what it spent.
    let weld = connectors(app, "weld")[0];
    select(app, weld);
    assert_eq!(read_of(app, weld)["spent"], component(app, weld, "tool.Spent"));
    assert_eq!(text(app, &format!("inspector.read.{weld}.spent.test_rod")), "made with 1 test_rod");
}

// ------------------------------------------------------------------------------------ machines

/// A crack in the script: errors when it ticks.
const CRACKED: &str = "function on_tick(self, dt)\n\terror(\"the bell cracked\")\nend\n";

/// A machine reads its name, kind, members, pivot, bounds and its scripts with their last
/// error (machine.info, machine.bounds, machine.members {with: script.Script}).
#[test]
fn a_machine_reads_its_pivot_its_bounds_and_its_scripts_last_error() {
    let root = tmp("readouts_machine");
    package(&root, "readtest", &[("scripts/cracked.lua", CRACKED.into())]);
    let mut e = game(&[&root]);
    let app = &mut e.app;
    let a = spawn(app, "block", [-0.05, 0.0121], 2);
    let b = spawn(app, "block", [-0.026, 0.0121], 2);
    make(app, json!({"kind": "weld", "a": a, "b": b, "at": [-0.038, 0.0121]}));
    call(app, "machine.root", json!({"entity": a, "name": "bell", "kind": "chime"}));
    let script = ent(&call(app, "machine.script", json!({"entity": a, "src": "readtest:/scripts/cracked.lua"}))["script"]);
    step(app, 3);
    call(app, "editor.select", json!({"entity": a, "machine": true}));
    let m = inspect(app)["machine"].clone();
    assert_eq!(m["info"], call(app, "machine.info", json!({"entity": a})));
    assert_eq!(m["bounds"], call(app, "machine.bounds", json!({"entity": a})));
    let what = text(app, "inspector.machine.what");
    assert!(what.starts_with("Machine bell: 3 members (2 parts, 1 script)"), "{what}");
    assert_eq!(text(app, "inspector.machine.kind"), "kind chime");
    assert!(text(app, "inspector.machine.pivot").starts_with(&format!("turns about {a} at ")), "the pivot");
    let bounds = text(app, "inspector.machine.bounds");
    let (lo, hi) = (&m["bounds"]["min"], &m["bounds"]["max"]);
    let w = ((f(&hi[0]) - f(&lo[0])) * 1000.0).round();
    assert!(bounds.starts_with(&format!("{w:.0} × ")) && bounds.ends_with("mm, layer 2"), "{bounds}");
    let line = shown(app, &format!("inspector.machine.script.{script}"));
    let t = line["text"].as_str().unwrap();
    assert!(t.starts_with("script readtest:/scripts/cracked.lua: ") && t.contains("the bell cracked"), "{line}");
    assert_eq!(line["color"], "danger");
}

// ------------------------------------------------------------------------------------ cost

/// A read-out is derived: built while the world is at rest or while it runs it writes nothing
/// (the state hash stays), and a world in which they were read runs on as one in which they
/// were not (call, snapshot, step, hash; restore, step: the same hash). A hidden inspector
/// builds none (the read-outs are asked for with `inspect: "{state.show.inspector}"`).
#[test]
fn a_read_out_writes_nothing_and_a_hidden_inspector_builds_none() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let cell = device(app, "battery", [-0.16, 0.0161], 2);
    let lamp = device(app, "lamp", [-0.08, 0.0151], 2);
    let wire = device(app, "wire", [-0.12, 0.1], 2);
    wire_up(app, &wire, [cell.named(app, "terminal"), lamp.named(app, "base")]);
    let (_, rod, _) = welded_rod(app, json!({"break_force": 4.0, "break_torque": 0.01}));
    hang_weight(app, rod);
    step(app, 20);
    let built = |app: &App| app.world.runtime::<gravivarg::editor::Readouts>().unwrap().built;
    // At rest: read again and again, nothing moves.
    for sel in [cell.part(), rod, wire.named(app, "plug_a")] {
        select(app, sel);
        let before = app.state_hash_hex();
        let n = built(app);
        for _ in 0..3 {
            call(app, "ui.tree", json!({}));
            inspect(app);
        }
        assert_eq!(app.state_hash_hex(), before, "reading {sel} wrote state");
        assert!(built(app) >= n + 6, "read: {} then {}", n, built(app));
    }
    // Read between ticks, then on: the same as not read.
    let image = app.snapshot().unwrap();
    inspect(app);
    call(app, "ui.tree", json!({}));
    let snap = app.snapshot().unwrap();
    step(app, 30);
    let read = app.state_hash_hex();
    app.restore(&snap).unwrap();
    step(app, 30);
    assert_eq!(app.state_hash_hex(), read, "restored after the read-outs");
    app.restore(&image).unwrap();
    step(app, 30);
    assert_eq!(app.state_hash_hex(), read, "never read");
    // Hidden: nothing is built, whatever the panels read.
    call(app, "ui.set", json!({"path": "state.show.inspector", "value": false}));
    let n = built(app);
    for _ in 0..3 {
        call(app, "ui.tree", json!({}));
        call(app, "editor.state", json!({}));
    }
    for _ in 0..10 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    let app = &mut e.app;
    assert_eq!(built(app), n, "a hidden inspector built read-outs");
    assert!(view(app, "inspector").is_none());
    call(app, "ui.set", json!({"path": "state.show.inspector", "value": true}));
    call(app, "ui.tree", json!({}));
    assert_eq!(built(app), n + 1, "shown again, it reads");
}

// ------------------------------------------------------------------------------------ hints

/// A connector near its limit, or bending, is hinted where the camera sees it without being
/// selected: from half a limit on (`joint.info`'s `stress.strain`), redder towards the limit.
/// One at rest under a small share of its limits, and one out of the view, are not.
#[test]
fn a_strained_connector_is_hinted_where_the_camera_sees_it() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let (_, rod, weld) = welded_rod(app, json!({"break_force": 4.0, "break_torque": 0.009}));
    // Out of the view: the same, far to the right.
    let post = spawn(app, "block", [0.9, 0.17], 1);
    call(app, "entity.patch", json!({"entity": post, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let far_rod = spawn(app, "rod_11", [0.968, 0.17], 1);
    let far = make(app, json!({"kind": "weld", "a": post, "b": far_rod, "at": [0.9125, 0.17], "stress": {"break_torque": 0.0015}}));
    step(app, 10);
    let far_strain = f(&info(app, far)["stress"]["strain"]);
    assert!(far_strain > 0.5, "{far_strain}");
    assert!(hints(app).is_empty(), "the rod alone is a small share of its limits: {:?}", hints(app));
    // The weight hung on: over half its twist.
    hang_weight(app, rod);
    step(app, 10);
    let strain = f(&info(app, weld)["stress"]["strain"]);
    let h = hints(app);
    assert_eq!(h.len(), 1, "{h:?}");
    assert_eq!((h[0].connector, h[0].strain, h[0].bending), (weld, strain, false));
    assert!(strain > 0.5, "{strain}");
    let p = info(app, weld)["pos"].clone();
    let at = [f(&p[0]), f(&p[1])];
    assert!(dist([h[0].pos[0], h[0].pos[1]], at) < 1e-6, "drawn at the weld: {:?} {at:?}", h[0].pos);
    // Redder towards the limit.
    let [s, _] = gravivarg::joint::hint::sprites(&h[0]);
    let mut nearer = h[0];
    nearer.strain = 0.95;
    let [t, _] = gravivarg::joint::hint::sprites(&nearer);
    assert!(t.color[1] / t.color[0] < s.color[1] / s.color[0], "redder: {:?} then {:?}", s.color, t.color);
    assert!(t.half_width > s.half_width, "larger: {} then {}", s.half_width, t.half_width);
    // Hinted is drawn, not kept: no state hash moves.
    let before = app.state_hash_hex();
    for _ in 0..3 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    assert_eq!(e.app.state_hash_hex(), before);
    // Without a renderer, the hint system feeds nothing.
    let fed = e.app.world.runtime::<gv_render::Sprites>().map_or(0, |s| s.feeders().iter().filter(|f| f.name == "joint.strain").count());
    assert_eq!(fed, 0, "nogpu: nothing computed");
}

/// A frame at rest draws the last frame's hints again without looking for them: in stasis, with
/// nobody editing, nothing they are made from is written (the frames' own systems included).
/// An edit (new limits), a tick or a turn of the camera looks again.
#[test]
fn a_frame_at_rest_draws_the_last_hints_without_looking_again() {
    use gravivarg::joint::hint::{HintCache, current};
    let mut e = game(&[]);
    let app = &mut e.app;
    let (_, rod, weld) = welded_rod(app, json!({"break_force": 4.0, "break_torque": 0.009}));
    hang_weight(app, rod);
    step(app, 10);
    let made = |app: &App| app.world.runtime::<HintCache>().map_or(0, |c| c.made);
    let first = current(app);
    assert_eq!(first.len(), 1, "{first:?}");
    let n = made(&e.app);
    for _ in 0..10 {
        assert_eq!(e.frame(DT), Step::Continue);
        call(&mut e.app, "ui.tree", json!({}));
        assert_eq!(current(&mut e.app), first);
    }
    assert_eq!(made(&e.app), n, "ten frames at rest: not looked for again");
    let app = &mut e.app;
    // New limits, between ticks: looked for again (the weld is no longer strained).
    call(app, "joint.set", json!({"joint": weld, "stress": {"break_force": 4.0, "break_torque": 1.0}}));
    assert!(current(app).is_empty(), "far from its new limit");
    assert_eq!(made(app), n + 1);
    // A tick writes the bodies' places: looked for again.
    step(app, 1);
    current(app);
    assert_eq!(made(app), n + 2);
    // The camera turns: looked for again.
    let cam = app.world.store::<gv_render::Camera>().iter().find(|(_, c)| c.active).map(|(c, _)| c).expect("the workshop's camera");
    let mut c = component(app, cam, "render.Camera");
    c["zoom"] = json!(f(&c["zoom"]) * 0.9);
    call(app, "entity.set", json!({"entity": cam, "components": {"render.Camera": c}}));
    current(app);
    assert_eq!(made(app), n + 3);
}

// ------------------------------------------------------------------------------------ layout

/// The game's panels laid out by ImGui at the engine's 1280 x 720 without a GPU: ImGui lays out
/// on the CPU (only drawing what it made needs a GPU), so the windows' rects are the game's,
/// natively and in wasm. The panels are read again from the packages.
fn laid_out(e: &mut Engine) {
    let backend = gv_ui::imgui::ImguiBackend::new().expect("an ImGui context (no GPU needed)");
    e.app.world.insert_runtime(gv_ui::Ui::new(Some(Box::new(backend))));
    for _ in 0..3 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    assert_eq!(call(&mut e.app, "ui.list", json!({}))["backend"], "imgui");
}

/// The inspector at its busiest stays readable at the game's 1280 x 720: an electric motor on a
/// block with a wheel on its pin, wired to a battery, selected (its pin's motor and net, its
/// socket and the plug in it, the welds that hold it), the battery (its charge, its terminal),
/// the wheel (the axle's controls and its net), and a rod held by 19 screws (more rows than
/// fit). Its window stays inside the viewport, above the status bar (`max_size`: past it, it
/// scrolls), apart from the toolbar, the Parts and the Motors windows, and as wide as it says,
/// and nothing in it runs past its right edge (a row's label is cut in its own box instead).
#[test]
fn the_inspector_at_its_busiest_keeps_clear_of_the_other_panels() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let motor = device(app, "electric_motor", [0.06, 0.0363], 2);
    let block = spawn(app, "block", [0.045, 0.0121], 2);
    call(app, "build.fix", json!({"at": [0.045, 0.0005], "part": block}));
    call(app, "build.fix", json!({"at": [0.045, 0.0243], "part": motor.part()}));
    let pin = motor.named(app, "pin");
    let wheel = spawn(app, "wheel", pos(app, pin), 4);
    select(app, wheel);
    call(app, "editor.layer", json!({"delta": -1}));
    let cell = device(app, "battery", [0.16, 0.0161], 2);
    call(app, "build.fix", json!({"at": [0.16, 0.0005], "part": cell.part()}));
    let wire = device(app, "wire", [0.12, 0.1], 2);
    wire_up(app, &wire, [cell.named(app, "terminal"), motor.named(app, "socket")]);
    // A rod screwed to the rods in front and behind it 19 times: more rows than fit.
    let held = spawn(app, "rod_11", [-0.1, 0.2], 2);
    let front = spawn(app, "rod_11", [-0.1, 0.2], 3);
    let behind = spawn(app, "rod_11", [-0.1, 0.2], 1);
    for i in 0..19 {
        let (other, x) = if i % 2 == 0 { (front, -0.15 + 0.0075 * (i / 2) as f32) } else { (behind, -0.146 + 0.0075 * (i / 2) as f32) };
        make(app, json!({"kind": "screw", "a": other, "b": held, "at": [x, 0.2], "stress": {"break_force": 10.0}}));
    }
    step(app, 30);
    laid_out(&mut e);
    let rect = |app: &mut App, panel: &str| -> Option<[f64; 4]> {
        let t = call(app, "ui.tree", json!({"panel": panel}));
        serde_json::from_value(t["views"][0]["rect"].clone()).ok()
    };
    let apart = |a: [f64; 4], b: [f64; 4]| a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
    let mut tallest = 0.0f64;
    for (what, sel) in [("the motor", motor.part()), ("the battery", cell.part()), ("the wheel", wheel), ("a rod screwed 19 times", held)] {
        select(&mut e.app, sel);
        // A window that fits its content takes a frame to grow to it.
        for _ in 0..3 {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        let app = &mut e.app;
        let size = call(app, "ui.tree", json!({"panel": "inspector"}))["viewport"].clone();
        assert_eq!((size["width"].as_f64(), size["height"].as_f64()), (Some(1280.0), Some(720.0)), "{size}");
        let ins = rect(app, "inspector").unwrap_or_else(|| panic!("{what}: no inspector"));
        let reads = inspect(app)["reads"].as_array().map_or(0, |r| r.len());
        let status = rect(app, "status").expect("the status bar");
        eprintln!("INSPECTOR {what}: {ins:?}, {reads} read-outs (the status bar {status:?})");
        assert!(ins[0] >= 0.0 && ins[1] >= 0.0 && ins[2] <= 1280.0 && ins[3] <= 720.0, "{what}: the inspector {ins:?} leaves the viewport");
        assert!(ins[3] <= status[1], "{what}: the inspector {ins:?} runs under the status bar {status:?}");
        for panel in ["toolbar", "parts", "motors"] {
            let r = rect(app, panel).unwrap_or_else(|| panic!("no {panel}"));
            assert!(apart(ins, r), "{what}: the inspector {ins:?} runs into {panel} {r:?}");
        }
        assert!((ins[2] - ins[0] - 300.0).abs() < 0.5, "{what}: as wide as it says: {ins:?}");
        // Nothing in it runs past its right edge (a row's Remove button cut in half).
        let mut past = Vec::new();
        let tree = call(app, "ui.tree", json!({"panel": "inspector"}));
        let mut todo = vec![tree["views"][0].clone()];
        while let Some(v) = todo.pop() {
            if let Ok(r) = serde_json::from_value::<[f64; 4]>(v["rect"].clone())
                && r[2] > ins[2] + 0.5
            {
                past.push(format!("{} {r:?}", v["id"]));
            }
            todo.extend(v["children"].as_array().cloned().unwrap_or_default());
        }
        assert!(past.is_empty(), "{what}: past the inspector's right edge {}: {past:?}", ins[2]);
        tallest = tallest.max(ins[3] - ins[1]);
    }
    // The rod's 19 rows do not fit: the window stops at its max_size (the viewport less 76).
    assert!(tallest > 600.0, "the busiest inspector reaches its limit: {tallest}");
}

// ------------------------------------------------------------------------------------ the font

/// Every character the shipped panels write is in the UI font: ImGui draws a character its font
/// lacks as '?' (the inspector wrote "66.5 ?" for an electric motor's ohms, stage 8).
#[test]
fn the_panels_write_only_what_the_ui_font_draws() {
    let font = gv_ui::imgui::ImguiBackend::new().expect("an ImGui context (no GPU needed)");
    let mut missing = Vec::new();
    for pkg in std::fs::read_dir(packages()).unwrap().flatten() {
        let Ok(files) = std::fs::read_dir(pkg.path().join("ui")) else { continue };
        let mut files: Vec<_> = files.flatten().map(|f| f.path()).collect();
        files.sort();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            for c in text.chars() {
                if !font.draws(c) && !c.is_whitespace() {
                    missing.push(format!("{} has {c:?} (U+{:04X})", path.display(), c as u32));
                }
            }
        }
    }
    assert!(missing.is_empty(), "the UI font does not draw these (they show as '?'):\n{}", missing.join("\n"));
}

// ------------------------------------------------------------------------------------ the player

/// A few frames: a window that fits its content takes a frame to grow to it.
fn frames(e: &mut Engine, n: usize) {
    for _ in 0..n {
        assert_eq!(e.frame(DT), Step::Continue);
    }
}

/// The first view of `panel` (its window, or the hand's shapes).
fn root(app: &mut App, panel: &str) -> Value {
    call(app, "ui.tree", json!({"panel": panel}))["views"][0].clone()
}

fn rect_of(v: &Value) -> Option<[f64; 4]> {
    serde_json::from_value(v["rect"].clone()).ok()
}

fn apart(a: [f64; 4], b: [f64; 4]) -> bool {
    a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1]
}

/// Every text and label the inspector shows now, by view id.
fn texts(app: &mut App) -> Vec<(String, String)> {
    fn walk(v: &Value, out: &mut Vec<(String, String)>) {
        for k in ["text", "label"] {
            if let Some(s) = v[k].as_str() {
                out.push((v["id"].as_str().unwrap_or("").to_string(), s.to_string()));
            }
        }
        for k in ["views", "children"] {
            for c in v[k].as_array().into_iter().flatten() {
                walk(c, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&call(app, "ui.tree", json!({"panel": "inspector"})), &mut out);
    out
}

fn hand_of(app: &mut App) -> Value {
    call(app, "hand.state", json!({"player": 1}))["hands"][0].clone()
}

/// Player 1's cursor to `to`, then `n` ticks (a hand's input takes effect at the next tick).
fn go(app: &mut App, to: [f32; 2], n: u64) {
    call(app, "hand.move", json!({"player": 1, "to": to}));
    step(app, n);
}

fn to_layer(app: &mut App, layer: i64) {
    for _ in 0..8 {
        let now = hand_of(app)["layer"].as_i64().unwrap();
        if now == layer {
            return;
        }
        call(app, "hand.hop", json!({"player": 1, "delta": (layer - now).signum()}));
        step(app, 1);
    }
    panic!("the hand did not reach layer {layer}: {}", hand_of(app));
}

// ------------------------------------------------------------------------------------ the hand

/// The player takes the torch from the shelf (where the kit lies, under the inspector's side of
/// the screen), turns it tip down, selects it to read its loads, and presses F with nothing at
/// its tip. The torch says why by the hand (the hand panel, on the `back` layer behind the
/// windows) and the note must be readable there: inside the screen and clear of the inspector
/// (`ui.windows.inspector`: the band goes left of it). Stage 8's review: the band ran under the
/// inspector window and was cut ("torch: nothing at the t").
#[test]
fn the_tool_note_by_the_hand_is_not_hidden_under_the_inspector() {
    let mut e = game(&[]);
    laid_out(&mut e);
    let app = &mut e.app;
    let torch = app.world.find_by_name("torch")[0];
    let t = pos(app, torch);
    let gx = t[0] - 0.012;
    go(app, [gx, 0.14], 1);
    to_layer(app, 0);
    call(app, "hand.materialize", json!({"player": 1, "on": true}));
    step(app, 2);
    go(app, [gx, t[1] + 0.0115], 30);
    call(app, "hand.grab", json!({"player": 1, "on": true}));
    step(app, 2);
    assert_eq!(hand_of(app)["grip"]["target"], json!(torch), "the hand takes the torch: {}", hand_of(app));
    go(app, [gx, 0.17], 30);
    call(app, "hand.turn", json!({"player": 1, "steps": -6}));
    step(app, 30);
    select(app, torch);
    call(app, "hand.work", json!({"player": 1, "on": true}));
    step(app, 3);
    let st = call(app, "editor.state", json!({}));
    assert_eq!(st["tool_note"], "torch: nothing at the tip", "{st}");
    frames(&mut e, 3);
    let app = &mut e.app;
    let shapes = root(app, "hand");
    let band = shapes["items"].as_array().and_then(|i| i.iter().find(|i| i["fill"] == true)).and_then(rect_of);
    let band = band.unwrap_or_else(|| panic!("the hand panel draws the note on a band: {shapes}"));
    let ins = rect_of(&root(app, "inspector")).expect("the inspector window");
    eprintln!("the note's band {band:?}, the inspector {ins:?}");
    assert!(band[0] >= 0.0 && band[2] <= 1280.0 && band[1] >= 0.0 && band[3] <= 720.0, "the note {band:?} runs off the screen");
    assert!(apart(band, ins), "the note by the hand {band:?} runs under the inspector {ins:?}: the player reads it cut");
}

// ------------------------------------------------------------------------------------ connectors

/// A rope tied to the board, a spring to the board and a slide on the board: each says what it
/// joins ("joins the board and weight 59v0, layer 1": joint.info's `board` and `kinds`), as the
/// part's own row calls that end "the board"; a block welded to the bench by the Fix mode
/// (`build.fix`) names the bench. Stage 8's review: the board end had no layer and was named by
/// an invisible board point ("joins 58v0 and 57v1, layers  and 1"), the bench's layer was blank
/// ("joins 57v1 and 0v0, layers 2 and": the bench is on every layer).
#[test]
fn a_connector_to_the_board_or_the_bench_says_what_it_joins() {
    let mut e = game(&[]);
    let app = &mut e.app;
    // The Fix mode on a block standing on the bench: a weld to the bench.
    let standing = spawn(app, "block", [-0.2, 0.0121], 2);
    call(app, "build.fix", json!({"at": [-0.2, 0.0005], "part": standing}));
    let to_bench = ent(&call(app, "joint.list", json!({"entity": standing}))["connectors"][0]["connector"]);
    step(app, 5);
    select(app, to_bench);
    let id = format!("inspector.read.{to_bench}.joins");
    let joins = view(app, &id).and_then(|v| v["text"].as_str().map(str::to_string)).unwrap_or_default();
    eprintln!("weld to the bench: '{joins}' (joint.info layers {})", info(app, to_bench)["layers"]);
    let blank = joins.trim_end().ends_with(" and") || joins.contains("layers  and") || joins.contains("null");
    let mut wrong = Vec::new();
    if joins.is_empty() || blank {
        wrong.push(format!("weld to the bench {to_bench}: '{joins}' (the bench's layer is blank)"));
    }
    let bench = app.world.find_by_name("bench")[0];
    assert_eq!(joins, format!("joins block {standing} and bench {bench}, layer 2"), "joint.info {}", info(app, to_bench));
    let weight = spawn(app, "weight", [-0.1, 0.15], 1);
    let rope = ent(&call(app, "build.rope", json!({"from": [-0.1, 0.22], "to": [-0.1, 0.158]}))["cable"]);
    let hung = spawn(app, "weight", [-0.05, 0.17], 1);
    let spring = make(
        app,
        json!({"kind": "spring", "a": hung, "at": [-0.05, 0.178], "at_b": [-0.05, 0.22], "stiffness": 20.0, "damping": 0.1, "strength": 1.0}),
    );
    let block = spawn(app, "block", [-0.15, 0.2], 1);
    let slide =
        make(app, json!({"kind": "slide", "a": block, "at": [-0.15, 0.2], "axis": [1.0, 0.0], "travel": [-0.02, 0.02], "strength": 5.0}));
    step(app, 30);
    // The part's row says "the board" for that end.
    select(app, block);
    let row = call(app, "editor.state", json!({}))["selected"]["fixed"][0].clone();
    assert_eq!((&row["entity"], &row["to"]), (&json!(slide), &json!("the board")), "{row}");
    for (what, c, part) in [("rope", rope, weight), ("spring", spring, hung), ("slide", slide, block)] {
        let ji = info(app, c);
        let board = if ji["a"] == json!(part) { ji["b"].clone() } else { ji["a"].clone() };
        select(app, c);
        let id = format!("inspector.read.{c}.joins");
        let joins = view(app, &id).and_then(|v| v["text"].as_str().map(str::to_string)).unwrap_or_default();
        eprintln!("{what}: '{joins}' (joint.info a {} b {} layers {})", ji["a"], ji["b"], ji["layers"]);
        let blank_layer = joins.contains("layers  and") || joins.trim_end().ends_with(" and") || joins.contains("null");
        let names_point = board.as_str().is_some_and(|b| joins.contains(b));
        if joins.is_empty() || blank_layer || names_point || !joins.contains("the board") {
            wrong.push(format!("{what} {c}: '{joins}'"));
        }
        // In the joint's order: `a` first.
        let kind = app.world.get::<gravivarg::build::Part>(part).unwrap().kind.clone();
        let want = if ji["a"] == json!(part) {
            format!("joins {kind} {part} and the board, layer 1")
        } else {
            format!("joins the board and {kind} {part}, layer 1")
        };
        assert_eq!(joins, want, "{what}: joint.info {ji}");
    }
    assert!(wrong.is_empty(), "a connector to the board or the bench does not say what it joins: {wrong:?}");
}

// ------------------------------------------------------------------------------------ docks

/// A wire's plug left next to a battery's terminal, not in it: the player selects the plug to
/// see why it does not dock. `dock.info` says why (`nearest.why`: how far it is from the seat
/// and the reach it docks within), and the inspector shows it under "Plug (power): not docked".
/// Stage 8's review: the read-out carried it but nothing on the screen said it.
#[test]
fn a_plug_that_does_not_dock_says_why() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let cell = call(app, "build.spawn", json!({"kind": "battery", "pos": [-0.05, 0.016], "layer": 1}));
    let wire = call(app, "build.spawn", json!({"kind": "wire", "pos": [0.05, 0.1], "layer": 1}));
    step(app, 30);
    let terminal = ent(&cell["names"]["terminal"]);
    let plug = ent(&wire["names"]["plug_a"]);
    let t = pos(app, terminal);
    call(app, "entity.set", json!({"entity": plug, "components": {"core.Transform2D": {"pos": [t[0] + 0.006, t[1] + 0.012], "rot": 1.0}}}));
    step(app, 5);
    let d = call(app, "dock.info", json!({"entity": plug}));
    assert!(d["plug"]["socket"].is_null(), "it is not docked: {d}");
    let why = d["nearest"]["why"].as_str().unwrap_or_else(|| panic!("dock.info says why: {d}")).to_string();
    select(app, plug);
    let shown = texts(app);
    let plug_line = shown.iter().find(|(id, _)| id == &format!("inspector.read.{plug}.plug")).map(|(_, t)| t.clone());
    assert_eq!(plug_line.as_deref(), Some("Plug (power): not docked"), "{shown:?}");
    assert!(
        shown.iter().any(|(_, t)| t.contains(&why)),
        "dock.info says why the plug does not dock ('{why}'); the inspector does not: {shown:?}"
    );
}

// ------------------------------------------------------------------------------------ breaks

/// A weld loaded until it breaks while the player has nothing selected (in hand mode nothing
/// can be selected: a click grabs). Afterwards the player pauses and selects the rod that fell
/// to read why it broke: the editor keeps every break by the connector and its bodies, so
/// `editor.state`'s `broke` and the inspector's note say why whatever was selected when it broke.
/// Stage 8's review: they were kept only when that very part or connector was selected at the
/// tick it broke.
#[test]
fn a_part_selected_after_its_weld_broke_says_why() {
    let mut e = game(&[]);
    let app = &mut e.app;
    // A rod welded to a fixed block, the weld weaker than the rod's own weight's twist: it
    // breaks in its first counted ticks. `before`: the rod is selected while it breaks.
    let weak_weld = |app: &mut App, y: f32, before: bool| -> (Entity, Entity, u64) {
        let post = spawn(app, "block", [-0.08, y], 1);
        call(app, "entity.patch", json!({"entity": post, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
        let rod = spawn(app, "rod_11", [-0.012, y], 1);
        let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [-0.0675, y], "stress": {"break_torque": 0.0008}}));
        call(app, "editor.select", json!({"entity": if before { json!(rod) } else { Value::Null }}));
        let mut t = 0;
        while alive(app, weld) && app.world.has::<gravivarg::build::Fastener>(weld) {
            step(app, 1);
            t += 1;
            assert!(t < 600, "the weld breaks under the rod: {}", info(app, weld));
        }
        step(app, 10);
        (rod, weld, t)
    };
    let said = |app: &mut App| -> (Value, Option<String>) {
        let broke = call(app, "editor.state", json!({"inspect": true}))["broke"].clone();
        (broke, view(app, "inspector.broke").and_then(|v| v["text"].as_str().map(str::to_string)))
    };
    // The control: selected while it breaks, the rod says why (the inspector's note).
    let (rod, weld, _) = weak_weld(app, 0.17, true);
    assert_eq!(call(app, "editor.state", json!({}))["selected"]["entity"], json!(rod));
    let (broke, note) = said(app);
    assert!(!broke.is_null() && note.as_deref().is_some_and(|n| n.contains("broke")), "control: weld {weld}: {broke} {note:?}");
    // Nothing selected while it breaks; the player selects the rod afterwards.
    let (rod, weld, t) = weak_weld(app, 0.21, false);
    select(app, rod);
    let (broke, note) = said(app);
    assert!(
        !broke.is_null() && note.is_some(),
        "the rod's weld {weld} broke {t} ticks in; selected afterwards, the rod says nothing of why (broke {broke}, note {note:?})"
    );
}

// ------------------------------------------------------------------------------------ panels

/// Ten motors in the workshop: the Motors panel lists them (each with its controls and, for an
/// electric one, its volts and speed) and stays clear of the Parts panel above it: past its
/// `max_size` it scrolls. Stage 8's review: it grew upward under the Parts window, its title and
/// first row hidden. (The Motors panel is older than stage 8.)
#[test]
fn the_motors_panel_with_ten_motors_keeps_clear_of_the_parts_panel() {
    let mut e = game(&[]);
    let app = &mut e.app;
    for i in 0..10 {
        let x = -0.2 + 0.045 * i as f32;
        let w = spawn(app, "wheel", [x, 0.22], 1);
        call(app, "build.axle", json!({"at": [x, 0.22], "part": w, "motor": true}));
    }
    step(app, 2);
    assert_eq!(call(app, "build.motors", json!({}))["motors"].as_array().map(Vec::len), Some(10));
    laid_out(&mut e);
    frames(&mut e, 3);
    let app = &mut e.app;
    let motors = rect_of(&root(app, "motors")).expect("the Motors window");
    let parts = rect_of(&root(app, "parts")).expect("the Parts window");
    eprintln!("motors {motors:?}, parts {parts:?}");
    assert!(apart(motors, parts), "the Motors panel {motors:?} runs under the Parts panel {parts:?}");
}

/// A wheel on a motor that has turned for ten seconds: the inspector's angle is the wheel's
/// angle, within a turn (-180..=180). Stage 8's review: it counted every turn ("12462.4°" for a
/// crank on an electric motor), so a player could not read which way it points. (The angle field
/// is older than stage 8.)
#[test]
fn a_part_that_turned_many_times_reads_its_angle_within_a_turn() {
    let mut e = game(&[]);
    let app = &mut e.app;
    let wheel = spawn(app, "wheel", [0.0, 0.15], 1);
    let pin = ent(&call(app, "build.axle", json!({"at": [0.0, 0.15], "part": wheel, "motor": true}))["pin"]);
    call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": 6.0}));
    step(app, 600);
    select(app, wheel);
    let angle = view(app, "inspector.angle").expect("the angle field");
    let deg = angle["value"].as_f64().unwrap_or_else(|| panic!("{angle}"));
    eprintln!("after 10 s at 6 rad/s the inspector reads {deg}°");
    assert!((-180.0..=180.0).contains(&deg), "the inspector reads the angle as {deg}°");
    let rot = tf(app, wheel).rot as f64;
    assert!(rot > 30.0, "it turned many times: {rot} rad");
    let turns = (rot.to_degrees() / 360.0).round();
    assert!((deg - (rot.to_degrees() - 360.0 * turns)).abs() < 0.06, "{deg}° is {rot} rad within a turn");
    // A value typed there turns it the shortest way to that angle.
    let r = call(app, "ui.act", json!({"id": "inspector.angle", "event": "commit", "value": 30.0}));
    assert_eq!(r["ok"], true, "{r}");
    let now = tf(app, wheel).rot as f64;
    assert!((now - rot).abs() <= std::f64::consts::PI + 1e-3, "turned the shortest way: {rot} to {now} rad ({r})");
    let shown = view(app, "inspector.angle").unwrap()["value"].as_f64().unwrap();
    assert!((shown - 30.0).abs() < 0.06, "it reads 30°: {shown}");
}
