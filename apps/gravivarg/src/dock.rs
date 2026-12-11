//! The `dock` plugin (ADR 0009 §7, stage 6 part A; docs/systems/dock.md): sockets on the edges
//! of parts, and the plugs that dock into them.
//!
//! - [`Socket`], on an entity of its own: a point on its host part's edge (`local`), the way
//!   out of it (`dir`), the tag of the plugs it takes (`accepts`), how near a plug must come
//!   (`reach`) and how hard it holds one (`strength`). It goes where its host goes
//!   ([`follow`], from `build::follow`) and is drawn there, tinted while a plug is in it.
//! - [`Plug`], on a small body: its tag, whether it docks (`armed`) and the socket it is in.
//! - [`update`] (Tick 205): an armed plug within `reach` of a free socket that is on, takes its
//!   tag and is on its layer docks: a `build.Fastener` of kind `dock` (a fixed joint, host to
//!   plug) with a `joint.Stress` of `strength` newtons, `docked` to both bodies, the effect
//!   `dock`. The joint then draws the plug home over the next ticks ([`SEAT_STEP`],
//!   [`SEAT_TURN`]). The update also keeps every pair true to its data: a socket turned off
//!   lets its plug go, a pair whose connector, socket or plug went is undocked, and hostile
//!   data is repaired with one warning.
//! - [`out`] (Tick 531, after `joint.stress`): a plug pulled harder than `strength` (or asked
//!   out: `dock.unplug`, `joint.break`) came out in this tick's stress: `undocked` with why.
//! - API: `dock.info / list / plug / unplug / set` ([`register`]).
//!
//! Everything a dock is lives in the two components and the dock connector; what the systems
//! keep between ticks (the versions of the columns they last read) only spares them work and
//! is rebuilt after a restore.
use crate::build::{self, Fastener, FastenerKind, Part, layer_z};
use crate::effect::{self, Emit, Source};
use crate::joint::Stress;
use crate::joint::stress::SLIDE_ARM;
use crate::machine::{is_body, is_connector};
use gv_core::{App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Signal, Stage, Transform2D, World, json};
use gv_physics::{Collider, DepthLayer, Joint, JointKind, RigidBody};
use gv_render::Visual;

/// Tick order of [`update`]: after the hand (200) moved what it holds, before the watches (207)
/// and the power solver (210) read who is plugged in.
pub const UPDATE_ORDER: i32 = 205;
/// Tick order of [`out`]: right after `joint.stress` (530) broke what was pulled too hard,
/// before `machine.track` (532).
pub const OUT_ORDER: i32 = 531;
/// A socket's `reach` unless it states one, m.
pub const DEFAULT_REACH: f32 = 0.004;
/// The range of `reach`, m.
pub const MIN_REACH: f32 = 1.0e-4;
pub const MAX_REACH: f32 = 0.05;
/// A socket's `strength` unless it states one, N: a hand (5 N at most) pulls a plug out.
pub const DEFAULT_STRENGTH: f32 = 2.0;
/// The range of `strength`, N.
pub const MIN_STRENGTH: f32 = 1.0e-4;
pub const MAX_STRENGTH: f32 = 1.0e4;
/// How far a socket may be from its host's origin, m.
pub const MAX_LOCAL: f32 = 1.0;
/// The longest tag, bytes.
pub const MAX_TAG: usize = 32;
/// How far the dock joint draws a plug toward its seat in a tick, m (a plug at the edge of the
/// default reach is home in 8 ticks): it moves at 3 cm/s at most, so nothing it is tied to is
/// thrown.
pub const SEAT_STEP: f32 = 0.0005;
/// How far it turns a plug toward its seat in a tick, rad (half a turn in 32 ticks).
pub const SEAT_TURN: f32 = 0.1;
/// How far `dock.plug` moves a plug to its seat at most, m.
pub const PLUG_REACH: f32 = 0.05;
/// What a socket looks like unless its entity has a `render.Visual` of its own: a slot
/// 4 × 7 mm, set into the host's edge.
pub const SOCKET_MESH: &str = "builtin:/prim/box?w=0.004&h=0.007&d=0.003&bevel=0.0005";
pub const SOCKET_MATERIAL: &str = "pm/steel_painted?tint=#8c9199";
/// The tint of a socket a plug is in (free: white, the material's own colour).
pub const TAKEN_TINT: [f32; 4] = [0.3, 1.3, 0.45, 1.0];
/// How far in front of its layer a socket is drawn, m (on the host's face).
pub const SOCKET_Z: f32 = 0.0035;

fn default_reach() -> f32 {
    DEFAULT_REACH
}
fn default_strength() -> f32 {
    DEFAULT_STRENGTH
}
fn default_dir() -> [f32; 2] {
    [1.0, 0.0]
}
fn yes() -> bool {
    true
}

/// A tag (`accepts`, `tag`): 1..=32 bytes of lower-case letters, digits, '_', '-' and '.'.
pub fn tag_ok(field: &str, s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > MAX_TAG {
        return Err(format!("{field} \"{s}\" must be 1..={MAX_TAG} bytes long, e.g. \"power\""));
    }
    if !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')) {
        return Err(format!("{field} \"{s}\" may hold lower-case letters, digits, '_', '-' and '.' only, e.g. \"power\""));
    }
    Ok(())
}

