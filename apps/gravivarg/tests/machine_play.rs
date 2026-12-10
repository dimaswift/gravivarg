//! Machines as a player and a builder meets them (ADR 0009 stage 5, its review): what a player
//! builds (a cart with wheels on axles and a welded mast, a boom on a hinge held up by a rope, a
//! crane arm on a motor, a battery that is a machine of its own welded in, a load on a rope),
//! what belongs to what after each thing a player does, the machine as a whole with loaded
//! welds aboard, copies of copies, scripts in copies, machine kinds, the hop, the edge of the
//! workshop, undo, ropes aboard, the ground. Natively and as wasm under node (`cargo wtest -p
//! gravivarg --test machine_play`).
use gravivarg::build::{Anchor, Part};
use gravivarg::connect::Cable;
use gravivarg::machine::Member;
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::Engine;
use gv_physics::DepthLayer;
use std::f32::consts::FRAC_PI_2;

mod stress;
use stress::*;

// ------------------------------------------------------------------------------------ helpers

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort();
    v
}

fn layer(app: &App, e: Entity) -> Option<i32> {
    app.world.get::<DepthLayer>(e).map(|d| d.index)
}

/// The copy of `e` in a `machine.copy` answer.
fn copy_of(r: &Value, e: Entity) -> Entity {
    r["map"].as_array().unwrap().iter().find(|p| ent(&p[0]) == e).map(|p| ent(&p[1])).unwrap_or_else(|| panic!("{e} was not copied: {r}"))
}

/// The bodies of the machine of `e`, as `machine.info` lists them.
fn bodies_of(app: &mut App, e: Entity) -> Vec<Entity> {
    sorted(ents(&call(app, "machine.info", json!({"entity": e}))["bodies"]))
}

fn root_of(app: &App, e: Entity) -> Option<Entity> {
    app.world.get::<Member>(e).map(|m| m.machine)
}

/// A paused engine, the workshop's solver settings, no gravity.
fn space_over(extra: &[&std::path::Path]) -> Engine {
    let mut e = engine_over(Rig::Workshop, extra);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// A cart as tests/machine_whole.rs builds one: a `rod_11` chassis on `layer`, two wheels on
/// axles 40 mm either side on the layer in front, a `rod_7` mast welded upright on top; rooted,
/// named "cart", its pivot the chassis' middle. (chassis, wheels, mast, root)
fn cart(app: &mut App, at: [f32; 2], layer: i32) -> (Entity, [Entity; 2], Entity, Entity) {
    let chassis = spawn(app, "rod_11", at, layer);
    let wheels = [spawn(app, "wheel", [at[0] - 0.04, at[1]], layer + 1), spawn(app, "wheel", [at[0] + 0.04, at[1]], layer + 1)];
    for w in wheels {
        let r = call(app, "build.axle", json!({"at": pos(app, w)}));
        assert_eq!((ent(&r["part"]), ent(&r["host"])), (w, chassis), "{r}");
    }
    let mast = spawn_turned(app, "rod_7", [at[0], at[1] + 0.0055 + 0.0355 + 0.001], layer, FRAC_PI_2);
    make(app, json!({"kind": "weld", "a": chassis, "b": mast, "at": [at[0], at[1] + 0.006]}));
    let root = ent(&call(app, "machine.root", json!({"entity": chassis, "name": "cart", "pivot": chassis}))["root"]);
    (chassis, wheels, mast, root)
}

/// A crane cart standing on a floor whose top is at y = 0, its chassis' middle at `x`: the cart
/// above, and a `rod_7` boom on the layer in front turning on a hinge (a free axle) in the mast's
/// hole 10 mm under its middle, held level by a rope (`build.rope`) from the mast's top hole to
/// the boom's far end. Rooted, named "crane", its pivot the chassis' middle.
struct Crane {
    chassis: Entity,
    wheels: [Entity; 2],
    mast: Entity,
    boom: Entity,
    hinge: Entity,
    stay: Entity,
    root: Entity,
}

const WHEEL_Y: f32 = 0.0205;
const MAST_Y: f32 = WHEEL_Y + 0.0055 + 0.0355 + 0.001;

fn crane(app: &mut App, x: f32, layer: i32) -> Crane {
    let (chassis, wheels, mast, root) = cart(app, [x, WHEEL_Y], layer);
    call(app, "machine.name", json!({"entity": root, "name": "crane"}));
    let boom = spawn(app, "rod_7", [x - 0.03, MAST_Y - 0.01], layer + 1);
    let r = call(app, "build.axle", json!({"at": [x, MAST_Y - 0.01]}));
    assert_eq!((ent(&r["part"]), ent(&r["host"])), (boom, mast), "{r}");
    let hinge = ent(&r["pin"]);
    let stay = ent(&call(
        app,
        "build.rope",
        json!({"from": {"at": [x, MAST_Y + 0.03], "body": mast}, "to": {"at": [x - 0.06, MAST_Y - 0.01], "body": boom}}),
    )["cable"]);
    Crane { chassis, wheels, mast, boom, hinge, stay, root }
}

// ------------------------------------------------------------------------------------ ropes

/// A copy of a crane whose boom a rope holds level is the same crane: the rope between two of its
/// own members comes with it, so the copy's boom is level too; and a kind saved from it has the
/// rope. (A rope binds nothing, so a load hanging on one is no member; but a rope whose every tie
/// is on a member is part of what was built.)
#[test]
fn a_copy_of_a_crane_keeps_the_rope_that_holds_its_boom_up() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let c = crane(app, 0.0, 1);
    step(app, 120);
    let rot0 = tf(app, c.boom).rot;
    assert!(rot0.abs() < 0.02, "the stay holds the boom level: {rot0}");
    assert!(bodies_of(app, c.chassis).contains(&c.boom), "the boom on its hinge is a member");
    let ropes = app.world.store::<Cable>().len();
    let r = call(app, "machine.copy", json!({"entity": c.chassis, "by": [0.3, 0.0]}));
    let boom = copy_of(&r, c.boom);
    step(app, 120);
    let mut wrong = Vec::new();
    let rot = tf(app, boom).rot;
    if (rot - rot0).abs() > 0.02 {
        wrong.push(format!("120 ticks after machine.copy the copy's boom hangs at {rot:.3} rad, the original's at {rot0:.3} rad"));
    }
    let now = app.world.store::<Cable>().len();
    if now != ropes + 1 {
        wrong.push(format!(
            "{now} ropes after machine.copy, {ropes} before: the stay tied to the mast and the boom, both members, was not copied, and the answer says nothing was dropped: dropped {}",
            r["dropped"]
        ));
    }
    let dry = call(app, "machine.save", json!({"entity": c.chassis, "name": "crane", "package": "core", "dry_run": true}));
    if !dry["file"]["entities"].as_array().unwrap().iter().any(|x| x["components"].get("build.Cable").is_some()) {
        wrong.push(format!(
            "the kind file of machine.save has no build.Cable: {} entities",
            dry["file"]["entities"].as_array().unwrap().len()
        ));
    }
    assert!(wrong.is_empty(), "the copy is not the crane that was built: {wrong:#?}");
}

