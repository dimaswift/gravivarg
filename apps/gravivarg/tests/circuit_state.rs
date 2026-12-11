//! Docks, watches and power as state (docs/systems/power.md, "State and determinism"): every
//! method of theirs that changes the world, called between ticks, is in the snapshot; a world
//! at rest writes nothing, and a steady current only what it changes. Natively and as wasm
//! under node (`cargo wtest -p gravivarg --test circuit_state`).
use gv_core::{App, Entity, json};
use gv_engine::Engine;

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

/// Every method of the stage that changes the world, called between ticks, is state: called and
/// snapshotted, the next 5 ticks give the same hash after a restore of that snapshot; called
/// again from the snapshot before it, the same hash again. The methods that read change nothing.
#[test]
fn every_new_method_called_between_ticks_is_in_the_snapshot() {
    let mut e = power_engine("cs_methods", false);
    let app = &mut e.app;
    let (b, bs) = battery(app, [-0.2, 0.1], 1, 9.0, 1.0, 100.0, 100.0);
    let (l, ls) = lamp(app, [-0.1, 0.1], 1, 89.0, 9.0);
    let (_, [pa, _]) = wire(app, bs, ls);
    let (_, s2) = device(app, [0.0, 0.1], 1, None);
    let (l2, l2s) = lamp(app, [0.1, 0.1], 1, 89.0, 9.0);
    let free = [plug_at(app, [0.0, 0.2], 1, 0.0), plug_at(app, [0.1, 0.2], 1, 0.0)];
    let sw = thing(app, "switch", json!({"power.Switch": {"a": b, "b": l2, "closed": false}}));
    let (_, s3) = host(app, [0.3, 0.1], 1);
    let p3 = plug_over(app, [0.3, 0.1], 1, 0.02);
    let (_, pin) = motor(app, "wheel", [0.5, 0.2], 0, json!({"k": 1.5, "resistance": 66.5, "rated": 9.0}), Some(b));
    put(app, l2, json!({"sense.Watch": {"source": {"component": "power.Load", "pointer": "/volts"}, "op": ">", "value": 1.0}}));
    step(app, 20);
    let cases = [
        ("dock.plug", json!({"plug": p3, "socket": s3})),
        ("dock.unplug", json!({"plug": pa})),
        ("dock.set", json!({"entity": ls, "on": false})),
        ("dock.set", json!({"entity": bs, "strength": 0.01})),
        ("dock.set", json!({"entity": p3, "armed": false})),
        (
            "sense.watch",
            json!({"entity": l, "source": {"component": "power.Load", "pointer": "/volts"}, "op": ">", "value": 8.0, "hold": 2, "signal": ["hi", "lo"]}),
        ),
        ("sense.watch", json!({"entity": pin, "source": {"joint": "speed"}, "op": ">", "value": 1.0})),
        ("sense.clear", json!({"entity": l2})),
        ("power.set", json!({"switch": sw, "closed": true})),
        ("power.wire", json!({"a": s2, "b": l2s, "plugs": free})),
        ("power.wire", json!({"a": s2, "b": l2s, "kind": "plug", "slack": 0.05})),
        ("build.motor", json!({"anchor": pin, "throttle": 0.25})),
    ];
    let image0 = app.snapshot().unwrap();
    let mut bad = Vec::new();
    for (m, p) in cases {
        app.restore(&image0).unwrap();
        let r = app.call(m, p.clone());
        assert!(r.is_ok(), "{m} {p}: {r:?}");
        let image1 = app.snapshot().unwrap();
        step(app, 5);
        let h1 = app.state_hash_hex();
        app.restore(&image1).unwrap();
        step(app, 5);
        let h2 = app.state_hash_hex();
        app.restore(&image0).unwrap();
        call(app, m, p.clone());
        step(app, 5);
        let h3 = app.state_hash_hex();
        assert_eq!(app.last_panic, None, "{m}");
        eprintln!("METHOD {m} {p}: {h1} {h2} {h3}");
        if h1 != h2 || h1 != h3 {
            bad.push(format!("{m} {p}: called {h1}, restored after the call {h2}, called again {h3}"));
        }
    }
    // The methods that only read change nothing: the same hash after them and 5 ticks on.
    app.restore(&image0).unwrap();
    step(app, 5);
    let plain = app.state_hash_hex();
    app.restore(&image0).unwrap();
    for (m, p) in [
        ("dock.info", json!({"entity": bs})),
        ("dock.info", json!({"entity": p3})),
        ("dock.list", json!({})),
        ("sense.info", json!({"entity": l2})),
        ("sense.list", json!({})),
        ("power.info", json!({"entity": pin})),
        ("power.info", json!({"entity": b})),
        ("power.nets", json!({})),
    ] {
        let before = app.state_hash_hex();
        call(app, m, p.clone());
        if app.state_hash_hex() != before {
            bad.push(format!("{m} {p} changed the state"));
        }
    }
    step(app, 5);
    if app.state_hash_hex() != plain {
        bad.push("the reads changed the next 5 ticks".into());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ at rest

/// The write version of every component column of the world, by name.
fn all_versions(app: &App) -> Vec<(String, u64)> {
    let names: Vec<String> = app.world.registry().names().map(String::from).collect();
    names.into_iter().filter_map(|n| app.world.store_version_named(&n).map(|v| (n, v))).collect()
}

fn written(before: &[(String, u64)], after: &[(String, u64)]) -> Vec<String> {
    before.iter().zip(after).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0.clone()).collect()
}

/// `n` nets of a battery wired to a hub (a socket block), a switch from the hub to a lamp's node
/// (closed or open), a watch on each lamp's `on` (power_state.rs's world with watches). Returns
/// the plugs and the lamps.
fn nets_of_three(app: &mut App, n: usize, closed: bool) -> (Vec<Entity>, Vec<Entity>) {
    let (mut plugs, mut lamps) = (Vec::new(), Vec::new());
    for i in 0..n {
        let (layer, col) = ((i % 8) as i32, (i / 8) as f32);
        let x = -9.0 + col * 0.15;
        let (_, bs) = battery(app, [x, 0.0121], layer, 9.0, 1.0, 1000.0, 1000.0);
        let (hub, hs) = device(app, [x + 0.06, 0.0121], layer, None);
        let (_, p) = wire(app, bs, hs);
        let node = thing(app, "node", json!({}));
        let l = thing(
            app,
            "lamp",
            json!({"power.Load": {"resistance": 89.0, "rated": 9.0, "node": node},
                   "sense.Watch": {"source": {"component": "power.Load", "pointer": "/on"}, "op": "==", "value": 1.0, "signal": ["lit", "dark"]}}),
        );
        thing(app, "switch", json!({"power.Switch": {"a": hub, "b": node, "closed": closed}}));
        plugs.extend(p);
        lamps.push(l);
    }
    (plugs, lamps)
}

fn rest_world(name: &str, power: Option<bool>) -> (Engine, Vec<Entity>) {
    let mut e = power_engine(name, true);
    let app = &mut e.app;
    floor(app, -10.0, 10.0, 0.0);
    let bodies = match power {
        None => (0..200).map(|i| spawn(app, "block", [-9.0 + (i / 8) as f32 * 0.075, 0.0121], i % 8)).collect(),
        Some(closed) => nets_of_three(app, 100, closed).0,
    };
    let mut t = 0;
    while !bodies.iter().all(|b| sleeping(app, *b)) {
        step(app, 10);
        t += 10;
        assert!(t <= 2000, "asleep");
    }
    step(app, 5);
    (e, bodies)
}

/// A world at rest writes nothing: the columns 600 ticks write in a world of 200 blocks asleep
/// on a floor (what any world at rest writes), against those written by 100 nets of a battery
/// wired to a hub and an open switch to a lamp with a watch (200 docked plugs asleep, no
/// current): no more. With the switches closed (a steady current of 0.1 A in each), what the
/// current changes (the batteries' charge, the lamps' volts, the currents of wires and
/// switches) and nothing else.
#[test]
fn a_world_at_rest_writes_nothing_and_a_steady_current_only_what_it_changes() {
    let mut runs = Vec::new();
    for (label, power) in [("blocks", None), ("open", Some(false)), ("closed", Some(true))] {
        let (mut e, _) = rest_world(&format!("cs_rest_{label}"), power);
        let app = &mut e.app;
        let heard = ears(app, &["power_on", "power_off", "switched", "docked", "undocked", "lit", "dark"]);
        let before = all_versions(app);
        step(app, 600);
        let w = written(&before, &all_versions(app));
        eprintln!("REST {label}: written in 600 ticks {w:?}; {} signals", heard.borrow().len());
        assert!(heard.borrow().is_empty(), "{label}: {:?}", heard.borrow().iter().take(5).collect::<Vec<_>>());
        runs.push((label, w));
    }
    let base: Vec<String> = runs[0].1.clone();
    let extra = |w: &[String]| w.iter().filter(|c| !base.contains(c)).cloned().collect::<Vec<String>>();
    assert!(extra(&runs[1].1).is_empty(), "at rest, no current: written beyond a world of blocks at rest: {:?}", extra(&runs[1].1));
    let allowed = ["power.Source", "power.Load", "power.Wire", "power.Switch"];
    let beyond: Vec<String> = extra(&runs[2].1).into_iter().filter(|c| !allowed.contains(&c.as_str())).collect();
    assert!(beyond.is_empty(), "a steady current writes {beyond:?} as well ({:?})", runs[2].1);
}