/// `dock.Socket`: on an entity of its own, a socket on the edge of its host part.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Socket {
    /// The part it is on (a body with `build.Part`): it moves with it and belongs to its
    /// machine.
    pub host: Entity,
    /// Where it is, in the host's frame, [x, y] m (within 1 m of the host's origin; default
    /// [0, 0]): the point a docked plug's origin is held at.
    #[serde(default)]
    pub local: [f32; 2],
    /// The way out of it, in the host's frame (any length but zero; default [1, 0]): a plug
    /// comes in against it, and docked its +x axis points into the socket.
    #[serde(default = "default_dir")]
    pub dir: [f32; 2],
    /// The tag of the plugs it takes, e.g. "power" (1..=32 bytes: a-z, 0-9, '_', '-', '.').
    pub accepts: String,
    /// How near a plug's origin must come to the socket's point to dock, m (1e-4..=0.05,
    /// default 0.004).
    #[serde(default = "default_reach")]
    pub reach: f32,
    /// How hard it holds a plug, N (1e-4..=1e4, default 2): the dock connector's
    /// `joint.Stress` breaks at this force (and at this × 6 mm of torque), so a plug pulled
    /// harder comes out.
    #[serde(default = "default_strength")]
    pub strength: f32,
    /// It takes plugs (default true). Turned off it lets its plug go (`undocked`, why "off")
    /// and takes none.
    #[serde(default = "yes")]
    pub on: bool,
    /// State: the plug body docked in it (null: it is free).
    #[serde(default)]
    pub plug: Option<Entity>,
    /// State: the dock connector that holds that plug (a `build.Fastener` of kind `dock`).
    #[serde(default)]
    pub joint: Option<Entity>,
}

impl Component for Socket {
    const NAME: &'static str = "dock.Socket";
    fn check_invariants(&self) -> Result<(), String> {
        let [x, y] = self.local;
        if !(x.is_finite() && y.is_finite() && x * x + y * y <= MAX_LOCAL * MAX_LOCAL) {
            return Err(format!(
                "local {:?} must be finite and within {MAX_LOCAL} m of the host's origin: a point on its edge, [x, y] in its frame",
                self.local
            ));
        }
        let [dx, dy] = self.dir;
        if !(dx.is_finite() && dy.is_finite() && dx * dx + dy * dy > 1.0e-12 && dx.abs() <= 1.0e6 && dy.abs() <= 1.0e6) {
            return Err(format!("dir {:?} must be a finite direction that is not zero, e.g. [1, 0]: the way out of the socket", self.dir));
        }
        tag_ok("accepts", &self.accepts)?;
        if !(MIN_REACH..=MAX_REACH).contains(&self.reach) {
            return Err(format!("reach {} must be within {MIN_REACH}..={MAX_REACH} m", self.reach));
        }
        if !(MIN_STRENGTH..=MAX_STRENGTH).contains(&self.strength) {
            return Err(format!("strength {} must be within {MIN_STRENGTH}..={MAX_STRENGTH} N", self.strength));
        }
        Ok(())
    }
}

/// `dock.Plug`: on a small body, what docks into a socket.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Plug {
    /// What it is, e.g. "power": a socket whose `accepts` is this takes it (1..=32 bytes: a-z,
    /// 0-9, '_', '-', '.').
    pub tag: String,
    /// It docks when it comes within reach of a socket (default true). Off, it docks nowhere
    /// (and stays in a socket it is in).
    #[serde(default = "yes")]
    pub armed: bool,
    /// State: the socket it is docked in (null: none).
    #[serde(default)]
    pub socket: Option<Entity>,
    /// State: the socket `dock.plug` asked it into: the next tick docks it there, or logs why
    /// not, and clears this.
    #[serde(default)]
    pub to: Option<Entity>,
    /// State: the socket it last came out of: it docks nowhere until it is farther from that
    /// socket than its reach (so a plug pulled out does not dock again at once).
    #[serde(default)]
    pub from: Option<Entity>,
}

impl Component for Plug {
    const NAME: &'static str = "dock.Plug";
    fn check_invariants(&self) -> Result<(), String> {
        tag_ok("tag", &self.tag)
    }
}

// ------------------------------------------------------------------------------------ geometry

