//! Building on depth layers: parts, tool items and connectors (docs/systems/workshop.md).
//!
//! - `build.Part`: something a hand can carry (gears, rods, wheels, rope segments, tool items).
//!   `sockets` are part-local points that lock onto an anchor pin.
//! - `build.Anchor`: a pin fixed to a host body (or to the world) that sticks into the layer in
//!   front of it. A part that arrives on that layer with a socket over the pin is locked onto it
//!   (revolute joint); a motor anchor drives it. Hands on the pin's layer can grab the host by it.
//! - `build.Fastener` (on a `physics.Joint` entity): `screw` (two bodies on adjacent layers),
//!   `weld` (two bodies on one layer), `link` (rope segments). Fastened bodies form one group
//!   that changes layer together ([`shift`]).
//! - Tool items (`screw`, `anchor`, `motor`, `welder`) are parts; [`use_item`] applies one where
//!   it is.
//!
//! Everything here is simulation state (components) changed by tick systems or `build.*` API
//! calls: deterministic, snapshotted, replayable. Angles use libm sin/cos (the platform's differ
//! between native and wasm).
use crate::hand::Hand;
use gv_assets::scene::{Placement, spawn_prefab};
use gv_core::{ApiError, App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Transform2D, Value, World, json, spec};
use gv_physics::layers::{self, CircleQuery};
use gv_physics::{
    BodyKind, Collider, DepthLayer, Joint, JointKind, MassMode, MassProps, Motor, MotorModel, PhysicsState, RigidBody, Shape, sync_world,
};
use gv_render::Visual;
use std::collections::{BTreeMap, BTreeSet};

/// World Z distance between adjacent depth layers (m); layer `i` is drawn at `i * LAYER_SPACING`.
pub const LAYER_SPACING: f32 = 0.008;
/// Depth layers hands and parts may use.
pub const MIN_LAYER: i32 = 0;
pub const MAX_LAYER: i32 = 7;
/// The workshop is the square |x|, |y| <= `BOUNDS` (m): cursors stay inside it, nothing is
/// spawned outside it, and a part that leaves it is removed.
pub const BOUNDS: f32 = 10.0;
/// Most `build.Part` entities a workshop holds (a rope is [`ROPE_SEGMENTS`] of them): spawns
/// beyond it are refused, so no player can grow the world, and its snapshots, without end.
pub const MAX_PARTS: usize = 1024;
/// Most pins, screws and welds a workshop holds: a used anchor, motor or screw item frees its
/// part and leaves a connector, which [`MAX_PARTS`] does not count.
pub const MAX_CONNECTORS: usize = 1024;
/// Most bodies a forced spawn (`build.spawn {force: true}`) may be put into. It bounds what a
/// pile costs: with it the parts of a full workshop overlap in at most 8 x [`MAX_PARTS`] pairs,
/// without it in half a million (a tick of more than a minute that ends in a solver panic).
pub const MAX_FORCED_OVERLAP: usize = 8;
/// A socket locks onto a pin when they are at most this far apart (m). More than the offset
/// between adjacent layers as the camera shows them: layers are 8 mm apart in depth and seen in
/// perspective, so a part lined up on screen over a pin of the next layer is up to 5.2 mm from
/// it in world x/y (bottom corners of the board, top layers).
pub const LOCK_TOLERANCE: f32 = 0.006;
/// A part snapped onto a pin is turned at most [`SEAT_STEPS`] steps of [`SEAT_STEP`] (1°) either
/// way to make it fit: [`SEAT_TURN`] (rad, 15°) is half a tooth of the smallest gear.
pub const SEAT_STEPS: i32 = 15;
pub const SEAT_STEP: f32 = std::f32::consts::PI / 180.0;
pub const SEAT_TURN: f32 = SEAT_STEPS as f32 * SEAT_STEP;
/// Between whole degrees a seat is looked for in tenths of a degree.
pub const SEAT_FINE: f32 = SEAT_STEP / 10.0;
/// A seated part is clear of something when they are less than this deep in each other (m):
/// 0.02 mm, a tenth of the gap two bodies in resting contact keep.
pub const SEAT_CLEAR: f32 = 0.00002;
/// Turns between whole degrees tried at most for one seat.
const SEAT_FINE_TRIES: u32 = 64;
/// Two gears on pins mesh when the pins are the sum of their pitch radii apart, or a little
/// more: from [`MESH_TIGHT`] less (closer, the teeth are pressed into each other and the train
/// drags or jams) to [`MESH_LOOSE`] more (further, only the tips of the teeth meet and jam).
/// Measured with a motor on every pair of the catalog: full speed and the right ratio all the
/// way through this range.
pub const MESH_TIGHT: f32 = 0.00005;
pub const MESH_LOOSE: f32 = 0.003;
/// Where a pin goes that is moved to let its gear mesh: this much more than the sum of the
/// pitch radii when it was too close, [`MESH_FAR`] when it was too far.
pub const MESH_NEAR: f32 = 0.0002;
pub const MESH_FAR: f32 = 0.0025;
/// A pin moves this far at most to let its gear mesh (m).
pub const MESH_REACH: f32 = 0.002;
/// Height of a gear tooth above the pitch circle (module 2 mm): gears whose pins are further
/// apart than their pitch radii and two of these do not touch.
const ADDENDUM: f32 = 0.002;
/// A hand reaches pins and connectors within this distance of its centre (m).
pub const PIN_REACH: f32 = 0.012;
/// The welder joins the two nearest bodies within this distance of its centre (m).
pub const WELD_REACH: f32 = 0.012;
/// Radius of an anchor pin (m): two pins cannot share a spot.
pub const PIN_RADIUS: f32 = 0.0035;
/// Default speed (rad/s) and torque limit (N·m) of a motor anchor.
pub const MOTOR_SPEED: f32 = 3.0;
pub const MOTOR_TORQUE: f32 = 0.2;
/// Torque a motor pin applies per rad/s it is off its speed, N·m·s (up to its torque limit).
pub const MOTOR_GAIN: f32 = 100.0;
/// How far ahead of a moving part contacts are predicted in one physics step (m), its
/// `physics.RigidBody.soft_ccd`: what a part at 20 m/s covers in two of the workshop's eight
/// physics steps per tick (a quarter of a tick).
pub const SOFT_CCD: f32 = 0.085;
/// No part moves faster than this (m/s): a part thrown at the parts of the workshop (or two
/// thrown at each other) is stopped on them up to about 20 m/s between the two, and a gear
/// that hit its neighbour faster ended up inside it for good. Falls, throws and motors stay far
/// below it (a fall from the ceiling: 2.4 m/s; a rod_11 at 100 rad/s: 5.5 m/s at its tip).
pub const MAX_PART_SPEED: f32 = 8.0;
/// Radius of a marble (m).
pub const MARBLE_RADIUS: f32 = 0.008;
/// Radius of a rope drum (m): a turn winds 2π × 9 mm = 57 mm of rope.
pub const DRUM_RADIUS: f32 = 0.009;
/// Half extents of a block and of a weight (m).
pub const BLOCK_HALF: [f32; 2] = [0.012, 0.012];
pub const WEIGHT_HALF: [f32; 2] = [0.01, 0.008];
/// Half extents of the welder item, a square (m).
pub const WELDER_HALF: [f32; 2] = [0.004, 0.004];
/// How deep a new part may go into what it rests on (m): the room check lets it touch.
pub const SPAWN_TOUCH: f32 = 0.0002;
/// Rope: segment count, spacing (m), capsule radius (m) and segment mass (kg).
pub const ROPE_SEGMENTS: usize = 12;
pub const ROPE_PITCH: f32 = 0.008;
pub const ROPE_RADIUS: f32 = 0.0015;
pub const ROPE_SEGMENT_MASS: f32 = 0.008;

// ------------------------------------------------------------------------------------ math

/// `v` rotated by `rot` radians (CCW).
pub fn rotate(v: [f32; 2], rot: f32) -> [f32; 2] {
    let (s, c) = (libm::sinf(rot), libm::cosf(rot));
    [c * v[0] - s * v[1], s * v[0] + c * v[1]]
}
/// Body-local point → world.
pub fn to_world(t: &Transform2D, local: [f32; 2]) -> [f32; 2] {
    let r = rotate(local, t.rot);
    [t.pos[0] + r[0], t.pos[1] + r[1]]
}
/// World point → body-local.
pub fn to_local(t: &Transform2D, world: [f32; 2]) -> [f32; 2] {
    rotate([world[0] - t.pos[0], world[1] - t.pos[1]], -t.rot)
}
pub fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    (dx * dx + dy * dy).sqrt()
}
/// World Z of a depth layer's plane.
pub fn layer_z(layer: i32) -> f32 {
    layer as f32 * LAYER_SPACING
}
/// Inside the workshop (false for a NaN).
pub fn inside(p: [f32; 2]) -> bool {
    p[0].abs() <= BOUNDS && p[1].abs() <= BOUNDS
}
fn finite2(p: [f32; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}
pub(crate) fn pose(world: &World, e: Entity) -> Option<Transform2D> {
    world.get::<Transform2D>(e).map(|t| *t)
}
pub fn layer_of(world: &World, e: Entity) -> Option<i32> {
    world.get::<DepthLayer>(e).map(|l| l.index)
}
pub(crate) fn is_dynamic(world: &World, e: Entity) -> bool {
    world.get::<RigidBody>(e).is_some_and(|rb| rb.kind == BodyKind::Dynamic)
}

// ------------------------------------------------------------------------------------ components

/// `build.Part`: a thing hands carry and connect. Spawn one with `build.spawn` (or a hand's
/// `spawn` action); `build.catalog` lists the kinds.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// Catalog kind, e.g. "gear_20", "rod_7", "screw".
    pub kind: String,
    /// Part-local points [x, y] (m) that lock onto an anchor pin when the part arrives on the
    /// pin's layer (gear bores, rod holes, rope ends).
    #[serde(default)]
    pub sockets: Vec<[f32; 2]>,
}
impl Component for Part {
    const NAME: &'static str = "build.Part";
}

/// Drive of a motor anchor.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PinMotor {
    /// Running. Off = the locked part turns freely.
    pub on: bool,
    /// Target speed of the locked part relative to the host, rad/s (CCW positive).
    pub speed: f32,
    /// Torque limit, N·m.
    pub max_torque: f32,
}

/// A part locked onto an anchor pin.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    /// The locked part.
    pub part: Entity,
    /// The revolute `physics.Joint` entity holding it.
    pub joint: Entity,
    /// The part's socket on the pin (part-local).
    pub socket: [f32; 2],
}

/// `build.Anchor`: a pin on a host body (or the world) sticking into depth layer `layer`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    /// Body the pin is fixed to; none = the world (the pin entity is then a fixed body itself).
    #[serde(default)]
    pub host: Option<Entity>,
    /// Pin position in the host's frame (world position for a world pin), m.
    pub local: [f32; 2],
    /// Depth layer the pin is in: parts on it lock onto the pin, hands on it can grab the pin.
    /// For a hosted pin this is always the host's layer + 1.
    pub layer: i32,
    /// Motor anchors drive the locked part.
    #[serde(default)]
    pub motor: Option<PinMotor>,
    /// The part locked on the pin, if any.
    #[serde(default)]
    pub lock: Option<Lock>,
}
impl Component for Anchor {
    const NAME: &'static str = "build.Anchor";
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FastenerKind {
    /// Fixed joint between two bodies on adjacent layers.
    Screw,
    /// Fixed joint between two bodies on the same layer.
    Weld,
    /// Revolute joint between two rope segments.
    Link,
}

/// `build.Fastener`: marks a `physics.Joint` entity as a screw, weld or rope link. Bodies joined
/// by fasteners change layer together; despawn the entity to undo it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Fastener {
    /// screw | weld | link.
    pub kind: FastenerKind,
}
impl Component for Fastener {
    const NAME: &'static str = "build.Fastener";
}

/// `build.Kit`: scene placeholder replaced by a catalog part at the entity's `core.Transform2D`
/// on the first tick (so scenes can place parts without repeating their components).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Kit {
    /// Catalog kind (`build.catalog`).
    pub kind: String,
    /// Depth layer of the part.
    #[serde(default)]
    pub layer: i32,
}
impl Component for Kit {
    const NAME: &'static str = "build.Kit";
}

// ------------------------------------------------------------------------------------ catalog

/// One spawnable kind.
pub struct Kind {
    pub name: &'static str,
    pub doc: &'static str,
    /// Cooked part stem ("core:/prefabs/parts/<stem>.prefab.json"); none = built in code.
    pub cooked: Option<&'static str>,
    pub sockets: &'static [[f32; 2]],
    /// Bounding radius about the origin (m).
    pub radius: f32,
    /// Long parts: `(x0, x1, r)`, a bar of half-width `r` along local X from `x0 - r` to
    /// `x1 + r`. The room `build.spawn` needs is this bar, else the bounding circle.
    pub bar: Option<(f32, f32, f32)>,
    /// Box-shaped parts: half extents (m). The room `build.spawn` needs is this box, so it may
    /// rest on what it touches.
    pub boxed: Option<[f32; 2]>,
    /// Tool item (`build.use` / a hand's `use` applies it).
    pub tool: bool,
}