/// The load a crane carries on a rope moves with the crane when the player drags the whole
/// machine, as it does when the player drags the crane's chassis as a part: "Whole machine" moves
/// at least what one of its parts moves.
#[test]
fn the_whole_crane_moves_with_the_load_on_its_rope_as_its_chassis_does() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let c = crane(app, 0.0, 1);
    // A load on a rope from the boom's far end, on a layer of its own.
    let load = spawn(app, "weight", [-0.06, 0.03], 3);
    call(app, "build.rope", json!({"from": {"at": [-0.06, MAST_Y - 0.01], "body": c.boom}, "to": {"at": [-0.06, 0.038], "body": load}}));
    step(app, 120);
    let image = app.snapshot().unwrap();
    let at = pos(app, load);
    // The chassis selected as a part and moved: what is tied to it goes along, the load too.
    call(app, "editor.select", json!({"entity": c.chassis}));
    call(app, "editor.move", json!({"by": [0.1, 0.0]}));
    let as_part = pos(app, load)[0] - at[0];
    app.restore(&image).unwrap();
    // The whole machine selected (a second click, or the inspector's "Whole machine") and moved.
    call(app, "editor.select", json!({"entity": c.chassis, "machine": true}));
    call(app, "editor.move", json!({"by": [0.1, 0.0]}));
    let as_machine = pos(app, load)[0] - at[0];
    let rope_after = call(app, "build.cable", json!({"cable": app.world.store::<Cable>().iter().map(|(e, _)| e).max().unwrap()}));
    app.restore(&image).unwrap();
    let up = app.call("machine.move", json!({"entity": c.chassis, "by": [0.0, 0.05]}));
    eprintln!(
        "load on a rope: moved as a part {as_part:.4} m, as the whole machine {as_machine:.4} m (rope after: {rope_after}); machine.move up 5 cm: {up:?}"
    );
    assert!(
        (as_part - 0.1).abs() < 1e-3 && (as_machine - 0.1).abs() < 1e-3,
        "the crane moved 0.1 m: its load moved {as_part:.4} m with the chassis selected as a part, {as_machine:.4} m with the whole machine selected (the rope paid out: {rope_after})"
    );
}

// ------------------------------------------------------------------------------------ kinds

/// A machine kind spawned with its pivot inside the workshop and a wheel outside it: refused
/// whole, or made whole; never made and then cut down by the next tick (build.prepare removes a
/// part whose origin left the workshop).
#[test]
fn a_machine_kind_spawned_at_the_edge_of_the_workshop_is_whole_or_refused() {
    let root = tmp("machine_play_edge");
    package(&root, "rptest", &[]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let (chassis, ..) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    call(app, "machine.save", json!({"entity": chassis, "name": "edgecart", "package": "rptest"}));
    let (n, before) = (app.world.entity_count(), app.state_hash_hex());
    // The pivot (the chassis' middle) 30 mm inside the edge: its right wheel 10 mm outside.
    match app.call("build.spawn", json!({"kind": "edgecart", "pos": [9.97, 0.1], "layer": 1})) {
        Err(err) => {
            assert_eq!((app.world.entity_count(), app.state_hash_hex()), (n, before), "refused, and nothing made: {err}");
        }
        Ok(r) => {
            let made = ents(&r["entities"]);
            let bodies: Vec<Entity> = made.iter().copied().filter(|x| app.world.has::<Part>(*x)).collect();
            let at: Vec<[f32; 2]> = bodies.iter().map(|b| pos(app, *b)).collect();
            step(app, 1);
            let gone: Vec<(Entity, [f32; 2])> = bodies.iter().zip(&at).filter(|(b, _)| !alive(app, **b)).map(|(b, p)| (*b, *p)).collect();
            assert!(
                gone.is_empty(),
                "build.spawn made the {}-body kind at [9.97, 0.1] (its pivot inside the workshop, |x| <= 10 m) and the next tick removed {gone:?}: half a cart is left ({r})",
                bodies.len()
            );
        }
    }
}

/// A saved cart spawned where there is no room on the layer of its wheels, or turned into
/// something, or over the limits of parts and connectors: refused whole, nothing made.
#[test]
fn a_saved_cart_is_refused_whole_where_it_does_not_fit() {
    let root = tmp("machine_play_kinds");
    package(&root, "rptest", &[]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let (chassis, ..) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    call(app, "machine.save", json!({"entity": chassis, "name": "rcart", "package": "rptest"}));
    // A block on the layer the wheels go to, where the right wheel would be.
    let block = spawn(app, "block", [0.34, 0.1], 3);
    let (n, before) = (app.world.entity_count(), app.state_hash_hex());
    let err = app.call("build.spawn", json!({"kind": "rcart", "pos": [0.3, 0.1], "layer": 2})).unwrap_err();
    assert!(ents(&err.data["blocked_by"]).contains(&block), "{err}");
    assert_eq!((app.world.entity_count(), app.state_hash_hex()), (n, before), "refused, nothing made");
    // Upside down its mast points down, into a block on the chassis' layer; upright it fits.
    let block2 = spawn(app, "block", [0.0, 0.3], 2);
    let (n, before) = (app.world.entity_count(), app.state_hash_hex());
    match app.call("build.spawn", json!({"kind": "rcart", "pos": [0.0, 0.342], "layer": 2, "rot": std::f32::consts::PI})) {
        Ok(r) => panic!("spawned upside down into the block {block2}: {r}"),
        Err(err) => assert!(ents(&err.data["blocked_by"]).contains(&block2), "{err}"),
    }
    assert_eq!((app.world.entity_count(), app.state_hash_hex()), (n, before), "refused, nothing made");
    call(app, "build.spawn", json!({"kind": "rcart", "pos": [0.0, 0.342], "layer": 2}));
    // The limits: 1 024 parts, and a cart is 4.
    let n = app.world.entity_count();
    let have = app.world.store::<Part>().len();
    let filler: Vec<Entity> = (have..gravivarg::build::MAX_PARTS - 3)
        .map(|_| {
            let x = app.world.spawn();
            app.world.insert(x, Part { kind: "filler".into(), sockets: Vec::new() });
            x
        })
        .collect();
    let before = app.state_hash_hex();
    let err = app.call("build.spawn", json!({"kind": "rcart", "pos": [-0.3, 0.1], "layer": 2})).unwrap_err();
    assert_eq!((err.data["max_parts"].clone(), app.state_hash_hex()), (json!(gravivarg::build::MAX_PARTS), before), "{err}");
    for x in filler {
        app.world.despawn(x);
    }
    assert_eq!(app.world.entity_count(), n);
    let r = call(app, "build.spawn", json!({"kind": "rcart", "pos": [-0.3, 0.1], "layer": 2}));
    assert_eq!(ents(&r["entities"]).iter().filter(|x| app.world.has::<Part>(**x)).count(), 4, "{r}");
}

// ------------------------------------------------------------------------------------ copies

/// What a kind file says of a machine, as a list of entities that does not depend on entity
/// ids: each entity's component names, pose relative to the pivot, layer, part kind, and the
/// numbers of its joint and pin. Sorted.
fn shape_of(file: &Value) -> Vec<(String, [f32; 2], f32, Value)> {
    let mut out: Vec<(String, [f32; 2], f32, Value)> = file["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let c = &x["components"];
            let mut names: Vec<&str> = c.as_object().unwrap().keys().map(|k| k.as_str()).collect();
            names.sort();
            let t = &c["core.Transform2D"];
            let p = [t["pos"][0].as_f64().unwrap_or(0.0) as f32, t["pos"][1].as_f64().unwrap_or(0.0) as f32];
            let rot = t["rot"].as_f64().unwrap_or(0.0) as f32;
            let more = json!({
                "layer": c["physics.DepthLayer"]["index"],
                "kind": c["build.Part"]["kind"],
                "joint": c["physics.Joint"]["kind"],
                "pin_layer": c["build.Anchor"]["layer"],
                "pin_local": c["build.Anchor"]["local"],
                "fastener": c["build.Fastener"],
                "machine": c["machine.Machine"]["name"],
                "src": c["script.Script"]["src"],
                // What the script was given (its on_spawn writes the rest, afresh in a copy).
                "k": c["script.Script"]["vars"]["k"],
            });
            (names.join(","), p, rot, more)
        })
        .collect();
    out.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(((a.1[0] * 200.0).round() as i64).cmp(&((b.1[0] * 200.0).round() as i64)))
            .then(((a.1[1] * 200.0).round() as i64).cmp(&((b.1[1] * 200.0).round() as i64)))
    });
    out
}

