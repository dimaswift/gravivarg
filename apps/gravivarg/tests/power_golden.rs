//! A recorded workshop session with docks, watches, power and the devices (wired, switched,
//! pressed, pulled out, plugged again, throttled, run down, copied, saved and spawned): its
//! golden hashes at every 50th tick, the same with frames and without, natively and in wasm;
//! the same after a restore at every tick and through `project.save` / `project.open`.
//! (`cargo wtest -p gravivarg --test power_golden`.)
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::Path;

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn named(app: &App, es: &[Entity], name: &str) -> Entity {
    *es.iter()
        .find(|e| app.world.get::<gv_core::Name>(**e).is_some_and(|n| n.0 == name))
        .unwrap_or_else(|| panic!("no entity named {name} among {es:?}"))
}

// ------------------------------------------------------------------------------------ the session

/// The workshop as the game opens it, paused, with the core packages and those of `extra`
/// (tests/devices.rs `game`).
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
    call(&mut e.app, "ui.tree", json!({}));
    for _ in 0..3 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    assert_eq!(e.app.world.tick, 0);
    e
}

/// A recorded session: every call between ticks on a tape (with the tick it was made at), the
/// state hash after every tick (index: the tick), and the snapshot taken at every tick before
/// its calls.
struct Rec {
    e: Engine,
    frames: bool,
    tape: Vec<(u64, String, Value)>,
    hashes: Vec<String>,
    images: Option<Vec<Vec<u8>>>,
    said: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}

const SESSION_END: u64 = 650;
const AXLE_Y: f32 = 0.0205;