const BORE: &[[f32; 2]] = &[[0.0, 0.0]];
const HOLES_5: &[[f32; 2]] = &[[-0.02, 0.0], [-0.01, 0.0], [0.0, 0.0], [0.01, 0.0], [0.02, 0.0]];
const HOLES_7: &[[f32; 2]] = &[[-0.03, 0.0], [-0.02, 0.0], [-0.01, 0.0], [0.0, 0.0], [0.01, 0.0], [0.02, 0.0], [0.03, 0.0]];
const HOLES_11: &[[f32; 2]] = &[
    [-0.05, 0.0],
    [-0.04, 0.0],
    [-0.03, 0.0],
    [-0.02, 0.0],
    [-0.01, 0.0],
    [0.0, 0.0],
    [0.01, 0.0],
    [0.02, 0.0],
    [0.03, 0.0],
    [0.04, 0.0],
    [0.05, 0.0],
];
const CRANK: &[[f32; 2]] = &[[0.0, 0.0], [0.04, 0.0]];

const fn part(name: &'static str, doc: &'static str, cooked: Option<&'static str>, sockets: &'static [[f32; 2]], radius: f32) -> Kind {
    Kind { name, doc, cooked, sockets, radius, bar: None, boxed: None, tool: false }
}
/// A rod with holes from `-half` to `half` (m): 10 mm wide, round ends.
const fn rod(name: &'static str, doc: &'static str, cooked: &'static str, sockets: &'static [[f32; 2]], half: f32) -> Kind {
    Kind { name, doc, cooked: Some(cooked), sockets, radius: half + 0.006, bar: Some((-half, half, 0.0055)), boxed: None, tool: false }
}
/// A box-shaped part without sockets: `half` its half extents, `radius` its half-diagonal (m).
const fn block(name: &'static str, doc: &'static str, half: [f32; 2], radius: f32) -> Kind {
    Kind { name, doc, cooked: None, sockets: &[], radius, bar: None, boxed: Some(half), tool: false }
}
const fn tool(name: &'static str, doc: &'static str, radius: f32) -> Kind {
    Kind { name, doc, cooked: None, sockets: &[], radius, bar: None, boxed: None, tool: true }
}

/// Everything `build.spawn` makes, in toolbox order.
pub const CATALOG: &[Kind] = &[
    part("gear_12", "Spur gear, 12 teeth, module 2 mm (pitch radius 12 mm); socket: bore", Some("spur_gear_z12"), BORE, 0.0145),
    part("gear_20", "Spur gear, 20 teeth, module 2 mm (pitch radius 20 mm); socket: bore", Some("spur_gear"), BORE, 0.0225),
    part("gear_32", "Spur gear, 32 teeth, module 2 mm (pitch radius 32 mm); socket: bore", Some("spur_gear_z32"), BORE, 0.0345),
    rod("rod_5", "Perforated rod, 5 holes at 10 mm pitch; sockets: the holes", "perforated_beam_5", HOLES_5, 0.02),
    rod("rod_7", "Perforated rod, 7 holes at 10 mm pitch; sockets: the holes", "perforated_beam", HOLES_7, 0.03),
    rod("rod_11", "Perforated rod, 11 holes at 10 mm pitch; sockets: the holes", "perforated_beam_11", HOLES_11, 0.05),
    Kind {
        name: "crank",
        doc: "Crank arm, 40 mm throw; sockets: pivot [0, 0] and crank pin [0.04, 0]",
        cooked: Some("crank_arm"),
        sockets: CRANK,
        radius: 0.047,
        bar: Some((0.0, 0.037, 0.0095)),
        boxed: None,
        tool: false,
    },
    part("wheel", "Rubber wheel, radius 20 mm; socket: hub", None, BORE, 0.02),
    part("marble", "Glass marble, radius 8 mm; no sockets", None, &[], MARBLE_RADIUS),
    part(
        "drum",
        "Rope drum, radius 9 mm: a rope tied to it (build.rope) winds on as it turns counter-clockwise and off clockwise; put it on a motor axle for a winch; socket: hub",
        None,
        BORE,
        DRUM_RADIUS + 0.0015,
    ),
    block(
        "block",
        "Wooden block, 24 x 24 mm, 6 g: a load, a spacer, a cab; no sockets (an axle or a fixing goes where you point)",
        BLOCK_HALF,
        0.017,
    ),
    block("weight", "Steel weight, 20 x 16 mm, 40 g: a counterweight or a load; no sockets", WEIGHT_HALF, 0.013),
    part(
        "rope",
        "Chain rope: 12 linked segments (each a part), 96 mm along X; sockets: the outer end of the first and of the last segment. A rope that winds on a drum is made with the Rope tool (build.rope)",
        None,
        &[],
        0.05,
    ),
    tool("screw", "Tool item. Use it above two bodies on adjacent layers: fixes them together where it is", 0.003),
    tool(
        "anchor",
        "Tool item. Use it above a body (or the bare board): leaves a pin there; parts snapped onto the pin's layer lock on it",
        0.004,
    ),
    tool("motor", "Tool item. Like an anchor, but its pin drives the part locked on it", 0.006),
    // A box: its corners reach 5.7 mm, and the room it needs is that box, not a circle.
    Kind {
        name: "welder",
        doc: "Tool item (not used up). Use it between two bodies on its own layer: welds them together",
        cooked: None,
        sockets: &[],
        radius: 0.0057,
        bar: None,
        boxed: Some(WELDER_HALF),
        tool: true,
    },
];

pub fn kind(name: &str) -> Option<&'static Kind> {
    CATALOG.iter().find(|k| k.name == name)
}

pub fn unknown_kind(method: &str, name: &str) -> ApiError {
    let names: Vec<&str> = CATALOG.iter().map(|k| k.name).collect();
    ApiError::invalid(format!("{method}: unknown kind '{name}'"))
        .hint("build.catalog lists the kinds with what they are")
        .with("similar", json!(gv_core::registry::similar(name, names.iter().copied())))
        .with("kinds", json!(names))
}

fn is_tool(world: &World, e: Entity) -> bool {
    world.get::<Part>(e).is_some_and(|p| kind(&p.kind).is_some_and(|k| k.tool))
}

/// Can connectors (screws, welds, anchors) attach to `e`? Any body that is not a hand or a tool.
pub(crate) fn buildable(world: &World, e: Entity) -> bool {
    !world.has::<Hand>(e) && !is_tool(world, e)
}

// ------------------------------------------------------------------------------------ queries

/// Entities whose collider is within `radius` of `center` on `layer` (bodies on every layer
/// included unless `layered_only`), nearest first.
pub fn near(app: &mut App, center: [f32; 2], radius: f32, layer: i32, layered_only: bool, exclude: &[Entity]) -> Vec<(Entity, f32)> {
    sync_world(&mut app.world);
    let st = app.world.resource::<PhysicsState>();
    let q = CircleQuery { layer: Some(layer), layered_only, mask: None, exclude, sensors: false };
    let mut hits: Vec<(Entity, f32)> = layers::circle_hits(&st, center, radius, &q).into_iter().map(|h| (h.entity, h.distance)).collect();
    // Stable: equal distances keep entity order.
    hits.sort_by(|a, b| a.1.total_cmp(&b.1));
    hits
}

/// The buildable body a pin or screw at world point `p` goes into on `layer`: the nearest one
/// within the pin's radius, so the middle of a hole counts (bodies on every layer do not).
pub(crate) fn body_at(app: &mut App, p: [f32; 2], layer: i32, exclude: &[Entity]) -> Option<Entity> {
    let hits = near(app, p, PIN_RADIUS, layer, true, exclude);
    hits.into_iter().map(|(e, _)| e).find(|e| buildable(&app.world, *e))
}

/// World position of an anchor pin.
pub fn pin_pos(world: &World, a: &Anchor) -> Option<[f32; 2]> {
    match a.host {
        Some(h) => pose(world, h).map(|t| to_world(&t, a.local)),
        None => Some(a.local),
    }
}

pub(crate) fn anchors(world: &World) -> Vec<(Entity, Anchor)> {
    world.store::<Anchor>().iter().map(|(e, a)| (e, a.clone())).collect()
}

/// `(joint entity, kind, a, b)` of every fastener.
pub(crate) fn fasteners(world: &World) -> Vec<(Entity, FastenerKind, Entity, Entity)> {
    let joints = world.store::<Joint>();
    world.store::<Fastener>().iter().filter_map(|(e, f)| joints.get(e).map(|j| (e, f.kind, j.a, j.b))).collect()
}

/// Bodies fastened to `root` (screws, welds, rope links), `root` included, sorted.
pub fn group_of(world: &World, root: Entity) -> Vec<Entity> {
    let links = fasteners(world);
    let mut group = BTreeSet::from([root]);
    let mut todo = vec![root];
    while let Some(e) = todo.pop() {
        for (_, _, a, b) in &links {
            let other = if *a == e {
                *b
            } else if *b == e {
                *a
            } else {
                continue;
            };
            if group.insert(other) {
                todo.push(other);
            }
        }
    }
    group.into_iter().collect()
}

// ------------------------------------------------------------------------------------ spawning

pub(crate) fn named(app: &mut App, name: &str, pos: [f32; 2], rot: f32) -> Entity {
    let e = app.world.spawn_named(name);
    app.world.insert(e, Transform2D { pos, rot });
    e
}

struct BodySpec {
    shape: Shape,
    mass: f32,
    friction: f32,
    /// Collision category / filter bits (`physics.Collider.layer` / `mask`).
    bits: (u32, u32),
    /// Linear and angular damping, 1/s.
    damping: (f32, f32),
    mesh: String,
    material: &'static str,
}

#[allow(clippy::too_many_arguments)]
fn spawn_body(app: &mut App, name: &str, kind: &Kind, pos: [f32; 2], rot: f32, layer: i32, sockets: Vec<[f32; 2]>, b: BodySpec) -> Entity {
    let e = named(app, name, pos, rot);
    app.world
        .insert(e, RigidBody { linear_damping: b.damping.0, angular_damping: b.damping.1, soft_ccd: SOFT_CCD, ..RigidBody::default() });
    let mut c = Collider::new(b.shape);
    c.friction = b.friction;
    (c.layer, c.mask) = b.bits;
    app.world.insert(e, c);
    app.world.insert(e, MassProps { mass: b.mass, center: Some([0.0, 0.0]), inertia: None, mode: MassMode::Replace });
    app.world.insert(e, DepthLayer { index: layer });
    app.world.insert(e, Visual { mesh: b.mesh, material: b.material.into(), z: layer_z(layer), ..Default::default() });
    app.world.insert(e, Part { kind: kind.name.into(), sockets });
    e
}

const ALL: (u32, u32) = (1, u32::MAX);
/// Rope segments are in category 2 and ignore it: a rope never collides with rope.
const ROPE_BITS: (u32, u32) = (2, !2);

/// Circles (centre, radius) a new `kind` at `pos` must find empty: they cover its collider.
pub fn footprint(k: &Kind, pos: [f32; 2], rot: f32) -> Vec<([f32; 2], f32)> {
    if k.name == "rope" {
        return (0..ROPE_SEGMENTS).map(|i| (rope_point(pos, rot, i), ROPE_PITCH * 0.5 + ROPE_RADIUS)).collect();
    }
    let Some((x0, x1, r)) = k.bar else { return vec![(pos, k.radius)] };
    // Circles at most 0.9 r apart leave no gap worth a part along the bar's edges.
    let n = ((x1 - x0) / (0.9 * r)).ceil().max(1.0) as usize;
    (0..=n)
        .map(|i| {
            let p = rotate([x0 + (x1 - x0) * i as f32 / n as f32, 0.0], rot);
            ([pos[0] + p[0], pos[1] + p[1]], r)
        })
        .collect()
}

/// The room a kind needs, for error hints.
fn room_text(k: &Kind) -> String {
    let mm = |m: f32| format!("{:.1}", m * 1000.0);
    match (k.boxed, k.bar) {
        (Some(h), _) => format!("its {} x {} mm box clear; it may rest on a surface", mm(2.0 * h[0]), mm(2.0 * h[1])),
        (None, Some((_, _, r))) => format!("{} mm clear on each side of its middle line", mm(r)),
        (None, None) => format!("{} mm clear around its centre", mm(k.radius)),
    }
}

/// Centre of rope segment `i` of a rope centred on `pos`.
fn rope_point(pos: [f32; 2], rot: f32, i: usize) -> [f32; 2] {
    let x = (i as f32 - (ROPE_SEGMENTS as f32 - 1.0) * 0.5) * ROPE_PITCH;
    let r = rotate([x, 0.0], rot);
    [pos[0] + r[0], pos[1] + r[1]]
}

/// What is in the way of a new `kind` at `pos` on `layer` (colliders on that layer or on every
/// layer), in entity order.
pub fn spawn_blockers(app: &mut App, k: &Kind, pos: [f32; 2], rot: f32, layer: i32) -> Vec<Entity> {
    sync_world(&mut app.world);
    let st = app.world.resource::<PhysicsState>();
    let q = CircleQuery { layer: Some(layer), layered_only: false, mask: None, exclude: &[], sensors: false };
    let mut out = BTreeSet::new();
    if let Some(half) = k.boxed {
        out.extend(layers::box_hits(&st, pos, half, rot, SPAWN_TOUCH, &q));
        return out.into_iter().collect();
    }
    for (c, r) in footprint(k, pos, rot) {
        out.extend(layers::circle_hits(&st, c, r, &q).into_iter().map(|h| h.entity));
    }
    out.into_iter().collect()
}

/// Density of the workshop's gears: POM, an acetal plastic (kg/m³).
pub const GEAR_DENSITY: f32 = 1410.0;
/// Density of the workshop's rods: steel strip (kg/m³).
pub const ROD_DENSITY: f32 = 7850.0;

