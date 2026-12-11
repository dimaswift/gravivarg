//! Stage 6 of ADR 0009, part A: docks (docs/systems/dock.md). A plug in reach of a socket docks
//! and is drawn home without being thrown; what keeps one from docking, and what `dock.info`
//! says of it; the nearest socket wins, ties and races go by entity order; a plug that came out
//! docks again only once it has left the reach; a hand pulls a plug out at the socket's
//! strength; turning a socket off, deleting either side, hostile data. Natively and as wasm
//! under node. Restores, principle 5 and costs: tests/dock_state.rs.
use gravivarg::build::{Fastener, FastenerKind};
use gravivarg::dock::{self, Socket};
use gv_core::{App, Entity, codes, json};
use gv_physics::{Joint, JointKind};
use std::f32::consts::{FRAC_PI_2, PI};

mod stress;
use stress::*;
mod docks;
use docks::*;

const DOWN: f32 = -FRAC_PI_2;

/// The dock connector of a socket, checked: a `build.Fastener` of kind dock, a fixed joint from
/// the host to the plug, a `joint.Stress` of the socket's strength.
fn connector(app: &App, s: Entity) -> Entity {
    let sock = app.world.get::<Socket>(s).unwrap().clone();
    let j = sock.joint.unwrap_or_else(|| panic!("socket {s} has no connector: {sock:?}"));
    assert_eq!(app.world.get::<Fastener>(j).map(|f| f.kind), Some(FastenerKind::Dock));
    let joint = app.world.get::<Joint>(j).unwrap().clone();
    assert_eq!((joint.a, Some(joint.b)), (sock.host, sock.plug), "{joint:?}");
    assert!(matches!(joint.kind, JointKind::Fixed { .. }), "{joint:?}");
    let st = stress_of(app, j).expect("a dock carries a joint.Stress");
    assert_eq!((st.break_force, st.break_torque), (Some(sock.strength), Some(sock.strength * gravivarg::joint::stress::SLIDE_ARM)));
    j
}

// ------------------------------------------------------------------------------------ docking

/// A plug 3.5 mm from a socket docks in the first tick: the connector, `docked` to the host and
/// the plug, the effect `dock` at the socket. Then the joint draws it home, 0.5 mm a tick at
/// most (3 cm/s): its origin on the socket's point, its +x into the socket. The socket is
/// drawn where its host is, tinted while it holds a plug.
#[test]
fn a_plug_in_reach_docks_and_is_drawn_home_gently() {
    let mut e = dock_engine("home", false);
    let app = &mut e.app;
    let heard = ears(app, &["docked", "undocked"]);
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 1);
    let j = connector(app, s);
    assert_eq!(pair(app, s), (Some(p), Some(j)));
    assert_eq!(plug_state(app, p), (Some(s), None, None));
    let d = said(&heard, "docked");
    assert_eq!(d.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), vec![(1, h), (1, p)], "{d:?}");
    assert_eq!(d[0].2, json!({"socket": s, "plug": p, "joint": j}));
    let b = bursts(app, "dock");
    assert_eq!(b, vec![(1, "dock".to_string(), json!(s))], "the effect, once, at the socket");
    // Drawn home.
    let (mut fastest, mut longest) = (0.0f32, 0.0f32);
    let mut home = None;
    let mut was = pos(app, p);
    for t in 2..=40 {
        step(app, 1);
        fastest = fastest.max(speed(app, p).0);
        longest = longest.max(dist(pos(app, p), was));
        was = pos(app, p);
        let info = call(app, "dock.info", json!({"entity": s}));
        if home.is_none() && info["socket"]["seated"] == true {
            home = Some(t);
        }
    }
    let home = home.expect("seated");
    let to = socket_point(at);
    eprintln!(
        "DOCK home in tick {home}; fastest {:.4} m/s, longest step {:.4} mm; {:.5} mm off",
        fastest,
        longest * 1000.0,
        dist(pos(app, p), to) * 1000.0
    );
    assert!(longest <= dock::SEAT_STEP * 1.2, "drawn 0.5 mm a tick at most: {longest}");
    assert!(home <= 10, "3.5 mm at 0.5 mm a tick: {home}");
    assert!(dist(pos(app, p), to) < 1.0e-4, "on the socket's point: {:?}", pos(app, p));
    assert!(dock::wrap(tf(app, p).rot - DOWN).abs() < 1.0e-3, "pointing in: {}", tf(app, p).rot);
    assert!(fastest < 0.05, "not thrown: {fastest} m/s");
    assert!(said(&heard, "undocked").is_empty());
    // The socket's look: on the host's top edge, tinted.
    let sv = component(app, s, "render.Visual");
    assert_eq!(sv["tint"], json!(dock::TAKEN_TINT), "{sv}");
    assert!(dist(pos(app, s), to) < 1.0e-6);
    // One dock connector, counted as a connector of the workshop.
}