impl Rec {
    fn new(label: &str, frames: bool, keep: bool) -> Rec {
        let dk = dock_package(&format!("pg_session_{label}"));
        let rv = tmp(&format!("pg_session_pkg_{label}"));
        package(&rv, "rv", &[]);
        let mut e = game(&[&dk, &rv]);
        let said: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
        let into = said.clone();
        const NAMES: &[&str] = &["power_on", "power_off", "switched", "pressed", "released", "docked", "undocked", "dim", "bright"];
        e.app.add_system(gv_core::Stage::PostTick, "test.ears", 1, move |app: &mut App| {
            let tick = app.world.tick + 1;
            for s in app.events::<gv_core::Signal>().iter().filter(|s| NAMES.contains(&s.name.as_ref())) {
                into.borrow_mut().push(format!("{tick} {} {} {}", s.entity, s.name, s.data));
            }
        });
        let mut r = Rec { e, frames, tape: Vec::new(), hashes: Vec::new(), images: keep.then(Vec::new), said };
        r.mark();
        r
    }
    fn tick(&self) -> u64 {
        self.e.app.world.tick
    }
    fn mark(&mut self) {
        assert_eq!(self.hashes.len() as u64, self.tick());
        self.hashes.push(self.e.app.state_hash_hex());
        if let Some(i) = &mut self.images {
            i.push(self.e.app.snapshot().unwrap());
        }
    }
    fn call(&mut self, m: &str, p: Value) -> Value {
        self.tape.push((self.tick(), m.to_string(), p.clone()));
        call(&mut self.e.app, m, p)
    }
    fn read(&mut self, m: &str, p: Value) -> Value {
        call(&mut self.e.app, m, p)
    }
    fn step(&mut self, n: u64) {
        for _ in 0..n {
            step(&mut self.e.app, 1);
            assert_eq!(self.e.app.last_panic, None, "a system panicked at tick {}", self.tick());
            if self.frames {
                assert_eq!(self.e.frame(DT), Step::Continue);
            }
            self.mark();
        }
    }
    fn until(&mut self, t: u64) {
        let now = self.tick();
        assert!(now <= t, "the session is at tick {now}, past {t}");
        self.step(t - now);
    }
    fn pos(&self, e: Entity) -> [f32; 2] {
        pos(&self.e.app, e)
    }
    fn spawn(&mut self, kind: &str, at: [f32; 2], layer: i32) -> Entity {
        ent(&self.call("build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
    }
    fn device(&mut self, kind: &str, at: [f32; 2], layer: i32) -> Vec<Entity> {
        ents(&self.call("build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entities"])
    }
    fn named(&self, es: &[Entity], name: &str) -> Entity {
        named(&self.e.app, es, name)
    }
    /// A plug put 10 mm over its socket and asked in (`dock.plug`): it docks in the next tick.
    fn plug(&mut self, p: Entity, s: Entity) {
        let at = self.pos(s);
        self.call("entity.set", json!({"entity": p, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
        self.call("dock.plug", json!({"plug": p, "socket": s}));
    }
    fn wire_up(&mut self, wire: &[Entity], sockets: [Entity; 2]) {
        let (a, b) = (self.named(wire, "plug_a"), self.named(wire, "plug_b"));
        self.plug(a, sockets[0]);
        self.plug(b, sockets[1]);
    }
    fn hand(&mut self) -> Value {
        if self.e.app.call("hand.state", json!({"player": 1})).is_err() {
            self.call("hand.move", json!({"player": 1, "to": [0.0, 0.1]}));
            self.step(1);
        }
        self.read("hand.state", json!({"player": 1}))["hands"][0].clone()
    }
    fn hand_to(&mut self, at: [f32; 2], layer: i32) {
        let h = self.hand();
        let now = h["layer"].as_i64().unwrap() as i32;
        let up = [f(&h["pos"][0]), at[1].max(f(&h["pos"][1])).max(0.1)];
        self.call("hand.move", json!({"player": 1, "to": up}));
        self.step(4);
        for _ in 0..(layer - now).abs() {
            self.call("hand.hop", json!({"player": 1, "delta": (layer - now).signum()}));
        }
        self.call("hand.move", json!({"player": 1, "to": at}));
        self.step(8);
    }
    fn grab(&mut self, body: Entity, off: [f32; 2]) {
        let p = self.pos(body);
        let layer = self.e.app.world.get::<gv_physics::DepthLayer>(body).unwrap().index;
        self.hand_to([p[0] + off[0], p[1] + off[1]], layer);
        self.call("hand.materialize", json!({"player": 1}));
        self.call("hand.grab", json!({"player": 1}));
        self.step(6);
        let h = self.hand();
        assert_eq!(h["grip"]["target"], json!(body), "the hand grips {body}: {h}");
    }
    fn let_go(&mut self) {
        self.call("hand.grab", json!({"player": 1, "on": false}));
        self.call("hand.materialize", json!({"player": 1, "on": false}));
        self.step(10);
    }
    fn docked_in(&self, plug: Entity) -> Option<Entity> {
        self.e.app.world.get::<gravivarg::dock::Plug>(plug).and_then(|p| p.socket)
    }
    /// tests/devices.rs `pull_out`.
    fn pull_out(&mut self, plug: Entity, grip: [f32; 2], by: [f32; 2], down: [f32; 2]) -> u32 {
        self.grab(plug, grip);
        let h = self.hand();
        self.call("hand.move", json!({"player": 1, "to": [f(&h["pos"][0]) + by[0], f(&h["pos"][1]) + by[1]]}));
        let mut n = 0;
        while self.docked_in(plug).is_some() {
            assert!(n < 90, "{plug} stays in");
            self.step(1);
            n += 1;
        }
        self.step(20);
        let y = f(&self.hand()["pos"][1]);
        self.call("hand.move", json!({"player": 1, "to": [down[0], y]}));
        self.step(30);
        self.call("hand.move", json!({"player": 1, "to": down}));
        self.step(30);
        self.let_go();
        n
    }
}

/// What the session made, for the checks.
struct Made {
    seat_from: u64,
}

/// The session in the workshop (a battery wired through a button to a lamp, a rocker
/// switch to a second lamp, a battery run down on a third, a fixed electric motor on its own
/// battery, a cart that carries its battery and motor, a plug of the dock tests over a socket):
/// a marble dropped on the button; the rocker flipped by the hand's `use` and by `power.set`; the
/// battery's plug pulled out by the hand under current and docked again by `dock.plug`; a plug
/// falling into a socket (seated over ticks) and `dock.unplug`ged; the fixed motor held, grabbed
/// by the hand, stalled against it and turned by it; the cart copied (`machine.copy`, its wire
/// riding), its copy deleted, saved (`machine.save`) and spawned again, reversed, unplugged and
/// plugged; a watch put on the dimming lamp (`sense.watch`).
fn session(r: &mut Rec) -> Made {
    // Layer 1: the button bench, the rocker and the run-down battery.
    let b2 = r.device("battery", [-0.20, 0.0161], 1);
    r.call("build.fix", json!({"at": [-0.20, 0.0005], "part": b2[0]}));
    let button = r.device("button", [-0.14, 0.0061], 1);
    let l1 = r.device("lamp", [-0.08, 0.0151], 1);
    let w1 = r.device("wire", [-0.18, 0.1], 1);
    let w2 = r.device("wire", [-0.18, 0.13], 1);
    let (t2, b_in, b_out, base1) = (r.named(&b2, "terminal"), r.named(&button, "in"), r.named(&button, "out"), r.named(&l1, "base"));
    r.wire_up(&w1, [t2, b_in]);
    r.wire_up(&w2, [b_out, base1]);
    let l3 = r.device("lamp", [-0.02, 0.0151], 1);
    let rocker = r.spawn("block", [-0.23, 0.12], 1);
    r.call("entity.patch", json!({"entity": rocker, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    r.call("entity.set", json!({"entity": rocker, "components": {"power.Switch": {"a": b2[0], "b": l3[0]}}}));
    let b4 = r.device("battery", [0.04, 0.0161], 1);
    r.call("entity.patch", json!({"entity": b4[0], "component": "power.Source", "pointer": "/charge", "value": 0.6}));
    r.call("entity.patch", json!({"entity": b4[0], "component": "power.Source", "pointer": "/capacity", "value": 0.6}));
    let l4 = r.device("lamp", [0.10, 0.0151], 1);
    let w3 = r.device("wire", [0.07, 0.16], 1);
    let (t4, base4) = (r.named(&b4, "terminal"), r.named(&l4, "base"));
    r.wire_up(&w3, [t4, base4]);
    // The fixed motor (pin and wheel on layer 2) on its own battery.
    let m2 = r.device("electric_motor", [0.19, 0.06], 1);
    r.call("entity.patch", json!({"entity": m2[0], "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let pin2 = r.named(&m2, "pin");
    let p2 = r.pos(pin2);
    let wheel2 = r.spawn("wheel", p2, 3);
    let snap = r.call("build.snap", json!({"entity": wheel2, "delta": -1}));
    assert_eq!(snap["locked"], json!([pin2]), "{snap}");
    let b5 = r.device("battery", [0.225, 0.0161], 1);
    let w4 = r.device("wire", [0.2, 0.2], 1);
    let (t5, s2) = (r.named(&b5, "terminal"), r.named(&m2, "socket"));
    r.wire_up(&w4, [t5, s2]);
    // Layer 7: a socket of the dock tests, a plug to fall into it later.
    let blk = ents(&r.call("build.spawn", json!({"kind": "socket_block", "pos": [0.15, 0.0121], "layer": 7}))["entities"]);
    r.call("entity.patch", json!({"entity": blk[0], "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    // Layer 5: the cart (tests/devices.rs `ecart`), wired.
    let x = 0.1;
    let l = 5;
    let chassis = r.spawn("rod_11", [x, AXLE_Y], l);
    let motor = r.device("electric_motor", [x - 0.0555 - 0.026, AXLE_Y], l);
    let w = r.call("build.fix", json!({"at": [x - 0.0555, AXLE_Y], "part": motor[0]}));
    assert_eq!(w["made"], "weld", "{w}");
    let pin = r.named(&motor, "pin");
    let pp = r.pos(pin);
    let front = r.spawn("wheel", pp, l + 2);
    r.call("build.snap", json!({"entity": front, "delta": -1}));
    let back = r.spawn("wheel", [x + 0.05, AXLE_Y], l + 1);
    r.call("build.axle", json!({"at": [x + 0.05, AXLE_Y]}));
    let battery = r.device("battery", [x, AXLE_Y + 0.0055 + 0.0161], l);
    let w = r.call("build.fix", json!({"at": [x, AXLE_Y + 0.0055], "part": battery[0]}));
    assert_eq!(w["made"], "weld", "{w}");
    r.call("machine.root", json!({"entity": chassis, "name": "rcart", "pivot": chassis}));
    let cw = r.device("wire", [x + 0.03, 0.1], l);
    let (ct, cs) = (r.named(&battery, "terminal"), r.named(&motor, "socket"));
    r.wire_up(&cw, [ct, cs]);
    let _ = back;
    r.step(1);
    for (p, s) in [(r.named(&w1, "plug_a"), t2), (r.named(&w3, "plug_a"), t4), (r.named(&w4, "plug_a"), t5), (r.named(&cw, "plug_b"), cs)] {
        assert_eq!(r.docked_in(p), Some(s), "docked at tick 1");
    }
    // 20: a marble on the button.
    r.until(20);
    let cap = r.named(&button, "cap");
    let c = r.pos(cap);
    r.call("build.spawn", json!({"kind": "marble", "pos": [c[0], c[1] + 0.03], "layer": 1, "name": "dropped"}));
    // 60: the hand flips the rocker (`use`).
    r.until(60);
    let rp = r.pos(rocker);
    r.hand_to(rp, 1);
    r.call("hand.use", json!({"player": 1}));
    r.step(1);
    let note = r.hand()["note"].clone();
    eprintln!("SESSION use at {}: {note}", r.tick());
    // 100: the cart copied onto layer 2 (its wire rides).
    r.until(100);
    let copy = r.call("machine.copy", json!({"entity": chassis, "by": [0.0, 0.0], "layer": 2}));
    let map: Vec<(Entity, Entity)> = copy["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let copied_chassis = map.iter().find(|(o, _)| *o == chassis).unwrap().1;
    // 130: the rocker set open.
    r.until(130);
    r.call("power.set", json!({"switch": rocker, "closed": false}));
    // 150: the hand pulls the battery's plug out under current (the marble holds the button).
    r.until(150);
    let pa = r.named(&w1, "plug_a");
    let t = r.pos(t2);
    let n = r.pull_out(pa, [0.0, 0.0095], [0.0, 0.08], [t[0] + 0.04, 0.012]);
    eprintln!("SESSION pulled out in {n} ticks, at {}", r.tick());
    // 280: docked again by dock.plug.
    r.until(280);
    r.plug(pa, t2);
    // 290: a plug falls into the dock tests' socket and is drawn home over ticks.
    r.until(290);
    let sp = gravivarg::dock::placed(&r.e.app.world, &r.e.app.world.get_cloned::<gravivarg::dock::Socket>(blk[1]).unwrap()).unwrap().0;
    let free = ent(&r.call(
        "build.spawn",
        json!({"kind": "plug", "pos": [sp[0], sp[1] + 0.004], "layer": 7, "rot": -std::f32::consts::FRAC_PI_2, "force": true}),
    )["entity"]);
    let seat_from = r.tick();
    // 310: the fixed motor held (throttle 0), grabbed, stalled against the hand, turned by it.
    r.until(310);
    r.call("build.motor", json!({"anchor": pin2, "throttle": 0.0}));
    r.step(2);
    r.grab(wheel2, [0.0, 0.0265]);
    r.call("build.motor", json!({"anchor": pin2, "throttle": 1.0}));
    r.step(40);
    let hub = r.pos(pin2);
    for i in 0..60u32 {
        let a = std::f32::consts::FRAC_PI_2 + gravivarg::hand::TURN_STEP / 3.0 * i as f32;
        r.call("hand.move", json!({"player": 1, "to": [hub[0] + 0.0265 * a.cos(), hub[1] + 0.0265 * a.sin()]}));
        if i % 3 == 0 {
            r.call("hand.turn", json!({"player": 1, "steps": 1}));
        }
        r.step(1);
    }
    r.let_go();
    eprintln!("SESSION motor bench done at {}: the free plug docked in {:?}", r.tick(), r.docked_in(free));
    // 460: the free plug asked out; a watch on the dimming lamp.
    r.until(460);
    if r.docked_in(free).is_some() {
        r.call("dock.unplug", json!({"plug": free}));
    }
    r.call(
        "sense.watch",
        json!({"entity": l4[0], "source": {"component": "power.Load", "pointer": "/volts"}, "op": "<", "value": 5.0, "hold": 2, "signal": ["dim", "bright"]}),
    );
    // 470: the cart reversed; 480: the marble taken away; 490: the copy deleted.
    r.until(470);
    r.call("build.motor", json!({"anchor": pin, "throttle": -1.0}));
    r.until(480);
    let m = r.e.app.world.find_by_name("dropped")[0];
    r.call("build.delete", json!({"entity": m}));
    r.until(490);
    r.call("machine.delete", json!({"entity": copied_chassis}));
    // 500: the cart saved; 510: spawned again on layer 2.
    r.until(500);
    // `replace`: the session is run again from its images, each run saving over the kind the
    // first one wrote.
    let saved = r.call("machine.save", json!({"entity": chassis, "name": "rcart", "package": "rv", "replace": true}));
    eprintln!("SESSION saved: bodies {} left {}", saved["bodies"], saved["left"]);
    r.until(510);
    r.call("build.spawn", json!({"kind": "rcart", "pos": [0.0, AXLE_Y], "layer": 2}));
    // 540: the cart's motor plug out; 570: in again.
    r.until(540);
    let cpb = r.named(&cw, "plug_b");
    r.call("dock.unplug", json!({"plug": cpb}));
    r.until(570);
    r.plug(cpb, cs);
    // 600: the rocker closed by power.set.
    r.until(600);
    r.call("power.set", json!({"switch": rocker, "closed": true}));
    r.until(SESSION_END);
    let b4s = source(&r.e.app, b4[0]);
    eprintln!(
        "SESSION end: run-down battery {b4s:?}; the fixed motor {:?}; the cart's {:?}",
        motor_of(&r.e.app, pin2),
        motor_of(&r.e.app, pin)
    );
    Made { seat_from }
}

/// The session's state hashes at every 50th tick, native (the test profile): the same in wasm
/// and with a frame after every tick. Changed on purpose by the stage 6 review: the power is
/// booked after the step (`power.book`: the currents, charges and speeds of every tick differ),
/// and the lamp's base is drawn 21 mm wide (its `render.Visual`). And by stage 7: the workshop
/// has a tool shelf with the kit on it (the torch, the screwdriver and what they use up), so
/// the world holds tools and the packages' `tool.Kit` (from tick 50: 474462cb4111c520,
/// a1bcc8fec49460fb, ... 16784de005b8533b before). And by stage 7's review: the kit's table,
/// which the `tool.Kit` holds, gave the torch's load a point and the screwdriver's verbs an
/// effect (0d8254734d8ad87f, 5c1c90690a1719dd, ... 1fb0790bc1da88b9 before).
const GOLDEN: &[(u64, &str)] = &[
    (50, "3d79d6b4534410cd"),
    (100, "8a83f507b8d3e51b"),
    (150, "1e625395dba1bfb8"),
    (200, "1be9f9539dbdae82"),
    (250, "5c63a8f5fd7cea91"),
    (300, "2d28a7dfd2db05f2"),
    (350, "24112fbb7140efab"),
    (400, "c045915219eaf8e3"),
    (450, "5e4716b5346a6838"),
    (500, "25ff8577dc7c2e3b"),
    (550, "272430a2b8b2e9fb"),
    (600, "a80a769796088fc8"),
    (650, "bbf67483de6ac57f"),
];

/// The session gives the same state hash at every tick with a frame after each tick and
/// without, and at every 50th tick the hashes it gives natively (GOLDEN), natively and in wasm.
#[test]
fn the_power_session_golden_hashes_hold_with_and_without_frames_natively_and_in_wasm() {
    let mut plain = Rec::new("plain", false, false);
    session(&mut plain);
    let mut framed = Rec::new("framed", true, false);
    session(&mut framed);
    let said = plain.said.borrow().clone();
    eprintln!("SESSION said {} signals; first {:?}", said.len(), said.iter().take(12).collect::<Vec<_>>());
    for what in [" pressed ", " released ", " power_on ", " power_off ", " switched ", " undocked ", " docked ", " dim "] {
        eprintln!("SESSION {what}: {}", said.iter().filter(|s| s.contains(what)).count());
    }
    let first_diff = plain.hashes.iter().zip(&framed.hashes).position(|(a, b)| a != b);
    assert_eq!(first_diff, None, "frames change the state from tick {first_diff:?}");
    assert_eq!(plain.said.borrow().clone(), framed.said.borrow().clone(), "frames change what is said");
    let every: Vec<(u64, String)> = (50..=SESSION_END).step_by(50).map(|t| (t, plain.hashes[t as usize].clone())).collect();
    eprintln!("SESSION hashes every 50th tick ({}): {every:?}", if cfg!(target_os = "emscripten") { "wasm" } else { "native" });
    assert!(!GOLDEN.is_empty(), "no golden hashes yet: {every:?}");
    let want: Vec<(u64, String)> = GOLDEN.iter().map(|(t, h)| (*t, h.to_string())).collect();
    assert_eq!(every, want, "the hashes at every 50th tick");
}

/// Replay the tape from the snapshot of tick `from` for `ticks` ticks (or to the end): the
/// first tick whose hash is not the recorded one.
fn replay(e: &mut Engine, tape: &[(u64, String, Value)], hashes: &[String], from: u64, ticks: u64) -> Option<u64> {
    let end = (from + ticks).min(hashes.len() as u64 - 1);
    let mut k = tape.partition_point(|x| x.0 < from);
    for t in from..end {
        while k < tape.len() && tape[k].0 == t {
            let (_, m, p) = &tape[k];
            call(&mut e.app, m, p.clone());
            k += 1;
        }
        step(&mut e.app, 1);
        if e.app.state_hash_hex() != hashes[t as usize + 1] {
            return Some(t + 1);
        }
    }
    None
}

/// Restored at every tick of the session (its snapshot taken before that tick's calls), the
/// recorded calls replayed give the same hashes for the next 20 ticks, and to the end from every
/// 50th tick; restored in the middle of the plug's seating, the same seat; saved and opened as a
/// project at every 50th tick, the same hash, and the next 30 ticks the same.
#[test]
fn the_power_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let mut r = Rec::new("restore", false, true);
    let made = session(&mut r);
    let images = r.images.take().unwrap();
    let (tape, hashes) = (r.tape.clone(), r.hashes.clone());
    let e = &mut r.e;
    let mut bad = Vec::new();
    for from in 0..SESSION_END {
        e.app.restore(&images[from as usize]).unwrap();
        if e.app.state_hash_hex() != hashes[from as usize] {
            bad.push(format!("restored at {from}: another hash at once"));
            continue;
        }
        let ticks = if from % 50 == 0 { SESSION_END } else { 20 };
        if let Some(t) = replay(e, &tape, &hashes, from, ticks) {
            bad.push(format!("restored at {from}: tick {t} has another hash"));
        }
        assert_eq!(e.app.last_panic, None);
    }
    eprintln!("SESSION seating from tick {}", made.seat_from);
    for from in (50..SESSION_END).step_by(50) {
        e.app.restore(&images[from as usize]).unwrap();
        let name = format!("rv{from}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0]).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        if e.app.world.tick != from || e.app.state_hash_hex() != hashes[from as usize] {
            bad.push(format!("project saved and opened at {from}: tick {} and another hash", e.app.world.tick));
            continue;
        }
        if let Some(t) = replay(e, &tape, &hashes, from, 30) {
            bad.push(format!("project saved and opened at {from}: tick {t} has another hash"));
        }
    }
    assert!(bad.is_empty(), "{} mismatches:\n{}", bad.len(), bad.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
}
