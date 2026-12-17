//! `power.wire` with what the game ships (docs/systems/power.md, API): the core package's `wire`
//! is a whole wire (two plugs and a cable), and `power.wire` takes it as a `kind` (one spawned,
//! its plugs put at the seats) and its two plugs as `plugs` (its own cable kept); what cannot
//! work is refused with the way that does, before anything changes. Natively and as wasm under
//! node (`cargo wtest -p gravivarg --test power_wire`).
use gv_core::{App, Entity, Value, json};

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

fn named(app: &App, list: &[Entity], name: &str) -> Entity {
    *list
        .iter()
        .find(|e| app.world.get::<gv_core::Name>(**e).is_some_and(|n| n.0 == name))
        .unwrap_or_else(|| panic!("no entity named {name} among {list:?}"))
}

/// `power.wire`'s schema and its refusal's hint promise a way with the content the game ships:
/// an agent that tries every kind of the catalog (and then the plugs of the shipped `wire`) must
/// find one that works, every refusal on the way changing nothing, and the wire made joins the
/// battery and the lamp. (Stage 6 review: `kind` took a plug kind of one body only, and `plugs`
/// refused a wire's ends; the core package has neither, so nothing worked.)
#[test]
fn power_wire_works_with_the_shipped_content() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let r = call(app, "build.spawn", json!({"kind": "battery", "pos": [0.04, 0.0161], "layer": 2}));
    let (battery, bat) = (ent(&r["entity"]), ents(&r["entities"]));
    let r = call(app, "build.spawn", json!({"kind": "lamp", "pos": [0.12, 0.0161], "layer": 2}));
    let (bulb, lamp) = (ent(&r["entity"]), ents(&r["entities"]));
    let (a, b) = (named(app, &bat, "terminal"), named(app, &lamp, "base"));

    let mut tried: Vec<String> = Vec::new();
    let mut made = false;
    let catalog = call(app, "build.catalog", json!({}));
    for k in catalog["kinds"].as_array().unwrap() {
        if k["item"] == json!(true) {
            continue;
        }
        let kind = k["kind"].as_str().unwrap().to_string();
        let before = app.state_hash_hex();
        match app.call("power.wire", json!({"a": a, "b": b, "kind": kind})) {
            Ok(_) => {
                made = true;
                break;
            }
            Err(err) => {
                assert_eq!(app.state_hash_hex(), before, "a refused power.wire changed the world");
                tried.push(format!("kind {kind}: {}", err.message));
            }
        }
    }
    if !made {
        // The hint's other way: two free plug bodies, the shipped wire's.
        let wire = ents(&call(app, "build.spawn", json!({"kind": "wire", "pos": [0.08, 0.08], "layer": 2}))["entities"]);
        let plugs = [named(app, &wire, "plug_a"), named(app, &wire, "plug_b")];
        match app.call("power.wire", json!({"a": a, "b": b, "plugs": plugs})) {
            Ok(_) => made = true,
            Err(err) => tried.push(format!("plugs of the shipped wire: {}", err.message)),
        }
    }
    assert!(made, "power.wire takes nothing the game ships (only the tests' own `plug` kind):\n{}", tried.join("\n"));

    step(app, 3);
    let net = |app: &mut App, x: Entity| call(app, "power.info", json!({"entity": x}))["net"]["net"].clone();
    assert_eq!(net(app, battery), net(app, bulb), "the wire power.wire made joins the battery and the lamp");
}

/// A battery and a lamp of the core package 100 mm apart on layer 2 of the workshop:
/// (battery body, lamp body, terminal, base).
fn battery_and_lamp(app: &mut App, gap: f32) -> (Entity, Entity, Entity, Entity) {
    let r = call(app, "build.spawn", json!({"kind": "battery", "pos": [0.0, 0.0161], "layer": 2}));
    let (battery, bat) = (ent(&r["entity"]), ents(&r["entities"]));
    let r = call(app, "build.spawn", json!({"kind": "lamp", "pos": [gap, 0.0151], "layer": 2}));
    let (bulb, lamp) = (ent(&r["entity"]), ents(&r["entities"]));
    step(app, 10);
    (battery, bulb, named(app, &bat, "terminal"), named(app, &lamp, "base"))
}