/// Numbers within `tol`, everything else equal.
fn near_json(a: &Value, b: &Value, tol: f64) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() <= tol,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| near_json(p, q, tol)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| near_json(v, w, tol))),
        _ => a == b,
    }
}

/// A copy of a copy of a copy of a parked cart (under gravity, on a floor, each copy settled
/// before it is copied) is the same machine: the kind file `machine.save` would write of each
/// (poses relative to the pivot, layers, joints, pins, root, script) is the original's.
#[test]
fn a_copy_of_a_copy_of_a_copy_is_the_same_machine() {
    let root = tmp("machine_play_copies");
    package(&root, "rptest", &[("scripts/listen.lua", LISTEN.to_string())]);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let app = &mut e.app;
    floor(app, -1.5, 1.5, 0.0);
    let (chassis, ..) = cart(app, [-0.9, WHEEL_Y], 1);
    call(app, "machine.script", json!({"entity": chassis, "src": "rptest:/scripts/listen.lua", "vars": {"k": 7}}));
    step(app, 60);
    let file = |app: &mut App, e: Entity| {
        call(app, "machine.save", json!({"entity": e, "name": "same", "package": "rptest", "dry_run": true}))["file"].clone()
    };
    let first = shape_of(&file(app, chassis));
    let mut last = chassis;
    for k in 1..=3 {
        let r = call(app, "machine.copy", json!({"entity": last, "by": [0.45, 0.0]}));
        last = copy_of(&r, last);
        step(app, 60);
        let now = shape_of(&file(app, last));
        assert_eq!(now.len(), first.len(), "copy {k}: {now:?}");
        for (a, b) in first.iter().zip(&now) {
            let same = a.0 == b.0 && dist(a.1, b.1) < 2e-4 && (a.2 - b.2).abs() < 2e-3 && near_json(&a.3, &b.3, 2e-4);
            assert!(same, "copy {k} differs from the original:\n{a:?}\n{b:?}");
        }
    }
    let ov = call(app, "physics.overlaps", json!({}));
    assert_eq!(ov["count"], 0, "{ov}");
}

/// A script that counts what it hears: `spawns` (its on_spawn ran), `pings` and the kind of the
/// member a ping was sent to (`from`).
const LISTEN: &str = r#"
function on_spawn(self)
    self.vars.spawns = (self.vars.spawns or 0) + 1
end
function on_signal(self, name, data)
    if name == "ping" then
        self.vars.pings = (self.vars.pings or 0) + 1
        if data ~= nil and data.member ~= nil then
            local p = gv.get(data.member, "build.Part")
            self.vars.from = p and p.kind or "?"
        end
    end
end
"#;

/// The scripts of copies start afresh (on_spawn runs again) with the original's vars, and each
/// hears its own machine's members only.
#[test]
fn scripts_of_copies_start_afresh_and_hear_their_own_members_only() {
    let root = tmp("machine_play_scripts");
    package(&root, "rptest", &[("scripts/listen.lua", LISTEN.to_string())]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let (chassis, wheels, ..) = cart(app, [-0.3, 0.1], 1);
    let s0 = ent(&call(app, "machine.script", json!({"entity": chassis, "src": "rptest:/scripts/listen.lua", "vars": {"k": 7}}))["script"]);
    step(app, 2);
    let r1 = call(app, "machine.copy", json!({"entity": chassis, "by": [0.3, 0.0]}));
    step(app, 1);
    let c1 = copy_of(&r1, chassis);
    let r2 = call(app, "machine.copy", json!({"entity": c1, "by": [0.3, 0.0]}));
    step(app, 1);
    let (s1, s2) = (copy_of(&r1, s0), copy_of(&r2, copy_of(&r1, s0)));
    call(app, "script.signal", json!({"entity": copy_of(&r1, wheels[1]), "name": "ping"}));
    step(app, 1);
    let v: Vec<Value> = [s0, s1, s2].iter().map(|s| component(app, *s, "script.Script")).collect();
    for (i, s) in v.iter().enumerate() {
        assert!(s["error"].is_null() && s["vars"]["k"] == 7, "script {i}: {s}");
    }
    assert_eq!(
        (v[0]["vars"]["pings"].clone(), v[1]["vars"]["pings"].clone(), v[2]["vars"]["pings"].clone(), v[1]["vars"]["from"].clone()),
        (Value::Null, json!(1), Value::Null, json!("wheel")),
        "only the copy whose wheel was pinged heard it: {v:?}"
    );
    eprintln!("scripts of copies: spawns {} / {} / {}", v[0]["vars"]["spawns"], v[1]["vars"]["spawns"], v[2]["vars"]["spawns"]);
    assert_eq!((v[0]["vars"]["spawns"].clone(), v[1]["vars"]["spawns"].clone()), (json!(1), json!(2)), "on_spawn ran again on the copy");
}

// ------------------------------------------------------------------------------------ membership

/// What belongs to what, step by step as a player builds and takes apart: a battery (a machine
/// with a script) welded into the cart stays a machine with its script; a block welded on joins,
/// unwelded leaves; a wheel whose axle breaks leaves; a deleted part goes; two carts joined by a
/// block keep their own members and split again; a part broken off by its load leaves.
#[test]
fn what_belongs_to_what_as_a_player_builds_and_takes_apart() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let battery = spawn(app, "block", [0.0555 + 0.0005 + 0.012, WHEEL_Y], 1);
    let broot = ent(&call(app, "machine.root", json!({"entity": battery, "name": "battery"}))["root"]);
    let bscript = ent(&call(app, "machine.script", json!({"entity": battery, "src": "core:/scripts/machine_impacts.lua"}))["script"]);
    let c = crane(app, 0.0, 1);
    step(app, 2);
    let bweld = make(app, json!({"kind": "weld", "a": c.chassis, "b": battery, "at": [0.0555 + 0.00025, WHEEL_Y]}));
    step(app, 2);
    let crane_bodies = sorted(vec![c.chassis, c.wheels[0], c.wheels[1], c.mast, c.boom]);
    assert_eq!(bodies_of(app, c.chassis), crane_bodies, "the crane");
    let info = call(app, "machine.info", json!({"entity": battery}));
    assert_eq!((ent(&info["root"]), ents(&info["bodies"]), ents(&info["scripts"])), (broot, vec![battery], vec![bscript]), "{info}");
    assert_eq!(info["bound"], 6, "{info}");
    // A block welded to the boom joins; unwelded it leaves.
    let block = spawn(app, "block", [-0.0655 - 0.0005 - 0.012, MAST_Y - 0.01], 2);
    let w = make(app, json!({"kind": "weld", "a": c.boom, "b": block, "at": [-0.0655 - 0.00025, MAST_Y - 0.01]}));
    step(app, 1);
    assert_eq!(root_of(app, block), Some(c.root), "a block welded on joins");
    call(app, "joint.break", json!({"joint": w}));
    step(app, 1);
    assert_eq!(root_of(app, block), None, "unwelded, it leaves");
    call(app, "build.delete", json!({"entity": block}));
    // Two machines joined by a rod welded between their masts: each keeps its members, the rod
    // goes to one of them; that weld broken, the rod goes to the other.
    let (c2, w2, m2, r2) = cart(app, [-0.123, WHEEL_Y], 1);
    step(app, 2);
    let link = spawn(app, "rod_11", [-0.0615, MAST_Y + 0.02], 1);
    let wa = make(app, json!({"kind": "weld", "a": c.mast, "b": link, "at": [-0.0055 - 0.00025, MAST_Y + 0.02]}));
    let wb = make(app, json!({"kind": "weld", "a": m2, "b": link, "at": [-0.123 + 0.0055 + 0.00025, MAST_Y + 0.02]}));
    step(app, 1);
    let first = root_of(app, link);
    assert_eq!(first, Some(c.root.min(r2)), "a tie goes to the lower root");
    assert_eq!(bodies_of(app, c2), sorted(vec![c2, w2[0], w2[1], m2].into_iter().chain((first == Some(r2)).then_some(link)).collect()));
    call(app, "joint.break", json!({"joint": if first == Some(c.root) { wa } else { wb }}));
    step(app, 2);
    let other = if first == Some(c.root) { r2 } else { c.root };
    assert_eq!(root_of(app, link), Some(other), "unwelded from one, the rod is the other's");
    call(app, "build.delete", json!({"entity": link}));
    call(app, "machine.delete", json!({"entity": c2}));
    step(app, 2);
    assert_eq!(bodies_of(app, c.chassis), crane_bodies);
    // The wheel's axle breaks: the wheel comes off and leaves; the empty axle stays on the chassis.
    let axle = app.world.store::<Anchor>().iter().find(|(_, a)| a.lock.is_some_and(|l| l.part == c.wheels[0])).map(|(p, _)| p).unwrap();
    call(app, "joint.break", json!({"joint": axle}));
    step(app, 1);
    assert_eq!(root_of(app, c.wheels[0]), None, "a wheel off its axle is no member");
    assert!(!bodies_of(app, c.chassis).contains(&c.wheels[0]));
    // The boom deleted: it goes, with its rope.
    call(app, "build.delete", json!({"entity": c.boom}));
    step(app, 1);
    assert!(!alive(app, c.stay), "the stay went with the boom");
    eprintln!("the boom's hinge after the boom was deleted: alive {}", alive(app, c.hinge));
    assert_eq!(bodies_of(app, c.chassis), sorted(vec![c.chassis, c.wheels[1], c.mast]));
    // The battery's weld broken by its load: it drops off, still a battery with its script.
    call(app, "joint.set", json!({"joint": bweld, "strength": 1e-4}));
    step(app, 30);
    assert!(!alive(app, bweld), "the weld broke");
    assert_eq!(bodies_of(app, battery), vec![battery]);
    assert_eq!((root_of(app, battery), root_of(app, bscript)), (Some(broot), Some(broot)), "still a battery with its script");
    assert_eq!(bodies_of(app, c.chassis), sorted(vec![c.chassis, c.wheels[1], c.mast]));
}