/// How much heavier (or lighter) the workshop makes a cooked part than its CAD design: the
/// workshop's gears are POM, not the design's steel ([`GEAR_DENSITY`]), and its rods steel, not
/// the cooked aluminium ([`ROD_DENSITY`]). Inertia scales with the mass. A steel gear_32 was 147 g
/// against 3.3 g for a rod_5: dropped onto the rod it pressed it through the bench (the solver
/// cannot hold a part 44 times heavier on a light one in one tick), and a gear_20 lying on a
/// rod rocked for ever. Now they are 26 g and 9.6 g.
pub fn material_scale(kind: &str) -> f32 {
    const STEEL: f32 = 7850.0;
    const ALUMINIUM: f32 = 2700.0;
    match kind {
        "gear_12" | "gear_20" | "gear_32" => GEAR_DENSITY / STEEL,
        "rod_5" | "rod_7" | "rod_11" => ROD_DENSITY / ALUMINIUM,
        _ => 1.0,
    }
}

/// Make a cooked part safe to throw around: contacts predicted along its motion
/// ([`SOFT_CCD`]) and a collider without holes (its holes only take pins).
fn harden(app: &mut App, e: Entity) {
    if let Some(mut rb) = app.world.get_mut::<RigidBody>(e) {
        rb.soft_ccd = SOFT_CCD;
    }
    if let Some(mut c) = app.world.get_mut::<Collider>(e)
        && let Shape::Asset { solid, .. } = &mut c.shape
    {
        *solid = true;
    }
}

/// What [`spawn`] does about bodies in the way of the new part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    /// Refuse when anything is in the way (a hand's spawn, `build.spawn`).
    Clear,
    /// Put the part into what is in the way, [`MAX_FORCED_OVERLAP`] bodies at most
    /// (`build.spawn {force: true}`).
    Forced,
    /// Where the scene says (a `build.Kit` placeholder): no check, the scene's author answers
    /// for it.
    Authored,
}

/// Spawn a catalog part at `pos` on `layer`. Returns its entities (the root first; a rope has
/// one per segment). Refuses when something is in the way (see [`Room`]), outside the workshop
/// ([`BOUNDS`]) and when the workshop is full ([`MAX_PARTS`]).
pub fn spawn(
    app: &mut App,
    kind_name: &str,
    pos: [f32; 2],
    rot: f32,
    layer: i32,
    name: Option<&str>,
    room: Room,
) -> Result<Vec<Entity>, ApiError> {
    let k = kind(kind_name).ok_or_else(|| unknown_kind("build.spawn", kind_name))?;
    if !finite2(pos) || !rot.is_finite() {
        return Err(ApiError::invalid(format!("build.spawn: pos {pos:?} / rot {rot} must be finite"))
            .hint("pos is [x, y] in metres, rot in radians"));
    }
    if !inside(pos) {
        return Err(ApiError::invalid(format!("build.spawn: pos {pos:?} is outside the workshop (|x|, |y| <= {BOUNDS} m)"))
            .hint("parts that leave the workshop are removed: spawn inside it"));
    }
    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
        return Err(ApiError::invalid(format!("build.spawn: layer {layer} is outside {MIN_LAYER}..={MAX_LAYER}"))
            .hint("layer 0 is the one nearest the board"));
    }
    let (have, more) = (app.world.store::<Part>().len(), if kind_name == "rope" { ROPE_SEGMENTS } else { 1 });
    if have + more > MAX_PARTS {
        return Err(ApiError::bad_state(format!("build.spawn: the workshop is full ({have} of {MAX_PARTS} parts)"))
            .hint("delete parts first (build.delete, a hand's delete); a rope is 12 parts")
            .with("parts", json!(have))
            .with("max_parts", json!(MAX_PARTS)));
    }
    if room != Room::Authored {
        let blocked = spawn_blockers(app, k, pos, rot, layer);
        if room == Room::Clear && !blocked.is_empty() {
            return Err(ApiError::bad_state(format!("build.spawn: no room for a {kind_name} at {pos:?} on layer {layer}"))
                .hint(format!(
                    "move what is in the way (blocked_by) or pick another spot or layer: a {kind_name} needs {} (force: true puts it into them)",
                    room_text(k)
                ))
                .with("blocked_by", json!(blocked)));
        }
        if blocked.len() > MAX_FORCED_OVERLAP {
            return Err(ApiError::bad_state(format!(
                "build.spawn: {} bodies are in the way of a {kind_name} at {pos:?} on layer {layer}, and force puts a part into {MAX_FORCED_OVERLAP} at most",
                blocked.len()
            ))
            .hint("a pile of parts inside each other costs the simulation dearly: move or delete what is in the way (blocked_by), or pick another spot or layer")
            .with("blocked_by", json!(blocked))
            .with("max_forced_overlap", json!(MAX_FORCED_OVERLAP)));
        }
    }
    let name = name.unwrap_or(k.name);
    if let Some(stem) = k.cooked {
        let path = format!("core:/prefabs/parts/{stem}.prefab.json");
        let sp =
            spawn_prefab(app, &path, Some(Placement { pos, rot }), Some(name.to_string()), &serde_json::Map::new())?.ok_or_else(|| {
                ApiError::bad_state(format!("build.spawn: {path} is still loading")).hint("call engine.wait_ready, then try again")
            })?;
        let root =
            sp.entities.first().map(|s| s.entity).ok_or_else(|| ApiError::internal(format!("build.spawn: {path} spawned nothing")))?;
        app.world.insert(root, DepthLayer { index: layer });
        app.world.insert(root, Part { kind: k.name.into(), sockets: k.sockets.to_vec() });
        harden(app, root);
        let scale = material_scale(k.name);
        if scale != 1.0
            && let Some(mut m) = app.world.get_mut::<MassProps>(root)
        {
            m.mass *= scale;
            m.inertia = m.inertia.map(|i| i * scale);
        }
        if let Some(mut v) = app.world.get_mut::<Visual>(root) {
            v.z = layer_z(layer);
        }
        return Ok(sp.entities.iter().map(|s| s.entity).collect());
    }
    let cyl = |r: f32, h: f32| format!("builtin:/prim/cylinder?r={r}&h={h}&seg=32&bevel=0.0004");
    let one = |app: &mut App, b: BodySpec| vec![spawn_body(app, name, k, pos, rot, layer, k.sockets.to_vec(), b)];
    Ok(match k.name {
        "wheel" => one(
            app,
            BodySpec {
                shape: Shape::Circle { radius: 0.02 },
                mass: 0.03,
                friction: 1.0,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: cyl(0.02, 0.006),
                material: "pm/rubber",
            },
        ),
        "marble" => one(
            app,
            BodySpec {
                shape: Shape::Circle { radius: MARBLE_RADIUS },
                mass: 0.0054,
                friction: 0.4,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: format!("builtin:/prim/sphere?r={MARBLE_RADIUS}"),
                material: "pm/glass",
            },
        ),
        "drum" => one(
            app,
            BodySpec {
                shape: Shape::Circle { radius: DRUM_RADIUS + 0.0015 },
                mass: 0.008,
                friction: 0.6,
                bits: ALL,
                damping: (0.0, 0.0),
                // Eight flats, so it is seen to turn.
                mesh: format!("builtin:/prim/tube?r={}&inner={}&h=0.007&seg=8", DRUM_RADIUS + 0.0015, PIN_RADIUS + 0.0005),
                material: "pm/brass",
            },
        ),
        "block" => one(
            app,
            BodySpec {
                shape: Shape::Cuboid { half_extents: BLOCK_HALF },
                mass: 0.006,
                friction: 0.7,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: "builtin:/prim/box?w=0.024&h=0.024&d=0.007&bevel=0.0008".into(),
                material: "pm/wood",
            },
        ),
        "weight" => one(
            app,
            BodySpec {
                shape: Shape::Cuboid { half_extents: WEIGHT_HALF },
                mass: 0.04,
                friction: 0.6,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: "builtin:/prim/box?w=0.02&h=0.016&d=0.007&bevel=0.0008".into(),
                material: "pm/steel_painted?tint=#3c4046",
            },
        ),
        "screw" => one(
            app,
            BodySpec {
                shape: Shape::Circle { radius: 0.003 },
                mass: 0.002,
                friction: 0.5,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: cyl(0.003, 0.005),
                material: "pm/steel_brushed",
            },
        ),
        "anchor" => one(
            app,
            BodySpec {
                shape: Shape::Circle { radius: 0.004 },
                mass: 0.004,
                friction: 0.5,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: cyl(0.004, 0.007),
                material: "pm/brass",
            },
        ),
        "motor" => one(
            app,
            BodySpec {
                shape: Shape::Circle { radius: 0.006 },
                mass: 0.02,
                friction: 0.5,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: cyl(0.006, 0.007),
                material: "pm/steel_painted?tint=#d0731a",
            },
        ),
        "welder" => one(
            app,
            BodySpec {
                shape: Shape::Cuboid { half_extents: WELDER_HALF },
                mass: 0.02,
                friction: 0.5,
                bits: ALL,
                damping: (0.0, 0.0),
                mesh: "builtin:/prim/box?w=0.008&h=0.008&d=0.006&bevel=0.0008".into(),
                material: "pm/steel_painted?tint=#c8382c",
            },
        ),
        "rope" => spawn_rope(app, name, k, pos, rot, layer),
        other => return Err(ApiError::internal(format!("build.spawn: kind '{other}' has no builder"))),
    })
}

/// A chain of capsule segments along +X of `rot`, joined end to end by revolute links.
fn spawn_rope(app: &mut App, name: &str, k: &Kind, pos: [f32; 2], rot: f32, layer: i32) -> Vec<Entity> {
    let half = ROPE_PITCH * 0.5;
    // Capsules lie along local Y: a quarter turn back puts local +Y on the rope's +X.
    let seg_rot = rot - std::f32::consts::FRAC_PI_2;
    let mut segs = Vec::with_capacity(ROPE_SEGMENTS);
    for i in 0..ROPE_SEGMENTS {
        let sockets = match i {
            0 => vec![[0.0, -half]],
            i if i + 1 == ROPE_SEGMENTS => vec![[0.0, half]],
            _ => Vec::new(),
        };
        let b = BodySpec {
            shape: Shape::Capsule { half_height: half - ROPE_RADIUS * 0.5, radius: ROPE_RADIUS },
            mass: ROPE_SEGMENT_MASS,
            friction: 0.6,
            bits: ROPE_BITS,
            // A rope loses its swing to the air and its own fibres.
            damping: (1.0, 4.0),
            mesh: format!("builtin:/prim/box?w={}&h={}&d={}&bevel=0.0005", ROPE_RADIUS * 2.0, ROPE_PITCH + ROPE_RADIUS, ROPE_RADIUS * 2.0),
            material: "pm/plastic?tint=#c9a064",
        };
        segs.push(spawn_body(app, name, k, rope_point(pos, rot, i), seg_rot, layer, sockets, b));
    }
    for w in segs.windows(2) {
        let j = app.world.spawn_named("rope_link");
        let kind = JointKind::Revolute { anchor_a: [0.0, half], anchor_b: [0.0, -half], limits: None, motor: None };
        app.world.insert(j, Joint { a: w[0], b: w[1], kind, contacts_enabled: false });
        app.world.insert(j, Fastener { kind: FastenerKind::Link });
    }
    segs
}

// ------------------------------------------------------------------------------------ locks

/// The joint that holds a part on its pin (`anchor_a` on the pin's body, `anchor_b` the part's
/// socket), with the pin's drive. Free (no drive, or off): a revolute joint. Running: a
/// revolute joint whose motor holds its speed with whatever torque that takes, up to the limit
/// ([`MOTOR_GAIN`] as a torque gain; a gain scaled by the driven part's inertia would stall a
/// light wheel at a few thousandths of the limit). Parked (on, speed 0): a fixed joint at the
/// angle `hold` (the part's turn on its host, [`joint_angle`]), whatever the load.
///
/// With the workshop's one solver iteration nothing softer holds a parked part. rapier solves
/// friction only in the pass after the bodies move, where a motor still asks for its speed,
/// the pull of a spring towards the hold included: a crane whose hanging load kept its parked
/// wheels 0.02 rad off their hold rolled along in that pass while its wheels stayed put, and
/// slid 18.7 mm in 5 s (#56). An angle limit pulls back at most 0.15 rad/s and stops when the
/// part falls asleep: a wheel slipped 0.12 rad round its limit under a running winch and
/// stayed there.
fn lock_kind(m: &Option<PinMotor>, anchor_a: [f32; 2], anchor_b: [f32; 2], hold: f32) -> JointKind {
    match m {
        Some(m) if m.on && m.speed == 0.0 => JointKind::Fixed { anchor_a, anchor_b, angle: hold },
        Some(m) if m.on => {
            let motor = Motor {
                target_vel: m.speed,
                target_pos: 0.0,
                stiffness: 0.0,
                max_force: Some(m.max_torque),
                damping: MOTOR_GAIN,
                model: MotorModel::Force,
            };
            JointKind::Revolute { anchor_a, anchor_b, limits: None, motor: Some(motor) }
        }
        _ => JointKind::Revolute { anchor_a, anchor_b, limits: None, motor: None },
    }
}