/// `kind: "wire"` (a whole wire): one wire is spawned, its two plugs put at the seats, its
/// 150 mm cable kept (no rope made: three connectors, the cable and two docks, and two parts);
/// in the next tick both plugs dock and the lamp lights. The two plugs of a wire lying free
/// (`plugs`) wire two other sockets the same way, with no new cable.
#[test]
fn a_whole_wire_kind_and_the_plugs_of_a_free_wire_wire_two_sockets_with_their_own_cable() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (_, bulb, t, base) = battery_and_lamp(app, 0.1);
    let ropes = |app: &App| app.world.store::<gravivarg::power::Wire>().len();
    let r = call(app, "power.wire", json!({"a": t, "b": base, "kind": "wire"}));
    assert_eq!((r["spawned"].clone(), f(&r["length"])), (json!(true), 0.15), "{r}");
    let w = ent(&r["wire"]);
    assert_eq!(component(app, w, "build.Cable")["length"].as_f64().map(|l| l as f32), Some(0.15), "its own cable");
    assert_eq!(ropes(app), 1, "one wire: the kind's");
    let plugs = [ent(&r["plugs"][0]), ent(&r["plugs"][1])];
    step(app, 4);
    assert_eq!((pair(app, t).0, pair(app, base).0), (Some(plugs[0]), Some(plugs[1])), "both plugs docked");
    let l = load_of(app, bulb);
    assert!(l.on && l.volts > 8.8, "the lamp is lit: {l:?}");

    // The plugs of a wire lying free, on another battery and lamp.
    let r = call(app, "build.spawn", json!({"kind": "battery", "pos": [-0.2, 0.0161], "layer": 3}));
    let t2 = named(app, &ents(&r["entities"]), "terminal");
    let r = call(app, "build.spawn", json!({"kind": "lamp", "pos": [-0.12, 0.0151], "layer": 3}));
    let (bulb2, base2) = (ent(&r["entity"]), named(app, &ents(&r["entities"]), "base"));
    let free = ents(&call(app, "build.spawn", json!({"kind": "wire", "pos": [-0.16, 0.1], "layer": 1}))["entities"]);
    let (pa, pb) = (named(app, &free, "plug_a"), named(app, &free, "plug_b"));
    step(app, 10);
    let before = ropes(app);
    let r = call(app, "power.wire", json!({"a": t2, "b": base2, "plugs": [pb, pa]}));
    assert_eq!((r["spawned"].clone(), r["plugs"].clone(), f(&r["length"])), (json!(false), json!([pb, pa]), 0.15), "{r}");
    assert_eq!(ropes(app), before, "no new cable");
    step(app, 4);
    assert_eq!((pair(app, t2).0, pair(app, base2).0), (Some(pb), Some(pa)), "docked, on the sockets' layer");
    assert_eq!(app.world.get::<gv_physics::DepthLayer>(pa).map(|d| d.index), Some(3));
    assert!(load_of(app, bulb2).on, "{:?}", load_of(app, bulb2));
}