/// What keeps a plug from docking, each in turn, and what `dock.info` says of it: another tag,
/// another layer, a socket that is off, a plug that is not armed, a plug out of reach. Each
/// set right, it docks in the next tick.
#[test]
fn what_keeps_a_plug_from_docking_is_said_and_set_right() {
    let mut e = dock_engine("keeps", false);
    let app = &mut e.app;
    let at = [0.0, 0.1];
    let (_, s) = host(app, at, 2);
    type Case = (&'static str, &'static str, fn(&mut App, Entity, Entity), fn(&mut App, Entity, Entity));
    let cases: [Case; 5] = [
        (
            "tag",
            "accepts \"power\" and plug",
            |app, p, _| drop(call(app, "entity.patch", json!({"entity": p, "component": "dock.Plug", "pointer": "/tag", "value": "data"}))),
            |app, p, _| {
                drop(call(app, "entity.patch", json!({"entity": p, "component": "dock.Plug", "pointer": "/tag", "value": "power"})))
            },
        ),
        (
            "layer",
            "is on layer",
            |app, p, _| {
                drop(call(app, "entity.patch", json!({"entity": p, "component": "physics.DepthLayer", "pointer": "/index", "value": 3})))
            },
            |app, p, _| {
                drop(call(app, "entity.patch", json!({"entity": p, "component": "physics.DepthLayer", "pointer": "/index", "value": 2})))
            },
        ),
        (
            "off",
            "is off",
            |app, _, s| drop(call(app, "dock.set", json!({"entity": s, "on": false}))),
            |app, _, s| drop(call(app, "dock.set", json!({"entity": s, "on": true}))),
        ),
        (
            "armed",
            "not armed",
            |app, p, _| drop(call(app, "dock.set", json!({"entity": p, "armed": false}))),
            |app, p, _| drop(call(app, "dock.set", json!({"entity": p, "armed": true}))),
        ),
        (
            "reach",
            "mm from the socket",
            |app, p, _| {
                drop(call(
                    app,
                    "entity.patch",
                    json!({"entity": p, "component": "core.Transform2D", "pointer": "/pos/1", "value": 0.1 + TOP + 0.009}),
                ))
            },
            |app, p, _| {
                drop(call(
                    app,
                    "entity.patch",
                    json!({"entity": p, "component": "core.Transform2D", "pointer": "/pos/1", "value": 0.1 + TOP + 0.0035}),
                ))
            },
        ),
    ];
    for (what, why, spoil, mend) in cases {
        let p = plug_over(app, at, 2, 0.0005);
        spoil(app, p, s);
        step(app, 3);
        assert_eq!(pair(app, s).0, None, "{what}: not docked");
        let info = call(app, "dock.info", json!({"entity": p}));
        let said_why = info["nearest"]["why"].as_str().unwrap_or_else(|| panic!("{what}: {info}"));
        assert!(said_why.contains(why), "{what}: {said_why}");
        assert_eq!(info["nearest"]["socket"], json!(s), "{what}: {info}");
        mend(app, p, s);
        step(app, 1);
        assert_eq!(pair(app, s).0, Some(p), "{what}: set right, it docks");
        let info = call(app, "dock.info", json!({"entity": p}));
        assert!(info["nearest"].is_null() && info["socket"]["plug"] == json!(p), "{info}");
        call(app, "build.delete", json!({"entity": p}));
        step(app, 1);
        assert_eq!(pair(app, s), (None, None), "{what}: the plug deleted, the socket is free");
    }
}

