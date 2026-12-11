//! Hostile input to docks, watches and power (docs/systems/power.md, "Hostile input"): counts
//! at their largest, huge numbers written raw, hostile docks, kind files whose sockets point
//! outside them, hostile watches and power references: refused with a hint or repaired, never
//! a panic, every number finite. Natively and as wasm under node (`cargo wtest -p gravivarg
//! --test power_hostile`).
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

fn patch(app: &mut App, e: Entity, c: &str, pointer: &str, v: Value) {
    call(app, "entity.patch", json!({"entity": e, "component": c, "pointer": pointer, "value": v}));
}

// ------------------------------------------------------------------------------------ hostile

/// A load's and a motor's `count` (state, u16, no invariant) written at its largest by
/// `entity.patch`, while what powers them disagrees with `on`: the tick counts one more (the
/// 3-tick hold) and must not panic.
#[test]
fn a_load_or_motor_count_at_its_largest_does_not_panic_the_tick() {
    let mut panics = Vec::new();
    for which in ["power.Load", "power.Motor"] {
        let mut e = power_engine(&format!("ph_count_{}", &which[6..]), false);
        let app = &mut e.app;
        let (_, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
        let (l, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
        wire(app, bs, ls);
        let (housing, hs) = device(app, [0.3, 0.1], 1, None);
        let (_, pin) = motor(app, "drum", [0.3, 0.25], 0, json!({"k": 1.5, "resistance": 66.5, "rated": 9.0}), Some(housing));
        let (_, b2s) = battery(app, [0.45, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
        wire(app, hs, b2s);
        step(app, 10);
        assert!(load_of(app, l).on && motor_of(app, pin).on, "lit and running");
        let target = if which == "power.Load" { l } else { pin };
        // Powered, but `on` false and the count at its largest: the next tick adds one.
        patch(app, target, which, "/on", json!(false));
        patch(app, target, which, "/count", json!(u16::MAX));
        let r = app.call("sim.step", json!({"ticks": 3}));
        eprintln!("COUNT {which}: sim.step {r:?}, last_panic {:?}", app.last_panic);
        assert!(r.is_ok(), "{which}: {r:?}");
        if let Some(p) = &app.last_panic {
            panics.push(format!("{which}.count = {}: {p}", u16::MAX));
        }
    }
    assert!(panics.is_empty(), "{}", panics.join("\n"));
}

/// 1e30 written raw into every state number of the power components (each finite, so the
/// invariants take it), and huge numbers into the watches and sockets: the ticks run without a
/// panic, nothing non-finite is stored, and the state numbers are the solve's again.
#[test]
fn huge_numbers_written_raw_into_power_state_solve_away_without_a_panic() {
    let mut e = power_engine("ph_huge", false);
    let app = &mut e.app;
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let (w, [pa, _]) = wire(app, bs, ls);
    let (housing, hs) = device(app, [0.3, 0.1], 1, None);
    let (_, pin) = motor(app, "drum", [0.3, 0.25], 0, json!({"k": 1.5, "resistance": 66.5, "rated": 9.0}), Some(housing));
    let (_, b2s) = battery(app, [0.45, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    wire(app, hs, b2s);
    let sw = thing(app, "switch", json!({"power.Switch": {"a": b, "b": l, "closed": true}}));
    put(
        app,
        l,
        json!({"sense.Watch": {"source": {"component": "power.Load", "pointer": "/volts"}, "op": ">", "value": 1e30, "hold": 3600, "signal": ["a", "b"]}}),
    );
    step(app, 10);
    for (e_, c, ptrs) in [
        (b, "power.Source", vec!["/volts", "/current"]),
        (l, "power.Load", vec!["/volts", "/current"]),
        (pin, "power.Motor", vec!["/volts", "/current", "/speed"]),
        (w, "power.Wire", vec!["/current"]),
        (sw, "power.Switch", vec!["/current"]),
    ] {
        for p in ptrs {
            patch(app, e_, c, p, json!(1e30));
        }
    }
    patch(app, b, "power.Source", "/capacity", json!(1e9));
    patch(app, b, "power.Source", "/charge", json!(1e9));
    step(app, 1);
    assert_eq!(app.last_panic, None);
    call(app, "dock.unplug", json!({"plug": pa}));
    step(app, 5);
    assert_eq!(app.last_panic, None);
    all_finite(app);
    let s = source(app, b);
    assert!(s.volts.abs() < 1000.0 && s.current.abs() < 1e4 && s.charge <= s.capacity, "{s:?}");
    assert!(motor_of(app, pin).speed.abs() < 200.0, "{:?}", motor_of(app, pin));
}

/// Hostile docks: `dock.plug` of a plug 3 m from its socket, a plug into the socket on itself,
/// a socket whose host is gone: refused with a hint, or repaired by the tick; nothing panics.
#[test]
fn hostile_docks_are_refused_with_a_hint_or_repaired() {
    let mut e = power_engine("ph_hostile_dock", false);
    let app = &mut e.app;
    let (h, s) = host(app, [0.0, 0.1], 1);
    let far = plug_at(app, [3.0, 0.1], 1, 0.0);
    let err = refused(app, "dock.plug", json!({"plug": far, "socket": s}), gv_core::codes::BAD_STATE);
    eprintln!("3 m: {err}");
    // A socket on the plug itself.
    let p = plug_at(app, [0.2, 0.1], 1, 0.0);
    let own = thing(app, "own", json!({"dock.Socket": {"host": p, "local": [0.004, 0.0], "accepts": "power"}}));
    let err = refused(app, "dock.plug", json!({"plug": p, "socket": own}), gv_core::codes::BAD_STATE);
    eprintln!("itself: {err}");
    step(app, 3);
    assert_eq!(app.world.get::<gravivarg::dock::Plug>(p).unwrap().socket, None, "it does not dock into itself");
    // A host deleted under its socket (its id dead) and a socket naming a dead host.
    let (h2, s2) = host(app, [0.4, 0.1], 1);
    let dead = thing(app, "dead", json!({}));
    call(app, "entity.despawn", json!({"entity": dead}));
    let s3 = thing(app, "s3", json!({"dock.Socket": {"host": h2, "local": [0.0, 0.015], "accepts": "power"}}));
    let r = app
        .call("entity.set", json!({"entity": s3, "components": {"dock.Socket": {"host": dead, "local": [0.0, 0.0], "accepts": "power"}}}));
    eprintln!("dead host: {r:?}");
    call(app, "build.delete", json!({"entity": h2}));
    step(app, 3);
    assert_eq!(app.last_panic, None);
    assert!(!app.world.has::<gravivarg::dock::Socket>(s2) || !app.world.is_alive(s2), "a socket whose host went goes");
    // Raw state naming the dead and itself: a socket holding a dead plug through a dead joint, a
    // plug in a dead socket (to and from dead too), a socket on a plug that says it holds that
    // plug, a plug component on a bodiless entity.
    let (h4, s4) = host(app, [0.6, 0.1], 1);
    let p5 = plug_at(app, [0.8, 0.1], 1, 0.0);
    let p6 = plug_at(app, [1.0, 0.1], 1, 0.0);
    let raw = [
        (
            "socket holding a dead plug",
            s4,
            json!({"dock.Socket": {"host": h4, "local": [0.0, 0.015], "accepts": "power", "plug": dead, "joint": dead}}),
        ),
        ("plug in a dead socket", p5, json!({"dock.Plug": {"tag": "power", "socket": dead, "to": dead, "from": dead}})),
        ("socket on a plug holding it", p6, json!({"dock.Socket": {"host": p6, "local": [0.003, 0.0], "accepts": "power", "plug": p6}})),
        ("plug on no body", dead, json!({})),
    ];
    for (what, who, c) in raw {
        let r = if c.as_object().unwrap().is_empty() {
            app.call("entity.spawn", json!({"name": "raw", "components": {"dock.Plug": {"tag": "power", "socket": s4}}}))
        } else {
            app.call("entity.set", json!({"entity": who, "components": c}))
        };
        eprintln!("RAW {what}: {:?}", r.as_ref().map(|_| ()).map_err(|e| (e.message.clone(), e.data.get("hint").cloned())));
        if let Err(err) = &r {
            assert!(err.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{what}: no hint");
        }
        step(app, 3);
        assert_eq!(app.last_panic, None, "{what}");
    }
    call(app, "dock.list", json!({}));
    assert_eq!(pair(app, s4), (None, None), "a socket holding a dead plug through a dead joint is free again");
    // ... and takes a plug.
    let p7 = plug_over(app, [0.6, 0.1], 1, 0.0);
    step(app, 3);
    assert_eq!(pair(app, s4).0, Some(p7), "the socket that held a dead plug takes a new one");
    let _ = h;
    all_finite(app);
}

/// A machine kind whose socket names a host that is not in the file, or a socket as its host,
/// or a point a metre out: the catalog says why it skipped the kind (or spawns it), nothing
/// panics, and spawning the skipped one is refused with a hint.
#[test]
fn kind_files_whose_socket_points_outside_them_are_skipped_or_spawn_without_a_panic() {
    let root = tmp("ph_kinds");
    let body = r#"{"name": "body", "components": {
        "body.Body": {"material": "wood", "volume": 8.571428e-06},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.012, 0.012]}}, "friction": 0.7, "layer": 1, "mask": 4294967295},
        "physics.MassProps": {"mass": 0.006, "center": [0.0, 0.0]},
        "physics.RigidBody": {"kind": "dynamic"}}}"#;
    let kind = |socket: &str| {
        format!(r#"{{"doc": "hostile", "meta": {{"kind": {{"order": 990, "radius": 0.02}}}}, "entities": [{body}, {socket}]}}"#)
    };
    let files = [
        (
            "prefabs/kinds/ph_nohost.prefab.json",
            kind(r#"{"name": "socket", "components": {"dock.Socket": {"host": "@nothing", "local": [0.0, 0.015], "accepts": "power"}}}"#),
        ),
        (
            "prefabs/kinds/ph_selfhost.prefab.json",
            kind(r#"{"name": "socket", "components": {"dock.Socket": {"host": "@socket", "local": [0.0, 0.015], "accepts": "power"}}}"#),
        ),
        (
            "prefabs/kinds/ph_far.prefab.json",
            kind(
                r#"{"name": "socket", "components": {"dock.Socket": {"host": "@body", "local": [0.9, 0.0], "accepts": "power"}, "power.Port": {"node": "@body"}}}"#,
            ),
        ),
        ("prefabs/kinds/ph_portless.prefab.json", kind(r#"{"name": "socket", "components": {"power.Port": {"node": "@nothing"}}}"#)),
    ];
    let files: Vec<(&str, String)> = files.iter().map(|(p, t)| (*p, t.clone())).collect();
    package(&root, "rvk", &files);
    let dk = dock_package("ph_kinds_dk");
    let mut e = engine_over(Rig::Workshop, &[&root, &dk]);
    let app = &mut e.app;
    let cat = call(app, "build.catalog", json!({}));
    let has = |k: &str| cat["kinds"].as_array().unwrap().iter().any(|x| x["kind"] == k);
    eprintln!("CATALOG skipped: {}", cat["skipped"]);
    for k in ["ph_nohost", "ph_selfhost", "ph_far", "ph_portless"] {
        let r = app.call("build.spawn", json!({"kind": k, "pos": [0.0, 0.1], "layer": 1}));
        eprintln!(
            "{k}: in catalog {}, spawn {:?}",
            has(k),
            r.as_ref().map(|v| v["entities"].clone()).map_err(|e| (e.message.clone(), e.data.clone()))
        );
        if let Err(err) = &r {
            assert!(err.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{k}: no hint: {err:?}");
        }
        step(app, 2);
        assert_eq!(app.last_panic, None, "{k}");
    }
    // A plug at the far socket's point docks there, a metre from its body: no panic.
    if has("ph_far") {
        let spawned = call(app, "build.spawn", json!({"kind": "ph_far", "pos": [-0.5, 0.3], "layer": 2, "force": true}));
        let s = ents(&spawned["entities"]).into_iter().find(|x| app.world.has::<gravivarg::dock::Socket>(*x)).unwrap();
        let at = call(app, "dock.info", json!({"entity": s}));
        eprintln!("far socket: {at}");
        step(app, 30);
        assert_eq!(app.last_panic, None);
    }
    all_finite(app);
}

/// Hostile watches and power references: a watch on a component its entity lacks, a `sets` at a
/// number, a joint watch on no joint, a switch for no switch, a wire from a socket to itself or
/// a dead one, numbers out of range: refused with a hint. Written raw (`entity.set`) where the
/// invariants let them through: switches between dead or equal nodes, ports, loads, sources and
/// wires on dead nodes, a motor on no pin, a watch whose `sets` is a number or whose source the
/// entity lacks, a NaN from Luau: the ticks run without a panic and store nothing non-finite.
#[test]
fn hostile_watches_and_power_references_are_refused_with_a_hint_or_repaired() {
    let mut e = power_engine("ph_hostile_power", false);
    let app = &mut e.app;
    let (b, bs) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let (_, [pa, _]) = wire(app, bs, ls);
    let (_, free) = device(app, [0.2, 0.1], 1, None);
    let (_, free2) = device(app, [0.25, 0.1], 1, None);
    let (_, far) = device(app, [3.2, 0.1], 1, None);
    let (_, reach) = device(app, [0.6, 0.1], 1, None);
    let blk = spawn(app, "block", [0.3, 0.1], 1);
    let dead = thing(app, "dead", json!({}));
    call(app, "entity.despawn", json!({"entity": dead}));
    step(app, 3);
    let load_volts = json!({"component": "power.Load", "pointer": "/volts"});
    let refuse = [
        ("watch on a missing component", "sense.watch", json!({"entity": blk, "source": load_volts, "op": ">", "value": 1.0})),
        (
            "watch whose sets is a number",
            "sense.watch",
            json!({"entity": l, "source": load_volts, "op": ">", "value": 1.0, "sets": load_volts}),
        ),
        (
            "watch whose sets is missing",
            "sense.watch",
            json!({"entity": l, "source": load_volts, "op": ">", "value": 1.0, "sets": {"component": "power.Switch", "pointer": "/closed"}}),
        ),
        ("joint watch on no joint", "sense.watch", json!({"entity": l, "source": {"joint": "force"}, "op": ">", "value": 1.0})),
        ("watch on a dead entity", "sense.watch", json!({"entity": dead, "source": load_volts, "op": ">", "value": 1.0})),
        ("watch hold 0", "sense.watch", json!({"entity": l, "source": load_volts, "op": ">", "value": 1.0, "hold": 0})),
        ("watch value 1e39 (f32 infinity)", "sense.watch", json!({"entity": l, "source": load_volts, "op": ">", "value": 1e39})),
        ("power.set on no switch", "power.set", json!({"switch": blk, "closed": true})),
        ("power.set on a dead entity", "power.set", json!({"switch": dead, "closed": true})),
        ("power.wire from a socket to itself", "power.wire", json!({"a": free, "b": free, "kind": "plug"})),
        ("power.wire from a dead socket", "power.wire", json!({"a": dead, "b": free, "kind": "plug"})),
        ("power.wire from a full socket", "power.wire", json!({"a": bs, "b": free, "kind": "plug"})),
        ("power.wire of blocks", "power.wire", json!({"a": free, "b": free2, "kind": "block"})),
        ("power.wire slack 1e30", "power.wire", json!({"a": free, "b": free2, "kind": "plug", "slack": 1e30})),
        ("power.wire of a whole wire whose cable cannot reach", "power.wire", json!({"a": free, "b": reach, "kind": "wire"})),
        ("power.wire of a whole wire with slack", "power.wire", json!({"a": free, "b": free2, "kind": "wire", "slack": 0.05})),
        ("power.wire 3 m long", "power.wire", json!({"a": free, "b": far, "kind": "plug"})),
        ("dock.set strength 1e30", "dock.set", json!({"entity": bs, "strength": 1e30})),
        ("dock.set on a block", "dock.set", json!({"entity": blk, "on": false})),
        ("dock.unplug a block", "dock.unplug", json!({"plug": blk})),
        ("dock.plug a docked plug elsewhere", "dock.plug", json!({"plug": pa, "socket": free})),
        ("source voltage 1e30", "entity.patch", json!({"entity": b, "component": "power.Source", "pointer": "/voltage", "value": 1e30})),
        ("source charge -1", "entity.patch", json!({"entity": b, "component": "power.Source", "pointer": "/charge", "value": -1.0})),
        ("source resistance 0", "entity.patch", json!({"entity": b, "component": "power.Source", "pointer": "/resistance", "value": 0.0})),
        ("load resistance 1e30", "entity.patch", json!({"entity": l, "component": "power.Load", "pointer": "/resistance", "value": 1e30})),
        ("socket reach 1e30", "entity.patch", json!({"entity": bs, "component": "dock.Socket", "pointer": "/reach", "value": 1e30})),
        ("socket local 1e30", "entity.patch", json!({"entity": bs, "component": "dock.Socket", "pointer": "/local", "value": [1e30, 0.0]})),
    ];
    let mut bad = Vec::new();
    for (what, m, p) in refuse {
        match app.call(m, p.clone()) {
            Ok(v) => bad.push(format!("{what}: {m} {p} was not refused: {v}")),
            Err(err) => {
                let hint = err.data.get("hint").and_then(Value::as_str).unwrap_or("");
                eprintln!("REFUSED {what}: [{}] {} (hint: {hint})", err.code, err.message);
                if hint.is_empty() {
                    bad.push(format!("{what}: refused without a hint: [{}] {}", err.code, err.message));
                }
            }
        }
        step(app, 1);
        assert_eq!(app.last_panic, None, "{what}");
    }
    // Raw.
    let raw = [
        ("switch between dead nodes", json!({"power.Switch": {"a": dead, "b": dead, "closed": true}})),
        ("switch from a node to itself", json!({"power.Switch": {"a": l, "b": l, "closed": true}})),
        ("load on a dead node", json!({"power.Load": {"resistance": 1.0, "rated": 9.0, "node": dead}})),
        (
            "source on a dead node",
            json!({"power.Source": {"voltage": 9.0, "resistance": 1e-9, "capacity": 1.0, "charge": 1.0, "node": dead}}),
        ),
        ("wire between dead ends", json!({"power.Wire": {"a": dead, "b": dead}})),
        ("motor on no pin", json!({"power.Motor": {"k": 1.5, "resistance": 66.5, "rated": 9.0, "node": b}})),
        ("port on no socket", json!({"power.Port": {"node": dead}})),
    ];
    for (what, c) in raw {
        let r = app.call("entity.spawn", json!({"name": "raw", "components": c}));
        eprintln!("RAW {what}: {:?}", r.as_ref().map(|v| v["entity"].clone()).map_err(|e| e.message.clone()));
        step(app, 2);
        assert_eq!(app.last_panic, None, "{what}");
    }
    let r = app.call(
        "entity.set",
        json!({"entity": l, "components": {"sense.Watch": {"source": load_volts, "op": ">", "value": 1.0, "sets": load_volts}}}),
    );
    eprintln!("RAW watch whose sets is a number: {:?}", r.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    let r = app.call("entity.set", json!({"entity": blk, "components": {"sense.Watch": {"source": load_volts, "op": ">", "value": 1.0}}}));
    eprintln!("RAW watch on a missing component: {:?}", r.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    let r = app.call("entity.set", json!({"entity": blk, "components": {"sense.Watch": {"source": {"component": "core.Name", "pointer": ""}, "op": ">", "value": 1.0}}}));
    eprintln!("RAW watch on a string: {:?}", r.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    step(app, 3);
    assert_eq!(app.last_panic, None);
    let w = app.world.get_cloned::<gravivarg::sense::Watch>(l);
    eprintln!("RAW the lamp's watch after 3 ticks: {w:?}");
    // NaN from Luau into every number of a lamp, a battery and a socket.
    for (who, c, ptrs) in [
        (l, "power.Load", vec!["/volts", "/current", "/resistance", "/rated"]),
        (b, "power.Source", vec!["/volts", "/current", "/charge", "/voltage"]),
        (bs, "dock.Socket", vec!["/reach", "/strength"]),
    ] {
        for ptr in ptrs {
            let code = format!(
                "local ok, r = pcall(gv.call, \"entity.patch\", {{entity=\"{who}\", component=\"{c}\", pointer=\"{ptr}\", value=0/0}}) return tostring(ok) .. \" \" .. tostring(r)"
            );
            let r = app.call("script.eval", json!({"code": code}));
            let said = match &r {
                Ok(v) => format!("ok {v}"),
                Err(e) => format!("refused {}", e.message),
            };
            eprintln!("NAN {c}{ptr}: {said}");
            assert!(said.contains("false runtime error") && said.contains("-32602"), "NaN into {c}{ptr} is not refused: {said}");
            step(app, 1);
            assert_eq!(app.last_panic, None, "NaN into {c}{ptr}");
        }
    }
    step(app, 5);
    all_finite(app);
    let s = source(app, b);
    assert!(s.charge >= 0.0 && s.charge <= s.capacity, "{s:?}");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