/// How far `part` is turned on `body`, in [-pi, pi]: the angle a parked lock holds.
fn joint_angle(world: &World, body: Entity, part: Entity) -> f32 {
    let rot = |e| world.get::<Transform2D>(e).map_or(0.0, |t| t.rot);
    let a = rot(part) - rot(body);
    let tau = std::f32::consts::TAU;
    a - tau * libm::floorf((a + std::f32::consts::PI) / tau)
}

/// Lock `socket` of `part` onto pin `pin_e` (free, on the part's layer).
pub(crate) fn lock(app: &mut App, pin_e: Entity, part: Entity, socket: [f32; 2]) {
    let Some(a) = app.world.get_cloned::<Anchor>(pin_e) else { return };
    let (body, anchor_a) = match a.host {
        Some(h) => (h, a.local),
        None => (pin_e, [0.0, 0.0]),
    };
    let j = app.world.spawn_named("lock");
    let kind = lock_kind(&a.motor, anchor_a, socket, joint_angle(&app.world, body, part));
    app.world.insert(j, Joint { a: body, b: part, kind, contacts_enabled: false });
    if let Some(mut a) = app.world.get_mut::<Anchor>(pin_e) {
        a.lock = Some(Lock { part, joint: j, socket });
    }
}

/// Free the part on pin `pin_e`, if any.
fn unlock(app: &mut App, pin_e: Entity) -> bool {
    let lock = app.world.get_mut::<Anchor>(pin_e).and_then(|mut a| a.lock.take());
    match lock {
        Some(l) => {
            app.world.despawn(l.joint);
            true
        }
        None => false,
    }
}

/// Pitch radius (m) of a gear kind.
fn pitch_radius(kind: &str) -> Option<f32> {
    match kind {
        "gear_12" => Some(0.012),
        "gear_20" => Some(0.020),
        "gear_32" => Some(0.032),
        _ => None,
    }
}

/// A gear on a pin near another pin.
struct GearNear {
    gear: Entity,
    /// Its centre: its pin.
    c: [f32; 2],
    /// The distance at which it meshes with the gear in question: the sum of the pitch radii.
    nominal: f32,
}

impl GearNear {
    /// The two mesh with the other pin at `p`.
    fn meshes(&self, p: [f32; 2]) -> bool {
        let d = dist(p, self.c);
        d >= self.nominal - MESH_TIGHT && d <= self.nominal + MESH_LOOSE
    }
    /// Their teeth reach each other with the other pin at `p`.
    fn touches(&self, p: [f32; 2]) -> bool {
        dist(p, self.c) < self.nominal + 2.0 * ADDENDUM
    }
}

/// Pin `pe`'s position and the gears that gear `part` would turn with on it: gears locked on
/// other pins of the same layer and the same host (the board, or one body), so that the
/// distance between the pins is fixed. None when `part` is no gear.
fn gears_around(world: &World, pe: Entity, part: Entity) -> Option<([f32; 2], Vec<GearNear>)> {
    let a = world.get_cloned::<Anchor>(pe)?;
    let r = pitch_radius(&world.get::<Part>(part)?.kind)?;
    let pin = pin_pos(world, &a)?;
    let near = anchors(world)
        .into_iter()
        .filter(|(oe, o)| *oe != pe && o.layer == a.layer && o.host == a.host)
        .filter_map(|(_, o)| {
            let gear = o.lock.map(|l| l.part).filter(|g| *g != part)?;
            let nominal = r + pitch_radius(&world.get::<Part>(gear)?.kind)?;
            Some(GearNear { gear, c: pin_pos(world, &o)?, nominal })
        })
        .collect();
    Some((pin, near))
}

/// Gear `part` on pin `pe` meshes with every gear around whose teeth it reaches (true for a
/// part that is no gear).
fn meshes(world: &World, pe: Entity, part: Entity) -> bool {
    gears_around(world, pe, part).is_none_or(|(pin, near)| near.iter().all(|n| n.meshes(pin) || !n.touches(pin)))
}

/// Where pin `pe` has to be for gear `part`, seated on it, to mesh with the gears around: None
/// when it does where it is (or `part` is no gear, or no gear is near); a point at most
/// [`MESH_REACH`] away when the pin is a little too close to a gear or a little too far from it
/// (a pin put down by eye); refused when no such point exists. Changes nothing.
fn mesh_spot(world: &World, pe: Entity, part: Entity) -> Result<Option<[f32; 2]>, Refused> {
    let Some((pin, near)) = gears_around(world, pe, part) else { return Ok(None) };
    // The gears it is to turn with: all that are not further than a pin gives.
    let with: Vec<&GearNear> = near.iter().filter(|n| dist(pin, n.c) <= n.nominal + MESH_FAR + MESH_REACH).collect();
    if with.iter().all(|n| n.meshes(pin)) {
        return Ok(None);
    }
    // Into the range of each gear in turn (a gear that meshes already only has to go on
    // meshing), until the pin is in all of them.
    let range = |n: &GearNear| match n.meshes(pin) {
        true => (n.nominal - MESH_TIGHT, n.nominal + MESH_LOOSE),
        false => (n.nominal + MESH_NEAR, n.nominal + MESH_FAR),
    };
    let mut p = pin;
    for _ in 0..32 {
        let mut settled = true;
        for n in &with {
            let (d, (lo, hi)) = (dist(p, n.c), range(n));
            if d >= lo && d <= hi {
                continue;
            }
            settled = false;
            if d > 1e-6 {
                let k = d.clamp(lo, hi) / d;
                p = [n.c[0] + (p[0] - n.c[0]) * k, n.c[1] + (p[1] - n.c[1]) * k];
            }
        }
        if settled {
            break;
        }
    }
    let a_layer = world.get::<Anchor>(pe).map(|a| a.layer);
    let crowded = anchors(world)
        .iter()
        .any(|(oe, o)| *oe != pe && Some(o.layer) == a_layer && pin_pos(world, o).is_some_and(|pp| dist(pp, p) < 2.0 * PIN_RADIUS));
    let fine = finite2(p)
        && inside(p)
        && !crowded
        && dist(p, pin) <= MESH_REACH
        && with.iter().all(|n| {
            let (d, (lo, hi)) = (dist(p, n.c), range(n));
            d >= lo - 1e-6 && d <= hi + 1e-6
        })
        && near.iter().all(|n| n.meshes(p) || !n.touches(p));
    if fine {
        return Ok(Some(p));
    }
    // Say which: the first that does not mesh from where the pin is.
    let Some(n) = with.iter().find(|n| !n.meshes(pin)) else { return Ok(None) };
    let mm = |x: f32| x * 1000.0;
    Err(Refused::new(
        format!(
            "gear {part} cannot mesh with gear {} from this pin: their pins are {:.1} mm apart, these two mesh at {:.1} to {:.1} mm, and a pin gives {:.0} mm at most",
            n.gear,
            mm(dist(pin, n.c)),
            mm(n.nominal),
            mm(n.nominal + MESH_LOOSE),
            mm(MESH_REACH)
        ),
        vec![n.gear],
    ))
}

/// Put pin `pe` at world point `to`.
fn move_pin(world: &mut World, pe: Entity, to: [f32; 2]) {
    let Some(mut a) = world.get_cloned::<Anchor>(pe) else { return };
    a.local = match a.host.and_then(|h| pose(world, h)) {
        Some(t) => to_local(&t, to),
        None => to,
    };
    world.insert(pe, a);
    if let Some(mut t) = world.get_mut::<Transform2D>(pe) {
        t.pos = to;
    }
}

/// The point of layer `to` that the camera shows where it shows world point `p` of layer
/// `from`: where the line of sight through `p` meets the plane of `to`. Neighbouring layers are
/// 8 mm apart in depth and seen in perspective, so this is up to 5 mm from `p` near the corners
/// of the board. `p` itself without a camera (or one looking along the layers).
pub(crate) fn seen_on(world: &World, p: [f32; 2], from: i32, to: i32) -> [f32; 2] {
    let Some((_, view)) = gv_engine::view::active_camera_view(world) else { return p };
    let (z0, z1) = (layer_z(from), layer_z(to));
    let (e, t) = (view.eye, view.target);
    let seen = match view.lens {
        // Along the ray from the eye through p.
        gv_engine::view::Lens::Perspective { .. } => {
            let dz = z0 - e[2];
            if dz.abs() < 1e-4 {
                return p;
            }
            let k = (z1 - e[2]) / dz;
            [e[0] + (p[0] - e[0]) * k, e[1] + (p[1] - e[1]) * k]
        }
        // Along the view direction.
        gv_engine::view::Lens::Ortho { .. } => {
            let d = [t[0] - e[0], t[1] - e[1], t[2] - e[2]];
            if d[2].abs() < 1e-6 {
                return p;
            }
            let k = (z1 - z0) / d[2];
            [p[0] + d[0] * k, p[1] + d[1] * k]
        }
    };
    if finite2(seen) { seen } else { p }
}

/// How near a socket at world point `at` is to a pin at `pp` of `layer`, for picking the pin it
/// goes on: the nearer of their distance in world x/y and their distance as the camera shows
/// them, when the part came from layer `from` (a part lined up on screen over one pin may be
/// nearer another pin in world x/y).
fn pin_nearness(world: &World, at: [f32; 2], pp: [f32; 2], layer: i32, from: Option<i32>) -> f32 {
    let d = dist(at, pp);
    match from {
        Some(f) if f != layer => d.min(dist(seen_on(world, at, f, layer), pp)),
        _ => d,
    }
}

/// Can pin `pin` at `pp` take `socket` of `part`? A lock pulls the socket onto the pin (up to
/// [`LOCK_TOLERANCE`]): the part gives way, or the pin's `host` when it can move. True when one of
/// the two, moved that far, is clear of everything it collides with: the parts of its layer and
/// the bodies on every layer (the bench), not counting what is fastened to it and moves along.
/// Else the pin would hold the part inside something for good. A gear is not taken beside a
/// gear it would not mesh with ([`meshes`]): the pin would hold the two jammed. Reads the
/// physics state as last synced.
fn lock_fits(app: &App, pin: Entity, host: Option<Entity>, pp: [f32; 2], part: Entity, socket: [f32; 2]) -> bool {
    if !meshes(&app.world, pin, part) {
        return false;
    }
    let Some(t) = pose(&app.world, part) else { return false };
    let at = to_world(&t, socket);
    let pull = [pp[0] - at[0], pp[1] - at[1]];
    let st = app.world.resource::<PhysicsState>();
    let tol = layers::default_tolerance(&st);
    let clear = |e: Entity, by: [f32; 2]| {
        let (Some(t), Some(layer)) = (pose(&app.world, e), layer_of(&app.world, e)) else { return false };
        let there = Transform2D { pos: [t.pos[0] + by[0], t.pos[1] + by[1]], rot: t.rot };
        let along = group_of(&app.world, e);
        layers::blockers_at(&st, e, Some(&there), layer, tol).iter().all(|b| along.contains(b))
    };
    clear(part, pull) || host.is_some_and(|h| is_dynamic(&app.world, h) && clear(h, [-pull[0], -pull[1]]))
}

/// A free socket of a part and a free pin within reach of each other ([`LOCK_TOLERANCE`]).
struct Pair {
    /// [`pin_nearness`]: the pairs are taken nearest first.
    near: f32,
    socket: usize,
    pin: Entity,
    host: Option<Entity>,
    /// The pin's position.
    at: [f32; 2],
}

/// The pairs of free sockets of `part` (at pose `t`) and free pins of `layer` within reach,
/// nearest first. `from`: the layer the part came from.
fn pairs_for(world: &World, part: Entity, p: &Part, t: &Transform2D, layer: i32, from: Option<i32>) -> Vec<Pair> {
    let pins = anchors(world);
    let mut pairs: Vec<Pair> = Vec::new();
    for (i, socket) in p.sockets.iter().enumerate() {
        if pins.iter().any(|(_, a)| a.lock.is_some_and(|l| l.part == part && l.socket == *socket)) {
            continue;
        }
        let at = to_world(t, *socket);
        for (pe, a) in &pins {
            if a.layer != layer || a.lock.is_some() || a.host == Some(part) {
                continue;
            }
            let Some(pp) = pin_pos(world, a) else { continue };
            if dist(pp, at) <= LOCK_TOLERANCE {
                pairs.push(Pair { near: pin_nearness(world, at, pp, layer, from), socket: i, pin: *pe, host: a.host, at: pp });
            }
        }
    }
    pairs.sort_by(|x, y| x.near.total_cmp(&y.near).then(x.socket.cmp(&y.socket)).then(x.pin.cmp(&y.pin)));
    pairs
}

/// Where a pin that is to take the hole at `hole` of a part already held by another pin goes:
/// onto the hole, when that is at most [`MESH_REACH`] away (a pin put down by eye gives, as it
/// does for gears) and no other pin of its layer is there. None when it is further: two joints
/// that disagree would hold the part off one of the pins for good, or turn it into its
/// neighbour.
fn give_to_hole(world: &World, pe: Entity, pp: [f32; 2], hole: [f32; 2]) -> Option<[f32; 2]> {
    if dist(pp, hole) > MESH_REACH || !inside(hole) {
        return None;
    }
    let layer = world.get::<Anchor>(pe)?.layer;
    let crowded = anchors(world)
        .iter()
        .any(|(oe, o)| *oe != pe && o.layer == layer && pin_pos(world, o).is_some_and(|op| dist(op, hole) < 2.0 * PIN_RADIUS));
    (!crowded).then_some(hole)
}