/// The nearest socket wins; at the same distance the socket first in entity order. Two plugs
/// in reach of one socket: the nearer docks; at the same distance the plug first in entity
/// order. The loser docks when the winner is taken out (and the winner, which came out, does
/// not dock again while it is in reach).
#[test]
fn the_nearest_wins_and_ties_go_by_entity_order() {
    let mut e = dock_engine("nearest", false);
    let app = &mut e.app;
    let heard = ears(app, &["docked", "undocked"]);
    // Two sockets on one block, at one point: a tie.
    let at = [0.0, 0.0];
    let (h, s1) = host(app, at, 1);
    let s2 = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"dock.Socket": {"host": h, "local": [0.0, TOP], "dir": [0.0, 1.0], "accepts": "power"}}}),
    )["entity"]);
    assert!(s1 < s2);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 1);
    assert_eq!((pair(app, s1).0, pair(app, s2).0), (Some(p), None), "a tie: the first socket");
    // A socket nearer than the first: moved there by data, it wins the next plug.
    call(app, "build.delete", json!({"entity": p}));
    call(app, "entity.patch", json!({"entity": s2, "component": "dock.Socket", "pointer": "/local", "value": [0.0, TOP + 0.002]}));
    step(app, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 1);
    assert_eq!((pair(app, s1).0, pair(app, s2).0), (None, Some(p)), "the nearer socket");
    call(app, "entity.despawn", json!({"entity": s2}));
    call(app, "build.delete", json!({"entity": p}));
    step(app, 1);
    // Two plugs at one distance from one socket (mirrored across its axis, y = 0 exactly): the
    // first plug. Each is 3.5 mm from the socket point.
    let sp = socket_point(at);
    let (dx, dy) = (0.0018f32, (0.0035f32 * 0.0035 - 0.0018 * 0.0018).sqrt());
    let a = plug_at(app, [sp[0] - dx, sp[1] + dy], 1, DOWN);
    let b = plug_at(app, [sp[0] + dx, sp[1] + dy], 1, DOWN);
    assert!(a < b);
    assert_eq!(dist(pos(app, a), sp), dist(pos(app, b), sp), "the same distance, to the bit");
    heard.borrow_mut().clear();
    step(app, 1);
    assert_eq!(pair(app, s1).0, Some(a), "the race: the first plug");
    assert_eq!(said(&heard, "docked").len(), 2, "one dock: {:?}", heard.borrow());
    let info = call(app, "dock.info", json!({"entity": b}));
    assert!(info["nearest"]["why"].as_str().unwrap().contains(&format!("holds plug {a}")), "{info}");
    // Out with the winner: the loser docks in the next tick; the winner stays out.
    call(app, "dock.unplug", json!({"plug": a}));
    step(app, 1);
    assert_eq!(pair(app, s1).0, None, "out");
    assert_eq!(plug_state(app, a), (None, None, Some(s1)), "it remembers where it came out");
    step(app, 1);
    assert_eq!(pair(app, s1).0, Some(b), "the loser docks");
    // The nearer of two plugs wins outright.
    call(app, "build.delete", json!({"entity": a}));
    call(app, "build.delete", json!({"entity": b}));
    step(app, 1);
    let far = plug_at(app, [sp[0] + 0.0016, sp[1] + 0.0034], 1, DOWN);
    let near = plug_at(app, [sp[0] - 0.0016, sp[1] + 0.0031], 1, DOWN);
    assert!(far < near && dist(pos(app, near), sp) < dist(pos(app, far), sp));
    step(app, 1);
    assert_eq!(pair(app, s1).0, Some(near), "the nearer plug, though it is later in entity order");
}

/// `dock.unplug`: the next tick breaks the dock as `joint.break` would (`joint_broke` why
/// "asked", the effect `break_dock`), `undocked {why: "asked"}` to the host and the plug. The
/// plug, still in reach, does not dock again; once it has been out of reach it docks when it
/// comes back. `joint.break` on the connector is the same.
#[test]
fn a_plug_taken_out_docks_again_only_after_leaving_the_reach() {
    let mut e = dock_engine("again", false);
    let app = &mut e.app;
    let heard = ears(app, &["docked", "undocked", "joint_broke"]);
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 20);
    let j = connector(app, s);
    let r = call(app, "dock.unplug", json!({"socket": s}));
    assert_eq!(r, json!({"plug": p, "socket": s, "joint": j, "asked": true}));
    assert_eq!(pair(app, s), (Some(p), Some(j)), "a request only: the tick lets go");
    heard.borrow_mut().clear();
    step(app, 1);
    assert!(!alive(app, j) && pair(app, s) == (None, None));
    let broke = said(&heard, "joint_broke");
    assert_eq!(broke.len(), 2, "{broke:?}");
    assert_eq!((broke[0].2["kind"].clone(), broke[0].2["why"].clone()), (json!("dock"), json!("asked")));
    let out = said(&heard, "undocked");
    assert_eq!(out.iter().map(|x| x.1).collect::<Vec<_>>(), vec![h, p]);
    assert_eq!(out[0].2, json!({"socket": s, "plug": p, "why": "asked"}));
    let fx = bursts(app, "break_dock");
    assert_eq!(fx.len(), 1, "{fx:?}");
    assert_eq!(fx[0].1, "break");
    // In reach, it stays out.
    step(app, 30);
    assert_eq!(pair(app, s).0, None);
    assert_eq!(plug_state(app, p).2, Some(s));
    // Out of reach and back: it docks.
    let sp = socket_point(at);
    call(app, "entity.patch", json!({"entity": p, "component": "core.Transform2D", "pointer": "/pos/1", "value": sp[1] + 0.012}));
    step(app, 1);
    assert_eq!(plug_state(app, p), (None, None, None), "out of reach, it forgets");
    call(app, "entity.patch", json!({"entity": p, "component": "core.Transform2D", "pointer": "/pos/1", "value": sp[1] + 0.0035}));
    step(app, 1);
    let j = connector(app, s);
    assert_eq!(pair(app, s).0, Some(p));
    // joint.break on the connector: the same, why "asked".
    heard.borrow_mut().clear();
    call(app, "joint.break", json!({"joint": j}));
    step(app, 1);
    assert_eq!(said(&heard, "undocked")[0].2["why"], "asked");
    // dock.plug asks it in, from wherever it is within 5 cm, and puts it home.
    call(
        app,
        "entity.patch",
        json!({"entity": p, "component": "core.Transform2D", "pointer": "/pos", "value": [sp[0] + 0.02, sp[1] + 0.02]}),
    );
    let r = call(app, "dock.plug", json!({"plug": p, "socket": s}));
    assert!(dist(pos(app, p), sp) < 1.0e-7 && (f(&r["moved"]) - 0.02 * 2f32.sqrt()).abs() < 1.0e-4, "{r}");
    assert_eq!(plug_state(app, p), (None, Some(s), None), "a request");
    heard.borrow_mut().clear();
    step(app, 1);
    assert_eq!(pair(app, s).0, Some(p));
    assert_eq!(said(&heard, "docked").len(), 2);
    step(app, 1);
    assert_eq!(call(app, "dock.info", json!({"entity": s}))["socket"]["seated"], true, "put home: seated at once");
}