fn finite2(p: [f32; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

/// `a` in -pi..=pi (for the angles of bodies that turned a few times at most; a value that is
/// not finite or absurdly large is 0).
pub fn wrap(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if !a.is_finite() || a.abs() > 1.0e4 {
        return 0.0;
    }
    let mut a = a;
    while a > PI {
        a -= TAU;
    }
    while a < -PI {
        a += TAU;
    }
    a
}

/// `dir` as a unit vector ([1, 0] for one that is not a direction).
fn unit(d: [f32; 2]) -> [f32; 2] {
    let l = (d[0] * d[0] + d[1] * d[1]).sqrt();
    if l.is_finite() && l > 1.0e-6 { [d[0] / l, d[1] / l] } else { [1.0, 0.0] }
}

/// The angle a docked plug has against its host: its +x points into the socket, against `dir`.
pub fn seat_angle(dir: [f32; 2]) -> f32 {
    let d = unit(dir);
    wrap(libm::atan2f(-d[1], -d[0]))
}

/// Where socket `s` is: its world point, the world direction out of it (a unit vector) and the
/// angle of that direction. None while its host has no pose.
pub fn placed(world: &World, s: &Socket) -> Option<([f32; 2], [f32; 2], f32)> {
    let t = build::pose(world, s.host)?;
    let at = build::to_world(&t, s.local);
    let d = build::rotate(unit(s.dir), t.rot);
    let rot = libm::atan2f(d[1], d[0]);
    (finite2(at) && finite2(d) && rot.is_finite()).then_some((at, d, rot))
}

/// The world point of a plug (its body's origin).
fn plug_point(world: &World, p: Entity) -> Option<[f32; 2]> {
    build::pose(world, p).map(|t| t.pos).filter(|p| finite2(*p))
}

/// The dock connector `j` holds `host` and `plug` (a `build.Fastener` of kind `dock` with a
/// fixed joint between them).
fn is_dock_between(world: &World, j: Entity, host: Entity, plug: Entity) -> bool {
    world.is_alive(j)
        && world.get::<Fastener>(j).is_some_and(|f| f.kind == FastenerKind::Dock)
        && world.get::<Joint>(j).is_some_and(|jt| jt.a == host && jt.b == plug && matches!(jt.kind, JointKind::Fixed { .. }))
}

/// `j` is a dock connector of `host` (to whatever plug).
fn is_dock_of(world: &World, j: Entity, host: Entity) -> bool {
    world.is_alive(j)
        && world.get::<Fastener>(j).is_some_and(|f| f.kind == FastenerKind::Dock)
        && world.get::<Joint>(j).is_some_and(|jt| jt.a == host)
}

/// One pass over the dock connectors: one that is no docked socket's connector (made by data,
/// or left by data that changed its pair) goes, with a warning. Whether it took one.
fn orphans_pass(app: &mut App) -> bool {
    let w = &app.world;
    if w.store::<Fastener>().is_empty() {
        return false;
    }
    let mut held: Vec<Entity> = w
        .store::<Socket>()
        .iter()
        .filter_map(|(_, x)| {
            let (p, j) = (x.plug?, x.joint?);
            is_dock_between(w, j, x.host, p).then_some(j)
        })
        .collect();
    held.sort_unstable();
    let mut orphans: Vec<Entity> = w
        .store::<Fastener>()
        .iter()
        .filter(|(j, f)| f.kind == FastenerKind::Dock && held.binary_search(j).is_err())
        .map(|(j, _)| j)
        .collect();
    orphans.sort_unstable();
    for j in &orphans {
        log::warn!(target: "dock", "dock connector {j} holds no socket's plug: removed (docks are made by the tick, dock.plug asks for one)");
        app.world.despawn(*j);
    }
    !orphans.is_empty()
}

/// The plug of a docked pair is home: the joint holds its origin at the socket's point and its
/// +x into the socket.
pub fn seated(world: &World, s: &Socket) -> bool {
    let Some(j) = s.joint else { return false };
    let Some(joint) = world.get::<Joint>(j) else { return false };
    match joint.kind {
        JointKind::Fixed { anchor_b, angle, .. } => anchor_b == [0.0, 0.0] && wrap(seat_angle(s.dir) - angle).abs() <= 1.0e-6,
        _ => false,
    }
}

/// The socket an entity is (a socket entity) or names (a dock connector: the socket that holds
/// it), with what is docked: for `machine.*` and `dock.info`.
pub fn socket_of(world: &World, e: Entity) -> Option<Entity> {
    if world.has::<Socket>(e) {
        return Some(e);
    }
    if let Some(p) = world.get::<Plug>(e).and_then(|p| p.socket) {
        return world.has::<Socket>(p).then_some(p);
    }
    if world.get::<Fastener>(e).is_some_and(|f| f.kind == FastenerKind::Dock) {
        let b = world.get::<Joint>(e).map(|j| j.b)?;
        return world.get::<Plug>(b).and_then(|p| p.socket).filter(|s| world.get::<Socket>(*s).is_some_and(|x| x.joint == Some(e)));
    }
    None
}

/// The host of a socket entity: a socket belongs to its host's machine, like a pin.
pub fn host_of(world: &World, e: Entity) -> Option<Entity> {
    if !world.is_registered::<Socket>() {
        return None;
    }
    world.get::<Socket>(e).map(|s| s.host).filter(|h| world.is_alive(*h))
}

/// The socket entities `host` has, sorted: they go where it goes and with it.
pub fn hosted_by(world: &World, host: Entity) -> Vec<Entity> {
    if !world.is_registered::<Socket>() {
        return Vec::new();
    }
    let mut v: Vec<Entity> = world.store::<Socket>().iter().filter(|(_, s)| s.host == host).map(|(e, _)| e).collect();
    v.sort_unstable();
    v
}

/// The `joint.Stress` of a dock of `strength` newtons: it breaks at that force, or at that × 6
/// mm of torque (a slide's arm), after the default `hold` (2 ticks) and quiet ticks (4).
pub fn stress_for(strength: f32) -> Stress {
    Stress { break_force: Some(strength), break_torque: Some(strength * SLIDE_ARM), ..Stress::default() }
}

// ------------------------------------------------------------------------------------ the systems

/// Runtime (never state): the versions of the columns each pass read when it last ran, and the
/// poses it read. The same versions and poses, the same answer: a pass that ran on them left
/// nothing for itself to do (it runs to a fixed point), so it is skipped; a world at rest
/// costs a look at a few numbers (the poses column is written in every tick, at rest too, so
/// the update keeps the poses it depends on, which are few: see [`watched_poses`]).
#[derive(Default)]
struct Seen {
    update: Option<([u64; 11], Poses)>,
    out: Option<u64>,
    follow: Option<([u64; 4], Poses)>,
}

/// Entities and the bits of their poses (None: no pose).
type Poses = Vec<(Entity, Option<[u32; 3]>)>;

/// A free socket that may take a plug: (socket, host, accepts, reach, point, layer).
type FreeSocket = (Entity, Entity, String, f32, [f32; 2], Option<i32>);

/// Where `joint.Stress` is in [`update_key`]. That column is written in every tick any loaded
/// joint with a Stress moves (a weld given a strength, every dock of a machine that runs), so
/// when it is the only one that moved the update checks only what it reads of it
/// ([`docks_hold`]) instead of running its passes.
const STRESS_KEY: usize = 5;

fn update_key(world: &World) -> [u64; 11] {
    [
        world.store_version::<Socket>(),
        world.store_version::<Plug>(),
        world.store_version::<DepthLayer>(),
        world.store_version::<Fastener>(),
        world.store_version::<Joint>(),
        world.store_version::<Stress>(), // STRESS_KEY
        world.store_version::<build::Anchor>(),
        world.store_version::<crate::connect::Cable>(),
        world.store_version::<Part>(),
        world.store_version::<RigidBody>(),
        world.store_version::<Collider>(),
    ]
}

fn signal(app: &App, to: &[Entity], name: &'static str, data: &gv_core::Value) {
    let mut told: Vec<Entity> = Vec::new();
    for e in to {
        if app.world.is_alive(*e) && !told.contains(e) {
            app.send_event(Signal { entity: *e, name: name.into(), data: data.clone() });
            told.push(*e);
        }
    }
}

fn play(app: &App, name: &str, at: [f32; 2], layer: i32, dir: [f32; 2], e: Entity, strength: f32) {
    effect::emit(app, Emit { effect: name, pos: at, layer, strength, dir, pitch: 1.0, soft: 0.0, source: Source::Game("dock", Some(e)) });
}

/// Why a socket cannot be: its host is gone or is no part, or the socket is on a body. None:
/// it is fine.
fn bad_socket(world: &World, s: Entity, sock: &Socket) -> Option<String> {
    let h = sock.host;
    if !world.is_alive(h) {
        return Some(format!("its host {h} is gone"));
    }
    if h == s || is_body(world, s) {
        return Some("it is on a body: a socket is an entity of its own, its host the part it is on".into());
    }
    if !is_body(world, h) || !world.has::<Part>(h) || is_connector(world, h) {
        return Some(format!("its host {h} is no part (a body with build.Part)"));
    }
    None
}

/// Take a socket away: the entity when it is one of its own, else the component.
fn remove_socket(app: &mut App, s: Entity) {
    let w = &app.world;
    let own = !is_body(w, s) && !is_connector(w, s) && !w.has::<Plug>(s) && !w.has::<crate::machine::Member>(s);
    if own {
        app.world.despawn(s);
    } else {
        app.world.remove::<Socket>(s);
    }
}

/// Undock the pair of socket `s` (as `sock` holds it) and plug `p`: the connector goes (when
/// it is still there), the socket is free, the plug out (and will not dock again until it has
/// left that socket's reach); `undocked {socket, plug, why}` to the host and the plug, and with
/// `sound` the effect `break_dock` at the socket.
fn undock(app: &mut App, s: Entity, sock: &Socket, p: Entity, why: &'static str, sound: bool) {
    if let Some(j) = sock.joint
        && is_dock_of(&app.world, j, sock.host)
    {
        app.world.despawn(j);
    }
    if let Some(mut x) = app.world.get_mut::<Socket>(s) {
        x.plug = None;
        x.joint = None;
    }
    // It came out of this socket (unless it names another: data), and remembers it.
    let mine = app.world.get::<Plug>(p).is_some_and(|x| x.socket.is_none_or(|o| o == s));
    if mine && let Some(mut x) = app.world.get_mut::<Plug>(p) {
        x.socket = None;
        x.from = Some(s);
    }
    signal(app, &[sock.host, p], "undocked", &json!({"socket": s, "plug": p, "why": why}));
    if sound && let Some((at, dir, _)) = placed(&app.world, sock) {
        let layer = build::layer_of(&app.world, sock.host).unwrap_or(0);
        play(app, "break_dock", at, layer, dir, s, 0.8);
    }
}

/// Why plug `p` cannot dock into socket `s` now, within `within` m of it. None: it can.
fn cannot_dock(world: &World, s: Entity, p: Entity, within: f32) -> Option<String> {
    let Some(sock) = world.get::<Socket>(s).map(|x| x.clone()) else {
        return Some(format!("{s} is no socket"));
    };
    let Some(plug) = world.get::<Plug>(p).map(|x| x.clone()) else {
        return Some(format!("{p} is no plug"));
    };
    if let Some(why) = bad_socket(world, s, &sock) {
        return Some(format!("socket {s}: {why}"));
    }
    if !sock.on {
        return Some(format!("socket {s} is off"));
    }
    if let Some(other) = sock.plug {
        return Some(format!("socket {s} holds plug {other}"));
    }
    if let Some(other) = plug.socket {
        return Some(format!("plug {p} is docked in {other}"));
    }
    if sock.host == p {
        return Some(format!("plug {p} is the socket's own host"));
    }
    if sock.accepts != plug.tag {
        return Some(format!("socket {s} accepts \"{}\" and plug {p} is \"{}\"", sock.accepts, plug.tag));
    }
    let (lh, lp) = (build::layer_of(world, sock.host), build::layer_of(world, p));
    if lh != lp {
        return Some(format!("plug {p} is on layer {lp:?} and the socket's host on {lh:?}"));
    }
    let (Some((at, _, _)), Some(pp)) = (placed(world, &sock), plug_point(world, p)) else {
        return Some("a pose is missing".into());
    };
    let d = build::dist(at, pp);
    if d.is_nan() || d > within {
        return Some(format!("plug {p} is {:.1} mm from the socket, and docks within {:.1} mm", d * 1000.0, within * 1000.0));
    }
    if build::connectors(world) >= build::MAX_CONNECTORS {
        return Some(format!("the workshop has {} connectors, the most it holds", build::MAX_CONNECTORS));
    }
    None
}

/// Dock plug `p` into socket `s` (they may dock: [`cannot_dock`]): the connector as they are
/// now, the state of both, `docked` and the effect.
fn dock(app: &mut App, s: Entity, p: Entity) -> Option<Entity> {
    let sock = app.world.get_cloned::<Socket>(s)?;
    let (at, dir, _) = placed(&app.world, &sock)?;
    let (th, tp) = (build::pose(&app.world, sock.host)?, build::pose(&app.world, p)?);
    let target = seat_angle(sock.dir);
    // As they are now (no error for the solver to correct at once): the seat pull takes it home.
    let mut anchor_b = build::to_local(&tp, at);
    if anchor_b[0].abs() < 1.0e-6 && anchor_b[1].abs() < 1.0e-6 {
        anchor_b = [0.0, 0.0];
    }
    let mut angle = wrap(tp.rot - th.rot);
    if wrap(target - angle).abs() <= 1.0e-6 {
        angle = target;
    }
    let joint = Joint { a: sock.host, b: p, kind: JointKind::Fixed { anchor_a: sock.local, anchor_b, angle }, contacts_enabled: false };
    let j = build::fastened_between(app, FastenerKind::Dock, joint, at);
    app.world.insert(j, stress_for(sock.strength));
    if let Some(mut x) = app.world.get_mut::<Socket>(s) {
        x.plug = Some(p);
        x.joint = Some(j);
    }
    if let Some(mut x) = app.world.get_mut::<Plug>(p) {
        x.socket = Some(s);
        x.to = None;
        x.from = None;
    }
    signal(app, &[sock.host, p], "docked", &json!({"socket": s, "plug": p, "joint": j}));
    let layer = build::layer_of(&app.world, sock.host).unwrap_or(0);
    play(app, "dock", at, layer, dir, s, 0.8);
    Some(j)
}

/// One pass over the sockets: hostile ones repaired, every docked pair checked (`undocked`
/// for one whose connector, plug or pairing went, or whose socket is off), the dock
/// connector's Stress kept at the socket's strength. Whether it wrote anything.
fn sockets_pass(app: &mut App) -> bool {
    let mut list: Vec<(Entity, Socket)> = app.world.store::<Socket>().iter().map(|(e, s)| (e, s.clone())).collect();
    list.sort_unstable_by_key(|(e, _)| *e);
    let mut changed = false;
    for (s, sock) in list {
        if let Some(why) = bad_socket(&app.world, s, &sock) {
            log::warn!(target: "dock", "dock.Socket {s}: {why}: removed");
            if let Some(p) = sock.plug {
                undock(app, s, &sock, p, "deleted", false);
            }
            remove_socket(app, s);
            changed = true;
            continue;
        }
        let Some(p) = sock.plug else {
            if sock.joint.is_some() {
                if let Some(mut x) = app.world.get_mut::<Socket>(s) {
                    x.joint = None;
                }
                changed = true;
            }
            continue;
        };
        let w = &app.world;
        let why = if !w.is_alive(p) {
            Some("deleted")
        } else if !w.has::<Plug>(p)
            || w.get::<Plug>(p).map(|x| x.socket) != Some(Some(s))
            || !sock.joint.is_some_and(|j| is_dock_between(w, j, sock.host, p))
        {
            Some("broken")
        } else if !sock.on {
            Some("off")
        } else {
            None
        };
        if let Some(why) = why {
            undock(app, s, &sock, p, why, why == "off");
            changed = true;
            continue;
        }
        // Docked, and fine: its connector holds as hard as the socket says.
        let Some(j) = sock.joint else { continue };
        let want = stress_for(sock.strength);
        let same = app.world.get::<Stress>(j).map(|st| st.break_force == want.break_force && st.break_torque == want.break_torque);
        match same {
            Some(true) => {}
            Some(false) => {
                if let Some(mut st) = app.world.get_mut::<Stress>(j) {
                    st.break_force = want.break_force;
                    st.break_torque = want.break_torque;
                }
                changed = true;
            }
            None => {
                log::warn!(target: "dock", "dock connector {j} of socket {s} has no joint.Stress: given one of {} N back", sock.strength);
                app.world.insert(j, want);
                changed = true;
            }
        }
    }
    changed
}

/// One pass over the plugs: hostile ones repaired, a plug whose socket does not hold it is
/// out, the requests of `dock.plug` met (or logged), a plug that came out free once it left its
/// socket's reach; then the free armed plugs dock: the nearest pair first, ties by plug, then
/// socket, in entity order. Whether it wrote anything.
fn plugs_pass(app: &mut App) -> bool {
    let mut list: Vec<(Entity, Plug)> = app.world.store::<Plug>().iter().map(|(e, p)| (e, p.clone())).collect();
    list.sort_unstable_by_key(|(e, _)| *e);
    let mut changed = false;
    let mut free: Vec<Entity> = Vec::new();
    for (p, mut plug) in list {
        if !is_body(&app.world, p) || is_connector(&app.world, p) {
            log::warn!(target: "dock", "dock.Plug on {p}, which is no body (or is a connector): removed (a plug is a small body)");
            app.world.remove::<Plug>(p);
            changed = true;
            continue;
        }
        if let Some(s) = plug.socket {
            if app.world.get::<Socket>(s).is_some_and(|x| x.plug == Some(p)) {
                continue;
            }
            // Its socket went, or holds another (data): it is out.
            let socket = app.world.get_cloned::<Socket>(s);
            let why = if app.world.is_alive(s) { "broken" } else { "deleted" };
            plug.socket = None;
            plug.from = socket.as_ref().map(|_| s);
            if let Some(mut x) = app.world.get_mut::<Plug>(p) {
                x.socket = None;
                x.from = plug.from;
            }
            let mut to = vec![p];
            to.extend(socket.map(|x| x.host));
            signal(app, &to, "undocked", &json!({"socket": s, "plug": p, "why": why}));
            changed = true;
        }
        if let Some(s) = plug.to {
            plug.to = None;
            if let Some(mut x) = app.world.get_mut::<Plug>(p) {
                x.to = None;
            }
            changed = true;
            match cannot_dock(&app.world, s, p, PLUG_REACH) {
                None => {
                    dock(app, s, p);
                    continue;
                }
                Some(why) => log::warn!(target: "dock", "dock.plug {p} into {s}: {why}: not docked"),
            }
        }
        if let Some(s) = plug.from {
            let w = &app.world;
            let near = w.get::<Socket>(s).and_then(|x| Some((placed(w, &x)?.0, x.reach))).zip(plug_point(w, p));
            if near.is_some_and(|((at, reach), pp)| build::dist(at, pp) <= reach) {
                continue;
            }
            plug.from = None;
            if let Some(mut x) = app.world.get_mut::<Plug>(p) {
                x.from = None;
            }
            changed = true;
        }
        if plug.armed && plug.socket.is_none() {
            free.push(p);
        }
    }
    if free.is_empty() {
        return changed;
    }
    // The free sockets that may take a plug, and the pairs within reach.
    let w = &app.world;
    let mut sockets: Vec<FreeSocket> = w
        .store::<Socket>()
        .iter()
        .filter(|(s, x)| x.on && x.plug.is_none() && bad_socket(w, *s, x).is_none())
        .filter_map(|(s, x)| Some((s, x.host, x.accepts.clone(), x.reach, placed(w, x)?.0, build::layer_of(w, x.host))))
        .collect();
    if sockets.is_empty() {
        return changed;
    }
    sockets.sort_unstable_by_key(|x| x.0);
    let mut pairs: Vec<(f32, Entity, Entity)> = Vec::new();
    {
        let plugs = w.store::<Plug>();
        for p in &free {
            let (Some(plug), Some(pp)) = (plugs.get(*p), plug_point(w, *p)) else { continue };
            let layer = build::layer_of(w, *p);
            for (s, host, accepts, reach, at, l) in &sockets {
                if *host == *p || *accepts != plug.tag || *l != layer {
                    continue;
                }
                let d = build::dist(*at, pp);
                if d <= *reach {
                    pairs.push((d, *p, *s));
                }
            }
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let (mut took, mut docked): (Vec<Entity>, Vec<Entity>) = (Vec::new(), Vec::new());
    for (_, p, s) in pairs {
        if took.contains(&s) || docked.contains(&p) || cannot_dock(&app.world, s, p, f32::INFINITY).is_some() {
            continue;
        }
        if dock(app, s, p).is_some() {
            took.push(s);
            docked.push(p);
            changed = true;
        }
    }
    changed
}

/// The seat pull, once a tick: every docked pair's joint a step nearer home. Whether one is
/// still on its way (the update runs again in the next tick).
fn seat(app: &mut App) -> bool {
    let list: Vec<(Entity, Socket)> =
        app.world.store::<Socket>().iter().filter(|(_, s)| s.plug.is_some()).map(|(e, s)| (e, s.clone())).collect();
    let mut more = false;
    for (_, sock) in list {
        let (Some(p), Some(j)) = (sock.plug, sock.joint) else { continue };
        if !is_dock_between(&app.world, j, sock.host, p) {
            continue;
        }
        let Some(joint) = app.world.get_cloned::<Joint>(j) else { continue };
        let JointKind::Fixed { anchor_a, anchor_b, angle } = joint.kind else { continue };
        let target = seat_angle(sock.dir);
        let (dx, dy) = (-anchor_b[0], -anchor_b[1]);
        let len = (dx * dx + dy * dy).sqrt();
        let b = if len.is_nan() || len <= SEAT_STEP {
            [0.0, 0.0]
        } else {
            [anchor_b[0] + dx / len * SEAT_STEP, anchor_b[1] + dy / len * SEAT_STEP]
        };
        let da = wrap(target - angle);
        let turned = if da.abs() <= 1.0e-6 {
            angle
        } else if da.abs() <= SEAT_TURN {
            angle + da
        } else {
            angle + SEAT_TURN.copysign(da)
        };
        if anchor_a == sock.local && b == anchor_b && turned == angle {
            continue;
        }
        let kind = JointKind::Fixed { anchor_a: sock.local, anchor_b: b, angle: turned };
        if let Some(mut jt) = app.world.get_mut::<Joint>(j) {
            jt.kind = kind;
        }
        more |= b != [0.0, 0.0] || wrap(target - turned).abs() > 1.0e-6;
    }
    more
}

fn pose_bits(world: &World, e: Entity) -> Option<[u32; 3]> {
    world.get::<Transform2D>(e).map(|t| [t.pos[0].to_bits(), t.pos[1].to_bits(), t.rot.to_bits()])
}

/// The entities whose poses a pass of the update reads (everything else it reads is in
/// [`update_key`]), sorted, with their poses: each plug that came out of a socket and that
/// socket's host (is it still in reach?), and, while a free armed plug and a free socket that
/// is on exist, every such plug and every such socket's host (does one come into reach?). A
/// world whose plugs are all docked depends on no pose.
fn watched_poses(world: &World) -> Poses {
    let mut v: Vec<Entity> = Vec::new();
    let plugs = world.store::<Plug>();
    let socks = world.store::<Socket>();
    for (p, x) in plugs.iter() {
        if let Some(s) = x.from {
            v.push(p);
            v.extend(socks.get(s).map(|y| y.host));
        }
    }
    let free_plugs: Vec<Entity> = plugs.iter().filter(|(_, x)| x.armed && x.socket.is_none()).map(|(p, _)| p).collect();
    if !free_plugs.is_empty() {
        let hosts: Vec<Entity> = socks.iter().filter(|(_, y)| y.on && y.plug.is_none()).map(|(_, y)| y.host).collect();
        if !hosts.is_empty() {
            v.extend(free_plugs);
            v.extend(hosts);
        }
    }
    v.sort_unstable();
    v.dedup();
    v.into_iter().map(|e| (e, pose_bits(world, e))).collect()
}

/// What an update reads of `joint.Stress`: whether every docked pair's connector has the
/// limits of its socket's strength (the sockets pass writes them back when it has not). True:
/// a pass would write nothing for the Stress column.
fn docks_hold(world: &World) -> bool {
    let stress = world.store::<Stress>();
    world.store::<Socket>().iter().all(|(_, s)| match (s.plug, s.joint) {
        (Some(_), Some(j)) => {
            let want = stress_for(s.strength);
            stress.get(j).is_some_and(|st| st.break_force == want.break_force && st.break_torque == want.break_torque)
        }
        _ => true,
    })
}

/// Tick 205: the pairs kept true to their data, requests met, plugs in reach docked, docked
/// plugs drawn home. Skipped while nothing it reads was written since it last ran; when only
/// `joint.Stress` was (a loaded joint anywhere in the world), while the docks' limits hold.
pub fn update(app: &mut App) {
    if app.world.store::<Socket>().is_empty() && app.world.store::<Plug>().is_empty() {
        return;
    }
    let key = update_key(&app.world);
    // Some(true): nothing it reads moved; Some(false): only the Stress column did.
    let unmoved = app.world.runtime::<Seen>().and_then(|s| {
        let (k, poses) = s.update.as_ref()?;
        let rest = k.iter().zip(&key).enumerate().all(|(i, (a, b))| i == STRESS_KEY || a == b);
        (rest && poses.iter().all(|(e, b)| pose_bits(&app.world, *e) == *b)).then_some(k[STRESS_KEY] == key[STRESS_KEY])
    });
    match unmoved {
        Some(true) => return,
        Some(false) if docks_hold(&app.world) => {
            if let Some(mut seen) = app.world.runtime_mut::<Seen>()
                && let Some((k, _)) = seen.update.as_mut()
            {
                k[STRESS_KEY] = key[STRESS_KEY];
            }
            return;
        }
        _ => {}
    }
    // To a fixed point: what a pass frees (a socket, a plug) the next one may dock.
    let mut changed = true;
    let mut rounds = 0;
    while changed && rounds < 4 {
        changed = sockets_pass(app) | plugs_pass(app);
        changed |= orphans_pass(app);
        rounds += 1;
    }
    let more = seat(app) || changed;
    let next = if more { None } else { Some((update_key(&app.world), watched_poses(&app.world))) };
    if let Some(mut seen) = app.world.runtime_mut::<Seen>() {
        seen.update = next;
    }
}

/// Tick 531: the plugs that came out in this tick's `joint.stress` (pulled harder than their
/// socket's strength: "pulled"; asked, by `dock.unplug` or `joint.break`: "asked"), and those
/// whose connector anything else took in the tick ("broken"). Skipped while no fastener went.
pub fn out(app: &mut App) {
    if app.world.store::<Socket>().is_empty() {
        return;
    }
    let v = app.world.store_version::<Fastener>();
    if app.world.runtime::<Seen>().is_some_and(|s| s.out == Some(v)) {
        return;
    }
    let mut gone: Vec<(Entity, Socket, Entity, Entity)> = {
        let w = &app.world;
        w.store::<Socket>()
            .iter()
            .filter_map(|(s, x)| {
                let (p, j) = (x.plug?, x.joint?);
                (!is_dock_between(w, j, x.host, p)).then(|| (s, x.clone(), p, j))
            })
            .collect()
    };
    gone.sort_unstable_by_key(|g| g.0);
    for (s, sock, p, j) in gone {
        let why = app
            .events::<Signal>()
            .iter()
            .find(|x| x.name == "joint_broke" && x.data.get("joint") == Some(&json!(j)))
            .map(|x| if x.data.get("why").and_then(|w| w.as_str()) == Some("asked") { "asked" } else { "pulled" })
            .unwrap_or("broken");
        undock(app, s, &sock, p, why, false);
    }
    let v = app.world.store_version::<Fastener>();
    if let Some(mut seen) = app.world.runtime_mut::<Seen>() {
        seen.out = Some(v);
    }
}

/// Every socket where its host is, drawn there (from `build::follow`: Tick 520 and every
/// method that moves parts): its pose (the host's point, turned to `dir`), its look (unless
/// its entity has one of its own) and the tint of a taken one. Writes only what differs.
pub(crate) fn follow(app: &mut App) {
    if !app.world.is_registered::<Socket>() || app.world.store::<Socket>().is_empty() {
        return;
    }
    let w = &app.world;
    let key = follow_key(w);
    let same = w
        .runtime::<Seen>()
        .is_some_and(|s| s.follow.as_ref().is_some_and(|(k, poses)| *k == key && poses.iter().all(|(e, b)| pose_bits(w, *e) == *b)));
    if same {
        return;
    }
    let mut poses: Vec<(Entity, Transform2D)> = Vec::new();
    let mut looks: Vec<(Entity, Visual)> = Vec::new();
    {
        let socks = w.store::<Socket>();
        let tf = w.store::<Transform2D>();
        let vis = w.store::<Visual>();
        for (s, sock) in socks.iter() {
            if is_body(w, s) {
                continue;
            }
            let Some((at, _, rot)) = placed(w, sock) else { continue };
            let want = Transform2D { pos: at, rot };
            if tf.get(s).is_none_or(|t| {
                t.pos[0].to_bits() != at[0].to_bits() || t.pos[1].to_bits() != at[1].to_bits() || t.rot.to_bits() != rot.to_bits()
            }) {
                poses.push((s, want));
            }
            let z = layer_z(build::layer_of(w, sock.host).unwrap_or(0)) + SOCKET_Z;
            let tint = if sock.plug.is_some() { TAKEN_TINT } else { [1.0, 1.0, 1.0, 1.0] };
            match vis.get(s) {
                None => looks.push((
                    s,
                    Visual {
                        mesh: SOCKET_MESH.into(),
                        material: SOCKET_MATERIAL.into(),
                        z,
                        tint,
                        offset: [-0.002, 0.0],
                        ..Default::default()
                    },
                )),
                Some(v) if v.z.to_bits() != z.to_bits() || v.tint != tint => looks.push((s, Visual { z, tint, ..v.clone() })),
                Some(_) => {}
            }
        }
    }
    for (s, t) in poses {
        app.world.insert(s, t);
    }
    for (s, v) in looks {
        app.world.insert(s, v);
    }
    // What it read: the columns, and the poses of the sockets and their hosts (the poses
    // column is written in every tick, at rest too).
    let w = &app.world;
    let mut watched: Vec<Entity> = w.store::<Socket>().iter().flat_map(|(s, x)| [s, x.host]).collect();
    watched.sort_unstable();
    watched.dedup();
    let next = (follow_key(w), watched.into_iter().map(|e| (e, pose_bits(w, e))).collect());
    if let Some(mut seen) = app.world.runtime_mut::<Seen>() {
        seen.follow = Some(next);
    }
}

fn follow_key(w: &World) -> [u64; 4] {
    [w.store_version::<Socket>(), w.store_version::<DepthLayer>(), w.store_version::<Visual>(), w.store_version::<Part>()]
}

/// A copy of sockets and plugs starts free (`machine.copy`, the editor's duplicate): no dock
/// is copied (the tick docks what is within reach), and no request or memory of one.
pub(crate) fn reset_copied(app: &mut App, made: &[Entity]) {
    if !app.world.is_registered::<Socket>() {
        return;
    }
    for e in made {
        if let Some(mut s) = app.world.get_mut::<Socket>(*e)
            && (s.plug.is_some() || s.joint.is_some())
        {
            s.plug = None;
            s.joint = None;
        }
        if let Some(mut p) = app.world.get_mut::<Plug>(*e)
            && (p.socket.is_some() || p.to.is_some() || p.from.is_some())
        {
            p.socket = None;
            p.to = None;
            p.from = None;
        }
    }
}

/// A reference a capture drops that is a socket's or a plug's state (`machine.copy` and
/// `machine.save` make them free, so it is not reported).
pub(crate) fn is_state_ref(component: &str, pointer: &str) -> bool {
    matches!((component, pointer), (Socket::NAME, "/plug" | "/joint") | (Plug::NAME, "/socket" | "/to" | "/from"))
}

/// The components of an entity of a saved kind with its socket and plug free.
pub(crate) fn free_json(c: &mut serde_json::Map<String, gv_core::Value>) {
    if let Some(gv_core::Value::Object(s)) = c.get_mut(Socket::NAME) {
        for k in ["plug", "joint"] {
            s.insert(k.into(), gv_core::Value::Null);
        }
    }
    if let Some(gv_core::Value::Object(p)) = c.get_mut(Plug::NAME) {
        for k in ["socket", "to", "from"] {
            p.insert(k.into(), gv_core::Value::Null);
        }
    }
}

/// The dock connectors that hold one of `bodies` (sorted) to a body that is not one of them,
/// sorted: what a copy or a saved kind leaves out.
pub(crate) fn docks_out(world: &World, bodies: &[Entity]) -> Vec<Entity> {
    if !world.is_registered::<Socket>() {
        return Vec::new();
    }
    let member = |b: Entity| bodies.binary_search(&b).is_ok();
    let mut out: Vec<Entity> = world
        .store::<Socket>()
        .iter()
        .filter_map(|(_, s)| {
            let (p, j) = (s.plug?, s.joint?);
            (member(s.host) != member(p)).then_some(j)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

// ------------------------------------------------------------------------------------ API

mod api;
pub use api::register;

// ------------------------------------------------------------------------------------ plugin

/// The `dock` plugin: `dock.Socket`, `dock.Plug`, `dock.update` (Tick 205), `dock.out` (Tick
/// 531) and the `dock.*` methods.
pub struct DockPlugin;

impl Plugin for DockPlugin {
    fn name(&self) -> &'static str {
        "dock"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Socket>(
                "A socket on a part's edge, an entity of its own: {host, local, dir, accepts, reach (m), strength (N), on; plug, joint}. An armed plug of its tag within reach on its layer docks (Tick 205).",
            )
            .register::<Plug>(
                "On a small body, what docks into a dock.Socket: {tag, armed; socket, to, from}. Docked it is held by a dock connector with a joint.Stress of the socket's strength: pulled harder it comes out.",
            );
        app.world.insert_runtime(Seen::default());
        app.add_system(Stage::Tick, "dock.update", UPDATE_ORDER, update);
        app.add_system(Stage::Tick, "dock.out", OUT_ORDER, out);
        api::register(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket() -> Socket {
        Socket {
            host: Entity::from_bits(3),
            local: [0.01, 0.0],
            dir: [1.0, 0.0],
            accepts: "power".into(),
            reach: DEFAULT_REACH,
            strength: DEFAULT_STRENGTH,
            on: true,
            plug: None,
            joint: None,
        }
    }

    #[test]
    fn a_socket_refuses_what_it_cannot_be() {
        assert!(socket().check_invariants().is_ok());
        for bad in [
            Socket { local: [f32::NAN, 0.0], ..socket() },
            Socket { local: [2.0, 0.0], ..socket() },
            Socket { dir: [0.0, 0.0], ..socket() },
            Socket { dir: [f32::INFINITY, 0.0], ..socket() },
            Socket { accepts: String::new(), ..socket() },
            Socket { accepts: "Power".into(), ..socket() },
            Socket { reach: 0.0, ..socket() },
            Socket { reach: -1.0, ..socket() },
            Socket { reach: f32::NAN, ..socket() },
            Socket { strength: 0.0, ..socket() },
            Socket { strength: -2.0, ..socket() },
            Socket { strength: 1.0e9, ..socket() },
        ] {
            assert!(bad.check_invariants().is_err(), "{bad:?}");
        }
        let p = Plug { tag: "x".repeat(MAX_TAG + 1), armed: true, socket: None, to: None, from: None };
        assert!(p.check_invariants().is_err());
    }

    #[test]
    fn angles_wrap_and_seats_point_in() {
        use std::f32::consts::PI;
        assert!((wrap(3.0 * PI / 2.0) + PI / 2.0).abs() < 1e-6);
        assert_eq!(wrap(0.5), 0.5);
        assert_eq!(wrap(f32::NAN), 0.0);
        assert!((seat_angle([1.0, 0.0]).abs() - PI).abs() < 1e-6);
        assert!((seat_angle([0.0, 2.0]) + PI / 2.0).abs() < 1e-6);
        assert!(seat_angle([-1.0, 0.0]).abs() < 1e-6);
    }
}