/// What cannot work is refused before anything changes, with the way that does: `slack` for a
/// wire that has its cable (it keeps its length); sockets farther apart than a whole wire's
/// cable; one plug of a wire with a plug that is not its other; a kind that makes no plug of
/// the sockets' tag, whose hint lists the kinds of the catalog that do (`wire` among them).
#[test]
fn power_wire_refuses_a_cable_it_cannot_use_and_names_the_kinds_that_work() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (_, _, t, base) = battery_and_lamp(app, 0.3);
    let free = ents(&call(app, "build.spawn", json!({"kind": "wire", "pos": [0.15, 0.1], "layer": 1}))["entities"]);
    let (pa, pb) = (named(app, &free, "plug_a"), named(app, &free, "plug_b"));
    let other = ents(&call(app, "build.spawn", json!({"kind": "wire", "pos": [0.15, 0.2], "layer": 1}))["entities"]);
    let pc = named(app, &other, "plug_a");
    step(app, 10);
    let before = app.state_hash_hex();
    let cases = [
        ("slack with a whole wire", json!({"a": t, "b": base, "kind": "wire", "slack": 0.05}), -32602, "slack"),
        ("a cable too short", json!({"a": t, "b": base, "kind": "wire"}), 1002, "cable is 0.150 m"),
        ("a free wire's cable too short", json!({"a": t, "b": base, "plugs": [pa, pb]}), 1002, "cable is 0.150 m"),
        ("one plug of a wire and another's", json!({"a": t, "b": base, "plugs": [pa, pc]}), 1002, "the other plug given is not"),
        ("a kind that makes no plug", json!({"a": t, "b": base, "kind": "block"}), 1002, "makes no plug"),
    ];
    for (what, p, code, says) in cases {
        let err = app.call("power.wire", p.clone()).expect_err(what);
        let hint = err.data.get("hint").and_then(Value::as_str).unwrap_or("").to_string();
        eprintln!("REFUSED {what}: {} ({hint})", err.message);
        assert_eq!(err.code, code, "{what}: {}", err.message);
        assert!(err.message.contains(says), "{what}: {}", err.message);
        assert!(!hint.is_empty(), "{what}: no hint");
        if what == "a kind that makes no plug" {
            assert!(hint.contains("wire (a whole wire, 150 mm)"), "{what}: the hint names the shipped wire: {hint}");
        }
        assert_eq!(app.state_hash_hex(), before, "{what}: refused, nothing changed");
    }
}

/// Two sockets farther apart than the shipped wire's 150 mm cable: the refusal says how far
/// (`data.length`, `data.apart`) and its hint names a way the shipped content has (the core
/// package has no plug kind): `build.delete` a wire's rope, then `power.wire {plugs}` with its
/// two plugs makes a rope up to 1 m between them. Followed as written, it wires the lamp, which
/// lights. Stage 8's review: the hint said "a plug kind or two loose plugs", the core package has
/// no plug kind, and nothing said how to get loose plugs.
#[test]
fn a_wire_too_short_hints_a_way_the_shipped_content_has() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (_, bulb, t, base) = battery_and_lamp(app, 0.3);
    let err = app.call("power.wire", json!({"a": t, "b": base, "kind": "wire"})).expect_err("the wire is too short");
    let hint = err.data["hint"].as_str().unwrap_or("").to_string();
    assert!((f(&err.data["length"]) - 0.15).abs() < 1e-4 && f(&err.data["apart"]) > 0.25, "{err:?}");
    // No kind of the catalog but `wire` wires these sockets (each tried and taken back).
    call(app, "snapshot.save", json!({"slot": "before"}));
    let catalog = call(app, "build.catalog", json!({}));
    let mut wiring = Vec::new();
    for k in catalog["kinds"].as_array().unwrap() {
        let kind = k["kind"].as_str().unwrap();
        if app.call("power.wire", json!({"a": t, "b": base, "kind": kind})).is_ok() {
            wiring.push(kind.to_string());
            call(app, "snapshot.load", json!({"slot": "before"}));
        }
    }
    assert!(wiring.is_empty(), "a kind wires them after all: {wiring:?}");
    for says in ["build.delete", "names.cable", "plugs: [names.plug_a, names.plug_b]"] {
        assert!(hint.contains(says), "the hint does not say `{says}`: {hint}");
    }
    // Followed as written.
    let w = call(app, "build.spawn", json!({"kind": "wire", "pos": [0.15, 0.1], "layer": 2}));
    call(app, "build.delete", json!({"entity": w["names"]["cable"]}));
    call(app, "power.wire", json!({"a": t, "b": base, "plugs": [w["names"]["plug_a"], w["names"]["plug_b"]]}));
    step(app, 5);
    let l = load_of(app, bulb);
    assert!(l.on && l.volts > 8.8, "the lamp is lit: {l:?}");
}