/// A hand pulls with 5 N at most. It pulls a plug out of a socket of 2 N or 4 N in the tick the
/// stress system's count reaches its hold (2: a tick at k times the strength counts as k, so a
/// pull of over 4 N on a socket of 2 N takes it out in its first tick, one of 5 N on a socket
/// of 4 N in its second): `joint_broke` (force over the strength, about the hand's pull),
/// `undocked {why: "pulled"}`, the effect `break_dock`. The hand carries the plug off. A
/// socket of 100 N keeps it.
#[test]
fn a_hand_pulls_a_plug_out_at_the_sockets_strength() {
    for (strength, comes_out) in [(2.0f32, true), (4.0, true), (100.0, false)] {
        let mut e = dock_engine(&format!("hand{strength}"), true);
        let app = &mut e.app;
        let heard = ears(app, &["undocked", "joint_broke"]);
        let at = [0.0, 0.1];
        let (h, s) = host(app, at, 0);
        call(app, "dock.set", json!({"entity": s, "strength": strength}));
        let p = plug_over(app, at, 0, 0.0005);
        step(app, 20);
        let j = connector(app, s);
        pick(app, p);
        assert!(alive(app, j) && heard.borrow().is_empty(), "gripping pulls nothing out");
        let hand_at = call(app, "hand.state", json!({"player": 1}))["hands"][0]["pos"].clone();
        call(app, "hand.move", json!({"player": 1, "to": [f(&hand_at[0]), f(&hand_at[1]) + 0.15]}));
        let hold = stress_of(app, j).unwrap().hold;
        // (tick, load, quiet, over) of each tick the dock held.
        let (mut out_at, mut loads, mut over) = (None, Vec::new(), 0u16);
        for _ in 0..120 {
            step(app, 1);
            let t = app.world.tick;
            if !alive(app, j) {
                out_at = Some(t);
                break;
            }
            let st = stress_of(app, j).unwrap();
            loads.push((t, (st.load.force * 100.0).round() / 100.0, st.quiet, st.over));
            over = st.over;
        }
        if comes_out {
            let t = out_at.unwrap_or_else(|| panic!("a socket of {strength} N holds against the hand: {loads:?}"));
            let broke = said(&heard, "joint_broke");
            assert_eq!(broke.iter().map(|x| x.1).collect::<Vec<_>>(), vec![h, p], "{broke:?}");
            let force = f(&broke[0].2["force"]);
            // The count reached the hold in the tick it came out, not before (it would have
            // come out then) and not after.
            let k = ((force / strength) as u16).clamp(1, hold);
            assert!(force > strength && over + k >= hold, "out in tick {t} at {force} N, {over} counted before: {loads:?}");
            assert!(loads.iter().all(|l| l.3 < hold), "{loads:?}");
            // About the hand's pull: its 5 N, and the momentum its body gathered before the
            // plug held it back (measured 5.74 N on a socket of 2 N, 6.76 N on one of 4 N).
            assert!(force <= gravivarg::hand::MAX_FORCE * 1.5, "out at {force} N: {loads:?}");
            assert_eq!((broke[0].2["kind"].clone(), broke[0].2["why"].clone()), (json!("dock"), json!("force")));
            let out = said(&heard, "undocked");
            assert_eq!(out.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), vec![(t, h), (t, p)], "{out:?}");
            assert_eq!(out[0].2["why"], "pulled");
            let fx = bursts(app, "break_dock");
            assert_eq!(fx.iter().map(|x| (x.0, x.1.as_str())).collect::<Vec<_>>(), vec![(t, "break")], "{fx:?}");
            step(app, 60);
            assert!(dist(pos(app, p), socket_point(at)) > 0.05, "the hand took it away: {:?}", pos(app, p));
            assert_eq!(plug_state(app, p), (None, None, None), "far off, it is free to dock again");
            eprintln!("HAND a socket of {strength} N: pulled out at {force:.2} N in tick {t}; held {loads:?}");
        } else {
            assert!(out_at.is_none() && heard.borrow().is_empty(), "{loads:?}");
            assert!(dist(pos(app, p), socket_point(at)) < 0.001, "it stays in: {:?}", pos(app, p));
            let st = stress_of(app, j).unwrap();
            assert!(st.load.force > 3.0, "the dock reads the hand's pull: {st:?}");
            eprintln!("HAND a socket of {strength} N holds, reading {:.2} N (peak {:.2})", st.load.force, st.peak.force);
        }
    }
}

