//! The `power.*` methods (docs/systems/power.md, "API"). The reads answer from the components
//! (the devices' state is the last tick's solve) and the nets as they are joined now;
//! `power.set` and `power.wire` write state only (principle 5): the next tick solves, signals
//! and docks.
use super::{Load, Motor, Port, Source, Switch, Wire, emf, port_node, solve_net, topology, watched};
use crate::build::{self, Room, Rule};
use crate::connect::{self, RopePoint};
use crate::dock::{Plug, Socket, placed, seat_angle};
use crate::hand::Hand;
use crate::results;
use gv_core::{ApiError, App, Component, Deserialize, Entity, JsonSchema, Transform2D, World, json, spec};
use gv_physics::{PhysicsState, sync_world};

// ------------------------------------------------------------------------------------ params

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfoParams {
    /// A device (an entity with power.Source, Load, Motor or Switch: a battery, a lamp, a motor
    /// pin, a switch), a socket with a power.Port, a wire (power.Wire) or one of its plugs.
    entity: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NetsParams {
    /// The most nets listed (default 256, 1..=2048); `count` says how many there are.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2048))]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// The switch (an entity with power.Switch).
    switch: Entity,
    /// Closed (it joins its two nodes) or open. The next tick solves the nets, says `switched`
    /// and clicks. A switch a watch sets (a button, a fuse) is set again by the watch's next flip.
    closed: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WireParams {
    /// One socket (an entity with dock.Socket and power.Port), free and on.
    a: Entity,
    /// The other socket, free and on.
    b: Entity,
    /// Two free plug bodies to make the wire of ([a's, b's]): each is put at its seat, at
    /// rest. Give `plugs` or `kind`.
    #[serde(default)]
    plugs: Option<[Entity; 2]>,
    /// A part kind of one body with a dock.Plug of the sockets' tag (build.catalog): two are
    /// spawned at the seats.
    #[serde(default)]
    kind: Option<String>,
    /// Rope beyond taut, m (0..=1, default 0.01).
    #[serde(default)]
    slack: Option<f32>,
}

// ------------------------------------------------------------------------------------ rows

/// A net as the methods show it, solved now (the devices' charges as they are, the motors'
/// speeds as physics has them).
pub(crate) fn net_row(world: &World, st: &PhysicsState, net: &super::Net) -> results::PowerNet {
    let s = solve_net(world, st, net);
    let drawn: f64 = s.loads.iter().sum::<f64>() + s.motors.iter().map(|m| m.1.max(0.0)).sum::<f64>();
    results::PowerNet {
        net: net.id,
        volts: s.volts,
        live: s.live,
        current: drawn,
        nodes: net.nodes.clone(),
        sources: net.sources.iter().map(|x| x.0).collect(),
        loads: net.loads.iter().map(|x| x.0).collect(),
        motors: net.motors.iter().map(|x| x.0).collect(),
        wires: net.wires.clone(),
        switches: net.switches.clone(),
    }
}

/// The wire whose plug `p` is, when one is (the lowest such wire).
fn wire_of_plug(world: &World, p: Entity) -> Option<Entity> {
    let mut v: Vec<Entity> = world.store::<Wire>().iter().filter(|(_, w)| w.a == p || w.b == p).map(|(e, _)| e).collect();
    v.sort_unstable();
    v.first().copied()
}

fn not_power(method: &str, e: Entity) -> ApiError {
    ApiError::bad_state(format!("{method}: {e} is no power device, port, wire or plug of one"))
        .hint("power.nets lists the nets with their devices, wires and switches; entity.set puts power.Source, Load, Motor, Switch, Port or Wire on an entity")
}

// ------------------------------------------------------------------------------------ methods

fn info(app: &mut App, p: InfoParams) -> Result<results::PowerInfo, ApiError> {
    const M: &str = "power.info";
    let w = &app.world;
    if !w.is_alive(p.entity) {
        return Err(ApiError::not_found("entity", p.entity).hint("power.nets lists the devices"));
    }
    let e = p.entity;
    let (source, load, motor, switch, port, wire_here) = (
        w.get_cloned::<Source>(e),
        w.get_cloned::<Load>(e),
        w.get_cloned::<Motor>(e),
        w.get_cloned::<Switch>(e),
        w.get_cloned::<Port>(e),
        w.get_cloned::<Wire>(e),
    );
    let wire_e = if wire_here.is_some() {
        Some(e)
    } else if w.has::<Plug>(e) {
        wire_of_plug(w, e)
    } else {
        None
    };
    let wire = wire_e.and_then(|x| w.get_cloned::<Wire>(x));
    // The node it is on.
    let node = source
        .as_ref()
        .map(|x| x.node)
        .or(load.as_ref().map(|x| x.node))
        .or(motor.as_ref().map(|x| x.node))
        .or(switch.as_ref().map(|x| x.a))
        .or(port.as_ref().map(|x| x.node))
        .or(wire_e);
    let Some(node) = node else { return Err(not_power(M, e)) };
    let topo = topology(w);
    let st = w.resource::<PhysicsState>();
    let net = topo.net_of(node).map(|n| net_row(w, &st, n));
    // A switch's other side, when open: its own net.
    let other = switch.as_ref().filter(|s| !s.closed).and_then(|s| topo.net_of(s.b)).map(|n| net_row(w, &st, n));
    drop(st);
    Ok(results::PowerInfo {
        entity: e,
        emf: source.as_ref().map(|x| emf(x.voltage, x.charge, x.capacity)),
        watched: switch.is_some() && watched(w, e),
        source,
        load,
        motor,
        switch,
        port,
        wire_entity: wire_e,
        plug_ports: wire.as_ref().map(|x| [port_node(w, x.a), port_node(w, x.b)]),
        wire,
        net,
        other,
    })
}

fn nets(app: &mut App, p: NetsParams) -> Result<results::PowerNets, ApiError> {
    let limit = p.limit.unwrap_or(256);
    if !(1..=2048).contains(&limit) {
        return Err(ApiError::invalid(format!("power.nets: limit {limit} must be within 1..=2048")).hint("leave it out for 256"));
    }
    let w = &app.world;
    let topo = topology(w);
    let st = w.resource::<PhysicsState>();
    let rows: Vec<results::PowerNet> = topo.nets.iter().take(limit).map(|n| net_row(w, &st, n)).collect();
    Ok(results::PowerNets {
        count: topo.nets.len(),
        nets: rows,
        sources: w.store::<Source>().len(),
        loads: w.store::<Load>().len(),
        motors: w.store::<Motor>().len(),
        switches: w.store::<Switch>().len(),
        wires: w.store::<Wire>().len(),
    })
}

fn set(app: &mut App, p: SetParams) -> Result<results::PowerSet, ApiError> {
    const M: &str = "power.set";
    if !app.world.is_alive(p.switch) {
        return Err(ApiError::not_found("switch", p.switch).hint("power.nets lists the switches of each net; power.info reads one"));
    }
    let Some(was) = app.world.get::<Switch>(p.switch).map(|s| s.closed) else {
        return Err(ApiError::bad_state(format!("{M}: {} is no switch", p.switch))
            .hint("a switch is an entity with power.Switch {a, b, closed}: entity.set puts one on"));
    };
    if was != p.closed
        && let Some(mut s) = app.world.get_mut::<Switch>(p.switch)
    {
        s.closed = p.closed;
    }
    let watched = watched(&app.world, p.switch);
    let note = match (was == p.closed, watched) {
        (true, _) => format!("switch {} is {} already", p.switch, if was { "closed" } else { "open" }),
        (false, false) => {
            format!("switch {} {}: the next tick solves the nets and says switched", p.switch, if p.closed { "closed" } else { "opened" })
        }
        (false, true) => format!(
            "switch {} {}; its watch sets it again when it next flips (sense.info)",
            p.switch,
            if p.closed { "closed" } else { "opened" }
        ),
    };
    Ok(results::PowerSet { switch: p.switch, closed: p.closed, was, watched, note })
}

/// Why socket `s` cannot take a new wire's plug: None when it can.
fn socket_refusal(world: &World, s: Entity) -> Option<(String, String)> {
    let Some(x) = world.get::<Socket>(s).map(|x| x.clone()) else {
        return Some((
            format!("{s} is no socket"),
            "a wire goes between sockets (entities with dock.Socket and power.Port): dock.list lists them".into(),
        ));
    };
    if !world.has::<Port>(s) {
        return Some((
            format!("socket {s} has no power.Port"),
            "entity.set power.Port {node} on it first: the node its device stands on".into(),
        ));
    }
    if let Some(p) = x.plug {
        return Some((
            format!("socket {s} holds plug {p}"),
            format!("dock.unplug {{\"socket\": \"{s}\"}} first; it comes out in the next tick"),
        ));
    }
    if !x.on {
        return Some((format!("socket {s} is off"), format!("dock.set {{\"entity\": \"{s}\", \"on\": true}} first")));
    }
    if placed(world, &x).is_none() {
        return Some((format!("socket {s} has no place (its host has no pose)"), "give its host a pose first".into()));
    }
    None
}

/// Why plug `p` cannot be a new wire's end at socket `s`: None when it can.
fn plug_refusal(world: &World, p: Entity, s: Entity) -> Option<(String, String)> {
    let Some(x) = world.get::<Plug>(p).map(|x| x.clone()) else {
        return Some((format!("{p} is no plug"), "a plug is a body with dock.Plug: dock.list lists them".into()));
    };
    if let Some(other) = x.socket {
        return Some((format!("plug {p} is docked in {other}"), format!("dock.unplug {{\"plug\": \"{p}\"}} first")));
    }
    if let Some(w) = wire_of_plug(world, p) {
        return Some((format!("plug {p} is an end of wire {w}"), "use another plug, or build.delete that wire's rope first".into()));
    }
    let accepts = world.get::<Socket>(s).map(|x| x.accepts.clone()).unwrap_or_default();
    if x.tag != accepts {
        return Some((format!("socket {s} accepts \"{accepts}\" and plug {p} is \"{}\"", x.tag), "use plugs of the sockets' tag".into()));
    }
    if world.store::<Hand>().iter().any(|(_, h)| h.grip.as_ref().is_some_and(|g| g.target == p)) {
        return Some((format!("a hand holds plug {p}"), "let go first (hand.grab {on: false})".into()));
    }
    if build::connected_set(world, p, Rule::Fastened).bodies.len() > 1 {
        return Some((format!("plug {p} is fastened to other bodies"), "use a free plug".into()));
    }
    if !build::is_dynamic(world, p) {
        return Some((format!("plug {p} cannot move"), "use a plug that can move (a dynamic body)".into()));
    }
    None
}

/// The tag of the plugs a kind of one body makes, from its file.
fn kind_tag(app: &App, method: &str, kind: &str) -> Result<String, ApiError> {
    let k = build::kind(app, method, kind)?;
    let tag = match (&k.source, &k.machine) {
        (crate::catalog::Source::Prefab { prefab, .. }, None) => prefab
            .entities
            .first()
            .and_then(|e| e.components.get(Plug::NAME))
            .and_then(|p| p.get("tag"))
            .and_then(|t| t.as_str())
            .map(String::from),
        _ => None,
    };
    tag.ok_or_else(|| {
        ApiError::bad_state(format!("{method}: kind {kind} makes no plug (a part of one body with dock.Plug)"))
            .hint("build.catalog lists the kinds; give two free plug bodies as `plugs` instead")
    })
}

/// `power.wire`: two plugs at the seats of sockets `a` and `b`, a rope between them with a
/// `power.Wire` on it, the plugs asked in: the next tick docks them (`docked`, the effect).
fn wire(app: &mut App, p: WireParams) -> Result<results::PowerWire, ApiError> {
    const M: &str = "power.wire";
    let w = &app.world;
    for e in [p.a, p.b] {
        if !w.is_alive(e) {
            return Err(ApiError::not_found("socket", e).hint("dock.list lists the sockets"));
        }
    }
    if p.a == p.b {
        return Err(ApiError::invalid(format!("{M}: a and b are both {}", p.a)).hint("a wire goes between two sockets"));
    }
    for s in [p.a, p.b] {
        if let Some((why, hint)) = socket_refusal(w, s) {
            return Err(ApiError::bad_state(format!("{M}: {why}")).hint(hint));
        }
    }
    let slack = p.slack.unwrap_or(0.01);
    if !(slack.is_finite() && (0.0..=connect::MAX_ROPE).contains(&slack)) {
        return Err(ApiError::invalid(format!("{M}: slack {slack} must be within 0..={} m", connect::MAX_ROPE))
            .hint("rope beyond taut, m: e.g. 0.01"));
    }
    // Both are placed sockets (socket_refusal said so).
    let seat = |s: Entity| {
        let x = w.get_cloned::<Socket>(s)?;
        let (at, _, _) = placed(w, &x)?;
        let host = build::pose(w, x.host).unwrap_or_default();
        Some(((at, host.rot + seat_angle(x.dir), build::layer_of(w, x.host).unwrap_or(0)), x))
    };
    let (Some((seat_a, sa)), Some((seat_b, sb))) = (seat(p.a), seat(p.b)) else {
        return Err(ApiError::bad_state(format!("{M}: a socket has no place")).hint("dock.info says where a socket is"));
    };
    let taut = build::dist(seat_a.0, seat_b.0);
    if taut + slack > connect::MAX_ROPE {
        return Err(ApiError::bad_state(format!("{M}: the wire would be {:.3} m, at most {} m", taut + slack, connect::MAX_ROPE))
            .hint("sockets nearer each other, or less slack"));
    }
    let (have_c, have_p) = (build::connectors(w), w.store::<build::Part>().len());
    // The rope and the two docks.
    if have_c + 3 > build::MAX_CONNECTORS {
        return Err(ApiError::bad_state(format!("{M}: the workshop has {have_c} connectors of {}: a wire takes 3", build::MAX_CONNECTORS))
            .hint("delete connectors first (build.delete)"));
    }
    let plugs = match (p.plugs, &p.kind) {
        (Some(pl), None) => {
            if pl[0] == pl[1] {
                return Err(ApiError::invalid(format!("{M}: plugs are both {}", pl[0])).hint("a wire has two plugs"));
            }
            for (pe, s) in [(pl[0], p.a), (pl[1], p.b)] {
                if !w.is_alive(pe) {
                    return Err(ApiError::not_found("plug", pe).hint("dock.list lists the plugs"));
                }
                if let Some((why, hint)) = plug_refusal(w, pe, s) {
                    return Err(ApiError::bad_state(format!("{M}: {why}")).hint(hint));
                }
            }
            None
        }
        (None, Some(kind)) => {
            let tag = kind_tag(app, M, kind)?;
            for (s, x) in [(p.a, &sa), (p.b, &sb)] {
                if x.accepts != tag {
                    return Err(ApiError::bad_state(format!(
                        "{M}: socket {s} accepts \"{}\" and kind {kind} makes \"{tag}\" plugs",
                        x.accepts
                    ))
                    .hint("a kind whose plug has the sockets' tag (build.catalog)"));
                }
            }
            if have_p + 2 > build::MAX_PARTS {
                return Err(ApiError::bad_state(format!("{M}: the workshop is full ({have_p} of {} parts)", build::MAX_PARTS))
                    .hint("delete parts first, or give two free plugs as `plugs`"));
            }
            Some(kind.clone())
        }
        _ => {
            return Err(ApiError::invalid(format!("{M}: give `plugs` (two free plug bodies) or `kind` (a plug kind to spawn two of)"))
                .hint("e.g. {\"a\": \"20v0\", \"b\": \"23v0\", \"plugs\": [\"22v0\", \"24v0\"]}"));
        }
    };
    // Made only now: nothing above changed the world.
    let (pa, pb, spawned) = match (plugs, p.plugs) {
        (Some(kind), _) => {
            let a = build::spawn(app, &kind, seat_a.0, seat_a.1, seat_a.2, None, Room::Authored)?[0];
            let b = match build::spawn(app, &kind, seat_b.0, seat_b.1, seat_b.2, None, Room::Authored) {
                Ok(v) => v[0],
                Err(e) => {
                    build::delete(app, a);
                    return Err(e);
                }
            };
            (a, b, true)
        }
        (None, Some(pl)) => {
            for (pe, (at, rot, _)) in [(pl[0], seat_a), (pl[1], seat_b)] {
                app.world.insert(pe, Transform2D { pos: at, rot });
            }
            sync_world(&mut app.world);
            for pe in pl {
                app.call("physics.set_velocity", json!({"entity": pe, "linvel": [0.0, 0.0], "angvel": 0.0}))?;
            }
            (pl[0], pl[1], false)
        }
        _ => unreachable!(),
    };
    let rope =
        connect::rope(app, RopePoint::On { at: seat_a.0, body: Some(pa) }, RopePoint::On { at: seat_b.0, body: Some(pb) }, &[], slack);
    let rope = match rope {
        Ok(r) => r,
        Err(e) => {
            if spawned {
                build::delete(app, pa);
                build::delete(app, pb);
            }
            return Err(e);
        }
    };
    let cable: Entity = serde_json::from_value(rope["cable"].clone()).map_err(|e| ApiError::internal(format!("{M}: {e}")))?;
    app.world.insert(cable, Wire { a: pa, b: pb, current: 0.0 });
    for (pe, s) in [(pa, p.a), (pb, p.b)] {
        if let Some(mut x) = app.world.get_mut::<Plug>(pe) {
            x.to = Some(s);
            x.from = None;
        }
    }
    sync_world(&mut app.world);
    let length = rope["length"].as_f64().unwrap_or(0.0) as f32;
    Ok(results::PowerWire {
        wire: cable,
        plugs: [pa, pb],
        sockets: [p.a, p.b],
        length,
        spawned,
        note: format!("wire {cable}: {:.0} mm between sockets {} and {}; its plugs dock in the next tick", length * 1000.0, p.a, p.b),
    })
}

// ------------------------------------------------------------------------------------ register

pub fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "power.info",
        spec(
            "power",
            "A battery, lamp, motor pin, switch, port, wire or wire plug: its power components and its net solved now (volts, devices)",
        )
        .returns::<results::PowerInfo>()
        .example(json!({"entity": "50v0"})),
        info,
    );
    api.add(
        "power.nets",
        spec(
            "power",
            "The circuits: each net's volts, current drawn, nodes, sources, loads, motors, wires and closed switches, solved now",
        )
        .returns::<results::PowerNets>()
        .example(json!({})),
        nets,
    );
    api.add(
        "power.set",
        spec("power", "Close or open a switch; the next tick solves the nets and says switched")
            .mutates()
            .returns::<results::PowerSet>()
            .example(json!({"switch": "53v0", "closed": true})),
        set,
    );
    api.add(
        "power.wire",
        spec("power", "A wire between two free sockets with ports: two plugs (given, or spawned of a kind) at their seats, a rope, power.Wire; they dock next tick")
            .mutates()
            .returns::<results::PowerWire>()
            .example(json!({"a": "54v0", "b": "56v0", "plugs": ["55v0", "57v0"]})),
        wire,
    );
}
