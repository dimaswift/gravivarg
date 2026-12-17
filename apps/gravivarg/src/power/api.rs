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
    /// Two free plug bodies ([a's, b's]), each put at its seat, at rest: two loose plugs (a rope
    /// is made between them) or the two plugs of one wire that is plugged in nowhere (its own
    /// cable, which must reach). Give `plugs` or `kind`.
    #[serde(default)]
    plugs: Option<[Entity; 2]>,
    /// A kind of the catalog (build.catalog) whose plugs have the sockets' tag: a part of one
    /// body with dock.Plug (two are spawned at the seats and a rope made between them), or a
    /// whole wire (two plug bodies and a cable with power.Wire: one is spawned, its plugs put at
    /// the seats; its cable must reach).
    #[serde(default)]
    kind: Option<String>,
    /// Rope beyond taut, m (0..=1, default 0.01), for a rope this call makes; a wire that has a
    /// cable keeps its own length.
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

/// Why plug `p` cannot be a wire's end at socket `s`: None when it can. `own`: the wire whose
/// two plugs were given (its ends may be).
fn plug_refusal(world: &World, p: Entity, s: Entity, own: Option<Entity>) -> Option<(String, String)> {
    let Some(x) = world.get::<Plug>(p).map(|x| x.clone()) else {
        return Some((format!("{p} is no plug"), "a plug is a body with dock.Plug: dock.list lists them".into()));
    };
    if let Some(other) = x.socket {
        return Some((format!("plug {p} is docked in {other}"), format!("dock.unplug {{\"plug\": \"{p}\"}} first")));
    }
    if let Some(w) = wire_of_plug(world, p).filter(|w| Some(*w) != own) {
        return Some((
            format!("plug {p} is an end of wire {w}, and the other plug given is not"),
            "give both plugs of that wire (its own cable joins them), or two loose plugs; build.delete the wire's rope to free its plugs"
                .into(),
        ));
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

/// What a kind of the catalog makes for a wire, read from its file (by what it is, never by
/// its name).
#[derive(Clone, Debug, PartialEq)]
enum Makes {
    /// A part of one body with dock.Plug of this tag: two are spawned and a rope made between.
    Plugs(String),
    /// A whole wire: a kind of two bodies, both plugs of this tag, and a cable of `length` m
    /// between them with power.Wire (no socket, no root): one is spawned.
    Wire { tag: String, length: f32 },
}

impl Makes {
    fn tag(&self) -> &str {
        match self {
            Makes::Plugs(t) | Makes::Wire { tag: t, .. } => t,
        }
    }
}

fn makes(k: &crate::catalog::KindDef) -> Option<Makes> {
    let crate::catalog::Source::Prefab { prefab, .. } = &k.source else { return None };
    let tag = |e: &gv_assets::scene::ResolvedEntity| {
        e.components.get(Plug::NAME).and_then(|p| p.get("tag")).and_then(|t| t.as_str()).map(String::from)
    };
    let Some(m) = &k.machine else { return prefab.entities.first().and_then(tag).map(Makes::Plugs) };
    let tags: Vec<String> = m.bodies.iter().filter_map(|i| prefab.entities.get(*i)).filter_map(tag).collect();
    let wires: Vec<&gv_assets::scene::ResolvedEntity> = prefab.entities.iter().filter(|e| e.components.contains_key(Wire::NAME)).collect();
    let sockets = prefab.entities.iter().any(|e| e.components.contains_key(Socket::NAME));
    if m.bodies.len() != 2 || tags.len() != 2 || tags[0] != tags[1] || wires.len() != 1 || sockets || m.root.is_some() {
        return None;
    }
    let length = wires[0].components.get("build.Cable").and_then(|c| c.get("length")).and_then(|l| l.as_f64())?;
    (length.is_finite() && length > 0.0).then(|| Makes::Wire { tag: tags[0].clone(), length: length as f32 })
}

/// The hint of a kind refused: the kinds of the catalog that make plugs a socket accepting
/// `tag` takes.
fn kinds_for(app: &App, tag: &str) -> String {
    let fit: Vec<String> = crate::catalog::catalog(app, "power.wire")
        .map(|cat| {
            cat.kinds()
                .iter()
                .filter_map(|k| match makes(k)? {
                    Makes::Plugs(t) if t == tag => Some(format!("{} (a plug: two are spawned)", k.name)),
                    Makes::Wire { tag: t, length } if t == tag => Some(format!("{} (a whole wire, {:.0} mm)", k.name, length * 1000.0)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    if fit.is_empty() {
        format!("no kind of the catalog makes \"{tag}\" plugs: give two free plugs as `plugs`")
    } else {
        format!("kinds that make \"{tag}\" plugs: {}; or give two free plugs (or a free wire's two plugs) as `plugs`", fit.join(", "))
    }
}

/// The wire whose two plugs `pl` are (in either order), with its cable's length, m.
fn one_wire(world: &World, pl: [Entity; 2]) -> Option<(Entity, f32)> {
    let w = wire_of_plug(world, pl[0])?;
    let x = world.get::<Wire>(w)?;
    if !((x.a == pl[0] && x.b == pl[1]) || (x.a == pl[1] && x.b == pl[0])) {
        return None;
    }
    let length = world.get::<connect::Cable>(w).map(|c| c.length)?;
    Some((w, length))
}

/// Plug `pe` put at a seat (point, angle, layer), at rest, drawn on that layer.
fn put_at(app: &mut App, pe: Entity, (at, rot, layer): ([f32; 2], f32, i32)) -> Result<(), ApiError> {
    app.world.insert(pe, Transform2D { pos: at, rot });
    if build::layer_of(&app.world, pe) != Some(layer) {
        app.world.insert(pe, gv_physics::DepthLayer { index: layer });
        if let Some(mut v) = app.world.get_mut::<gv_render::Visual>(pe) {
            v.z = build::layer_z(layer);
        }
    }
    sync_world(&mut app.world);
    app.call("physics.set_velocity", json!({"entity": pe, "linvel": [0.0, 0.0], "angvel": 0.0}))?;
    Ok(())
}

/// How `power.wire` makes its wire.
enum Way {
    /// Two loose plugs given: a rope is made.
    Loose([Entity; 2]),
    /// The two plugs of a wire given: its cable (entity, length m) joins them.
    Own([Entity; 2], Entity, f32),
    /// Two plugs of a kind of one body spawned: a rope is made.
    Spawn(String),
    /// A whole wire of a kind spawned: its cable of this length, m.
    Whole(String, f32),
}

/// How deep another body may reach into a plug at its seat before `power.wire` refuses it, m: a
/// touch and the slop of contacts do not count.
const SEAT_DEPTH: f32 = 0.0005;

/// Half extents of a plug from a collider shape (`physics.Collider.shape` as JSON): a box, or a
/// circle as its square. None for other shapes: the seat is not checked.
fn half_of_shape(shape: &gv_core::Value) -> Option<[f32; 2]> {
    let num = |v: &gv_core::Value| v.as_f64().map(|x| x as f32).filter(|x| x.is_finite() && *x > 0.0);
    if let Some(h) = shape.get("cuboid").and_then(|c| c.get("half_extents")) {
        return Some([num(h.get(0)?)?, num(h.get(1)?)?]);
    }
    let r = num(shape.get("circle")?.get("radius")?)?;
    Some([r, r])
}

/// Half extents of the plug `power.wire` puts at seat `i` (0: a, 1: b).
fn plug_half(app: &App, way: &Way, i: usize) -> Option<[f32; 2]> {
    let of_kind = |kind: &str, i: usize| {
        let k = build::kind(app, "power.wire", kind).ok()?;
        let crate::catalog::Source::Prefab { prefab, .. } = &k.source else { return None };
        let plugs: Vec<&gv_assets::scene::ResolvedEntity> =
            prefab.entities.iter().filter(|e| e.components.contains_key(Plug::NAME)).collect();
        let e = plugs.get(i.min(plugs.len().saturating_sub(1)))?;
        half_of_shape(e.components.get("physics.Collider")?.get("shape")?)
    };
    match way {
        Way::Loose(pl) | Way::Own(pl, ..) => {
            let shape = serde_json::to_value(&app.world.get::<gv_physics::Collider>(pl[i])?.shape).ok()?;
            half_of_shape(&shape)
        }
        Way::Spawn(kind) => of_kind(kind, 0),
        Way::Whole(kind, _) => of_kind(kind, i),
    }
}

/// Bodies that reach more than [`SEAT_DEPTH`] into a plug of half extents `half` put at
/// `seat` (point, angle, layer), but those in `exclude` and ropes (they give way), in entity
/// order.
fn seat_blockers(app: &mut App, (at, rot, layer): ([f32; 2], f32, i32), half: [f32; 2], exclude: &[Entity]) -> Vec<Entity> {
    sync_world(&mut app.world);
    let st = app.world.resource::<PhysicsState>();
    let q = gv_physics::layers::CircleQuery { layer: Some(layer), layered_only: false, mask: Some(!2), exclude, sensors: false };
    gv_physics::layers::box_hits(&st, at, half, rot, SEAT_DEPTH, &q)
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
    let tag_of = |x: &Socket| x.accepts.clone();
    let way = match (p.plugs, &p.kind) {
        (Some(pl), None) => {
            if pl[0] == pl[1] {
                return Err(ApiError::invalid(format!("{M}: plugs are both {}", pl[0])).hint("a wire has two plugs"));
            }
            for pe in pl {
                if !w.is_alive(pe) {
                    return Err(ApiError::not_found("plug", pe).hint("dock.list lists the plugs"));
                }
            }
            let own = one_wire(w, pl);
            for (pe, s) in [(pl[0], p.a), (pl[1], p.b)] {
                if let Some((why, hint)) = plug_refusal(w, pe, s, own.map(|o| o.0)) {
                    return Err(ApiError::bad_state(format!("{M}: {why}")).hint(hint));
                }
            }
            match own {
                Some((cable, length)) => Way::Own(pl, cable, length),
                None => Way::Loose(pl),
            }
        }
        (None, Some(kind)) => {
            let k = build::kind(app, M, kind)?;
            let Some(made) = makes(&k) else {
                return Err(ApiError::bad_state(format!(
                    "{M}: kind {kind} makes no plug (a part of one body with dock.Plug, or a whole wire: two plugs and a cable with power.Wire)"
                ))
                .hint(kinds_for(app, &tag_of(&sa))));
            };
            for (s, x) in [(p.a, &sa), (p.b, &sb)] {
                if x.accepts != made.tag() {
                    return Err(ApiError::bad_state(format!(
                        "{M}: socket {s} accepts \"{}\" and kind {kind} makes \"{}\" plugs",
                        x.accepts,
                        made.tag()
                    ))
                    .hint(kinds_for(app, &x.accepts)));
                }
            }
            if have_p + 2 > build::MAX_PARTS {
                return Err(ApiError::bad_state(format!("{M}: the workshop is full ({have_p} of {} parts)", build::MAX_PARTS))
                    .hint("delete parts first, or give two free plugs as `plugs`"));
            }
            match made {
                Makes::Plugs(_) => Way::Spawn(kind.clone()),
                Makes::Wire { length, .. } => Way::Whole(kind.clone(), length),
            }
        }
        _ => {
            return Err(ApiError::invalid(format!(
                "{M}: give `plugs` (two free plugs, or the two plugs of a free wire) or `kind` (a plug kind to spawn two of, or a wire kind to spawn one of)"
            ))
            .hint(format!("e.g. {{\"a\": \"20v0\", \"b\": \"23v0\", \"plugs\": [\"22v0\", \"24v0\"]}}; {}", kinds_for(app, &tag_of(&sa)))));
        }
    };
    // A wire that has its cable: it must reach between the seats, and keeps its length.
    let cable_length = match &way {
        Way::Own(_, _, l) | Way::Whole(_, l) => Some(*l),
        _ => None,
    };
    if let Some(length) = cable_length {
        if p.slack.is_some() {
            return Err(ApiError::invalid(format!(
                "{M}: slack is the length of a rope this call makes; this wire has its cable ({:.3} m)",
                length
            ))
            .hint("leave slack out"));
        }
        let ties = match &way {
            Way::Own(pl, cable, _) => {
                let c = w.get_cloned::<connect::Cable>(*cable);
                let local =
                    |pe: Entity| c.as_ref().and_then(|c| c.ties.iter().find(|t| t.body == pe).map(|t| t.local)).unwrap_or([0.0, 0.0]);
                [local(pl[0]), local(pl[1])]
            }
            Way::Whole(kind, _) => whole_ties(build::kind(app, M, kind)?.as_ref()),
            _ => [[0.0, 0.0]; 2],
        };
        let at = |seat: ([f32; 2], f32, i32), l: [f32; 2]| build::to_world(&Transform2D { pos: seat.0, rot: seat.1 }, l);
        let reach = build::dist(at(seat_a, ties[0]), at(seat_b, ties[1]));
        if reach > length + 1e-4 {
            return Err(ApiError::bad_state(format!(
                "{M}: its cable is {:.3} m and its ends would be {:.3} m apart at the sockets' seats",
                length, reach
            ))
            .hint("move the sockets nearer each other; or a longer wire: build.delete a wire's rope (build.spawn's names.cable) to free its two plugs, then power.wire {a, b, plugs: [names.plug_a, names.plug_b]} makes a rope up to 1 m between them (or kind: a plug kind, whose two plugs get such a rope)")
            .with("length", json!(length))
            .with("apart", json!(reach)));
        }
    }
    // A rope (made here or the whole wire's) and the two docks; a wire that is given has its rope.
    let need = if matches!(way, Way::Own(..)) { 2 } else { 3 };
    if have_c + need > build::MAX_CONNECTORS {
        return Err(ApiError::bad_state(format!(
            "{M}: the workshop has {have_c} connectors of {}: a wire takes {need}",
            build::MAX_CONNECTORS
        ))
        .hint("delete connectors first (build.delete)"));
    }
    // A plug put at a seat that a body of its layer covers is pushed out of the socket in the
    // first tick and never docks: refused, as a spawn without room is (the agent session over
    // the use cases wired a battery whose terminal the motor it stood under covered).
    for (i, (seat, s, x)) in [(seat_a, p.a, &sa), (seat_b, p.b, &sb)].into_iter().enumerate() {
        let Some(half) = plug_half(app, &way, i) else { continue };
        let mut exclude = vec![x.host];
        if let Way::Loose(pl) | Way::Own(pl, ..) = &way {
            exclude.extend(pl);
        }
        let blocked_by = seat_blockers(app, seat, half, &exclude);
        if !blocked_by.is_empty() {
            let names: Vec<String> = blocked_by
                .iter()
                .map(|e| app.world.get::<gv_core::Name>(*e).map_or_else(|| e.to_string(), |n| format!("{} {e}", n.0)))
                .collect();
            return Err(ApiError::bad_state(format!(
                "{M}: the seat of socket {s} is inside {} on layer {}: a plug there would be pushed out at once and never dock",
                names.join(", "),
                seat.2
            ))
            .hint(format!(
                "move what covers the socket (blocked_by) or the device of socket {s} (machine.move, editor.move), then wire again"
            ))
            .with("blocked_by", json!(blocked_by))
            .with("socket", json!(s)));
        }
    }
    // Made only now: nothing above changed the world.
    let (pa, pb, spawned, cable, length) = match way {
        Way::Spawn(kind) => {
            let a = build::spawn(app, &kind, seat_a.0, seat_a.1, seat_a.2, None, Room::Authored)?[0];
            let b = match build::spawn(app, &kind, seat_b.0, seat_b.1, seat_b.2, None, Room::Authored) {
                Ok(v) => v[0],
                Err(e) => {
                    build::delete(app, a);
                    return Err(e);
                }
            };
            let (cable, length) = rope_between(app, M, (a, seat_a.0), (b, seat_b.0), slack, true)?;
            (a, b, true, cable, length)
        }
        Way::Loose(pl) => {
            for (pe, (at, rot, _)) in [(pl[0], seat_a), (pl[1], seat_b)] {
                app.world.insert(pe, Transform2D { pos: at, rot });
            }
            sync_world(&mut app.world);
            for pe in pl {
                app.call("physics.set_velocity", json!({"entity": pe, "linvel": [0.0, 0.0], "angvel": 0.0}))?;
            }
            let (cable, length) = rope_between(app, M, (pl[0], seat_a.0), (pl[1], seat_b.0), slack, false)?;
            (pl[0], pl[1], false, cable, length)
        }
        Way::Own(pl, cable, length) => {
            put_at(app, pl[0], seat_a)?;
            put_at(app, pl[1], seat_b)?;
            (pl[0], pl[1], false, cable, length)
        }
        Way::Whole(kind, length) => {
            let mid = [(seat_a.0[0] + seat_b.0[0]) * 0.5, (seat_a.0[1] + seat_b.0[1]) * 0.5];
            let made = build::spawn(app, &kind, mid, 0.0, seat_a.2, None, Room::Authored)?;
            let found = made.iter().find_map(|e| app.world.get::<Wire>(*e).map(|x| (*e, x.a, x.b)));
            let Some((cable, a, b)) = found else {
                for e in made.iter().rev() {
                    build::delete(app, *e);
                }
                return Err(ApiError::internal(format!("{M}: kind {kind} made no power.Wire")));
            };
            put_at(app, a, seat_a)?;
            put_at(app, b, seat_b)?;
            (a, b, true, cable, length)
        }
    };
    for (pe, s) in [(pa, p.a), (pb, p.b)] {
        if let Some(mut x) = app.world.get_mut::<Plug>(pe) {
            x.to = Some(s);
            x.from = None;
        }
    }
    if cable_length.is_some() {
        // A cable that was there: drawn between its plugs where they are now.
        connect::draw_cables(app);
    }
    sync_world(&mut app.world);
    Ok(results::PowerWire {
        wire: cable,
        plugs: [pa, pb],
        sockets: [p.a, p.b],
        length,
        spawned,
        note: format!("wire {cable}: {:.0} mm between sockets {} and {}; its plugs dock in the next tick", length * 1000.0, p.a, p.b),
    })
}

/// The local points of a whole wire's cable on its plugs ([`Makes::Wire`]), [its `a`'s, its
/// `b`'s], from the kind's file ([0, 0] where it says none).
fn whole_ties(k: &crate::catalog::KindDef) -> [[f32; 2]; 2] {
    let crate::catalog::Source::Prefab { prefab, .. } = &k.source else { return [[0.0, 0.0]; 2] };
    let Some(c) = prefab.entities.iter().find(|e| e.components.contains_key(Wire::NAME)) else { return [[0.0, 0.0]; 2] };
    let wire = c.components.get(Wire::NAME);
    let end = |which: &str| wire.and_then(|x| x.get(which)).and_then(|v| v.as_str()).map(String::from);
    let ties = c.components.get("build.Cable").and_then(|x| x.get("ties")).and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let local = |body: Option<String>| {
        ties.iter()
            .find(|t| body.is_some() && t.get("body").and_then(|b| b.as_str()) == body.as_deref())
            .and_then(|t| t.get("local"))
            .and_then(|l| Some([l.get(0)?.as_f64()? as f32, l.get(1)?.as_f64()? as f32]))
            .unwrap_or([0.0, 0.0])
    };
    [local(end("a")), local(end("b"))]
}

/// A rope of `slack` beyond taut between plugs `a` and `b` (each at a point), power.Wire on it:
/// the cable and its length, m. On failure the plugs are deleted when `spawned`.
fn rope_between(
    app: &mut App,
    method: &str,
    (a, at_a): (Entity, [f32; 2]),
    (b, at_b): (Entity, [f32; 2]),
    slack: f32,
    spawned: bool,
) -> Result<(Entity, f32), ApiError> {
    let rope = connect::rope(app, RopePoint::On { at: at_a, body: Some(a) }, RopePoint::On { at: at_b, body: Some(b) }, &[], slack);
    let rope = match rope {
        Ok(r) => r,
        Err(e) => {
            if spawned {
                build::delete(app, a);
                build::delete(app, b);
            }
            return Err(e);
        }
    };
    let cable: Entity = serde_json::from_value(rope["cable"].clone()).map_err(|e| ApiError::internal(format!("{method}: {e}")))?;
    app.world.insert(cable, Wire { a, b, current: 0.0 });
    Ok((cable, rope["length"].as_f64().unwrap_or(0.0) as f32))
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