/// Player 1's hand comes down over `part` and grips it (tests/joint_stress_rules.rs).
fn pick(app: &mut App, part: Entity) {
    let c = pos(app, part);
    let layer = app.world.get::<gv_physics::DepthLayer>(part).map(|l| l.index);
    let mut y = c[1] + 0.08;
    loop {
        assert!(y > c[1] - 0.08, "nothing of {part} under x = {}", c[0]);
        let q = json!({"center": [c[0], y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": layer});
        if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            break;
        }
        y -= 0.0005;
    }
    call(app, "hand.move", json!({"player": 1, "to": [c[0], y + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    call(app, "hand.move", json!({"player": 1, "to": [c[0], y]}));
    step(app, 30);
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    let h = call(app, "hand.state", json!({"player": 1}))["hands"][0].clone();
    assert_eq!(h["grip"]["target"], json!(part), "the hand grips {part}: {h}");
}

/// A socket turned off lets its plug go in the next tick (`undocked {why: "off"}`, the effect
/// `break_dock` from the dock) and takes no plug; on again it takes one that comes into reach
/// (the one that was in it docks again once it has left it, or by `dock.plug`). Its strength
/// set while docked is the connector's at once.
#[test]
fn a_socket_turned_off_lets_go_and_its_strength_is_the_connectors() {
    let mut e = dock_engine("off", false);
    let app = &mut e.app;
    let heard = ears(app, &["undocked"]);
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 10);
    let j = connector(app, s);
    let r = call(app, "dock.set", json!({"entity": s, "strength": 7.5}));
    assert_eq!(r["socket"]["strength"], 7.5);
    assert_eq!(stress_of(app, j).unwrap().break_force, Some(7.5));
    connector(app, s);
    call(app, "dock.set", json!({"entity": s, "on": false}));
    assert_eq!(pair(app, s).0, Some(p), "a setting only: the tick lets go");
    step(app, 1);
    assert!(!alive(app, j) && pair(app, s) == (None, None));
    let out = said(&heard, "undocked");
    assert_eq!(out.iter().map(|x| x.1).collect::<Vec<_>>(), vec![h, p]);
    assert_eq!(out[0].2["why"], "off");
    let fx = bursts(app, "break_dock");
    assert_eq!(fx.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["dock"], "{fx:?}");
    step(app, 5);
    assert_eq!(pair(app, s).0, None);
    call(app, "dock.set", json!({"entity": s, "on": true}));
    step(app, 5);
    assert_eq!(pair(app, s).0, None, "it came out of this socket: not again at once");
    call(app, "dock.plug", json!({"plug": p, "socket": s}));
    step(app, 1);
    assert_eq!(pair(app, s).0, Some(p));
    assert_eq!(stress_of(app, connector(app, s)).unwrap().break_force, Some(7.5), "a new dock, as strong as the socket");
}

/// Deleting either side undocks (`undocked {why: "deleted"}` to what is left): the plug
/// (build.delete), the host (its sockets go with it), the socket entity (entity.despawn). The
/// connector of a broken pair goes too, and nothing is left behind.
#[test]
fn deleting_either_side_undocks() {
    let mut e = dock_engine("deleted", false);
    let app = &mut e.app;
    let heard = ears(app, &["undocked"]);
    let connectors = |app: &App| app.world.store::<Fastener>().iter().filter(|(_, f)| f.kind == FastenerKind::Dock).count();
    // The plug.
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 3);
    call(app, "build.delete", json!({"entity": p}));
    step(app, 1);
    assert_eq!(pair(app, s), (None, None));
    assert_eq!(said(&heard, "undocked").iter().map(|x| (x.1, x.2["why"].clone())).collect::<Vec<_>>(), vec![(h, json!("deleted"))]);
    assert_eq!(connectors(app), 0);
    // The host: its socket goes with it.
    heard.borrow_mut().clear();
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 3);
    let j = connector(app, s);
    call(app, "build.delete", json!({"entity": h}));
    assert!(!alive(app, s) && !alive(app, j), "the socket and the dock go with the host");
    step(app, 1);
    assert_eq!(plug_state(app, p), (None, None, None));
    assert_eq!(said(&heard, "undocked").iter().map(|x| (x.1, x.2["why"].clone())).collect::<Vec<_>>(), vec![(p, json!("deleted"))]);
    // The socket entity, by data.
    heard.borrow_mut().clear();
    let (h, s) = host(app, [0.1, 0.1], 1);
    call(app, "entity.patch", json!({"entity": p, "component": "core.Transform2D", "pointer": "/pos", "value": [0.1, 0.1 + TOP + 0.0035]}));
    step(app, 3);
    let j = connector(app, s);
    call(app, "entity.despawn", json!({"entity": s}));
    step(app, 1);
    assert_eq!(plug_state(app, p), (None, None, None));
    assert!(!alive(app, j), "the dock of a socket that went goes too");
    assert_eq!(said(&heard, "undocked").iter().map(|x| (x.1, x.2["why"].clone())).collect::<Vec<_>>(), vec![(p, json!("deleted"))]);
    assert_eq!(connectors(app), 0);
    let _ = h;
}

// ------------------------------------------------------------------------------------ the API

/// The methods refuse what they cannot do, with a hint, and change nothing.
#[test]
fn the_dock_methods_refuse_what_they_cannot_do() {
    let mut e = dock_engine("refuse", false);
    let app = &mut e.app;
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    let far = plug_at(app, [0.3, 0.1], 1, 0.0);
    let block = spawn(app, "block", [-0.2, 0.1], 1);
    let dead = spawn(app, "block", [-0.3, 0.1], 1);
    call(app, "build.delete", json!({"entity": dead}));
    step(app, 1);
    refused(app, "dock.info", json!({"entity": block}), codes::BAD_STATE);
    refused(app, "dock.info", json!({"entity": dead}), codes::NOT_FOUND);
    refused(app, "dock.list", json!({"limit": 0}), codes::INVALID_PARAMS);
    refused(app, "dock.list", json!({"docked": "yes"}), codes::INVALID_PARAMS);
    refused(app, "dock.plug", json!({"plug": far, "socket": s}), codes::BAD_STATE);
    refused(app, "dock.plug", json!({"plug": block, "socket": s}), codes::BAD_STATE);
    refused(app, "dock.plug", json!({"plug": p, "socket": block}), codes::BAD_STATE);
    refused(app, "dock.plug", json!({"plug": p, "socket": s}), codes::BAD_STATE);
    refused(app, "dock.plug", json!({"plug": dead, "socket": s}), codes::NOT_FOUND);
    refused(app, "dock.unplug", json!({}), codes::INVALID_PARAMS);
    refused(app, "dock.unplug", json!({"plug": far}), codes::BAD_STATE);
    refused(app, "dock.unplug", json!({"plug": p, "socket": h}), codes::BAD_STATE);
    refused(app, "dock.unplug", json!({"socket": block}), codes::BAD_STATE);
    refused(app, "dock.set", json!({"entity": s}), codes::INVALID_PARAMS);
    refused(app, "dock.set", json!({"entity": s, "armed": true}), codes::INVALID_PARAMS);
    refused(app, "dock.set", json!({"entity": p, "on": true}), codes::INVALID_PARAMS);
    for bad in [0.0, -1.0, 1.0e9] {
        refused(app, "dock.set", json!({"entity": s, "strength": bad}), codes::INVALID_PARAMS);
    }
    refused(app, "dock.set", json!({"entity": block, "on": true}), codes::BAD_STATE);
    refused(app, "dock.set", json!({"entity": s, "on": true, "x": 1}), codes::INVALID_PARAMS);
    // A plug fastened to another body is not moved alone.
    call(app, "dock.unplug", json!({"plug": p}));
    step(app, 1);
    let other = plug_at(app, [0.0, 0.2], 1, 0.0);
    let q = plug_at(app, [0.0065, 0.2], 1, 0.0);
    make(app, json!({"kind": "weld", "a": other, "b": q, "at": [0.00325, 0.2]}));
    let s2 = host(app, [0.1, 0.1], 1).1;
    let err = refused(app, "dock.plug", json!({"plug": q, "socket": s2}), codes::BAD_STATE);
    assert!(err.message.contains("fastened"), "{err:?}");
    // The list.
    let l = call(app, "dock.list", json!({}));
    assert_eq!((u(&l["socket_count"]), u(&l["plug_count"]), u(&l["docked"])), (2, 4, 0), "{l}");
}

// ------------------------------------------------------------------------------------ hostile data

/// Hostile `entity.set` on sockets and plugs: what a component cannot be is refused where it is
/// written (NaN local, zero or negative reach or strength, a bad tag, unknown fields); what
/// only the world can judge is repaired in the next tick with a warning, never a panic: a
/// socket whose host is dead or no part, a socket on a body, a plug on no body, a socket or a
/// plug naming a partner that does not name it back, a dock connector deleted by data.
#[test]
fn hostile_dock_data_is_refused_or_repaired_without_a_panic() {
    let mut e = dock_engine("hostile", false);
    let app = &mut e.app;
    let heard = ears(app, &["docked", "undocked"]);
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 3);
    let set = |app: &mut App, ent: Entity, c: &str, v: gv_core::Value| app.call("entity.set", json!({"entity": ent, "components": {c: v}}));
    for bad in [
        json!({"host": h, "local": [f64::NAN, 0.0], "accepts": "power"}),
        json!({"host": h, "local": [5.0, 0.0], "accepts": "power"}),
        json!({"host": h, "accepts": "power", "reach": 0.0}),
        json!({"host": h, "accepts": "power", "reach": -0.004}),
        json!({"host": h, "accepts": "power", "strength": 0.0}),
        json!({"host": h, "accepts": "power", "strength": -3.0}),
        json!({"host": h, "accepts": "power", "dir": [0.0, 0.0]}),
        json!({"host": h, "accepts": "Power"}),
        json!({"host": h, "accepts": ""}),
        json!({"host": h, "accepts": "power", "colour": 1}),
        json!({"accepts": "power"}),
    ] {
        let before = app.state_hash_hex();
        let r = set(app, s, "dock.Socket", bad.clone());
        assert!(r.is_err(), "{bad}: {r:?}");
        assert_eq!(app.state_hash_hex(), before, "{bad}: refused, nothing changed");
    }
    assert!(set(app, p, "dock.Plug", json!({"tag": "x y"})).is_err());
    // What the tick repairs.
    let block = spawn(app, "block", [-0.2, 0.1], 1);
    let dead = spawn(app, "block", [-0.3, 0.1], 1);
    call(app, "build.delete", json!({"entity": dead}));
    let post = post_at(app, [0.3, 0.3]);
    let spawn_socket = |app: &mut App, host: Entity| {
        ent(&call(app, "entity.spawn", json!({"components": {"dock.Socket": {"host": host, "accepts": "power"}}}))["entity"])
    };
    let on_dead = spawn_socket(app, dead);
    let on_post = spawn_socket(app, post);
    let on_itself = spawn_socket(app, h);
    call(app, "entity.patch", json!({"entity": on_itself, "component": "dock.Socket", "pointer": "/host", "value": on_itself}));
    call(app, "entity.set", json!({"entity": block, "components": {"dock.Socket": {"host": h, "accepts": "power"}}}));
    let not_body = ent(&call(app, "entity.spawn", json!({"components": {"dock.Plug": {"tag": "power"}}}))["entity"]);
    step(app, 1);
    for (what, x) in [("dead host", on_dead), ("host no part", on_post), ("its own host", on_itself)] {
        assert!(!alive(app, x), "{what}: the socket entity goes");
    }
    assert!(alive(app, block) && !app.world.has::<Socket>(block), "a socket on a body: the component goes, the body stays");
    assert!(alive(app, not_body) && !app.world.has::<dock::Plug>(not_body), "a plug on no body: the component goes");
    assert_eq!(pair(app, s).0, Some(p), "the real pair is untouched");
    // Partners that do not name each other back.
    heard.borrow_mut().clear();
    call(app, "entity.patch", json!({"entity": p, "component": "dock.Plug", "pointer": "/socket", "value": null}));
    step(app, 1);
    assert_eq!(pair(app, s), (None, None));
    assert_eq!(said(&heard, "undocked")[0].2["why"], "broken");
    assert_eq!(app.world.store::<Fastener>().iter().filter(|(_, f)| f.kind == FastenerKind::Dock).count(), 0, "its connector goes");
    call(app, "dock.plug", json!({"plug": p, "socket": s}));
    step(app, 2);
    let j = connector(app, s);
    heard.borrow_mut().clear();
    call(app, "entity.despawn", json!({"entity": j}));
    step(app, 1);
    assert_eq!(pair(app, s), (None, None));
    assert_eq!(said(&heard, "undocked")[0].2["why"], "broken");
    // A socket naming a plug that is not in it, and a plug naming a socket that is no socket.
    call(app, "entity.patch", json!({"entity": s, "component": "dock.Socket", "pointer": "/plug", "value": block}));
    call(app, "entity.patch", json!({"entity": p, "component": "dock.Plug", "pointer": "/socket", "value": block}));
    call(app, "entity.patch", json!({"entity": p, "component": "dock.Plug", "pointer": "/to", "value": post}));
    heard.borrow_mut().clear();
    step(app, 1);
    assert_eq!(pair(app, s).0, Some(p), "repaired, the plug in reach docks again");
    let whys: Vec<String> = said(&heard, "undocked").iter().map(|x| x.2["why"].as_str().unwrap().to_string()).collect();
    assert!(!whys.is_empty() && whys.iter().all(|w| w == "broken"), "{whys:?}");
    assert_eq!(app.world.store::<Fastener>().iter().filter(|(_, f)| f.kind == FastenerKind::Dock).count(), 1, "one connector: its own");
    // A dock connector made by data, between the host and another body: removed.
    let stray = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {
            "build.Fastener": {"kind": "dock"},
            "physics.Joint": {"a": h, "b": block, "kind": {"fixed": {"anchor_a": [0.0, 0.0], "anchor_b": [0.0, 0.0], "angle": 0.0}}}
        }}),
    )["entity"]);
    step(app, 1);
    assert!(!alive(app, stray), "a stray dock connector goes");
    assert_eq!(pair(app, s).0, Some(p));
    for _ in 0..30 {
        step(app, 1);
    }
    assert_eq!(app.last_panic, None);
    all_finite(app);
    // What is left is consistent: each docked socket and its plug name each other.
    for (x, sock) in app.world.store::<Socket>().iter() {
        if let Some(pl) = sock.plug {
            assert_eq!(app.world.get::<dock::Plug>(pl).and_then(|q| q.socket), Some(x));
        }
    }
    let warned = call(app, "log.tail", json!({"limit": 200}));
    eprintln!("HOSTILE warnings: {}", warned.to_string().matches("dock").count());
}