/// What locking did: the pins that took the part, and those of them that gave (moved onto the
/// part's hole, [`give_to_hole`]).
#[derive(Default)]
struct Locked {
    pins: Vec<Entity>,
    gave: Vec<Entity>,
}

/// Lock the free sockets of `part` onto free pins of its layer that they are over: the nearest
/// pairs first ([`pin_nearness`]; `from` is the layer the part came from), each socket and each
/// pin once (two holes of a rod can both be within reach of one pin). The first lock pulls the
/// socket onto its pin, if one of the two fits there ([`lock_fits`]). Every further lock, and
/// any lock of a part that a pin holds already, is made only where the hole already is, its pin
/// giving up to [`MESH_REACH`] ([`give_to_hole`]): the part is not to be pulled two ways.
fn lock_part(app: &mut App, part: Entity, from: Option<i32>) -> Locked {
    let (Some(p), Some(t), Some(layer)) = (app.world.get_cloned::<Part>(part), pose(&app.world, part), layer_of(&app.world, part)) else {
        return Locked::default();
    };
    let pairs = pairs_for(&app.world, part, &p, &t, layer, from);
    // Where the part will be held: where it is, or where its first lock pulls it.
    let mut goal = t;
    let mut held = anchors(&app.world).iter().any(|(_, a)| a.lock.is_some_and(|l| l.part == part));
    let (mut used, mut out) = (Vec::new(), Locked::default());
    for Pair { socket, pin, host, at, .. } in pairs {
        if used.contains(&socket) || out.pins.contains(&pin) {
            continue;
        }
        let s = p.sockets[socket];
        if !held {
            if !lock_fits(app, pin, host, at, part, s) {
                continue;
            }
            let hole = to_world(&goal, s);
            goal.pos = [goal.pos[0] + at[0] - hole[0], goal.pos[1] + at[1] - hole[1]];
            held = true;
        } else {
            let hole = to_world(&goal, s);
            let Some(to) = give_to_hole(&app.world, pin, at, hole) else { continue };
            if !meshes(&app.world, pin, part) {
                continue;
            }
            if dist(to, at) > 1e-6 {
                move_pin(&mut app.world, pin, to);
                out.gave.push(pin);
            }
        }
        lock(app, pin, part, s);
        used.push(socket);
        out.pins.push(pin);
    }
    out.pins.sort();
    out.gave.sort();
    out
}

/// Lock a part of the pin's layer whose free socket is over free pin `pin_e` (a pin pushed into
/// a part) and that the pin can take ([`lock_fits`]): the nearest such socket. A part that
/// another pin holds already is taken only where its hole is, the pin giving up to
/// [`MESH_REACH`] ([`give_to_hole`]). Returns whether it locked, and whether the pin gave.
fn lock_pin(app: &mut App, pin_e: Entity) -> (bool, bool) {
    let Some(a) = app.world.get_cloned::<Anchor>(pin_e) else { return (false, false) };
    let Some(pp) = pin_pos(&app.world, &a) else { return (false, false) };
    if a.lock.is_some() {
        return (false, false);
    }
    let all = anchors(&app.world);
    let taken: Vec<(Entity, [f32; 2])> = all.iter().filter_map(|(_, a)| a.lock.map(|l| (l.part, l.socket))).collect();
    let parts: Vec<(Entity, Part)> = app.world.store::<Part>().iter().map(|(e, p)| (e, p.clone())).collect();
    /// The nearest socket so far: distance, part, socket, where the pin goes when it gives.
    type Best = (f32, Entity, [f32; 2], Option<[f32; 2]>);
    let mut best: Option<Best> = None;
    for (e, p) in parts {
        if Some(e) == a.host || layer_of(&app.world, e) != Some(a.layer) {
            continue;
        }
        let Some(t) = pose(&app.world, e) else { continue };
        let held = taken.iter().any(|(part, _)| *part == e);
        for s in p.sockets {
            let hole = to_world(&t, s);
            let d = dist(hole, pp);
            if d > LOCK_TOLERANCE || taken.contains(&(e, s)) || best.as_ref().is_some_and(|(bd, ..)| d >= *bd) {
                continue;
            }
            if held {
                if let Some(to) = give_to_hole(&app.world, pin_e, pp, hole).filter(|_| meshes(&app.world, pin_e, e)) {
                    best = Some((d, e, s, (d > 1e-6).then_some(to)));
                }
            } else if lock_fits(app, pin_e, a.host, pp, e, s) {
                best = Some((d, e, s, None));
            }
        }
    }
    match best {
        Some((_, e, s, give)) => {
            if let Some(to) = give {
                move_pin(&mut app.world, pin_e, to);
            }
            lock(app, pin_e, e, s);
            (true, give.is_some())
        }
        None => (false, false),
    }
}

/// Keep connectors consistent with the world: drop fasteners, pins and locks whose bodies are
/// gone, keep hosted pins one layer in front of their host, free locks whose part left the
/// pin's layer. Returns the pins that lost their part.
pub fn tidy(app: &mut App) -> Vec<Entity> {
    crate::connect::tidy_cables(app);
    for (j, _, a, b) in fasteners(&app.world) {
        if !app.world.is_alive(a) || !app.world.is_alive(b) {
            app.world.despawn(j);
        }
    }
    let dead_joints: Vec<Entity> = app.world.store::<Fastener>().iter().map(|(e, _)| e).filter(|e| !app.world.has::<Joint>(*e)).collect();
    for j in dead_joints {
        app.world.despawn(j);
    }
    let mut released = Vec::new();
    for (pe, a) in anchors(&app.world) {
        if a.host.is_some_and(|h| !app.world.is_alive(h)) {
            unlock(app, pe);
            app.world.despawn(pe);
            continue;
        }
        // Saturating: a depth layer is data anyone can write, far outside the workshop's layers.
        let layer = match a.host.and_then(|h| layer_of(&app.world, h)) {
            Some(host_layer) => host_layer.saturating_add(1),
            None => a.layer,
        };
        if layer != a.layer
            && let Some(mut a) = app.world.get_mut::<Anchor>(pe)
        {
            a.layer = layer;
        }
        if let Some(l) = a.lock {
            let held = app.world.is_alive(l.part) && app.world.has::<Joint>(l.joint) && layer_of(&app.world, l.part) == Some(layer);
            if !held {
                unlock(app, pe);
                released.push(pe);
            }
        }
    }
    released
}

// ------------------------------------------------------------------------------------ layer shifts

/// Why a layer shift was refused.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub reason: String,
    pub blocked_by: Vec<Entity>,
}
impl Refused {
    fn new(reason: impl Into<String>, blocked_by: Vec<Entity>) -> Self {
        Refused { reason: reason.into(), blocked_by }
    }
}

/// Result of [`shift`] (`build.snap`).
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Shift {
    /// Bodies that changed layer (the fastened group), sorted.
    pub moved: Vec<Entity>,
    /// Pins that locked a part on arrival.
    pub locked: Vec<Entity>,
    /// Pins that let go of their part.
    pub released: Vec<Entity>,
    /// Pins that moved a little (at most [`MESH_REACH`]): so that the gear seated on them meshes
    /// with the gears around, or onto the hole of a part that another pin holds.
    pub nudged: Vec<Entity>,
}

/// Pairs of bodies joined by a joint that ends when only one of them changes layer: a pin's
/// lock (the pin's host, or a world pin itself, and the part on it) and a hand's grip (the hand
/// and what it holds).
fn passing_joints(world: &World) -> Vec<(Entity, Entity)> {
    let mut pairs: Vec<(Entity, Entity)> =
        world.store::<Anchor>().iter().filter_map(|(pe, a)| a.lock.map(|l| (a.host.unwrap_or(pe), l.part))).collect();
    pairs.extend(world.store::<Hand>().iter().filter_map(|(e, h)| h.grip.map(|g| (e, g.target))));
    pairs
}

/// Where `part` is seated when it arrives on `layer` from layer `from`: the free socket
/// (part-local) that goes on a free pin of that layer, the pin and its position. The nearest
/// pair of socket and pin within [`LOCK_TOLERANCE`] ([`pin_nearness`]: in world x/y or as seen
/// on screen) is the one (two holes of a rod can both be within reach of a pin between them).
/// None when no socket is over a pin, or when another socket, with the part on that pin, is
/// within reach of a pin's give ([`give_to_hole`]): the part goes on both, and its locks pull
/// it there. A pin further from its hole than that takes nothing: the part is seated on the
/// nearest pin alone.
fn seat_for(world: &World, part: Entity, layer: i32, from: Option<i32>) -> Option<([f32; 2], Entity, [f32; 2])> {
    let (p, t) = (world.get_cloned::<Part>(part)?, pose(world, part)?);
    let pairs = pairs_for(world, part, &p, &t, layer, from);
    let first = pairs.first()?;
    let (socket, pin, pp) = (p.sockets[first.socket], first.pin, first.at);
    let hole = to_world(&t, socket);
    let on = Transform2D { pos: [t.pos[0] + pp[0] - hole[0], t.pos[1] + pp[1] - hole[1]], rot: t.rot };
    let two =
        pairs.iter().any(|o| o.socket != first.socket && o.pin != pin && dist(to_world(&on, p.sockets[o.socket]), o.at) <= MESH_REACH);
    (!two).then_some((socket, pin, pp))
}

/// What stops the group (and its rider) from arriving on its new layers. `st` is the synced
/// physics state, `pairs` are [`passing_joints`]; `trying` puts one body at a pose to try instead
/// of where it is. Changes nothing.
fn blocked(
    st: &PhysicsState,
    pairs: &[(Entity, Entity)],
    group: &[Entity],
    to: &[i32],
    rider_to: Option<(Entity, i32)>,
    trying: Option<(Entity, &Transform2D)>,
) -> BTreeSet<Entity> {
    hits(st, pairs, group, to, rider_to, trying, layers::default_tolerance(st)).into_keys().collect()
}

/// [`blocked`] with how deep (m, more than `tol`) each body in the way and what arrives would
/// be inside each other.
fn hits(
    st: &PhysicsState,
    pairs: &[(Entity, Entity)],
    group: &[Entity],
    to: &[i32],
    rider_to: Option<(Entity, i32)>,
    trying: Option<(Entity, &Transform2D)>,
    tol: f32,
) -> BTreeMap<Entity, f32> {
    // Where a body goes (None: it stays), and the pose to test it at (None: where it is).
    let goes = |e: Entity| group.iter().zip(to).map(|(g, n)| (*g, *n)).chain(rider_to).find(|(g, _)| *g == e).map(|(_, n)| n);
    let at = |e: Entity| trying.filter(|(t, _)| *t == e).map(|(_, pose)| pose);
    let mut blocked: BTreeMap<Entity, f32> = BTreeMap::new();
    let mut add = |b: Entity, depth: f32| {
        let d = blocked.entry(b).or_insert(0.0);
        *d = d.max(depth);
    };
    for (e, n) in group.iter().zip(to).map(|(e, n)| (*e, *n)).chain(rider_to) {
        for (b, depth) in layers::blocker_depths_at(st, e, at(e), n, tol) {
            if goes(b).is_none() {
                add(b, depth);
            }
        }
    }
    // The layer check passes bodies joined with contacts disabled. A lock or a grip does not
    // outlive this move when only one of its two bodies goes: they must not end on one layer
    // inside each other (a part on the rod it was pinned to, a rod on the hand that holds its pin).
    for (a, b) in pairs {
        let (goer, n, stays) = match (goes(*a), goes(*b)) {
            (Some(n), None) => (*a, n, *b),
            (None, Some(n)) => (*b, n, *a),
            _ => continue,
        };
        if layers::applied_layer(st, stays) == Some(n) {
            let depth = layers::overlap_depth_at(st, goer, at(goer), stays);
            if depth > tol {
                add(stays, depth);
            }
        }
    }
    blocked
}

/// The turn (in steps of [`SEAT_FINE`]) at which a part is seated on a pin, from how deep it
/// would be inside something at a turn (`depth`, m). In this order: straight, when it is clear
/// of everything ([`SEAT_CLEAR`]); the nearest whole degree that is clear; a clear turn found
/// from a whole degree that fits within `loose` by going down the slope a tenth of a degree at a
/// time (a gear's teeth have a tenth of a degree to a few degrees of play between its
/// neighbour's); straight, when it fits within `loose`; the nearest whole degree that does.
/// None: it fits at no turn.
fn seat_turn(mut depth: impl FnMut(i32) -> f32, loose: f32) -> Option<i32> {
    let per_degree = (SEAT_STEP / SEAT_FINE).round() as i32;
    let mut coarse: Vec<(i32, f32)> = Vec::with_capacity(2 * SEAT_STEPS as usize + 1);
    for d in std::iter::once(0).chain((1..=SEAT_STEPS).flat_map(|i| [i, -i])) {
        let x = depth(d * per_degree);
        if x <= SEAT_CLEAR {
            return Some(d * per_degree);
        }
        coarse.push((d, x));
    }
    let at = |d: i32| coarse.iter().find(|(c, _)| *c == d).map(|(_, x)| *x);
    let mut tries = SEAT_FINE_TRIES;
    for (d, x) in &coarse {
        // Down the slope from the bottom of each dip of the whole degrees.
        if *x > loose || [d - 1, d + 1].iter().any(|n| at(*n).is_some_and(|y| y < *x)) {
            continue;
        }
        for dir in [1, -1] {
            let (mut t, mut cur) = (d * per_degree, *x);
            for _ in 0..per_degree {
                if tries == 0 {
                    break;
                }
                tries -= 1;
                let y = depth(t + dir);
                if y <= SEAT_CLEAR {
                    return Some(t + dir);
                }
                if y >= cur {
                    break;
                }
                (t, cur) = (t + dir, y);
            }
        }
    }
    coarse.iter().find(|(_, x)| *x <= loose).map(|(d, _)| d * per_degree)
}