/// Principle 5 for the two new ways: `power.wire` of a whole-wire kind and of a free wire's two
/// plugs, called between ticks; a snapshot; 30 ticks and a hash; restored, the same 30 ticks
/// give the same hash; called again from the snapshot before the call, the same hash again.
#[test]
fn power_wire_of_a_whole_wire_between_ticks_restores_to_the_same_hashes() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (_, _, t, base) = battery_and_lamp(app, 0.1);
    let free = ents(&call(app, "build.spawn", json!({"kind": "wire", "pos": [0.05, 0.1], "layer": 1}))["entities"]);
    let plugs = [named(app, &free, "plug_a"), named(app, &free, "plug_b")];
    step(app, 10);
    let base_image = app.snapshot().unwrap();
    for p in [json!({"a": t, "b": base, "kind": "wire"}), json!({"a": t, "b": base, "plugs": plugs})] {
        app.restore(&base_image).unwrap();
        call(app, "power.wire", p.clone());
        let image = app.snapshot().unwrap();
        step(app, 30);
        let h1 = app.state_hash_hex();
        app.restore(&image).unwrap();
        step(app, 30);
        assert_eq!(app.state_hash_hex(), h1, "{p}: restored");
        app.restore(&base_image).unwrap();
        call(app, "power.wire", p.clone());
        step(app, 30);
        assert_eq!(app.state_hash_hex(), h1, "{p}: called again from the snapshot before");
    }
}

/// A seat that another body covers is refused, naming that body, before anything changes:
/// the plug put there would be pushed out of the socket in the first tick and never dock.
/// (Stage 8, the agent session over the use cases: a battery's terminal under the motor it
/// was to drive; the wire was made, its plug was knocked out at once, and `dock.info` said only
/// that it "came out".) With the body taken away the same call wires, and both plugs dock.
#[test]
fn power_wire_refuses_a_seat_another_body_covers_and_says_which() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.0, 1.0, 0.0);
    let (_, bulb, t, base) = battery_and_lamp(app, 0.1);
    // A rod lying across the battery's top, over its terminal (the seat is 3 mm above the
    // battery, and the plug 6 mm long, across it).
    let top = 0.0161 + 0.016;
    let rod = spawn(app, "rod_7", [0.0, top + 0.0055 + 0.0004], 2);
    step(app, 10);
    let err = refused(app, "power.wire", json!({"a": t, "b": base, "kind": "wire"}), 1002);
    eprintln!("REFUSED {} ({})", err.message, err.data["hint"]);
    assert!(err.message.contains("inside") && err.message.contains(&rod.to_string()), "{}", err.message);
    assert_eq!(err.data["blocked_by"], json!([rod]), "{err:?}");
    assert_eq!(err.data["socket"], json!(t), "{err:?}");
    // The plugs of a free wire: the same.
    let free = ents(&call(app, "build.spawn", json!({"kind": "wire", "pos": [0.05, 0.1], "layer": 1}))["entities"]);
    let plugs = [named(app, &free, "plug_a"), named(app, &free, "plug_b")];
    step(app, 10);
    let err = refused(app, "power.wire", json!({"a": t, "b": base, "plugs": plugs}), 1002);
    assert_eq!(err.data["blocked_by"], json!([rod]), "{err:?}");

    // The rod taken away, the same call wires.
    call(app, "build.delete", json!({"entity": rod}));
    let r = call(app, "power.wire", json!({"a": t, "b": base, "kind": "wire"}));
    let ps = [ent(&r["plugs"][0]), ent(&r["plugs"][1])];
    step(app, 4);
    assert_eq!((pair(app, t).0, pair(app, base).0), (Some(ps[0]), Some(ps[1])), "both plugs docked");
    let l = load_of(app, bulb);
    assert!(l.on && l.volts > 8.8, "the lamp is lit: {l:?}");
}