/// Every dock method given every kind of entity (and none) answers or refuses: never a panic,
/// nothing non-finite stored.
#[test]
fn dock_methods_given_any_entity_never_panic() {
    let mut e = dock_engine("any", false);
    let app = &mut e.app;
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 3);
    let j = connector(app, s);
    let post = post_at(app, [0.3, 0.3]);
    let free = plug_at(app, [0.2, 0.1], 1, 0.0);
    let gone = spawn(app, "block", [-0.3, 0.1], 1);
    call(app, "build.delete", json!({"entity": gone}));
    let who = [h, s, p, j, post, free, gone, Entity::from_bits(u64::MAX >> 1)];
    for x in who {
        for y in who {
            for (m, q) in [
                ("dock.info", json!({"entity": x})),
                ("dock.plug", json!({"plug": x, "socket": y})),
                ("dock.unplug", json!({"plug": x, "socket": y})),
                ("dock.unplug", json!({"socket": x})),
                ("dock.set", json!({"entity": x, "on": false, "strength": 3.0})),
                ("dock.set", json!({"entity": x, "armed": false})),
            ] {
                let image = app.snapshot().unwrap();
                let _ = app.call(m, q);
                assert_eq!(app.last_panic, None);
                step(app, 1);
                assert_eq!(app.last_panic, None, "{m} {x} {y}");
                app.restore(&image).unwrap();
            }
        }
    }
    all_finite(app);
}