// ------------------------------------------------------------------------------------ the hop

fn hand(app: &mut App, player: u32) -> Value {
    call(app, "hand.state", json!({"player": player}))["hands"][0].clone()
}

fn go(app: &mut App, p: u32, to: [f32; 2], ticks: u64) {
    call(app, "hand.move", json!({"player": p, "to": to}));
    step(app, ticks);
}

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
    panic!("hand {p} did not reach layer {layer}");
}

/// Player `p` (a ghost on the part's layer) comes down over `part` at `x` and grips it.
fn pick(app: &mut App, p: u32, part: Entity, x: f32) -> bool {
    let l = layer(app, part).unwrap();
    ghost_to_layer(app, p, l as i64);
    let top = pos(app, part)[1];
    let mut y = top + 0.1;
    while y > top - 0.08 {
        let q = json!({"center": [x, y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": l});
        if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            break;
        }
        y -= 0.0005;
    }
    call(app, "hand.move", json!({"player": p, "to": [x, y + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": p}));
    step(app, 2);
    go(app, p, [x, y], 30);
    call(app, "hand.grab", json!({"player": p}));
    step(app, 1);
    hand(app, p)["grip"]["target"] == json!(part)
}

/// Hold each part of the crane (with a battery welded in and a load on a rope) in turn and hop
/// one layer: what goes along. The chassis (its pivot), the mast and the battery take the whole
/// crane with the battery; a wheel, the boom and the load go alone (off their axles).
#[test]
fn the_hop_with_each_part_of_the_crane_held() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let battery = spawn(app, "block", [0.0555 + 0.0005 + 0.012, WHEEL_Y], 1);
    call(app, "machine.root", json!({"entity": battery, "name": "battery"}));
    let c = crane(app, 0.0, 1);
    step(app, 2);
    make(app, json!({"kind": "weld", "a": c.chassis, "b": battery, "at": [0.0555 + 0.00025, WHEEL_Y]}));
    let load = spawn(app, "weight", [-0.06, 0.03], 4);
    call(app, "build.rope", json!({"from": {"at": [-0.06, MAST_Y - 0.01], "body": c.boom}, "to": {"at": [-0.06, 0.038], "body": load}}));
    step(app, 60);
    let all = [c.chassis, c.wheels[0], c.wheels[1], c.mast, c.boom, battery, load];
    let image = app.snapshot().unwrap();
    let whole: Vec<Entity> = vec![c.chassis, c.wheels[0], c.wheels[1], c.mast, c.boom, battery];
    let cases: Vec<(&str, Entity, f32, Vec<Entity>)> = vec![
        ("chassis (the pivot)", c.chassis, 0.03, whole.clone()),
        ("mast", c.mast, 0.0, whole.clone()),
        ("battery", battery, 0.068, whole.clone()),
        ("wheel", c.wheels[1], 0.05, vec![c.wheels[1]]),
        ("boom", c.boom, -0.045, vec![c.boom]),
        ("load", load, -0.06, vec![load]),
    ];
    let mut wrong = Vec::new();
    for (what, part, x, want) in cases {
        app.restore(&image).unwrap();
        if !pick(app, 1, part, x) {
            wrong.push(format!("{what}: the hand could not grip it: {}", hand(app, 1)));
            continue;
        }
        let before: Vec<Option<i32>> = all.iter().map(|b| layer(app, *b)).collect();
        call(app, "hand.hop", json!({"player": 1, "delta": 1}));
        step(app, 2);
        let went: Vec<Entity> = sorted(all.iter().zip(&before).filter(|(b, l)| layer(app, **b) != **l).map(|(b, _)| *b).collect());
        eprintln!("hop holding the {what}: {} of {} bodies went: {went:?}", went.len(), all.len());
        if went != sorted(want.clone()) {
            wrong.push(format!("holding the {what}: {went:?} went, expected {:?}", sorted(want)));
        }
        let ov = call(app, "physics.overlaps", json!({}));
        if ov["count"] != 0 {
            wrong.push(format!("holding the {what}: overlaps after the hop {ov}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ------------------------------------------------------------------------------------ loads

/// A cart with a T on its mast: two `rod_5` arms welded either side of the mast's top, a weight
/// welded at the end of each, all on the chassis' layer. Welds: chassis-mast, mast-arm (2),
/// arm-weight (2). (chassis, bodies, welds)
fn loaded_cart(app: &mut App, x: f32, layer: i32) -> (Entity, Vec<Entity>, Vec<Entity>) {
    let (chassis, wheels, mast, _) = cart(app, [x, WHEEL_Y], layer);
    let mut welds: Vec<Entity> = app.world.store::<gravivarg::build::Fastener>().iter().map(|(e, _)| e).collect();
    welds.retain(|w| app.world.get::<gv_physics::Joint>(*w).is_some_and(|j| j.a == chassis && j.b == mast));
    let y = MAST_Y + 0.03;
    let mut bodies = vec![chassis, wheels[0], wheels[1], mast];
    for s in [-1.0f32, 1.0] {
        let arm = spawn(app, "rod_5", [x + s * (0.0055 + 0.0005 + 0.0255), y], layer);
        welds.push(make(app, json!({"kind": "weld", "a": mast, "b": arm, "at": [x + s * (0.0055 + 0.00025), y]})));
        let w = spawn(app, "weight", [x + s * (0.0055 + 0.0005 + 0.051 + 0.0005 + 0.01), y], layer);
        welds.push(make(app, json!({"kind": "weld", "a": arm, "b": w, "at": [x + s * (0.0055 + 0.0005 + 0.051 + 0.00025), y]})));
        bodies.push(arm);
        bodies.push(w);
    }
    (chassis, bodies, welds)
}

/// Bring the bodies to rest (damped and awake until the welds' loads hold still), take the
/// damping off, then read each weld's load over 60 ticks: (mean force, mean torque, largest
/// difference from the mean as a fraction of it).
fn settle_loads(app: &mut App, bodies: &[Entity], welds: &[Entity]) -> Vec<(f32, f32, f32)> {
    let damp = |app: &mut App, d: f32| {
        for b in bodies {
            call(app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/linear_damping", "value": d}));
            call(app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/angular_damping", "value": d}));
        }
    };
    for b in bodies {
        keep_awake(app, *b);
    }
    damp(app, 5.0);
    step(app, 300);
    damp(app, 0.0);
    step(app, 60);
    let mut sums = vec![(0.0f32, 0.0f32); welds.len()];
    let mut reads = vec![Vec::new(); welds.len()];
    for _ in 0..60 {
        step(app, 1);
        for (i, w) in welds.iter().enumerate() {
            let (f, t, _) = load(app, *w);
            sums[i].0 += f / 60.0;
            sums[i].1 += t / 60.0;
            reads[i].push((f, t));
        }
    }
    sums.iter()
        .zip(&reads)
        .map(|((f, t), r)| {
            let off = r
                .iter()
                .map(|(rf, rt)| ((rf - f).abs() / f.max(1e-9)).max(if *t > 1e-5 { (rt - t).abs() / t } else { 0.0 }))
                .fold(0.0, f32::max);
            (*f, *t, off)
        })
        .collect()
}

/// A loaded cart parked on a floor, its welds' limits a tenth over the load each carries at
/// rest (force; torque too where it is more than a fifth of the force times the mast's half
/// width), and a plain cart parked 0.6 m to its right (out of the way of a cart rolling left);
/// a kind saved of the loaded cart.
struct Loaded {
    e: Engine,
    chassis: Entity,
    bodies: Vec<Entity>,
    welds: Vec<Entity>,
    /// The plain cart's chassis.
    neighbour: Entity,
    /// The kind saved of the loaded cart.
    kind: String,
    /// The world with both parked.
    image: Vec<u8>,
    heard: Heard,
}

fn loaded(rig: Rig, pkgs: &std::path::Path) -> Loaded {
    let mut e = engine_over(rig, &[pkgs]);
    let app = &mut e.app;
    floor(app, -3.0, 3.0, 0.0);
    let heard = ear(app);
    let (chassis, bodies, welds) = loaded_cart(app, 0.0, 1);
    let (neighbour, ..) = cart(app, [0.6, WHEEL_Y], 1);
    let rest = settle_loads(app, &bodies, &welds);
    eprintln!("{rig:?} loads at rest (N, N·m, off): {rest:?}");
    for (w, (f, t, _)) in welds.iter().zip(&rest) {
        let mut s = json!({"break_force": 1.1 * f});
        if *t > 0.2 * f * 0.0055 {
            s["break_torque"] = json!(1.1 * t);
        }
        call(app, "joint.set", json!({"joint": w, "stress": s}));
    }
    step(app, 6);
    let kind = format!("loaded_{}", if rig == Rig::Workshop { "w" } else { "d" });
    call(app, "machine.save", json!({"entity": chassis, "name": kind, "package": "rptest"}));
    let image = app.snapshot().unwrap();
    Loaded { e, chassis, bodies, welds, neighbour, kind, image, heard }
}

/// An operation on the loaded cart: (app, its chassis, the neighbour's chassis, the kind).
type Op = fn(&mut App, Entity, Entity, &str) -> Value;

/// Each case from the parked (or rolling: every body going 5 cm/s left along the floor, away
/// from its neighbour, the wheels turning with it) loaded cart: the operation, then 600 ticks.
/// What broke, what overlaps.
fn run_cases(rig: Rig, pkgs: &std::path::Path, cases: &[(&str, bool, Op)]) -> Vec<String> {
    let Loaded { mut e, chassis, bodies, welds, neighbour, kind, image, heard } = loaded(rig, pkgs);
    let app = &mut e.app;
    let mut wrong = Vec::new();
    for (what, rolling, op) in cases {
        app.restore(&image).unwrap();
        heard.borrow_mut().clear();
        if *rolling {
            for b in &bodies {
                let wheel = app.world.get::<Part>(*b).is_some_and(|p| p.kind == "wheel");
                call(app, "physics.set_velocity", json!({"entity": b, "linvel": [-0.05, 0.0], "angvel": if wheel { 2.5 } else { 0.0 }}));
            }
            step(app, 5);
        }
        let t0 = app.world.tick;
        let r = op(app, chassis, neighbour, &kind);
        let ov = call(app, "physics.overlaps", json!({}));
        if ov["count"] != 0 {
            wrong.push(format!("{rig:?}, {what}: overlaps right after it: {ov}"));
        }
        step(app, 1);
        let fasteners: Vec<Entity> = app.world.store::<gravivarg::build::Fastener>().iter().map(|(e, _)| e).collect();
        let stressed = fasteners.iter().filter(|f| stress_of(app, **f).is_some()).count();
        step(app, 599);
        let broke = heard.borrow().len();
        let gone = fasteners.iter().filter(|f| !alive(app, **f)).count();
        let peak = welds
            .iter()
            .filter_map(|w| stress_of(app, *w).map(|s| s.peak.force / s.break_force.unwrap_or(f32::MAX)))
            .fold(0.0f32, f32::max);
        eprintln!(
            "{rig:?}, {what}: {stressed} stressed fasteners, {broke} joint_broke, {gone} fasteners gone, the original's peak force {peak:.3} of its limit; answer keys {:?}",
            r.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>())
        );
        if broke > 0 || gone > 0 {
            let first: Vec<(u64, Value)> = heard
                .borrow()
                .iter()
                .step_by(2)
                .take(4)
                .map(|(t, _, d)| (*t - t0, json!({"joint": d["joint"], "why": d["why"], "force": d["force"], "torque": d["torque"]})))
                .collect();
            wrong.push(format!(
                "{rig:?}, {what}: {broke} joint_broke signals, {gone} of {} fasteners gone in 600 ticks (the original's welds: {}); the first breaks (ticks after it, what): {first:?}",
                fasteners.len(),
                if welds.iter().all(|w| alive(app, *w)) { "all held" } else { "some broke" }
            ));
        }
    }
    wrong
}

/// With welds whose limits are a tenth over the load they carry at rest, nothing breaks by
/// itself in 600 ticks after the whole machine is moved or shifted, parked or rolling, or the
/// cart beside it is deleted, with the workshop's settings and with the defaults; and nothing
/// is left inside anything.
#[test]
fn loaded_welds_hold_when_the_machine_is_moved_shifted_or_its_neighbour_deleted() {
    let pkgs = tmp("machine_play_loads_a");
    package(&pkgs, "rptest", &[]);
    let cases: Vec<(&str, bool, Op)> = vec![
        ("nothing (parked)", false, |_, _, _, _| Value::Null),
        ("machine.move along the floor", false, |app, c, _, _| call(app, "machine.move", json!({"entity": c, "by": [-0.15, 0.0]}))),
        ("machine.shift 2 layers", false, |app, c, _, _| call(app, "machine.shift", json!({"entity": c, "delta": 2}))),
        ("machine.delete of the cart beside it", false, |app, _, n, _| call(app, "machine.delete", json!({"entity": n}))),
        ("machine.copy of the cart beside it", false, |app, _, n, _| call(app, "machine.copy", json!({"entity": n, "by": [0.3, 0.0]}))),
        ("nothing (rolling)", true, |_, _, _, _| Value::Null),
        ("machine.move while rolling", true, |app, c, _, _| call(app, "machine.move", json!({"entity": c, "by": [-0.05, 0.0]}))),
        ("machine.shift while rolling", true, |app, c, _, _| call(app, "machine.shift", json!({"entity": c, "delta": 1}))),
    ];
    let mut wrong = Vec::new();
    for rig in RIGS {
        wrong.extend(run_cases(rig, &pkgs, &cases));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A copy of a loaded cart, a copy of that copy, and the kind saved of it spawned, are the
/// cart that stands: their welds (with the original's limits) hold where the original's hold,
/// parked and rolling, with the workshop's settings. With gv's defaults a copy on the floor
/// does not (open issue, the next test says what it does there).
#[test]
fn copies_and_spawned_kinds_of_a_loaded_cart_hold_as_the_original_does() {
    let pkgs = tmp("machine_play_loads_b");
    package(&pkgs, "rptest", &[]);
    let cases: Vec<(&str, bool, Op)> = vec![
        ("machine.copy beside it", false, |app, c, _, _| call(app, "machine.copy", json!({"entity": c, "by": [-0.3, 0.0]}))),
        ("a copy of a copy", false, |app, c, _, _| {
            let r = call(app, "machine.copy", json!({"entity": c, "by": [-0.3, 0.0]}));
            call(app, "machine.copy", json!({"entity": copy_of(&r, c), "by": [-0.3, 0.0]}))
        }),
        ("build.spawn of the saved kind", false, |app, c, _, kind| {
            // Where it fits beside the original, as far into the floor as the original rests
            // (force: true, as a wheel at rest is in the floor by a little).
            let at = pos(app, c);
            call(app, "build.spawn", json!({"kind": kind, "pos": [at[0] - 0.3, at[1]], "layer": 1, "force": true}))
        }),
        // Behind it: it rolls left, away from its copy.
        ("machine.copy while rolling", true, |app, c, _, _| call(app, "machine.copy", json!({"entity": c, "by": [0.3, 0.0]}))),
    ];
    let wrong = run_cases(Rig::Workshop, &pkgs, &cases);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What `welds` (of a [`loaded_cart`]) read over `ticks` ticks: per tick and weld the larger of
/// its force and its torque over their rest load (`rest`, from [`settle_loads`]; the torque
/// where it counts), NaN once the weld is broken.
fn weld_reads(app: &mut App, welds: &[Entity], rest: &[(f32, f32, f32)], ticks: u64) -> Vec<Vec<f32>> {
    let mut out = Vec::new();
    for _ in 0..ticks {
        step(app, 1);
        out.push(
            welds
                .iter()
                .zip(rest)
                .map(|(w, (f0, t0, _))| {
                    if !alive(app, *w) {
                        return f32::NAN;
                    }
                    let (f, t, _) = load(app, *w);
                    (f / f0).max(if *t0 > 1e-4 { t / t0 } else { 0.0 })
                })
                .collect(),
        );
    }
    out
}

/// With gv's defaults (one solver step of four iterations, g = 9.81) a copy of the loaded cart
/// beside it on the floor breaks welds in its first ticks that the settled original does not
/// (stage 5's review): a copy carries the components (poses to 1e-8 m, the joints and their
/// limits, the joints' preload), and the solver's state is no component: rapier's contacts
/// start cold and settle the cart again, and in this rig the welds read more than a tenth over
/// their rest load while they do. Asserted is what a copy is here: **the original's physics
/// world rebuilt from its components** (the state a copy starts in) reads what the copy reads
/// and breaks the same welds, so the copy is exact and the solver's warm state is what is
/// missing. Open issue: a gv_physics primitive that carries the contacts' warm-start impulses
/// into a copy. With the workshop's settings (eight substeps) nothing breaks (the test above),
/// nor does the hung cart's copy in either rig (the next test): it was 8 breaks before the
/// copy's entities were made in the original's order.
#[test]
fn with_the_defaults_a_copy_on_the_floor_starts_as_its_original_rebuilt_from_its_components() {
    let mut e = engine(Rig::Defaults);
    let app = &mut e.app;
    floor(app, -3.0, 3.0, 0.0);
    let heard = ear(app);
    let (chassis, bodies, welds) = loaded_cart(app, 0.0, 1);
    let rest = settle_loads(app, &bodies, &welds);
    for (w, (f, t, _)) in welds.iter().zip(&rest) {
        let mut s = json!({"break_force": 1.1 * f});
        if *t > 0.2 * f * 0.0055 {
            s["break_torque"] = json!(1.1 * t);
        }
        call(app, "joint.set", json!({"joint": w, "stress": s}));
    }
    step(app, 6);
    heard.borrow_mut().clear();
    let image = app.snapshot().unwrap();
    let broken = |heard: &Heard| -> Vec<Value> {
        let mut v: Vec<Value> = heard.borrow().iter().map(|(_, _, d)| d["joint"].clone()).collect();
        v.dedup();
        v
    };
    // The original alone holds.
    step(app, 600);
    assert!(heard.borrow().is_empty(), "the settled original alone breaks nothing: {:?}", broken(&heard));
    // Its copy beside it.
    app.restore(&image).unwrap();
    heard.borrow_mut().clear();
    let r = call(app, "machine.copy", json!({"entity": chassis, "by": [-0.3, 0.0]}));
    let copies: Vec<Entity> = welds.iter().map(|w| copy_of(&r, *w)).collect();
    let copy_reads = weld_reads(app, &copies, &rest, 600);
    let copy_broke: Vec<usize> = copies.iter().enumerate().filter(|(_, c)| !alive(app, **c)).map(|(i, _)| i).collect();
    assert!(welds.iter().all(|w| alive(app, *w)), "the original's welds hold beside the copy: {:?}", broken(&heard));
    // The original with its physics world rebuilt from its components (the rig's settings are
    // rapier's defaults: only the gravity is set).
    app.restore(&image).unwrap();
    heard.borrow_mut().clear();
    let g = app.world.resource::<gv_physics::PhysicsState>().world.gravity;
    *app.world.resource_mut::<gv_physics::PhysicsState>() = gv_physics::PhysicsState::default();
    app.world.resource_mut::<gv_physics::PhysicsState>().world.gravity = g;
    let rebuilt_reads = weld_reads(app, &welds, &rest, 600);
    let rebuilt_broke: Vec<usize> = welds.iter().enumerate().filter(|(_, w)| !alive(app, **w)).map(|(i, _)| i).collect();
    eprintln!(
        "defaults, the loaded cart on the floor: the copy breaks welds {copy_broke:?}, the original rebuilt from its components {rebuilt_broke:?}; first tick over the rest load: copy {:?}, rebuilt {:?}",
        copy_reads[0], rebuilt_reads[0]
    );
    assert_eq!(copy_broke, rebuilt_broke, "the copy breaks what the original rebuilt from its components breaks");
    for (k, (c, o)) in copy_reads.iter().zip(&rebuilt_reads).take(3).enumerate() {
        for (i, (x, y)) in c.iter().zip(o).enumerate() {
            assert!(
                (x.is_nan() && y.is_nan()) || (x - y).abs() <= 0.02 * y.abs().max(1.0),
                "tick {k}, weld {i}: the copy reads {x:.4} of its rest load, the original rebuilt {y:.4}"
            );
        }
    }
}

// ------------------------------------------------------------------------------------ turned while it runs

/// A cart rolling in space turned a quarter about its pivot goes on the way it went, turned:
/// every body's velocity turns with it, its wheels keep their spin, and nothing flies apart.
#[test]
fn a_rolling_cart_turned_goes_on_turned_and_holds_together() {
    let mut e = space_over(&[]);
    let app = &mut e.app;
    let (chassis, wheels, mast, _) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let bodies = [chassis, wheels[0], wheels[1], mast];
    for b in bodies {
        let spin = if wheels.contains(&b) { 3.0 } else { 0.0 };
        call(app, "physics.set_velocity", json!({"entity": b, "linvel": [0.1, 0.0], "angvel": spin}));
    }
    step(app, 3);
    let r = call(app, "machine.move", json!({"entity": mast, "turn": FRAC_PI_2}));
    assert_eq!(r["turned"], 4, "{r}");
    for b in bodies {
        let v = call(app, "physics.body", json!({"entity": b}));
        let lv = [f(&v["linvel"][0]), f(&v["linvel"][1])];
        assert!(dist(lv, [0.0, 0.1]) < 2e-3, "{b}: {v}");
        if wheels.contains(&b) {
            assert!((f(&v["angvel"]) - 3.0).abs() < 0.05, "a wheel keeps its spin: {v}");
        }
    }
    let rel0: Vec<[f32; 2]> =
        bodies.iter().map(|b| pos(app, *b)).map(|p| [p[0] - pos(app, chassis)[0], p[1] - pos(app, chassis)[1]]).collect();
    step(app, 60);
    let c = pos(app, chassis);
    for (b, r0) in bodies.iter().zip(&rel0) {
        let p = pos(app, *b);
        assert!(dist([p[0] - c[0], p[1] - c[1]], *r0) < 1e-3, "{b} stays where it is on the cart");
    }
    let _: Transform2D = tf(app, chassis);
}

// ------------------------------------------------------------------------------------ the edge

/// A machine dragged toward the edge of the workshop (`machine.move` with `slide`, as the
/// editor's drag of a machine moves it, and `editor.move` of a selected machine with `slide`)
/// keeps every part: the pivot inside, a wheel past |x| = 10 m is not put there to be removed by
/// the next tick. (Without `slide`, `machine.move` refuses it, naming the wheel in
/// `data.outside`.)
#[test]
fn a_machine_dragged_to_the_edge_of_the_workshop_keeps_every_part() {
    let mut e = space_over(&[]);
    let app = &mut e.app;
    let (chassis, wheels, mast, _) = cart(app, [9.85, 0.1], 1);
    step(app, 1);
    let bodies = [chassis, wheels[0], wheels[1], mast];
    let image = app.snapshot().unwrap();
    let err = app.call("machine.move", json!({"entity": chassis, "by": [0.13, 0.0]})).unwrap_err();
    assert!(ents(&err.data["outside"]).contains(&wheels[1]), "without slide it is refused: {err}");
    let mut wrong = Vec::new();
    for (what, how) in [
        ("machine.move {slide: true}", json!({"method": "machine.move", "p": {"entity": chassis, "by": [0.13, 0.0], "slide": true}})),
        ("editor.move {slide: true} of the selected machine", json!({"method": "editor.move", "p": {"by": [0.13, 0.0], "slide": true}})),
    ] {
        app.restore(&image).unwrap();
        call(app, "editor.select", json!({"entity": chassis, "machine": true}));
        let r = app.call(how["method"].as_str().unwrap(), how["p"].clone());
        let at: Vec<[f32; 2]> = bodies.iter().map(|b| pos(app, *b)).collect();
        eprintln!("{what}: {:?}; bodies at {at:?}", r.as_ref().map(|r| (r["fraction"].clone(), r["pos"].clone())));
        step(app, 1);
        let gone: Vec<(Entity, [f32; 2])> = bodies.iter().zip(&at).filter(|(b, _)| !alive(app, **b)).map(|(b, p)| (*b, *p)).collect();
        if !gone.is_empty() {
            wrong.push(format!("{what} answered {r:?}; the next tick removed {gone:?} (outside |x| <= 10 m)"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ------------------------------------------------------------------------------------ the editor

/// Every edit of a selected machine in the editor (move, turn, layer, duplicate, delete) is
/// undone by `editor.undo`: the world is as it was. Frames run between the edits, as they do
/// between a player's clicks (the editor remembers the world every few frames in stasis).
#[test]
fn every_edit_of_a_selected_machine_is_undone() {
    let mut e = space_over(&[]);
    let (chassis, ..) = cart(&mut e.app, [0.0, 0.1], 1);
    step(&mut e.app, 1);
    let frames = |e: &mut Engine| {
        for _ in 0..=gravivarg::editor::HISTORY_EVERY + 1 {
            e.frame(DT);
        }
    };
    frames(&mut e);
    let edits: Vec<(&str, &str, Value)> = vec![
        ("drag", "editor.move", json!({"by": [0.05, 0.02], "slide": true})),
        ("turn", "editor.move", json!({"turn": 0.26})),
        ("layer", "editor.layer", json!({"delta": 1})),
        ("duplicate", "editor.duplicate", json!({})),
        ("delete", "editor.delete", json!({})),
    ];
    let mut wrong = Vec::new();
    for (what, m, p) in edits {
        if let Err(err) = e.app.call("editor.select", json!({"entity": chassis, "machine": true})) {
            wrong.push(format!("{what}: the cart's chassis cannot be selected after the edits before were undone: {err}"));
            break;
        }
        frames(&mut e);
        let (n, before) = (e.app.world.entity_count(), e.app.state_hash_hex());
        let r = e.app.call(m, p.clone());
        if let Err(err) = &r {
            wrong.push(format!("{what}: {m} {p} refused: {err}"));
            continue;
        }
        let mid = (e.app.world.entity_count(), e.app.state_hash_hex());
        frames(&mut e);
        let u = e.app.call("editor.undo", json!({}));
        let (n2, after) = (e.app.world.entity_count(), e.app.state_hash_hex());
        eprintln!("undo {what}: {n} -> {} -> {n2} entities; {u:?}", mid.0);
        if mid.1 == before {
            wrong.push(format!("{what}: {m} {p} changed nothing"));
        }
        if (n2, &after) != (n, &before) {
            wrong.push(format!("{what}: after {m} and editor.undo ({u:?}) {n2} entities and hash {after}, before {n} and {before}"));
        }
        frames(&mut e);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ------------------------------------------------------------------------------------ ropes aboard

/// A crane shifted a layer, or hopped by its pivot, still holds its boom up with its stay.
#[test]
fn a_crane_shifted_or_moved_keeps_its_boom_up() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let c = crane(app, 0.0, 1);
    step(app, 120);
    let image = app.snapshot().unwrap();
    let mut wrong = Vec::new();
    for (what, m, p) in [
        ("machine.shift +2", "machine.shift", json!({"entity": c.chassis, "delta": 2})),
        ("machine.move by 0.2", "machine.move", json!({"entity": c.chassis, "by": [0.2, 0.0]})),
        ("machine.move turn 0.2", "machine.move", json!({"entity": c.chassis, "by": [0.0, 0.03], "turn": 0.2})),
    ] {
        app.restore(&image).unwrap();
        let rope0 = call(app, "build.cable", json!({"cable": c.stay}));
        let r = call(app, m, p);
        let rope1 = call(app, "build.cable", json!({"cable": c.stay}));
        let rel0 = tf(app, c.boom).rot - tf(app, c.mast).rot;
        step(app, 120);
        let rel = tf(app, c.boom).rot - tf(app, c.mast).rot;
        eprintln!(
            "crane {what}: boom to mast {rel0:.3} -> {rel:.3}; rope {} {} -> {} {}; {}",
            rope0["layer"], rope0["length"], rope1["layer"], rope1["length"], r["moved"]
        );
        if (rel - rel0).abs() > 0.03 || !alive(app, c.stay) {
            wrong.push(format!(
                "{what}: the boom turned {:.3} rad against the mast in 120 ticks (stay alive {})",
                rel - rel0,
                alive(app, c.stay)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ------------------------------------------------------------------------------------ the ground

/// A sign welded to a post (the ground) copied: the copy hangs where it was put, held by a new
/// point of the board, and the post is not copied. Saved, it is refused (a kind holds to nothing).
#[test]
fn a_copy_of_a_sign_welded_to_a_post_hangs_from_the_board() {
    let root = tmp("machine_play_sign");
    package(&root, "rptest", &[]);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let app = &mut e.app;
    let post = post_at(app, [0.0, 0.2]);
    let sign = spawn(app, "rod_11", [0.0105 + 0.0005 + 0.0555, 0.2], 1);
    make(app, json!({"kind": "weld", "a": post, "b": sign, "at": [0.0105 + 0.00025, 0.2]}));
    step(app, 30);
    let posts = app.world.find_by_name("post").len();
    let r = call(app, "machine.copy", json!({"entity": sign, "by": [0.0, -0.1]}));
    let copy = copy_of(&r, sign);
    let at = pos(app, copy);
    step(app, 120);
    eprintln!(
        "copy of a sign on a post: board {}, posts {} -> {}, copy at {:?} -> {:?}",
        r["board"],
        posts,
        app.world.find_by_name("post").len(),
        at,
        pos(app, copy)
    );
    assert_eq!(app.world.find_by_name("post").len(), posts, "the post is not copied");
    assert_eq!(r["board"].as_array().map(|b| b.len()), Some(1), "{r}");
    assert!(dist(pos(app, copy), at) < 0.002, "the copy hangs where it was put");
    let err = app.call("machine.save", json!({"entity": sign, "name": "sign", "package": "rptest", "dry_run": true})).unwrap_err();
    assert!(err.data["held_by"].is_array(), "{err}");
}

// ------------------------------------------------------------------------------------ the copy's first tick

/// The loaded cart of `loaded_cart` hung by its mast's top from a post (the wheels in the air
/// on their axles, nothing touching the ground), settled, its welds' limits a tenth over their
/// load at rest, copied beside itself: the copy holds as the original does, in both rigs. With
/// the defaults it broke 8 welds while the copy's entities were made bodies first, then
/// fasteners, then pins: the solver solves joints in the order they were made, and a copy made
/// in the original's order (its ids') is solved as the original is.
#[test]
fn a_copy_of_a_loaded_cart_hung_from_a_post_holds_in_both_rigs() {
    let mut wrong = Vec::new();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let (chassis, bodies, mut welds) = loaded_cart(app, 0.0, 1);
        let top = MAST_Y + 0.0355;
        let p = post_at(app, [0.0, top + 0.0005 + 0.01]);
        welds.push(make(app, json!({"kind": "weld", "a": p, "b": bodies[3], "at": [0.0, top + 0.00025]})));
        let rest = settle_loads(app, &bodies, &welds);
        for (w, (f, t, _)) in welds.iter().zip(&rest) {
            let mut s = json!({"break_force": 1.1 * f});
            if *t > 0.2 * f * 0.0055 {
                s["break_torque"] = json!(1.1 * t);
            }
            call(app, "joint.set", json!({"joint": w, "stress": s}));
        }
        step(app, 6);
        heard.borrow_mut().clear();
        let image = app.snapshot().unwrap();
        step(app, 300);
        let alone = heard.borrow().len();
        app.restore(&image).unwrap();
        heard.borrow_mut().clear();
        let t0 = app.world.tick;
        call(app, "machine.copy", json!({"entity": chassis, "by": [-0.3, 0.0]}));
        step(app, 300);
        let first: Vec<(u64, Value, Value)> =
            heard.borrow().iter().step_by(2).take(3).map(|(t, _, d)| (*t - t0, d["joint"].clone(), d["why"].clone())).collect();
        eprintln!("{rig:?} hung cart: original alone {alone} joint_broke; with its copy {} ({first:?})", heard.borrow().len());
        if alone == 0 && !heard.borrow().is_empty() {
            wrong.push(format!(
                "{rig:?}: the hung cart alone breaks nothing in 300 ticks; copied, {} joint_broke signals, the first (ticks after the copy, joint, why) {first:?}",
                heard.borrow().len()
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A sled (the loaded cart without its wheels) resting on the floor is copied beside itself at
/// the height it rests at, in both rigs: the floor it rests on does not count as "in the way" of
/// a copy that rests on it as the original does.
#[test]
fn a_sled_resting_on_the_floor_is_copied_beside_itself() {
    let mut wrong = Vec::new();
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        floor(app, -3.0, 3.0, 0.0);
        let (chassis, bodies, welds) = loaded_cart(app, 0.0, 1);
        for w in &bodies[1..3] {
            call(app, "build.delete", json!({"entity": w}));
        }
        step(app, 1);
        let bodies: Vec<Entity> = bodies.into_iter().filter(|b| alive(app, *b)).collect();
        settle_loads(app, &bodies, &welds);
        let ov = call(app, "physics.overlaps", json!({}));
        let y = pos(app, chassis)[1];
        match app.call("machine.copy", json!({"entity": chassis, "by": [-0.3, 0.0]})) {
            Ok(_) => eprintln!("{rig:?} sled at y {y:.5} copied beside itself"),
            Err(err) => wrong.push(format!(
                "{rig:?}: the sled rests on the floor (its chassis at y {y:.5}; physics.overlaps: {} overlaps over {} m) and a copy beside it at the same height is refused: {err}",
                ov["count"], ov["tolerance"]
            )),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