/// Move `root` and everything fastened to it `delta` layers, if every body fits where it goes.
/// `rider` (a hand holding the group) moves along and must fit too. Parts that leave a pin's
/// layer come off the pin; parts that arrive over a free pin lock onto it. Nothing lands on the
/// body it was pinned to or on a hand that holds it and stays.
///
/// A single part sent alone (no rider) onto a pin is seated: its socket is put exactly on the
/// pin, and if it does not fit as it is, it is turned about the pin, a degree at a time up to
/// [`SEAT_TURN`] either way, until it does (a gear's teeth find the gaps of its neighbour's).
pub fn shift(app: &mut App, root: Entity, delta: i32, rider: Option<Entity>) -> Result<Shift, Refused> {
    let group = group_of(&app.world, root);
    let mut to = Vec::with_capacity(group.len());
    for e in &group {
        let Some(l) = layer_of(&app.world, *e) else {
            return Err(Refused::new(format!("{e} is on every layer (no physics.DepthLayer)"), vec![*e]));
        };
        if !is_dynamic(&app.world, *e) {
            return Err(Refused::new(format!("it is fastened to {e}, which does not move"), vec![*e]));
        }
        let Some(n) = l.checked_add(delta).filter(|n| (MIN_LAYER..=MAX_LAYER).contains(n)) else {
            return Err(Refused::new(
                format!("there is no layer {} (layers are {MIN_LAYER}..={MAX_LAYER})", l as i64 + delta as i64),
                Vec::new(),
            ));
        };
        to.push(n);
    }
    let rider_to = match rider {
        Some(r) => match layer_of(&app.world, r).and_then(|l| l.checked_add(delta)).filter(|n| (MIN_LAYER..=MAX_LAYER).contains(n)) {
            Some(n) => Some((r, n)),
            None => return Err(Refused::new(format!("there is no layer for the hand (layers are {MIN_LAYER}..={MAX_LAYER})"), Vec::new())),
        },
        None => None,
    };
    // The poses to try: as it is, or seated on a pin (straight, then turned a little).
    let seat = match (rider, group.as_slice()) {
        (None, [part]) => seat_for(&app.world, *part, to[0], layer_of(&app.world, *part))
            .zip(pose(&app.world, *part))
            .map(|((socket, pe, pin), was)| (*part, socket, pe, pin, was)),
        _ => None,
    };
    // A gear seated beside pinned gears: the pin gives a little so that they mesh, or the seat
    // is refused. The part is seated on the pin where it will be.
    let nudge = match seat {
        Some((part, _, pe, _, _)) => mesh_spot(&app.world, pe, part)?.map(|to| (pe, to)),
        None => None,
    };
    let seat = seat.map(|(part, socket, _, pin, was)| (part, socket, nudge.map_or(pin, |(_, to)| to), was));
    // Poses are tried against the physics state as it is: nothing moves unless the group fits.
    sync_world(&mut app.world);
    let pairs = passing_joints(&app.world);
    let (blocked_by, seated) = {
        let st = app.world.resource::<PhysicsState>();
        match seat {
            None => (blocked(&st, &pairs, &group, &to, rider_to, None), None),
            Some((part, socket, pin, was)) => {
                // The part on the pin, turned by `fine` steps.
                let pose_at = |fine: i32| {
                    let rot = was.rot + fine as f32 * SEAT_FINE;
                    let off = rotate(socket, rot);
                    Transform2D { pos: [pin[0] - off[0], pin[1] - off[1]], rot }
                };
                let depth = |fine: i32| {
                    hits(&st, &pairs, &group, &to, rider_to, Some((part, &pose_at(fine))), 0.0).into_values().fold(0.0, f32::max)
                };
                match seat_turn(depth, layers::default_tolerance(&st)) {
                    Some(fine) => (BTreeSet::new(), Some((part, pose_at(fine)))),
                    None => (blocked(&st, &pairs, &group, &to, rider_to, Some((part, &pose_at(0)))), None),
                }
            }
        }
    };
    if !blocked_by.is_empty() {
        let list: Vec<String> = blocked_by.iter().map(|e| e.to_string()).collect();
        return Err(Refused::new(format!("blocked by {}", list.join(", ")), blocked_by.into_iter().collect()));
    }
    if let Some((part, pose)) = seated {
        app.world.insert(part, pose);
    }
    if let Some((pe, to)) = nudge {
        move_pin(&mut app.world, pe, to);
    }
    let came_from: Vec<Option<i32>> = group.iter().map(|e| layer_of(&app.world, *e)).collect();
    for (e, n) in group.iter().zip(&to).map(|(e, n)| (*e, *n)).chain(rider_to) {
        app.world.insert(e, DepthLayer { index: n });
    }
    sync_world(&mut app.world);
    let released = tidy(app);
    let (mut locked, mut nudged) = (Vec::new(), nudge.map(|(pe, _)| pe).into_iter().collect::<Vec<_>>());
    for (e, from) in group.iter().zip(came_from) {
        let l = lock_part(app, *e, from);
        locked.extend(l.pins);
        nudged.extend(l.gave);
        let hosted: Vec<Entity> = anchors(&app.world).into_iter().filter(|(_, a)| a.host == Some(*e)).map(|(pe, _)| pe).collect();
        for pe in hosted {
            let (took, gave) = lock_pin(app, pe);
            if took {
                locked.push(pe);
            }
            if gave {
                nudged.push(pe);
            }
        }
    }
    nudged.sort();
    nudged.dedup();
    Ok(Shift { moved: group, locked, released, nudged })
}

// ------------------------------------------------------------------------------------ tools

/// What using a tool did (`build.use`).
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Used {
    /// "screw" | "weld" | "anchor" | "motor".
    pub made: &'static str,
    /// The connector entity (the joint of a screw or weld, the pin of an anchor or motor).
    pub entity: Entity,
    /// The bodies it connects (an anchor on the bare board has none).
    pub bodies: Vec<Entity>,
    /// The tool item is gone.
    pub consumed: bool,
}

/// A fixed joint between `a` and `b` as they are now, marked as a fastener of `kind` and drawn
/// at `at` with `look` (mesh, material).
pub(crate) fn fixed_between(app: &mut App, kind: FastenerKind, a: Entity, b: Entity, at: [f32; 2], look: (&str, &str)) -> Option<Entity> {
    let (ta, tb) = (pose(&app.world, a)?, pose(&app.world, b)?);
    let name = match kind {
        FastenerKind::Screw => "screw",
        FastenerKind::Weld => "weld",
        FastenerKind::Link => "rope_link",
    };
    let j = named(app, name, at, 0.0);
    let jk = JointKind::Fixed { anchor_a: to_local(&ta, at), anchor_b: to_local(&tb, at), angle: tb.rot - ta.rot };
    app.world.insert(j, Joint { a, b, kind: jk, contacts_enabled: false });
    app.world.insert(j, Fastener { kind });
    app.world.insert(j, Visual { mesh: look.0.into(), material: look.1.into(), ..Default::default() });
    Some(j)
}

/// Pins, screws and welds in the world: what [`MAX_CONNECTORS`] bounds (a rope's own links come
/// with its segments, which are parts).
pub fn connectors(world: &World) -> usize {
    world.store::<Anchor>().len()
        + world.store::<Fastener>().iter().filter(|(_, f)| f.kind != FastenerKind::Link).count()
        + world.store::<crate::connect::Cable>().len()
}

/// Where fastener `j` holds body `a` now (its mark follows only once a tick).
pub(crate) fn fastener_pos(world: &World, j: Entity, a: Entity) -> Option<[f32; 2]> {
    let JointKind::Fixed { anchor_a, .. } = world.get::<Joint>(j)?.kind.clone() else { return None };
    Some(to_world(&pose(world, a)?, anchor_a))
}

/// Apply tool item `item` where it is. Screws and anchors are used up; the welder stays.
/// Refuses when the workshop holds [`MAX_CONNECTORS`] pins, screws and welds.
pub fn use_item(app: &mut App, item: Entity) -> Result<Used, ToolRefused> {
    let (Some(p), Some(t), Some(layer)) = (app.world.get_cloned::<Part>(item), pose(&app.world, item), layer_of(&app.world, item)) else {
        return Err(ToolRefused::new(
            "it is not a tool item on a layer",
            "use a screw, anchor, motor or welder item (build.state lists the parts)",
        ));
    };
    // The item's layer is data anyone can write: tools work on the workshop's layers only.
    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
        return Err(ToolRefused::new(
            format!("the item is on layer {layer}, outside the layers {MIN_LAYER}..={MAX_LAYER}"),
            format!("bring it onto a layer {MIN_LAYER}..={MAX_LAYER} first (build.snap)"),
        ));
    }
    let at = t.pos;
    let have = connectors(&app.world);
    if have >= MAX_CONNECTORS && matches!(p.kind.as_str(), "screw" | "anchor" | "motor" | "welder") {
        return Err(ToolRefused::new(
            format!("the workshop is full of connectors ({have} of {MAX_CONNECTORS} pins, screws and welds): delete some first"),
            "delete pins, screws or welds you no longer need (build.delete, a hand's delete; build.state lists them): the item stays and can be used then",
        )
        .with("connectors", json!(have))
        .with("max_connectors", json!(MAX_CONNECTORS)));
    }
    match p.kind.as_str() {
        "screw" => {
            let mut doubled = None;
            // From above (the two layers behind the screw), else from below.
            for (la, lb) in [(layer - 1, layer - 2), (layer + 1, layer + 2)] {
                let (Some(a), Some(b)) = (body_at(app, at, la, &[item]), body_at(app, at, lb, &[item])) else { continue };
                // One screw holds two bodies at a point; a second one there adds only a joint.
                let here = fasteners(&app.world).into_iter().find(|(j, k, x, y)| {
                    *k == FastenerKind::Screw
                        && ((*x == a && *y == b) || (*x == b && *y == a))
                        && fastener_pos(&app.world, *j, *x).is_some_and(|sp| dist(sp, at) < 2.0 * PIN_RADIUS)
                });
                if let Some((j, ..)) = here {
                    doubled = Some(j);
                    continue;
                }
                let mesh = "builtin:/prim/cylinder?r=0.0028&h=0.002&seg=24&bevel=0.0004";
                let Some(j) = fixed_between(app, FastenerKind::Screw, a, b, at, (mesh, "pm/steel_brushed")) else { continue };
                app.world.despawn(item);
                return Ok(Used { made: "screw", entity: j, bodies: vec![a, b], consumed: true });
            }
            if let Some(j) = doubled {
                return Err(ToolRefused::new(
                    "these two are already screwed together here",
                    format!(
                        "one screw holds two bodies at a point (the screw in data.screw): to hold them more firmly, use this one {:.0} mm or more from it",
                        2000.0 * PIN_RADIUS
                    ),
                )
                .with("screw", json!(j)));
            }
            Err(ToolRefused::new(
                format!("a screw needs two bodies under it on layers {} and {} (or {} and {})", layer - 1, layer - 2, layer + 1, layer + 2),
                "hold the screw one layer in front of two stacked bodies (or one layer behind them), over a solid spot of both: the middle of a rod hole does not count",
            ))
        }
        "anchor" | "motor" => {
            let taken = anchors(&app.world)
                .into_iter()
                .find(|(_, a)| a.layer == layer && pin_pos(&app.world, a).is_some_and(|pp| dist(pp, at) < 2.0 * PIN_RADIUS));
            if let Some((pe, _)) = taken {
                return Err(ToolRefused::new(
                    "there is already a pin here",
                    format!(
                        "two pins cannot share a spot: use the item {:.0} mm or more from the pin in data.pin, or delete that pin first",
                        2000.0 * PIN_RADIUS
                    ),
                )
                .with("pin", json!(pe)));
            }
            let host = body_at(app, at, layer - 1, &[item]);
            let is_motor = p.kind == "motor";
            let motor = is_motor.then_some(PinMotor { on: true, speed: MOTOR_SPEED, max_torque: MOTOR_TORQUE });
            let pin = make_pin(app, at, layer, host, motor);
            app.world.despawn(item);
            Ok(Used { made: if is_motor { "motor" } else { "anchor" }, entity: pin, bodies: host.into_iter().collect(), consumed: true })
        }
        "welder" => {
            let found: Vec<Entity> = near(app, at, WELD_REACH, layer, false, &[item])
                .into_iter()
                .map(|(e, _)| e)
                .filter(|e| buildable(&app.world, *e))
                .collect();
            // The two nearest bodies that can move; a fixed one (the bench) only as the second.
            let (free, fixed): (Vec<Entity>, Vec<Entity>) = found.into_iter().partition(|e| is_dynamic(&app.world, *e));
            let (Some(a), Some(b)) = (free.first().copied(), free.get(1).or(fixed.first()).copied()) else {
                return Err(ToolRefused::new(
                    "a weld needs two bodies within reach on the welder's layer",
                    format!(
                        "put the welder on the layer of the two bodies, touching both (within {:.0} mm of each); with one loose body it welds that one to the bench",
                        WELD_REACH * 1000.0
                    ),
                ));
            };
            let already = fasteners(&app.world)
                .into_iter()
                .find(|(_, k, x, y)| *k == FastenerKind::Weld && ((*x == a && *y == b) || (*x == b && *y == a)));
            if let Some((j, ..)) = already {
                return Err(ToolRefused::new(
                    "these two are already welded",
                    "a weld holds two bodies rigidly, so a second one between them adds nothing: weld another pair (keep other loose parts out of the welder's reach), or delete the weld in data.weld first",
                )
                .with("weld", json!(j)));
            }
            let mesh = "builtin:/prim/sphere?r=0.002&seg=12";
            let j = fixed_between(app, FastenerKind::Weld, a, b, at, (mesh, "pm/copper"))
                .ok_or_else(|| ToolRefused::new("a body has no pose", "the bodies to weld must have a core.Transform2D"))?;
            Ok(Used { made: "weld", entity: j, bodies: vec![a, b], consumed: false })
        }
        other => Err(ToolRefused::new(format!("a {other} is not a tool"), "the tools are screw, anchor, motor and welder items")),
    }
}