#[test]
fn the_dock_rows_name_what_they_are() {
    let mut e = dock_engine("rows", false);
    let app = &mut e.app;
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 1);
    let p = plug_over(app, at, 1, 0.0005);
    step(app, 20);
    let j = connector(app, s);
    for x in [s, p, j] {
        let info = call(app, "dock.info", json!({"entity": x}));
        assert_eq!((info["socket"]["socket"].clone(), info["plug"]["plug"].clone()), (json!(s), json!(p)), "{x}: {info}");
        assert_eq!(info["socket"]["host"], json!(h));
        assert_eq!(info["socket"]["layer"], 1);
        assert!(info["nearest"].is_null());
    }
    let l = call(app, "dock.list", json!({"docked": true}));
    assert_eq!((u(&l["socket_count"]), u(&l["plug_count"]), u(&l["docked"])), (1, 1, 1), "{l}");
    let l = call(app, "dock.list", json!({"docked": false}));
    assert_eq!((u(&l["socket_count"]), u(&l["plug_count"])), (0, 0), "{l}");
    // The socket belongs to its host's machine, like a pin (a fixed host is no machine).
    let err = app.call("machine.info", json!({"entity": s})).unwrap_err();
    assert!(err.message.contains(&format!("{h} cannot move")), "{err:?}");
    call(app, "entity.patch", json!({"entity": h, "component": "physics.RigidBody", "pointer": "/kind", "value": "dynamic"}));
    step(app, 1);
    let m = call(app, "machine.info", json!({"entity": s}));
    let bodies: Vec<Entity> = m["bodies"].as_array().unwrap().iter().map(ent).collect();
    assert!(bodies.contains(&h), "{m}");
    let _ = PI;
}

