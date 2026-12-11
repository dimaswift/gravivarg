//! The `dock.*` methods (docs/systems/dock.md, "API"). The reads answer from the components;
//! `dock.plug`, `dock.unplug` and `dock.set` write state only (principle 5): the next tick
//! docks, lets go and sends `docked` / `undocked`.
use super::{
    MAX_STRENGTH, MIN_STRENGTH, PLUG_REACH, Plug, Socket, cannot_dock, is_dock_between, placed, plug_point, seat_angle, seated, socket_of,
    stress_for,
};
use crate::build::{self, Rule};
use crate::hand::Hand;
use crate::joint::Stress;
use crate::results;
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Transform2D, World, json, spec};
use gv_physics::sync_world;

// ------------------------------------------------------------------------------------ params

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfoParams {
    /// A socket entity, a plug body or a dock connector (`build.Fastener` of kind dock).
    entity: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// true: only docked sockets and plugs; false: only free ones. Default: all.
    #[serde(default)]
    docked: Option<bool>,
    /// The most rows of each (default 256, 1..=2048); the counts say how many there are.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2048))]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlugParams {
    /// The plug body (it has `dock.Plug`), within 0.05 m of the socket.
    plug: Entity,
    /// The socket entity (it has `dock.Socket`).
    socket: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UnplugParams {
    /// The plug to take out. Give `plug` or `socket` (or both, of one pair).
    #[serde(default)]
    plug: Option<Entity>,
    /// The socket to free.
    #[serde(default)]
    socket: Option<Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// A socket entity or a plug body.
    entity: Entity,
    /// A socket: it takes plugs (false lets its plug go in the next tick, why "off").
    #[serde(default)]
    on: Option<bool>,
    /// A plug: it docks when it comes within reach of a socket.
    #[serde(default)]
    armed: Option<bool>,
    /// A socket: how hard it holds a plug, N (1e-4..=1e4); its dock connector's
    /// `joint.Stress` follows at once, and its bodies wake (the next tick's load is judged).
    #[serde(default)]
    strength: Option<f32>,
}

// ------------------------------------------------------------------------------------ rows

/// A socket as the methods show it.
pub(crate) fn socket_row(world: &World, s: Entity) -> Option<results::DockSocket> {
    let x = world.get::<Socket>(s)?.clone();
    let p = placed(world, &x);
    let load = x.joint.and_then(|j| world.get::<Stress>(j).map(|st| st.load.force));
    Some(results::DockSocket {
        socket: s,
        host: x.host,
        at: p.map(|p| p.0),
        dir: p.map(|p| p.1),
        layer: build::layer_of(world, x.host),
        seated: x.plug.is_some() && seated(world, &x),
        accepts: x.accepts,
        reach: x.reach,
        strength: x.strength,
        on: x.on,
        plug: x.plug,
        joint: x.joint,
        load,
    })
}

/// A plug as the methods show it.
pub(crate) fn plug_row(world: &World, p: Entity) -> Option<results::DockPlug> {
    let x = world.get::<Plug>(p)?.clone();
    Some(results::DockPlug {
        plug: p,
        tag: x.tag,
        armed: x.armed,
        at: plug_point(world, p),
        layer: build::layer_of(world, p),
        socket: x.socket,
        to: x.to,
        from: x.from,
    })
}

/// The socket nearest a free plug that takes its tag (on any layer; when no socket takes it,
/// the nearest socket of any tag), and why the plug does not dock there in the next tick
/// (none: it does).
fn nearest(world: &World, p: Entity) -> Option<results::DockNearest> {
    let plug = world.get::<Plug>(p)?.clone();
    if plug.socket.is_some() {
        return None;
    }
    let pp = plug_point(world, p)?;
    // (distance, socket) of its tag, and of any tag.
    // The nearest socket of the plug's tag, and the nearest of any: (distance, socket).
    type Near = Option<(f32, Entity)>;
    let (mut mine, mut any): (Near, Near) = (None, None);
    {
        let socks = world.store::<Socket>();
        for (s, x) in socks.iter() {
            let Some((at, _, _)) = placed(world, x) else { continue };
            let d = build::dist(at, pp);
            let better = |b: Option<(f32, Entity)>| b.is_none_or(|(bd, be)| d < bd || (d == bd && s < be));
            if better(any) {
                any = Some((d, s));
            }
            if x.accepts == plug.tag && better(mine) {
                mine = Some((d, s));
            }
        }
    }
    let (d, s) = mine.or(any)?;
    let reach = world.get::<Socket>(s).map_or(0.0, |x| x.reach);
    let why = if !plug.armed {
        Some(format!("plug {p} is not armed (dock.set {{armed: true}})"))
    } else if plug.from == Some(s) {
        Some(format!("plug {p} came out of {s} and docks again once it has been farther than its reach"))
    } else {
        cannot_dock(world, s, p, reach)
    };
    Some(results::DockNearest { socket: s, distance: d, why })
}

fn not_dock(method: &str, e: Entity) -> ApiError {
    ApiError::bad_state(format!("{method}: {e} is no socket, plug or dock connector"))
        .hint("dock.list lists the sockets (entities with dock.Socket) and the plugs (bodies with dock.Plug)")
}

// ------------------------------------------------------------------------------------ methods

fn info(app: &mut App, p: InfoParams) -> Result<results::DockInfo, ApiError> {
    const M: &str = "dock.info";
    let w = &app.world;
    if !w.is_alive(p.entity) {
        return Err(ApiError::not_found("entity", p.entity).hint("dock.list lists the sockets and the plugs"));
    }
    let socket = socket_of(w, p.entity);
    let plug = if w.has::<Plug>(p.entity) { Some(p.entity) } else { socket.and_then(|s| w.get::<Socket>(s).and_then(|x| x.plug)) };
    if socket.is_none() && plug.is_none() {
        return Err(not_dock(M, p.entity));
    }
    Ok(results::DockInfo {
        socket: socket.and_then(|s| socket_row(w, s)),
        plug: plug.and_then(|x| plug_row(w, x)),
        nearest: plug.and_then(|x| nearest(w, x)),
    })
}

fn list(app: &mut App, p: ListParams) -> Result<results::DockList, ApiError> {
    let limit = p.limit.unwrap_or(256);
    if !(1..=2048).contains(&limit) {
        return Err(ApiError::invalid(format!("dock.list: limit {limit} must be within 1..=2048")).hint("leave it out for 256"));
    }
    let w = &app.world;
    let mut sockets: Vec<Entity> = w.store::<Socket>().iter().map(|(e, _)| e).collect();
    let mut plugs: Vec<Entity> = w.store::<Plug>().iter().map(|(e, _)| e).collect();
    sockets.sort_unstable();
    plugs.sort_unstable();
    let docked = w.store::<Socket>().iter().filter(|(_, x)| x.plug.is_some()).count();
    if let Some(want) = p.docked {
        sockets.retain(|s| w.get::<Socket>(*s).is_some_and(|x| x.plug.is_some() == want));
        plugs.retain(|e| w.get::<Plug>(*e).is_some_and(|x| x.socket.is_some() == want));
    }
    let (socket_count, plug_count) = (sockets.len(), plugs.len());
    Ok(results::DockList {
        sockets: sockets.iter().take(limit).filter_map(|s| socket_row(w, *s)).collect(),
        plugs: plugs.iter().take(limit).filter_map(|e| plug_row(w, *e)).collect(),
        socket_count,
        plug_count,
        docked,
    })
}

/// `dock.plug`: the plug put at its seat in the socket, at rest, and asked in: the next tick
/// docks it (`docked`, the effect), or logs why not.
fn plug(app: &mut App, p: PlugParams) -> Result<results::DockPlugging, ApiError> {
    const M: &str = "dock.plug";
    let w = &app.world;
    for (e, what) in [(p.plug, "plug"), (p.socket, "socket")] {
        if !w.is_alive(e) {
            return Err(ApiError::not_found(what, e).hint("dock.list lists the sockets and the plugs"));
        }
    }
    let Some(plug) = w.get_cloned::<Plug>(p.plug) else {
        return Err(ApiError::bad_state(format!("{M}: {} is no plug", p.plug))
            .hint("a plug is a body with dock.Plug: dock.list lists them (entity.set adds one)"));
    };
    let Some(sock) = w.get_cloned::<Socket>(p.socket) else {
        return Err(ApiError::bad_state(format!("{M}: {} is no socket", p.socket))
            .hint("a socket is an entity with dock.Socket on a part: dock.list lists them"));
    };
    if plug.socket == Some(p.socket) {
        return Err(ApiError::bad_state(format!("{M}: plug {} is in socket {} already", p.plug, p.socket))
            .hint("dock.info shows the pair; dock.unplug takes it out"));
    }
    if let Some(other) = plug.socket {
        return Err(ApiError::bad_state(format!("{M}: plug {} is docked in {other}", p.plug))
            .hint(format!("dock.unplug {{\"plug\": \"{}\"}} first; it comes out in the next tick", p.plug))
            .with("socket", json!(other)));
    }
    let held: Vec<(Entity, u32)> =
        w.store::<Hand>().iter().filter(|(_, h)| h.grip.as_ref().is_some_and(|g| g.target == p.plug)).map(|(e, h)| (e, h.player)).collect();
    if let Some((h, player)) = held.first() {
        return Err(ApiError::bad_state(format!("{M}: hand {h} (player {player}) holds plug {}", p.plug))
            .hint(format!(
                "let go first (hand.grab {{\"player\": {player}, \"on\": false}}), or carry it into the socket's reach: it docks itself"
            ))
            .with("hand", json!(h)));
    }
    let set = build::connected_set(w, p.plug, Rule::Fastened);
    if set.bodies.len() > 1 {
        return Err(ApiError::bad_state(format!("{M}: plug {} is fastened to {} other bodies", p.plug, set.bodies.len() - 1))
            .hint("dock.plug moves the plug alone: bring what it is fastened to near the socket instead (machine.move); it docks itself within reach")
            .with("bodies", json!(set.bodies)));
    }
    if let Some(why) = cannot_dock(w, p.socket, p.plug, PLUG_REACH) {
        let hint = if why.contains("mm from the socket") {
            format!("bring it within {} mm first (entity.set its core.Transform2D, a hand): then it docks", PLUG_REACH * 1000.0)
        } else if why.contains("layer") {
            "put the plug on the host's layer (build.snap, machine.shift)".to_string()
        } else if why.contains("is off") {
            format!("dock.set {{\"entity\": \"{}\", \"on\": true}} first", p.socket)
        } else if why.contains("holds plug") {
            format!("dock.unplug {{\"socket\": \"{}\"}} first; the plug comes out in the next tick", p.socket)
        } else if why.contains("accepts") {
            "a socket takes plugs of its tag only: dock.list shows each socket's `accepts` and each plug's `tag`".to_string()
        } else {
            "dock.info on the plug says which socket is nearest and why it does not dock".to_string()
        };
        return Err(ApiError::bad_state(format!("{M}: {why}")).hint(hint));
    }
    // Home: its origin at the socket's point, its +x into the socket, at rest.
    let Some((at, _, _)) = placed(w, &sock) else { return Err(ApiError::internal(format!("{M}: the socket has no place"))) };
    let host = build::pose(w, sock.host).unwrap_or_default();
    let was = build::pose(w, p.plug).unwrap_or_default();
    let rot = host.rot + seat_angle(sock.dir);
    let moved = build::dist(was.pos, at);
    app.world.insert(p.plug, Transform2D { pos: at, rot });
    if let Some(mut x) = app.world.get_mut::<Plug>(p.plug) {
        x.to = Some(p.socket);
        x.from = None;
    }
    sync_world(&mut app.world);
    if build::is_dynamic(&app.world, p.plug) {
        app.call("physics.set_velocity", json!({"entity": p.plug, "linvel": [0.0, 0.0], "angvel": 0.0}))?;
    }
    Ok(results::DockPlugging { plug: p.plug, socket: p.socket, moved, at, rot })
}

/// `dock.unplug`: the pair's connector asked to break (as `joint.break` asks): the next tick's
/// `joint.stress` breaks it with the effect, and `undocked` says why "asked". A plug only asked
/// in (`dock.plug` in this tick) is no longer asked.
fn unplug(app: &mut App, p: UnplugParams) -> Result<results::DockUnplugging, ApiError> {
    const M: &str = "dock.unplug";
    let w = &app.world;
    for e in p.plug.iter().chain(&p.socket) {
        if !w.is_alive(*e) {
            return Err(ApiError::not_found("entity", e).hint("dock.list lists the sockets and the plugs"));
        }
    }
    let (plug, socket) = match (p.plug, p.socket) {
        (None, None) => {
            return Err(ApiError::invalid(format!("{M}: give the plug or the socket")).hint("e.g. {\"plug\": \"12v0\"}"));
        }
        (Some(pl), s) => {
            let Some(x) = w.get::<Plug>(pl).map(|x| x.clone()) else {
                return Err(ApiError::bad_state(format!("{M}: {pl} is no plug")).hint("dock.list lists the plugs"));
            };
            let of = x.socket.or(x.to);
            if let Some(given) = s
                && Some(given) != of
            {
                return Err(ApiError::bad_state(format!("{M}: plug {pl} is not in socket {given}"))
                    .hint("give one of them: dock.info shows the pair"));
            }
            (pl, of)
        }
        (None, Some(s)) => {
            let Some(x) = w.get::<Socket>(s).map(|x| x.clone()) else {
                return Err(ApiError::bad_state(format!("{M}: {s} is no socket")).hint("dock.list lists the sockets"));
            };
            let Some(pl) = x.plug else {
                return Err(ApiError::bad_state(format!("{M}: socket {s} is free")).hint("dock.list {docked: true} lists the docked pairs"));
            };
            (pl, Some(s))
        }
    };
    let x = w.get::<Plug>(plug).map(|x| x.clone());
    let Some(x) = x else { return Err(ApiError::bad_state(format!("{M}: {plug} is no plug")).hint("dock.list lists the plugs")) };
    if x.socket.is_none() {
        if x.to.is_some() {
            if let Some(mut y) = app.world.get_mut::<Plug>(plug) {
                y.to = None;
            }
            return Ok(results::DockUnplugging { plug, socket, joint: None, asked: false });
        }
        return Err(
            ApiError::bad_state(format!("{M}: plug {plug} is in no socket")).hint("dock.list {docked: true} lists the docked pairs")
        );
    }
    let Some(s) = socket else {
        return Err(
            ApiError::bad_state(format!("{M}: plug {plug} is in no socket")).hint("dock.list {docked: true} lists the docked pairs")
        );
    };
    let sock = w.get::<Socket>(s).map(|x| x.clone());
    let joint = sock.as_ref().and_then(|x| x.joint).filter(|j| sock.as_ref().is_some_and(|x| is_dock_between(w, *j, x.host, plug)));
    let Some(j) = joint else {
        return Err(ApiError::bad_state(format!("{M}: the pair of plug {plug} and socket {s} has no dock connector"))
            .hint("the next tick sets the pair right (undocked, why \"broken\"): sim.step 1"));
    };
    let strength = sock.map_or(super::DEFAULT_STRENGTH, |x| x.strength);
    if !app.world.has::<Stress>(j) {
        app.world.insert(j, stress_for(strength));
    }
    if let Some(mut st) = app.world.get_mut::<Stress>(j) {
        st.over = st.hold;
    }
    Ok(results::DockUnplugging { plug, socket: Some(s), joint: Some(j), asked: true })
}

/// `dock.set`: a socket's `on` and `strength`, a plug's `armed`.
fn set(app: &mut App, p: SetParams) -> Result<results::DockSet, ApiError> {
    const M: &str = "dock.set";
    let w = &app.world;
    if !w.is_alive(p.entity) {
        return Err(ApiError::not_found("entity", p.entity).hint("dock.list lists the sockets and the plugs"));
    }
    let (is_socket, is_plug) = (w.has::<Socket>(p.entity), w.has::<Plug>(p.entity));
    if !is_socket && !is_plug {
        return Err(not_dock(M, p.entity));
    }
    if p.on.is_none() && p.armed.is_none() && p.strength.is_none() {
        return Err(ApiError::invalid(format!("{M}: nothing to set")).hint("a socket: on, strength; a plug: armed"));
    }
    if !is_socket && (p.on.is_some() || p.strength.is_some()) {
        return Err(ApiError::invalid(format!("{M}: {} is a plug: on and strength are a socket's", p.entity)).hint("a plug: armed"));
    }
    if !is_plug && p.armed.is_some() {
        return Err(ApiError::invalid(format!("{M}: {} is a socket: armed is a plug's", p.entity)).hint("a socket: on, strength"));
    }
    if let Some(f) = p.strength
        && !(MIN_STRENGTH..=MAX_STRENGTH).contains(&f)
    {
        return Err(ApiError::invalid(format!("{M}: strength {f} must be within {MIN_STRENGTH}..={MAX_STRENGTH} N"))
            .hint("a hand pulls with 5 N at most: 2 N (the default) holds a plug a hand can pull out"));
    }
    if is_socket {
        let joint = {
            let mut x = app.world.get_mut::<Socket>(p.entity).unwrap();
            if let Some(on) = p.on {
                x.on = on;
            }
            if let Some(f) = p.strength {
                x.strength = f;
            }
            x.joint
        };
        if let (Some(f), Some(j)) = (p.strength, joint) {
            let want = stress_for(f);
            if let Some(mut st) = app.world.get_mut::<Stress>(j) {
                st.break_force = want.break_force;
                st.break_torque = want.break_torque;
            }
            // Judged by the next tick's load (as joint.set does): a joint that sleeps is not
            // read.
            let bodies = app.world.get::<gv_physics::Joint>(j).map(|jt| [jt.a, jt.b]);
            let mut st = app.world.resource_mut::<gv_physics::PhysicsState>();
            for e in bodies.into_iter().flatten() {
                if let Some(h) = st.body_handle(e) {
                    st.world.wake_up(h, true);
                }
            }
        }
    }
    if let (true, Some(a)) = (is_plug, p.armed)
        && let Some(mut x) = app.world.get_mut::<Plug>(p.entity)
    {
        x.armed = a;
    }
    let w = &app.world;
    Ok(results::DockSet { entity: p.entity, socket: socket_row(w, p.entity), plug: plug_row(w, p.entity) })
}

// ------------------------------------------------------------------------------------ register

pub fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "dock.info",
        spec("dock", "A socket, a plug or a dock connector: the socket, its plug, and for a free plug the nearest socket of its tag and why it does not dock")
            .returns::<results::DockInfo>()
            .example(json!({"entity": "20v0"})),
        info,
    );
    api.add(
        "dock.list",
        spec("dock", "The sockets and the plugs of the world (docked: true for the pairs only, false for what is free)")
            .returns::<results::DockList>()
            .example(json!({"docked": true})),
        list,
    );
    api.add(
        "dock.plug",
        spec("dock", "Put a plug (within 5 cm) at its seat in a socket, at rest; the next tick docks it (docked, the effect)")
            .mutates()
            .returns::<results::DockPlugging>()
            .example(json!({"plug": "22v0", "socket": "23v0"})),
        plug,
    );
    api.add(
        "dock.unplug",
        spec("dock", "Take a plug out of its socket (give the plug or the socket): the next tick breaks the dock, undocked why \"asked\"")
            .mutates()
            .returns::<results::DockUnplugging>()
            .example(json!({"socket": "20v0"})),
        unplug,
    );
    api.add(
        "dock.set",
        spec("dock", "Set a socket's on and strength (N), or a plug's armed")
            .mutates()
            .returns::<results::DockSet>()
            .example(json!({"entity": "20v0", "strength": 3.0})),
        set,
    );
}