/// Why a tool item could not be used: what is wrong (`why`, also a hand's note), what to do
/// about it (`hint`) and the numbers or entities involved (`data`).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRefused {
    pub why: String,
    pub hint: String,
    pub data: Vec<(&'static str, Value)>,
}

impl ToolRefused {
    fn new(why: impl Into<String>, hint: impl Into<String>) -> Self {
        ToolRefused { why: why.into(), hint: hint.into(), data: Vec::new() }
    }
    fn with(mut self, key: &'static str, v: Value) -> Self {
        self.data.push((key, v));
        self
    }
    /// The `build.use` error.
    pub fn api_error(self) -> ApiError {
        let mut err = ApiError::bad_state(format!("build.use: {}", self.why)).hint(self.hint);
        for (k, v) in self.data {
            err = err.with(k, v);
        }
        err
    }
}

impl std::fmt::Display for ToolRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// A pin at world point `at` sticking into `layer`, fixed to `host` (none: the board, the pin
/// is then a fixed body itself), with a drive when `motor` is given. Nothing is locked on it yet.
pub(crate) fn make_pin(app: &mut App, at: [f32; 2], layer: i32, host: Option<Entity>, motor: Option<PinMotor>) -> Entity {
    let pin = named(app, if motor.is_some() { "motor" } else { "anchor" }, at, 0.0);
    let local = match host.and_then(|h| pose(&app.world, h)) {
        Some(th) => to_local(&th, at),
        None => at,
    };
    app.world.insert(pin, Anchor { host, local, layer, motor, lock: None });
    if host.is_none() {
        app.world.insert(pin, RigidBody { kind: BodyKind::Fixed, ..RigidBody::default() });
    }
    let material = if motor.is_some() { "pm/steel_painted?tint=#d0731a" } else { "pm/brass" };
    let mesh = format!("builtin:/prim/cylinder?r={PIN_RADIUS}&h=0.012&seg=24&bevel=0.0004");
    app.world.insert(pin, Visual { mesh, material: material.into(), z: layer_z(layer), ..Default::default() });
    pin
}

/// Switch the motor pin nearest `pos` on `layer` (within reach): on → reversed → off → on.
pub fn cycle_motor_near(app: &mut App, pos: [f32; 2], layer: i32) -> Option<(Entity, PinMotor)> {
    let mut best: Option<(f32, Entity)> = None;
    for (pe, a) in anchors(&app.world) {
        if a.motor.is_none() || a.layer != layer {
            continue;
        }
        let Some(pp) = pin_pos(&app.world, &a) else { continue };
        let d = dist(pp, pos);
        if d <= PIN_REACH && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, pe));
        }
    }
    let (_, pe) = best?;
    let m = app.world.get::<Anchor>(pe)?.motor?;
    // By the sign bit, so a motor at speed 0 goes through "reversed" (-0) to off as well.
    let next = match (m.on, !m.speed.is_sign_negative()) {
        (true, true) => PinMotor { speed: -m.speed, ..m },
        (true, false) => PinMotor { on: false, speed: -m.speed, ..m },
        (false, _) => PinMotor { on: true, ..m },
    };
    set_motor(app, pe, next);
    Some((pe, next))
}

/// Set the drive of motor pin `pin_e` (and of the joint of the part locked on it).
pub fn set_motor(app: &mut App, pin_e: Entity, m: PinMotor) {
    set_drive(app, pin_e, Some(m));
}

/// A drive that holds its part still: on at speed 0 (either sign).
fn parked(m: &Option<PinMotor>) -> bool {
    m.is_some_and(|m| m.on && m.speed == 0.0)
}

/// Give pin `pin_e` a drive, or take it away (`None`: a free axle), with its look and name.
/// A motor that is parked and stays parked keeps the angle it holds (a read through
/// `build.motor`, a new torque limit or another park would otherwise move the hold to wherever
/// the load has pulled the part, and done every tick that lets the part creep round); one that
/// becomes parked holds the angle its part is at now.
pub fn set_drive(app: &mut App, pin_e: Entity, m: Option<PinMotor>) {
    let (was, lock) = match app.world.get_mut::<Anchor>(pin_e) {
        Some(mut a) => (std::mem::replace(&mut a.motor, m), a.lock),
        None => return,
    };
    if let Some(l) = lock
        && let Some(j) = app.world.get_cloned::<Joint>(l.joint)
        && let JointKind::Revolute { anchor_a, anchor_b, .. } | JointKind::Fixed { anchor_a, anchor_b, .. } = j.kind
    {
        let hold = match j.kind {
            JointKind::Fixed { angle, .. } if parked(&was) && parked(&m) => angle,
            _ => joint_angle(&app.world, j.a, j.b),
        };
        let kind = lock_kind(&m, anchor_a, anchor_b, hold);
        if kind != j.kind
            && let Some(mut j) = app.world.get_mut::<Joint>(l.joint)
        {
            j.kind = kind;
        }
    }
    let material = if m.is_some() { "pm/steel_painted?tint=#d0731a" } else { "pm/brass" };
    if let Some(mut v) = app.world.get_mut::<Visual>(pin_e)
        && v.material != material
    {
        v.material = material.into();
    }
    let name = if m.is_some() { "motor" } else { "anchor" };
    if app.world.get::<gv_core::Name>(pin_e).is_some_and(|n| n.0 != name) {
        app.world.insert(pin_e, gv_core::Name(name.into()));
    }
}

/// Remove a part (a whole rope for one of its segments), a pin or a fastener, with everything
/// that hung on it. Returns the despawned entities.
pub fn delete(app: &mut App, e: Entity) -> Vec<Entity> {
    let mut gone = Vec::new();
    if let Some(c) = crate::connect::cable_of(&app.world, e) {
        gone.extend(crate::connect::delete_cable(app, c));
    } else if app.world.has::<Anchor>(e) {
        unlock(app, e);
        gone.push(e);
    } else if app.world.has::<Fastener>(e) {
        gone.push(e);
    } else if app.world.get::<Part>(e).is_some_and(|p| p.kind == "rope") {
        // The segments linked to this one (links only: a rope screwed to a gear leaves the gear).
        let links: Vec<(Entity, Entity)> =
            fasteners(&app.world).into_iter().filter(|(_, k, _, _)| *k == FastenerKind::Link).map(|(_, _, a, b)| (a, b)).collect();
        let mut rope = BTreeSet::from([e]);
        let mut todo = vec![e];
        while let Some(s) = todo.pop() {
            for (a, b) in &links {
                let other = if *a == s {
                    *b
                } else if *b == s {
                    *a
                } else {
                    continue;
                };
                if rope.insert(other) {
                    todo.push(other);
                }
            }
        }
        gone.extend(rope);
    } else {
        gone.push(e);
    }
    // What hung on it goes too (ropes tied to it, pins and fixings in it): reported as well.
    let mut hung: Vec<Entity> = app.world.store::<crate::connect::Cable>().iter().map(|(c, _)| c).collect();
    hung.extend(app.world.store::<Fastener>().iter().map(|(f, _)| f));
    hung.extend(app.world.store::<Anchor>().iter().map(|(p, _)| p));
    for g in &gone {
        app.world.despawn(*g);
    }
    tidy(app);
    for h in hung {
        if !app.world.is_alive(h) && !gone.contains(&h) {
            gone.push(h);
        }
    }
    gone
}

/// The pin or fastener nearest `pos` (within reach) that a hand on `layer` can get at.
pub fn connector_near(app: &App, pos: [f32; 2], layer: i32) -> Option<Entity> {
    let mut best: Option<(f32, Entity)> = None;
    let mut consider = |d: f32, e: Entity| {
        if d <= PIN_REACH && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, e));
        }
    };
    for (pe, a) in anchors(&app.world) {
        if a.layer == layer
            && let Some(pp) = pin_pos(&app.world, &a)
        {
            consider(dist(pp, pos), pe);
        }
    }
    for (j, k, a, b) in fasteners(&app.world) {
        if k == FastenerKind::Link {
            continue;
        }
        let near_layer = [a, b].iter().any(|e| layer_of(&app.world, *e).is_none_or(|l| (l as i64 - layer as i64).abs() <= 1));
        if near_layer && let Some(t) = pose(&app.world, j) {
            consider(dist(t.pos, pos), j);
        }
    }
    best.map(|(_, e)| e)
}

// ------------------------------------------------------------------------------------ systems

/// Replace scene placeholders (`build.Kit`) by their parts. Returns how many there were.
pub(crate) fn expand_kits(app: &mut App) -> usize {
    let kits: Vec<(Entity, Kit)> = app.world.store::<Kit>().iter().map(|(e, k)| (e, k.clone())).collect();
    for (e, k) in &kits {
        let t = pose(&app.world, *e).unwrap_or_default();
        let name = app.world.get::<gv_core::Name>(*e).map(|n| n.0.clone());
        app.world.despawn(*e);
        if let Err(err) = spawn(app, &k.kind, t.pos, t.rot, k.layer, name.as_deref(), Room::Authored) {
            log::warn!(target: "build", "build.Kit {e}: {err}");
        }
    }
    kits.len()
}

/// Tick 180: replace scene placeholders by parts, remove parts that left the workshop, then
/// tidy connectors.
fn prepare(app: &mut App) {
    crate::connect::apply_scale(app);
    expand_kits(app);
    // A part that left the workshop (fell off the bench, was thrown, got a NaN) is gone; its
    // pins, fasteners and locks go with it below, and hands let go of it.
    let lost: Vec<Entity> =
        app.world.store::<Part>().iter().map(|(e, _)| e).filter(|e| pose(&app.world, *e).is_some_and(|t| !inside(t.pos))).collect();
    for e in lost {
        app.world.despawn(e);
    }
    tidy(app);
    crate::connect::wind(app);
}

/// Tick 495 (after `physics.sync`, before `physics.step`): no part moves faster than
/// [`MAX_PART_SPEED`], whoever set its speed (`physics.set_velocity`, a script).
fn top_speed(app: &mut App) {
    let parts: Vec<Entity> = app.world.store::<Part>().iter().map(|(e, _)| e).collect();
    let mut st = app.world.resource_mut::<PhysicsState>();
    for e in parts {
        st.cap_linear_speed(e, MAX_PART_SPEED);
    }
}

/// Tick 520 (after the physics write-back): pins and fastener marks follow their bodies, and
/// everything is drawn at its layer's depth.
pub(crate) fn follow(app: &mut App) {
    for (pe, a) in anchors(&app.world) {
        let Some(pp) = pin_pos(&app.world, &a) else { continue };
        if let Some(mut t) = app.world.get_mut::<Transform2D>(pe) {
            t.pos = pp;
        }
        if let Some(mut v) = app.world.get_mut::<Visual>(pe) {
            v.z = layer_z(a.layer) - 0.002;
        }
    }
    for (j, kind, a, b) in fasteners(&app.world) {
        let Some(JointKind::Fixed { anchor_a, .. }) = app.world.get::<Joint>(j).map(|j| j.kind.clone()) else { continue };
        let Some(ta) = pose(&app.world, a) else { continue };
        let at = to_world(&ta, anchor_a);
        if let Some(mut t) = app.world.get_mut::<Transform2D>(j) {
            t.pos = at;
        }
        // A screw's head sits on the body nearest the camera; a weld bead on its layer's face.
        let top = [a, b].iter().filter_map(|e| layer_of(&app.world, *e)).max().unwrap_or(0);
        if let Some(mut v) = app.world.get_mut::<Visual>(j) {
            v.z = layer_z(top) + if kind == FastenerKind::Screw { 0.004 } else { 0.003 };
        }
    }
    let parts: Vec<Entity> = app.world.store::<Part>().iter().map(|(e, _)| e).collect();
    for e in parts {
        let Some(l) = layer_of(&app.world, e) else { continue };
        if let Some(mut v) = app.world.get_mut::<Visual>(e) {
            v.z = layer_z(l);
        }
    }
    crate::connect::draw_cables(app);
}