/// A plug hanging from a socket under a block, asleep: its socket's strength set below what it
/// weighs (1.071 g: 1.05 mN in the workshop's gravity) lets it fall out in the next ticks,
/// `undocked {why: "pulled"}`. `dock.set` wakes the pair, as `joint.set` does: a dock that
/// sleeps is not read, and before it woke them the plug hung on at any strength (the session of
/// tests/dock_state.rs found it).
#[test]
fn a_strength_set_below_a_sleeping_plugs_weight_lets_it_fall() {
    let mut e = dock_engine("weaker", true);
    let app = &mut e.app;
    let heard = ears(app, &["undocked"]);
    let at = [0.0, 0.1];
    let (h, s) = host(app, at, 0);
    call(app, "entity.patch", json!({"entity": s, "component": "dock.Socket", "pointer": "/local", "value": [0.0, -TOP]}));
    call(app, "entity.patch", json!({"entity": s, "component": "dock.Socket", "pointer": "/dir", "value": [0.0, -1.0]}));
    let p = plug_at(app, [0.03, 0.1], 0, 0.0);
    call(app, "dock.plug", json!({"plug": p, "socket": s}));
    step(app, 1);
    assert_eq!(pair(app, s).0, Some(p), "docked under the block");
    let mut t = 0;
    while !sleeping(app, p) {
        step(app, 10);
        t += 10;
        assert!(t <= 1500, "the hanging plug sleeps");
    }
    let hung = pos(app, p);
    assert!(dist(hung, [at[0], at[1] - TOP]) < 1.0e-4, "it hangs at the socket's point: {hung:?}");
    step(app, 30);
    assert!(heard.borrow().is_empty(), "2 N holds it");
    call(app, "dock.set", json!({"entity": s, "strength": 0.0005}));
    step(app, 5);
    let out = said(&heard, "undocked");
    assert_eq!(
        out.iter().map(|x| (x.1, x.2["why"].clone())).collect::<Vec<_>>(),
        vec![(h, json!("pulled")), (p, json!("pulled"))],
        "{out:?}"
    );
    step(app, 30);
    assert!(pos(app, p)[1] < hung[1] - 0.005, "it falls: {:?}", pos(app, p));
    assert_eq!(pair(app, s), (None, None));
}