// ------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpawnParams {
    /// Catalog kind (`build.catalog`), e.g. "gear_20".
    kind: String,
    /// Where: [x, y] in metres (the part's origin; a rope's middle).
    pos: [f32; 2],
    /// Depth layer, 0..=7 (default 0, the one nearest the board).
    #[serde(default)]
    layer: i32,
    /// Rotation, radians CCW (default 0).
    #[serde(default)]
    rot: f32,
    /// Entity name (default: the kind).
    #[serde(default)]
    name: Option<String>,
    /// Spawn even when something is in the way, inside 8 bodies at most (default false).
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UseParams {
    /// A tool item (`build.Part` of kind screw | anchor | motor | welder).
    item: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SnapParams {
    /// A part; everything fastened to it moves along.
    entity: Entity,
    /// +1 = one layer toward the camera, -1 = one layer toward the board.
    delta: i32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MotorParams {
    /// A motor pin (`build.Anchor` with a motor), or the part it drives.
    anchor: Entity,
    /// Run it or let the part turn freely.
    #[serde(default)]
    on: Option<bool>,
    /// Target speed, rad/s (CCW positive), |speed| <= 100. 0 parks it: its part is locked at
    /// the angle it is at.
    #[serde(default)]
    speed: Option<f32>,
    /// Torque limit while it runs, N·m (0 < t <= 100). A parked motor holds whatever the load.
    #[serde(default)]
    max_torque: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteParams {
    /// A part, a pin (`build.Anchor`), a screw / weld (`build.Fastener`) or a rope (`build.Cable`).
    entity: Entity,
}

fn alive(app: &App, method: &str, e: Entity) -> Result<(), ApiError> {
    if app.world.is_alive(e) {
        Ok(())
    } else {
        Err(ApiError::not_found("entity", e).hint(format!("{method}: build.state lists the parts, pins and fasteners")))
    }
}

fn anchor_json(world: &World, e: Entity, a: &Anchor) -> Value {
    json!({"entity": e, "host": a.host, "layer": a.layer, "pos": pin_pos(world, a), "motor": a.motor, "lock": a.lock})
}

fn state(app: &mut App, _: NoParams) -> Result<Value, ApiError> {
    let w = &app.world;
    let parts: Vec<Value> = w
        .store::<Part>()
        .iter()
        .map(|(e, p)| json!({"entity": e, "kind": p.kind, "layer": layer_of(w, e), "pos": pose(w, e).map(|t| t.pos), "rot": pose(w, e).map(|t| t.rot)}))
        .collect();
    let pins: Vec<Value> = anchors(w).iter().map(|(e, a)| anchor_json(w, *e, a)).collect();
    let fast: Vec<Value> = fasteners(w)
        .into_iter()
        .filter(|(_, k, _, _)| *k != FastenerKind::Link)
        .map(|(j, k, a, b)| json!({"entity": j, "kind": k, "a": a, "b": b, "pos": pose(w, j).map(|t| t.pos)}))
        .collect();
    let cables: Vec<Value> = crate::connect::cables(w).iter().map(|(e, c)| crate::connect::cable_json(w, *e, c)).collect();
    let scale = w.resource::<crate::connect::Workshop>().scale;
    Ok(json!({
        "parts": parts,
        "anchors": pins,
        "fasteners": fast,
        "cables": cables,
        "layers": [MIN_LAYER, MAX_LAYER],
        "layer_spacing": LAYER_SPACING,
        "scale": scale,
    }))
}

/// A `build.*` method that changes the world: when it succeeds, what it changed is synced into
/// the physics state before it returns. So nothing a `build.*` call made is ever pending, and a
/// later call that only looks at the room and refuses finds nothing to sync: it leaves the
/// state, and its hash, as they were.
fn settled<P, R>(f: impl Fn(&mut App, P) -> Result<R, ApiError>) -> impl Fn(&mut App, P) -> Result<R, ApiError> {
    move |app, p| {
        let done = f(app, p)?;
        sync_world(&mut app.world);
        Ok(done)
    }
}

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "build.catalog",
        spec("build", "Kinds build.spawn makes: parts and tool items, with sockets and the room they need (radius, bar, box, rope); the limits")
            .returns::<crate::results::Catalog>()
            .example(json!({})),
        |_, _: NoParams| {
            let kinds: Vec<Value> = CATALOG
                .iter()
                .map(|k| {
                    // A rope's sockets are on its end segments (segment-local), not on one origin.
                    let rope = (k.name == "rope").then(|| json!({"segments": ROPE_SEGMENTS, "pitch": ROPE_PITCH, "radius": ROPE_RADIUS}));
                    json!({"kind": k.name, "doc": k.doc, "tool": k.tool, "sockets": k.sockets, "radius": k.radius, "bar": k.bar, "box": k.boxed, "rope": rope})
                })
                .collect();
            Ok(json!({
                "kinds": kinds,
                "max_parts": MAX_PARTS,
                "max_connectors": MAX_CONNECTORS,
                "max_forced_overlap": MAX_FORCED_OVERLAP,
                "bounds": BOUNDS,
            }))
        },
    );
    api.add(
        "build.spawn",
        spec("build", "Spawn a catalog part or tool item on a depth layer, if there is room")
            .mutates()
            .returns::<crate::results::Spawned>()
            .example(json!({"kind": "gear_20", "pos": [0.0, 0.1], "layer": 1})),
        settled(|app, p: SpawnParams| {
            let room = if p.force { Room::Forced } else { Room::Clear };
            let es = spawn(app, &p.kind, p.pos, p.rot, p.layer, p.name.as_deref(), room)?;
            Ok(json!({"entity": es[0], "entities": es, "kind": p.kind, "layer": p.layer}))
        }),
    );
    api.add(
        "build.use",
        spec("build", "Apply a tool item where it is: screw / anchor / motor (used up) or welder")
            .mutates()
            .returns::<Used>()
            .example(json!({"item": "9v0"})),
        settled(|app, p: UseParams| {
            alive(app, "build.use", p.item)?;
            use_item(app, p.item).map_err(ToolRefused::api_error)
        }),
    );
    api.add(
        "build.snap",
        spec(
            "build",
            "Move a part and everything fastened to it one layer; parts come off pins they leave and lock onto pins they land on",
        )
        .mutates()
        .returns::<Shift>()
        .example(json!({"entity": "9v0", "delta": -1})),
        settled(|app, p: SnapParams| {
            alive(app, "build.snap", p.entity)?;
            if app.world.has::<Hand>(p.entity) {
                return Err(ApiError::bad_state(format!("build.snap: {} is a hand", p.entity))
                    .hint("a hand changes layer with hand.hop (with what it holds); hand.snap sends what it holds"));
            }
            if p.delta != 1 && p.delta != -1 {
                return Err(ApiError::invalid(format!("build.snap: delta must be 1 or -1, got {}", p.delta))
                    .hint("layers are adjacent planes: call it once per layer"));
            }
            shift(app, p.entity, p.delta, None).map_err(|r| {
                ApiError::bad_state(format!("build.snap: {}", r.reason))
                    .hint("move what is in the way, or remove the fastener that holds it (build.delete)")
                    .with("blocked_by", json!(r.blocked_by))
            })
        }),
    );
    api.add(
        "build.motor",
        spec("build", "Read or set a motor pin: on, speed (rad/s), max_torque (N·m)")
            .mutates()
            .returns::<crate::results::Pin>()
            .example(json!({"anchor": "12v0", "speed": -2.0})),
        settled(|app, mut p: MotorParams| {
            alive(app, "build.motor", p.anchor)?;
            // The part a motor drives stands for its pin.
            if !app.world.has::<Anchor>(p.anchor) {
                let driving: Vec<Entity> = anchors(&app.world)
                    .into_iter()
                    .filter(|(_, a)| a.motor.is_some() && a.lock.is_some_and(|l| l.part == p.anchor))
                    .map(|(e, _)| e)
                    .collect();
                if let [one] = driving[..] {
                    p.anchor = one;
                }
            }
            let Some(mut m) = app.world.get::<Anchor>(p.anchor).and_then(|a| a.motor) else {
                return Err(ApiError::bad_state(format!("build.motor: {} is not a motor pin (or a part on one)", p.anchor))
                    .hint("build.state lists anchors; motor pins have a `motor` value. build.axle {at, motor: true} makes one"));
            };
            if p.speed.is_some_and(|s| !(s.is_finite() && s.abs() <= 100.0))
                || p.max_torque.is_some_and(|t| !(t.is_finite() && t > 0.0 && t <= 100.0))
            {
                return Err(ApiError::invalid("build.motor: speed must be within -100..=100 rad/s and max_torque within (0, 100] N·m")
                    .hint("e.g. {\"speed\": 3.0, \"max_torque\": 0.2}"));
            }
            m.on = p.on.unwrap_or(m.on);
            m.speed = p.speed.unwrap_or(m.speed);
            m.max_torque = p.max_torque.unwrap_or(m.max_torque);
            set_motor(app, p.anchor, m);
            let a = app.world.get_cloned::<Anchor>(p.anchor).ok_or_else(|| ApiError::internal("build.motor: pin vanished"))?;
            Ok(anchor_json(&app.world, p.anchor, &a))
        }),
    );
    api.add(
        "build.delete",
        spec("build", "Remove a part (a whole chain rope), a pin, a screw / weld or a rope, with what hung on it")
            .mutates()
            .returns::<crate::results::Deleted>()
            .example(json!({"entity": "9v0"})),
        settled(|app, p: DeleteParams| {
            alive(app, "build.delete", p.entity)?;
            let w = &app.world;
            if !(w.has::<Part>(p.entity)
                || w.has::<Anchor>(p.entity)
                || w.has::<Fastener>(p.entity)
                || crate::connect::cable_of(w, p.entity).is_some())
            {
                return Err(ApiError::bad_state(format!("build.delete: {} is not a part, pin, fastener or rope", p.entity))
                    .hint("use entity.despawn for other entities"));
            }
            Ok(json!({"deleted": delete(app, p.entity)}))
        }),
    );
    api.add(
        "build.state",
        spec("build", "Parts, anchor pins (with locks and motors) and fasteners, with layers and positions")
            .returns::<crate::results::State>()
            .example(json!({})),
        state,
    );
}

/// Parts, tools and connectors. Needs the physics and assets plugins (the engine adds them).
pub struct BuildPlugin;

impl Plugin for BuildPlugin {
    fn name(&self) -> &'static str {
        "build"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Part>("A thing hands carry and connect: {kind, sockets}. build.spawn makes them; build.catalog lists kinds.")
            .register::<Anchor>(
                "A pin on a host body (or the world) in depth layer `layer`: parts landing on it lock (revolute); `motor` drives them.",
            )
            .register::<Fastener>("Marks a physics.Joint entity as screw | weld | link (rope). Fastened bodies change layer together.")
            .register::<Kit>("Scene placeholder {kind, layer}: replaced by that catalog part on the first tick.");
        crate::connect::register(app);
        app.add_system(Stage::Tick, "build.prepare", 180, prepare);
        app.add_system(Stage::Tick, "build.top_speed", 495, top_speed);
        app.add_system(Stage::Tick, "build.follow", 520, follow);
        // Collider files of cooked parts: requested up front, so a spawn never waits for one.
        app.add_prefetch("build", |app| {
            let Some(mut assets) = app.world.runtime_mut::<gv_assets::Assets>() else { return };
            for k in CATALOG {
                if let Some(stem) = k.cooked {
                    let _ = assets.request(&format!("core:/colliders/{stem}.gvcol"), gv_assets::Priority::Critical);
                }
            }
        });
        register_api(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seat_turn` over a depth that depends on the turn (in tenths of a degree) alone, with
    /// the number of turns it looked at.
    fn seat(depth: impl Fn(i32) -> f32) -> (Option<i32>, u32) {
        let mut looked = 0;
        let found = seat_turn(
            |fine| {
                looked += 1;
                depth(fine)
            },
            0.0005,
        );
        (found, looked)
    }

    #[test]
    fn a_seat_is_the_nearest_clear_turn() {
        // Nothing near: straight, one look.
        assert_eq!(seat(|_| 0.0), (Some(0), 1));
        // Clear from 4 degrees on: the nearest whole degree that is clear, either way.
        assert_eq!(seat(|t| if t >= 40 { 0.0 } else { 0.001 }).0, Some(40));
        assert_eq!(seat(|t| if t <= -30 || t >= 40 { 0.0 } else { 0.001 }).0, Some(-30));
        // Teeth between teeth: a dip 0.2 degrees wide between two whole degrees (clear from 3.3
        // to 3.5 degrees, 0.1 mm deeper every tenth of a degree away from it).
        let teeth = |t: i32| ((t - 34).abs() - 1).max(0) as f32 * 0.0001;
        let (found, looked) = seat(teeth);
        assert!(matches!(found, Some(33..=35)), "{found:?}");
        assert!(looked <= 31 + 8, "{looked} turns");
        // The same dip beside one that is nearer but never clear: the clear one.
        let two = |t: i32| teeth(t).min(0.0001 + (t + 12).abs() as f32 * 0.0001);
        assert!(matches!(seat(two).0, Some(33..=35)), "{:?}", seat(two));
        // No turn is clear: straight when it fits within the tolerance, else the nearest whole
        // degree that does.
        assert_eq!(seat(|t| 0.0001 + t.abs() as f32 * 0.00001).0, Some(0));
        assert_eq!(seat(|t| if t == 0 { 0.001 } else { 0.0004 }).0, Some(10));
        assert_eq!(seat(|t| 0.0003 + (t + 20).abs() as f32 * 0.0001).0, Some(-20));
        // Nothing fits.
        assert_eq!(seat(|_| 0.001).0, None);
        assert_eq!(seat(|_| f32::MAX).0, None);
        // A round part resting on something is as deep at every turn: straight, and the search
        // is bounded.
        let (found, looked) = seat(|_| 0.0002);
        assert_eq!(found, Some(0));
        assert!(looked <= 31 + 64, "{looked} turns");
    }
}
