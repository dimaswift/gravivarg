//! Building by pointing (docs/systems/workshop.md, "Building by pointing"): the editor's edit
//! modes and agents connect parts where they point, with no tool items to carry.
//!
//! - `build.axle {at, motor}`: the part at the point turns on an axle there, on what is right
//!   behind it (or on the board); `motor: true` drives it.
//! - `build.fix {at}`: the part at the point is fixed to what is behind it there (a screw) or to
//!   what it touches on its own layer (a weld).
//! - `build.rope {from, to, via}`: a rope (`build.Cable`, on a rapier rope joint) tied at two
//!   points and running over the points between. Tied first to a **drum**, it winds on and off
//!   as the drum turns: a drum on a motor is a winch.
//! - `build.Workshop {scale}`: parts behave as if they were `scale` times their size (gravity is
//!   9.81 / scale): the workshop scene runs at 10.
//!
//! Everything is simulation state in components and resources, changed by API calls and tick
//! systems: deterministic, snapshotted, replayable. Angles use libm (the platform's differs
//! between native and wasm).
use crate::build::{
    self, FastenerKind, LAYER_SPACING, MAX_CONNECTORS, MAX_LAYER, MIN_LAYER, MOTOR_TORQUE, PIN_RADIUS, PIN_REACH, Part, PinMotor,
    WELD_REACH, dist, layer_of, layer_z, pose, to_local, to_world,
};
use gv_core::{ApiError, App, Component, Deserialize, Entity, JsonSchema, Resource, Serialize, Transform2D, Value, World, json, spec};
use gv_physics::{BodyKind, Joint, JointKind, PhysicsState, RigidBody, sync_world};
use gv_render::Visual;
use serde::{Deserializer, de::Error as _};
use std::f32::consts::{PI, TAU};

/// Real gravity, m/s².
pub const GRAVITY: f32 = 9.81;
/// The range of `build.Workshop.scale`.
pub const SCALE_MIN: f32 = 1.0;
pub const SCALE_MAX: f32 = 100.0;
/// Shortest rope hanging from its last point over it (m): a drum winds no further.
pub const MIN_HANG: f32 = 0.005;
/// Longest rope (m): a drum lets out no more.
pub const MAX_ROPE: f32 = 1.0;
/// How near a rope a point must be to pick it (m).
pub const ROPE_PICK: f32 = 0.003;
/// A rope's thickness as drawn (m).
const ROPE_DRAWN: f32 = 0.0014;
/// A rope joint's length changes by more than this (m) before it is rewritten: a rope still
/// but for the solver's jitter must not wake its bodies every tick.
const JOINT_SLOP: f32 = 1e-5;
/// Most points a rope is tied at or runs over.
pub const MAX_ROPE_POINTS: usize = 16;

// ------------------------------------------------------------------------------------ scale

fn scale_field<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    let v = Option::<f32>::deserialize(d)?;
    match v {
        Some(s) if !(s.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(&s)) => {
            Err(D::Error::custom(format!("scale must be within {SCALE_MIN}..={SCALE_MAX}, got {s}")))
        }
        _ => Ok(v),
    }
}

/// `build.Workshop`: how the workshop's world behaves.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Workshop {
    /// Parts behave as if they were `scale` times their size (1..=100; 1 = as small as they
    /// are): gravity is 9.81 / scale m/s², so a fall, a swing or a slide takes as long as it
    /// would for parts that big. null = gravity is left as `physics.set_gravity` sets it.
    #[serde(deserialize_with = "scale_field")]
    pub scale: Option<f32>,
}
impl Resource for Workshop {
    const NAME: &'static str = "build.Workshop";
}

/// Gravity for a scale.
pub fn gravity_for(scale: f32) -> [f32; 2] {
    [0.0, -GRAVITY / scale]
}

/// Make the physics world's gravity what `build.Workshop.scale` says (and wake everything
/// when it changes: sleeping bodies would not notice).
pub(crate) fn apply_scale(app: &mut App) {
    let Some(scale) = app.world.resource::<Workshop>().scale else { return };
    let g = gravity_for(scale);
    let mut st = app.world.resource_mut::<PhysicsState>();
    if st.gravity() != g {
        st.set_gravity(g);
        st.world.wake_up_all(true);
    }
}

// ------------------------------------------------------------------------------------ ropes

/// Where a rope is tied or runs over: a point on a body.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tie {
    /// The body.
    pub body: Entity,
    /// The point in the body's frame, m.
    pub local: [f32; 2],
    /// The body is a point of the board made for this rope (it goes with the rope).
    #[serde(default)]
    pub board: bool,
}

/// A rope's first tie is on a drum: it winds on as the drum turns counter-clockwise and off
/// as it turns clockwise.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Drum {
    /// Drum radius, m: a turn winds 2π × radius of rope.
    pub radius: f32,
    /// The drum's angle against the body its axle is on (the board: 0), when last seen, rad.
    pub angle: f32,
}

/// `build.Cable`: a rope made with `build.rope`, on the entity of its `physics.Joint` (a rope
/// joint from the last point it runs over to where it ends). Delete it with `build.delete`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Cable {
    /// In order: where it starts (a drum winds it), the points it runs over, where it ends.
    /// At least two.
    pub ties: Vec<Tie>,
    /// Rope out from the first tie to the last, m (taut over the points between; what hangs
    /// from the last point over them is the rest). Rope wound on a drum is not counted.
    pub length: f32,
    /// The first tie is on a drum.
    #[serde(default)]
    pub drum: Option<Drum>,
    /// Entities that draw the rope, one per stretch between two ties.
    #[serde(default)]
    pub segments: Vec<Entity>,
}
impl Component for Cable {
    const NAME: &'static str = "build.Cable";
}

fn tie_pos(world: &World, t: &Tie) -> Option<[f32; 2]> {
    pose(world, t.body).map(|p| to_world(&p, t.local))
}

/// Length of the rope over its ties up to the last point it runs over (taut).
fn run_length(world: &World, c: &Cable) -> f32 {
    let pts: Vec<[f32; 2]> = c.ties[..c.ties.len().saturating_sub(1)].iter().filter_map(|t| tie_pos(world, t)).collect();
    pts.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Length of the path over all ties as they are now.
fn path_length(world: &World, c: &Cable) -> f32 {
    let pts: Vec<[f32; 2]> = c.ties.iter().filter_map(|t| tie_pos(world, t)).collect();
    pts.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Angle of `drum` against the body its axle is on (none, or the board: its own angle).
fn drum_angle(world: &World, drum: Entity) -> Option<f32> {
    let rot = pose(world, drum)?.rot;
    let host = build::anchors(world).into_iter().find(|(_, a)| a.lock.is_some_and(|l| l.part == drum)).and_then(|(_, a)| a.host);
    Some(rot - host.and_then(|h| pose(world, h)).map_or(0.0, |t| t.rot))
}

fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

pub(crate) fn cables(world: &World) -> Vec<(Entity, Cable)> {
    world.store::<Cable>().iter().map(|(e, c)| (e, c.clone())).collect()
}

/// Is `kind` a drum (ropes tied to it wind on it)?
pub fn drum_radius(kind: &str) -> Option<f32> {
    (kind == "drum").then_some(build::DRUM_RADIUS)
}

/// The length the rope joint must have now: what hangs from the last point the rope runs over.
fn hang(world: &World, c: &Cable) -> f32 {
    (c.length - run_length(world, c)).max(MIN_HANG)
}

/// Tick 180, after the tidy: drums wind their ropes, and every rope joint gets the length that
/// hangs from its last point (rope is neither made nor lost: what a drum winds on, or a point
/// it runs over takes up as it moves away, comes off the hanging end).
pub(crate) fn wind(app: &mut App) {
    for (e, mut c) in cables(&app.world) {
        if c.ties.len() < 2 {
            continue;
        }
        let before = c.clone();
        if let Some(d) = c.drum.as_mut()
            && let Some(a) = drum_angle(&app.world, c.ties[0].body)
        {
            let turned = wrap(a - d.angle);
            d.angle = a;
            c.length -= turned * d.radius;
        }
        let run = run_length(&app.world, &c);
        c.length = c.length.clamp(run + MIN_HANG, MAX_ROPE.max(run + MIN_HANG));
        let len = hang(&app.world, &c);
        if c != before {
            app.world.insert(e, c.clone());
        }
        set_joint_length(app, e, &c, len);
    }
}

/// Give the rope joint of cable `e` its bodies, anchors and `len` (written only when it
/// changed, so a still rope does not disturb the solver's warm start).
fn set_joint_length(app: &mut App, e: Entity, c: &Cable, len: f32) {
    let n = c.ties.len();
    let (ta, tb) = (c.ties[n - 2], c.ties[n - 1]);
    let want = Joint {
        a: ta.body,
        b: tb.body,
        kind: JointKind::Rope { anchor_a: ta.local, anchor_b: tb.local, length: len },
        contacts_enabled: true,
    };
    let same = |j: &Joint| match (&j.kind, &want.kind) {
        (JointKind::Rope { anchor_a, anchor_b, length }, JointKind::Rope { length: l, .. }) => {
            j.a == want.a
                && j.b == want.b
                && j.contacts_enabled
                && [*anchor_a, *anchor_b] == [ta.local, tb.local]
                && (length - l).abs() < JOINT_SLOP
        }
        _ => false,
    };
    if app.world.get::<Joint>(e).is_none_or(|j| !same(&j)) {
        app.world.insert(e, want);
    }
}

/// Remove ropes tied to bodies that are gone (with their drawing and board points).
pub(crate) fn tidy_cables(app: &mut App) {
    for (e, c) in cables(&app.world) {
        if c.ties.len() < 2 || c.ties.iter().any(|t| !app.world.is_alive(t.body)) {
            delete_cable(app, e);
        }
    }
}

/// Remove rope `e`, its drawing and the board points made for it. Returns what went.
pub(crate) fn delete_cable(app: &mut App, e: Entity) -> Vec<Entity> {
    let Some(c) = app.world.get_cloned::<Cable>(e) else { return Vec::new() };
    let mut gone = vec![e];
    gone.extend(c.segments.iter().copied());
    gone.extend(c.ties.iter().filter(|t| t.board).map(|t| t.body));
    for g in &gone {
        app.world.despawn(*g);
    }
    gone
}

/// The rope that `e` is part of: the rope itself, a stretch of its drawing, or a board point
/// made for it.
pub fn cable_of(world: &World, e: Entity) -> Option<Entity> {
    if world.has::<Cable>(e) {
        return Some(e);
    }
    world.store::<Cable>().iter().find(|(_, c)| c.segments.contains(&e) || c.ties.iter().any(|t| t.board && t.body == e)).map(|(c, _)| c)
}

/// Where a stretch of the drawing starts: a drum's rope leaves the drum at its rim, on the side
/// that winds it in when the drum turns counter-clockwise.
fn stretch_start(c: &Cable, from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    let Some(d) = c.drum else { return from };
    let len = dist(from, to);
    if len <= d.radius {
        return from;
    }
    let u = [(to[0] - from[0]) / len, (to[1] - from[1]) / len];
    [from[0] - u[1] * d.radius, from[1] + u[0] * d.radius]
}

/// The layer a rope is drawn on (and picked on): the nearest layer of the bodies it ties.
pub fn cable_layer(world: &World, c: &Cable) -> i32 {
    c.ties.iter().filter_map(|t| layer_of(world, t.body)).max().unwrap_or(MIN_LAYER).clamp(MIN_LAYER, MAX_LAYER)
}

/// The rope as drawn: its ties in order, the first where the rope leaves a drum's rim.
pub fn drawn_points(world: &World, c: &Cable) -> Vec<[f32; 2]> {
    let mut pts: Vec<[f32; 2]> = c.ties.iter().filter_map(|t| tie_pos(world, t)).collect();
    if pts.len() >= 2 {
        pts[0] = stretch_start(c, pts[0], pts[1]);
    }
    pts
}

/// Tick 520 (and when a rope is made): the drawing follows the ties. Each stretch is a thin bar
/// from one tie to the next, in front of the bodies it joins.
pub(crate) fn draw_cables(app: &mut App) {
    for (_, c) in cables(&app.world) {
        let pts: Vec<Option<[f32; 2]>> = c.ties.iter().map(|t| tie_pos(&app.world, t)).collect();
        for (i, seg) in c.segments.iter().enumerate() {
            let (Some(Some(a)), Some(Some(b))) = (pts.get(i), pts.get(i + 1)) else { continue };
            let a = if i == 0 { stretch_start(&c, *a, *b) } else { *a };
            let len = dist(a, *b);
            let rot = if len > 1e-9 { libm::atan2f(b[1] - a[1], b[0] - a[0]) } else { 0.0 };
            let t = Transform2D { pos: [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5], rot };
            let layer = [c.ties[i].body, c.ties[i + 1].body].iter().filter_map(|e| layer_of(&app.world, *e)).max().unwrap_or(MIN_LAYER);
            let z = layer_z(layer) + LAYER_SPACING * 0.5;
            if app.world.get::<Transform2D>(*seg).is_none_or(|old| *old != t) {
                app.world.insert(*seg, t);
            }
            // Borrowed for writing only when it changes: a rope at rest leaves the visuals'
            // write version alone (build::set_depth says what that is for).
            let drawn = app.world.get::<Visual>(*seg).is_some_and(|v| v.scale[0] == len.max(1e-5) && v.z == z);
            if !drawn && let Some(mut v) = app.world.get_mut::<Visual>(*seg) {
                v.scale[0] = len.max(1e-5);
                v.z = z;
            }
        }
    }
}

/// The rope whose drawing passes within [`ROPE_PICK`] of `p` among those drawn on `layer`.
pub fn rope_at(world: &World, p: [f32; 2], layer: i32) -> Option<Entity> {
    let mut best: Option<(f32, Entity)> = None;
    for (e, c) in cables(world) {
        if cable_layer(world, &c) != layer {
            continue;
        }
        let pts: Vec<[f32; 2]> = c.ties.iter().filter_map(|t| tie_pos(world, t)).collect();
        for w in pts.windows(2) {
            let d = segment_distance(p, w[0], w[1]);
            if d <= ROPE_PICK && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, e));
            }
        }
    }
    best.map(|(_, e)| e)
}

fn segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let l2 = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if l2 > 0.0 { (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
    dist(p, [a[0] + ab[0] * t, a[1] + ab[1] * t])
}

/// Ropes tied to `e`: (rope, the other bodies it ties).
pub fn ropes_on(world: &World, e: Entity) -> Vec<(Entity, Vec<Entity>)> {
    cables(world)
        .into_iter()
        .filter(|(_, c)| c.ties.iter().any(|t| t.body == e))
        .map(|(r, c)| (r, c.ties.iter().map(|t| t.body).filter(|b| *b != e).collect()))
        .collect()
}

/// After bodies were moved by hand (the editor in stasis): a rope they pulled longer than it is
/// pays out what it needs, so nothing is yanked back when the simulation runs.
pub fn pay_out(app: &mut App) {
    for (e, mut c) in cables(&app.world) {
        let now = path_length(&app.world, &c);
        if now > c.length + 1e-6 {
            c.length = now.min(MAX_ROPE);
            let len = hang(&app.world, &c);
            app.world.insert(e, c.clone());
            set_joint_length(app, e, &c, len);
        }
        if let Some(d) = c.drum
            && let Some(a) = drum_angle(&app.world, c.ties[0].body)
            && d.angle != a
        {
            // A drum turned by hand does not wind: only a turn made while the simulation runs does.
            if let Some(mut cc) = app.world.get_mut::<Cable>(e)
                && let Some(dd) = cc.drum.as_mut()
            {
                dd.angle = a;
            }
        }
    }
}

pub(crate) fn cable_json(world: &World, e: Entity, c: &Cable) -> Value {
    let ties: Vec<Value> = c.ties.iter().map(|t| json!({"body": t.body, "pos": tie_pos(world, t), "board": t.board})).collect();
    json!({
        "entity": e,
        "ties": ties,
        "length": c.length,
        "hang": hang(world, c),
        "drum": c.drum.map(|d| d.radius),
        "drum_part": c.drum.map(|_| c.ties[0].body),
        "layer": cable_layer(world, c),
    })
}

// ------------------------------------------------------------------------------------ pointing

/// The topmost part (nearest the camera first) whose collider holds `p`, with its layer.
pub fn part_at(app: &mut App, p: [f32; 2], movable: bool) -> Option<(Entity, i32)> {
    for layer in (MIN_LAYER..=MAX_LAYER).rev() {
        let hit = build::near(app, p, 0.0002, layer, true, &[])
            .into_iter()
            .map(|(e, _)| e)
            .find(|e| app.world.has::<Part>(*e) && build::buildable(&app.world, *e) && (!movable || build::is_dynamic(&app.world, *e)));
        if let Some(e) = hit {
            return Some((e, layer));
        }
    }
    None
}

pub(crate) fn refused(method: &str, msg: impl std::fmt::Display, hint: impl Into<String>) -> ApiError {
    ApiError::bad_state(format!("{method}: {msg}")).hint(hint.into())
}

pub(crate) fn finite(method: &str, p: [f32; 2]) -> Result<(), ApiError> {
    if p[0].is_finite() && p[1].is_finite() && build::inside(p) {
        Ok(())
    } else {
        Err(ApiError::invalid(format!("{method}: point {p:?} must be finite and inside the workshop")).hint("points are [x, y] in metres"))
    }
}

/// The part to act on: `part` (alive, a part, not a tool) or the topmost one at `at`.
fn the_part(app: &mut App, method: &str, at: [f32; 2], part: Option<Entity>, movable: bool) -> Result<(Entity, i32), ApiError> {
    if let Some(e) = part {
        if !app.world.is_alive(e) {
            return Err(ApiError::not_found("entity", e).hint(format!("{method}: build.state lists the parts")));
        }
        if !app.world.has::<Part>(e) || !build::buildable(&app.world, e) {
            return Err(refused(
                method,
                format!("{e} is not a part"),
                "pass a part (gear, rod, wheel...), not an item, a tool, a pin or a hand",
            ));
        }
        if movable && !build::is_dynamic(&app.world, e) {
            return Err(refused(method, format!("{e} cannot move"), "only a part that can move turns on an axle"));
        }
        let layer = layer_of(&app.world, e).ok_or_else(|| refused(method, format!("{e} is on no layer"), "parts are on layers 0..=7"))?;
        return Ok((e, layer));
    }
    part_at(app, at, movable).ok_or_else(|| {
        refused(
            method,
            format!("there is no part at {at:?}"),
            "point at a part (build.state lists parts with their positions), or pass part",
        )
    })
}

pub(crate) fn room_for_connector(method: &str, world: &World) -> Result<(), ApiError> {
    let have = build::connectors(world);
    if have >= MAX_CONNECTORS {
        return Err(refused(
            method,
            format!("the workshop is full of connectors ({have} of {MAX_CONNECTORS})"),
            "delete connectors you no longer need: pins, ropes, fixings of any kind (build.delete; joint.list lists them)",
        ));
    }
    Ok(())
}

/// Where an axle through `part` near `at` goes: its only socket (a gear's bore, a wheel's hub),
/// else its socket nearest `at` within [`PIN_REACH`] (a rod's hole), else `at` itself.
pub(crate) fn pivot(world: &World, part: Entity, at: [f32; 2]) -> Option<[f32; 2]> {
    let t = pose(world, part)?;
    let sockets: Vec<[f32; 2]> = world.get::<Part>(part)?.sockets.iter().map(|s| to_world(&t, *s)).collect();
    if sockets.len() == 1 {
        return Some(sockets[0]);
    }
    let near = sockets.into_iter().map(|s| (dist(s, at), s)).filter(|(d, _)| *d <= PIN_REACH).min_by(|a, b| a.0.total_cmp(&b.0));
    Some(near.map_or(at, |(_, s)| s))
}

/// The weld, screw, bolt or slide that holds `part` to `host` (a part fixed to what it would
/// turn on, or on a slide on it, cannot turn), with its kind.
fn fixed_to(world: &World, part: Entity, host: Option<Entity>) -> Option<(Entity, FastenerKind)> {
    let h = host?;
    build::fasteners(world)
        .into_iter()
        .find(|(_, k, x, y)| (k.rigid() || *k == FastenerKind::Slide) && ((*x == part && *y == h) || (*x == h && *y == part)))
        .map(|(j, k, ..)| (j, k))
}

/// The axle of `part` would go on `host` (none: the board), and the caller named another body.
fn not_on(method: &str, part: Entity, asked: Option<Entity>, host: Option<Entity>) -> Result<(), ApiError> {
    match asked {
        Some(b) if host != Some(b) => {
            let what = host.map_or("the board (nothing is right behind it there)".to_string(), |h| h.to_string());
            Err(refused(
                method,
                format!("a hinge at that point puts {part} on {what}, not on {b}"),
                "a part turns on what is on the layer right behind it at the point, or on the board: leave b out, or move the bodies so that b is right behind",
            )
            .with("host", json!(host)))
        }
        _ => Ok(()),
    }
}

fn cannot_turn(method: &str, part: Entity, host: Entity, (j, kind): (Entity, FastenerKind)) -> ApiError {
    let held = if kind == FastenerKind::Slide { "slides on" } else { "is fixed to" };
    refused(
        method,
        format!("{part} {held} {host} ({} {j}): it could not turn", kind.name()),
        "delete that connector first (build.delete), then put the axle",
    )
    .with("fastener", json!(j))
}

/// An axle through the part at `at` (or `part`) on what is right behind it, or on the board:
/// the part turns on it, driven when `motor` is given. On a pin the part already turns on, it
/// only gives or takes the drive.
pub fn axle(app: &mut App, at: [f32; 2], part: Option<Entity>, motor: Option<PinMotor>) -> Result<Value, ApiError> {
    axle_as(app, "build.axle", at, part, motor, None)
}

/// [`axle`] for the method `m` (`build.axle`, or `joint.make` with kind hinge). `on`: the body
/// the caller says it turns on; the axle is refused when it would go on another one.
pub fn axle_as(
    app: &mut App,
    m: &str,
    at: [f32; 2],
    part: Option<Entity>,
    motor: Option<PinMotor>,
    on: Option<Entity>,
) -> Result<Value, ApiError> {
    finite(m, at)?;
    let (part, layer) = the_part(app, m, at, part, true)?;
    let made = if motor.is_some() { "motor" } else { "axle" };
    let p = pivot(&app.world, part, at).ok_or_else(|| ApiError::internal(format!("{m}: {part} has no pose")))?;
    if !build::near(app, p, PIN_RADIUS, layer, true, &[]).iter().any(|(e, _)| *e == part) {
        return Err(refused(m, format!("{p:?} is not on {part}"), "point at the part where the axle goes"));
    }
    // A pin already there.
    let here = build::anchors(&app.world)
        .into_iter()
        .filter(|(_, a)| a.layer == layer)
        .find(|(_, a)| build::pin_pos(&app.world, a).is_some_and(|pp| dist(pp, p) < 2.0 * PIN_RADIUS));
    if let Some((pin, a)) = here {
        not_on(m, part, on, a.host)?;
        // An electric motor's drive is the power solve's: a part may go on it, nothing else.
        let powered = crate::power::is_powered(&app.world, pin);
        if powered && a.lock.is_some() {
            return Err(refused(
                m,
                format!("pin {pin} is an electric motor (power.Motor): its drive follows its volts"),
                "build.motor {anchor, throttle} sets its controller; build.delete takes the pin away",
            ));
        }
        match a.lock.map(|l| l.part) {
            Some(q) if q == part => {}
            Some(q) => {
                return Err(refused(m, format!("pin {pin} holds {q} there"), "delete that pin first (build.delete), or point elsewhere"));
            }
            None => {
                if let (Some(h), Some(j)) = (a.host, fixed_to(&app.world, part, a.host)) {
                    return Err(cannot_turn(m, part, h, j));
                }
                let socket = pose(&app.world, part).map(|t| to_local(&t, p)).unwrap_or(p);
                build::lock(app, pin, part, socket);
            }
        }
        let made = if powered {
            "motor"
        } else {
            build::set_drive(app, pin, motor.or(if made == "motor" { a.motor } else { None }));
            made
        };
        let host = a.host;
        let note = format!("{made}: {part} turns on {}", host.map_or("the board".to_string(), |h| h.to_string()));
        return Ok(json!({"made": made, "pin": pin, "part": part, "host": host, "pos": p, "layer": layer, "note": note}));
    }
    // What it turns on: the body right behind (an axle sticks one layer out of its host), else
    // the board when nothing is behind at all.
    let behind = if layer > MIN_LAYER { build::body_at(app, p, layer - 1, &[part]) } else { None };
    if behind.is_none() {
        for l in (MIN_LAYER..layer.saturating_sub(1)).rev() {
            if let Some(b) = build::body_at(app, p, l, &[part]) {
                return Err(refused(
                    m,
                    format!("{b} behind {part} is on layer {l}, not on the layer right behind it ({})", layer - 1),
                    format!(
                        "an axle joins a part to what is on the layer right behind it: move {part} to layer {} or {b} to layer {}",
                        l + 1,
                        layer - 1
                    ),
                )
                .with("behind", json!(b))
                .with("behind_layer", json!(l)));
            }
        }
    }
    if let (Some(h), Some(j)) = (behind, fixed_to(&app.world, part, behind)) {
        return Err(cannot_turn(m, part, h, j));
    }
    not_on(m, part, on, behind)?;
    room_for_connector(m, &app.world)?;
    let pin = build::make_pin(app, p, layer, behind, motor);
    let socket = pose(&app.world, part).map(|t| to_local(&t, p)).unwrap_or(p);
    build::lock(app, pin, part, socket);
    let note = format!("{made}: {part} turns on {}", behind.map_or("the board".to_string(), |h| h.to_string()));
    Ok(json!({"made": made, "pin": pin, "part": part, "host": behind, "pos": p, "layer": layer, "note": note}))
}

/// Fix the part at `at` (or `part`) to what it touches right there on its own layer (a weld),
/// else to what is behind it there (a screw, through any number of layers), else to what it
/// touches within reach on its layer (a weld; the bench too). With `strength` (N) it gets the
/// `joint.Stress` joint.make gives a weld or a screw of that strength (checked before anything
/// is made); without, it never breaks.
pub fn fix(app: &mut App, at: [f32; 2], part: Option<Entity>, strength: Option<f32>) -> Result<Value, ApiError> {
    const M: &str = "build.fix";
    finite(M, at)?;
    let (part, layer) = the_part(app, M, at, part, false)?;
    let mine = |app: &mut App, r: f32| -> Vec<Entity> {
        let hits = build::near(app, at, r, layer, false, &[part]);
        let (free, fixed): (Vec<Entity>, Vec<Entity>) =
            hits.into_iter().map(|(e, _)| e).filter(|e| build::buildable(&app.world, *e)).partition(|e| build::is_dynamic(&app.world, *e));
        free.into_iter().chain(fixed).collect()
    };
    let touching = mine(app, PIN_RADIUS).first().copied();
    let mut other = touching.map(|e| (e, FastenerKind::Weld));
    let mut at = at;
    if other.is_none() {
        for l in (MIN_LAYER..layer).rev() {
            if let Some(b) = build::body_at(app, at, l, &[part]) {
                other = Some((b, FastenerKind::Screw));
                at = through_both(app, at, (part, layer), (b, l));
                break;
            }
        }
    }
    if other.is_none() {
        other = mine(app, WELD_REACH).first().map(|e| (*e, FastenerKind::Weld));
    }
    let Some((b, kind)) = other else {
        return Err(refused(
            M,
            format!("nothing to fix {part} to at {at:?}"),
            "point where the part lies over another (any layer behind) or touches one on its own layer",
        ));
    };
    if let Some(s) = strength {
        crate::joint::strength_ok(M, kind.name(), s)?;
    }
    // The body behind is `a` (a screw's head sits on the one nearest the camera, `b`).
    let (ja, jb) = if kind == FastenerKind::Screw { (b, part) } else { (part, b) };
    let j = fasten(app, M, kind, ja, jb, at)?;
    let made = kind.name();
    let mut reply = json!({"made": made, "joint": j, "bodies": [part, b], "pos": at, "note": format!("{made}: {part} fixed to {b}")});
    if let Some(s) = strength {
        crate::joint::give_strength(app, j, made, s, &mut reply);
    }
    Ok(reply)
}

/// The one way a weld, a screw or a bolt gets between two bodies, for the method `m`
/// (`build.fix`, `joint.make`): refused when one turns on the other (a fixing would stop the
/// axle), when the two are already fixed together at the point, and when the workshop is full
/// of connectors; else made by [`build::fixed_between`]. `a` is the joint's first body (for a
/// screw or a bolt: the one behind), `b` its second.
pub(crate) fn fasten(app: &mut App, m: &str, kind: FastenerKind, a: Entity, b: Entity, at: [f32; 2]) -> Result<Entity, ApiError> {
    // One turning on the other: a fixing would stop the axle.
    let axle = build::anchors(&app.world).into_iter().find(|(pe, p)| {
        let (host, on) = (p.host.unwrap_or(*pe), p.lock.map(|l| l.part));
        (host == b && on == Some(a)) || (host == a && on == Some(b))
    });
    if let Some((pin, p)) = axle {
        let what = if p.motor.is_some() { "motor" } else { "axle" };
        // Named as the caller named them: the part first.
        let (first, second) = if kind == FastenerKind::Weld { (a, b) } else { (b, a) };
        return Err(refused(
            m,
            format!("{first} and {second} turn on each other ({what} {pin}): a fixing would stop it"),
            format!(
                "delete the {what} first (build.delete {pin}){}",
                if p.motor.is_some() { ", or stop the motor: it then holds still" } else { "" }
            ),
        )
        .with("pin", json!(pin)));
    }
    if let Some(j) = fixed_together_at(&app.world, a, b, at) {
        let (first, second) = if kind == FastenerKind::Weld { (a, b) } else { (b, a) };
        return Err(refused(
            m,
            format!("{first} and {second} are already fixed together here"),
            "one fixing holds them; add another elsewhere",
        )
        .with("fastener", json!(j)));
    }
    room_for_connector(m, &app.world)?;
    build::fixed_between(app, kind, a, b, at).ok_or_else(|| ApiError::internal(format!("{m}: a body has no pose")))
}

/// The fixing (not a rope's link) that already holds `a` and `b` together within two pin radii
/// of `at`, if one does: where [`fasten`] refuses another (so does a tool's join, before it
/// starts).
pub(crate) fn fixed_together_at(world: &World, a: Entity, b: Entity, at: [f32; 2]) -> Option<Entity> {
    let fasteners = world.store::<build::Fastener>();
    let joints = world.store::<Joint>();
    fasteners.iter().find_map(|(j, f)| {
        let jt = joints.get(j)?;
        (f.kind != FastenerKind::Link
            && ((jt.a == a && jt.b == b) || (jt.a == b && jt.b == a))
            && build::fastener_pos(world, j, jt.a).is_some_and(|sp| dist(sp, at) < 2.0 * PIN_RADIUS))
        .then_some(j)
    })
}

/// Where a screw pointed at `at` goes: `at` when it is inside both parts, else the nearest point
/// within the pin's reach that is, a millimetre in from the edge where it can be (pointing at a
/// part drawn on another layer is off by a little parallax), else `at`.
fn through_both(app: &mut App, at: [f32; 2], (a, la): (Entity, i32), (b, lb): (Entity, i32)) -> [f32; 2] {
    let inside = |app: &mut App, p: [f32; 2]| {
        build::near(app, p, 0.0, la, true, &[]).iter().any(|(e, _)| *e == a)
            && build::near(app, p, 0.0, lb, true, &[]).iter().any(|(e, _)| *e == b)
    };
    if inside(app, at) {
        return at;
    }
    for ring in 1..=7 {
        let r = PIN_RADIUS * ring as f32 / 7.0;
        for i in 0..16 {
            let (c, sn) = (libm::cosf(TAU * i as f32 / 16.0), libm::sinf(TAU * i as f32 / 16.0));
            if inside(app, [at[0] + r * c, at[1] + r * sn]) {
                // That is the edge: a millimetre further in, if both are still there.
                let deeper = [at[0] + (r + 0.001) * c, at[1] + (r + 0.001) * sn];
                return if inside(app, deeper) { deeper } else { [at[0] + r * c, at[1] + r * sn] };
            }
        }
    }
    at
}

/// A point of a rope: where it is, and optionally the body it is on. A misspelt field is refused
/// (it would otherwise be dropped, and the rope tied to whatever is at the point).
#[derive(Deserialize, JsonSchema, Clone, Copy, Debug)]
#[serde(untagged, deny_unknown_fields)]
pub enum RopePoint {
    /// [x, y] in metres: the topmost body there (the bench and boards too), else the board.
    At([f32; 2]),
    /// The point on a given body (a part, the bench...).
    On {
        /// [x, y] in metres.
        at: [f32; 2],
        /// The body; null = the board.
        #[serde(default)]
        body: Option<Entity>,
    },
}

impl RopePoint {
    pub fn at(&self) -> [f32; 2] {
        match self {
            RopePoint::At(p) | RopePoint::On { at: p, .. } => *p,
        }
    }
}

/// A rope point resolved: a body (and the point on it), or a point of the board.
#[derive(Clone, Copy, Debug)]
enum Point {
    Body(Entity, [f32; 2]),
    Board([f32; 2]),
}

/// The topmost body under `p` a rope can be tied to: a part, else a fixed body on every layer
/// (the bench, the side boards).
fn body_under(app: &mut App, p: [f32; 2]) -> Option<Entity> {
    if let Some((e, _)) = part_at(app, p, false) {
        return Some(e);
    }
    sync_world(&mut app.world);
    let st = app.world.resource::<PhysicsState>();
    let q = gv_physics::layers::CircleQuery { layer: Some(MIN_LAYER), layered_only: false, mask: None, exclude: &[], sensors: false };
    let hits = gv_physics::layers::circle_hits(&st, p, 0.0002, &q);
    drop(st);
    hits.into_iter().map(|h| h.entity).find(|e| layer_of(&app.world, *e).is_none() && build::buildable(&app.world, *e))
}

/// A rope from `from` to `to` over `via`, taut plus `slack` m. Tied first to a drum (or last:
/// it is then turned around), it winds on the drum.
pub fn rope(app: &mut App, from: RopePoint, to: RopePoint, via: &[RopePoint], slack: f32) -> Result<Value, ApiError> {
    rope_as(app, "build.rope", from, to, via, slack)
}

/// [`rope`] for the method `m` (`build.rope`, or `joint.make` with kind rope).
pub fn rope_as(app: &mut App, m: &str, from: RopePoint, to: RopePoint, via: &[RopePoint], slack: f32) -> Result<Value, ApiError> {
    if !(slack.is_finite() && (0.0..=MAX_ROPE).contains(&slack)) {
        return Err(
            ApiError::invalid(format!("{m}: slack {slack} must be within 0..={MAX_ROPE} m")).hint("slack is extra rope beyond taut, m")
        );
    }
    let mut asked: Vec<RopePoint> = Vec::with_capacity(via.len() + 2);
    asked.push(from);
    asked.extend_from_slice(via);
    asked.push(to);
    if asked.len() > MAX_ROPE_POINTS {
        return Err(ApiError::invalid(format!("{m}: {} points, at most {MAX_ROPE_POINTS}", asked.len())).hint("run it over fewer points"));
    }
    let mut pts = Vec::with_capacity(asked.len());
    for rp in &asked {
        let at = rp.at();
        finite(m, at)?;
        let body = match rp {
            RopePoint::On { body: Some(b), .. } => {
                if !app.world.is_alive(*b) {
                    return Err(ApiError::not_found("entity", *b).hint(format!("{m}: build.state lists the parts")));
                }
                if pose(&app.world, *b).is_none() || !build::buildable(&app.world, *b) {
                    return Err(refused(
                        m,
                        format!("{b} is not something a rope can be tied to"),
                        "tie it to a part, the bench or the board",
                    ));
                }
                Some(*b)
            }
            RopePoint::On { body: None, .. } => None,
            RopePoint::At(_) => body_under(app, at),
        };
        pts.push(match body {
            Some(b) => {
                let t = pose(&app.world, b).unwrap_or_default();
                Point::Body(b, to_local(&t, at))
            }
            None => Point::Board(at),
        });
    }
    let drum_of = |app: &App, p: &Point| match p {
        Point::Body(b, _) => app.world.get::<Part>(*b).and_then(|k| drum_radius(&k.kind)),
        Point::Board(_) => None,
    };
    if drum_of(app, &pts[0]).is_none() && drum_of(app, &pts[pts.len() - 1]).is_some() {
        pts.reverse();
    }
    let drum = drum_of(app, &pts[0]);
    if let (Some(_), Point::Body(_, local)) = (drum, &mut pts[0]) {
        // A drum winds from its middle.
        *local = [0.0, 0.0];
    }
    let n = pts.len();
    let key = |p: &Point| match p {
        Point::Body(b, _) => Some(*b),
        Point::Board(_) => None,
    };
    if let (Some(a), Some(b)) = (key(&pts[n - 2]), key(&pts[n - 1]))
        && a == b
    {
        return Err(refused(m, format!("the rope's last stretch ties {a} to itself"), "end it on another body"));
    }
    let moving = pts.iter().filter_map(key).any(|b| build::is_dynamic(&app.world, b));
    if !moving {
        return Err(refused(m, "a rope between things that cannot move holds nothing", "tie one end to a part"));
    }
    room_for_connector(m, &app.world)?;
    let world_pts: Vec<[f32; 2]> = pts
        .iter()
        .map(|p| match p {
            Point::Body(b, l) => pose(&app.world, *b).map_or(*l, |t| to_world(&t, *l)),
            Point::Board(p) => *p,
        })
        .collect();
    let taut: f32 = world_pts.windows(2).map(|w| dist(w[0], w[1])).sum();
    if taut + slack > MAX_ROPE {
        return Err(refused(m, format!("the rope would be {:.3} m, at most {MAX_ROPE} m", taut + slack), "tie it nearer"));
    }
    // Made only now: nothing above changed the world.
    let mut ties = Vec::with_capacity(n);
    for p in &pts {
        ties.push(match *p {
            Point::Body(b, local) => Tie { body: b, local, board: false },
            Point::Board(at) => {
                let e = build::named(app, "rope_tie", at, 0.0);
                app.world.insert(e, RigidBody { kind: BodyKind::Fixed, ..RigidBody::default() });
                Tie { body: e, local: [0.0, 0.0], board: true }
            }
        });
    }
    let drum = drum.map(|radius| Drum { radius, angle: drum_angle(&app.world, ties[0].body).unwrap_or(0.0) });
    let e = build::named(app, "rope", world_pts[0], 0.0);
    let mut segments = Vec::with_capacity(n - 1);
    for _ in 0..n - 1 {
        let s = build::named(app, "rope_stretch", world_pts[0], 0.0);
        let mesh = format!("builtin:/prim/box?w=1&h={ROPE_DRAWN}&d={ROPE_DRAWN}&bevel=0");
        app.world.insert(s, Visual { mesh, material: "pm/plastic?tint=#d8b27a".into(), scale: [1e-5, 1.0, 1.0], ..Default::default() });
        segments.push(s);
    }
    let c = Cable { ties, length: taut + slack, drum, segments };
    let len = hang(&app.world, &c);
    app.world.insert(e, c.clone());
    set_joint_length(app, e, &c, len);
    draw_cables(app);
    let mut out = cable_json(&app.world, e, &c);
    out["cable"] = json!(e);
    out["note"] = json!(format!("rope: {:.0} mm{}", c.length * 1000.0, if drum.is_some() { ", wound by the drum" } else { "" }));
    Ok(out)
}

/// Set the length of rope `e` (m), within what its points take up and [`MAX_ROPE`].
pub fn set_rope_length(app: &mut App, e: Entity, length: f32) -> Result<Value, ApiError> {
    let Some(mut c) = app.world.get_cloned::<Cable>(e) else {
        return Err(refused("build.cable", format!("{e} is not a rope"), "build.state lists ropes under `cables`"));
    };
    if !length.is_finite() {
        return Err(ApiError::invalid("build.cable: length must be a number of metres").hint("e.g. {\"length\": 0.12}"));
    }
    let run = run_length(&app.world, &c);
    c.length = length.clamp(run + MIN_HANG, MAX_ROPE.max(run + MIN_HANG));
    let len = hang(&app.world, &c);
    app.world.insert(e, c.clone());
    set_joint_length(app, e, &c, len);
    Ok(cable_json(&app.world, e, &c))
}

/// The motor pins: the part each drives (and its kind), what it turns on, the drive, and the
/// ropes the part winds when it is a drum.
pub fn motors(world: &World) -> Vec<Value> {
    let ropes = cables(world);
    build::anchors(world)
        .into_iter()
        .filter_map(|(e, a)| {
            let m = a.motor?;
            let part = a.lock.map(|l| l.part);
            let kind = part.and_then(|p| world.get::<Part>(p).map(|k| k.kind.clone()));
            let winds: Vec<Entity> =
                ropes.iter().filter(|(_, c)| c.drum.is_some() && Some(c.ties[0].body) == part).map(|(r, _)| *r).collect();
            Some(
                json!({"pin": e, "part": part, "kind": kind, "host": a.host, "pos": build::pin_pos(world, &a), "motor": m, "winds": winds, "power": crate::power::pin_json(world, e)}),
            )
        })
        .collect()
}

// ------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WorkshopParams {
    /// Parts behave as if they were this many times their size, 1..=100 (gravity 9.81 / scale).
    /// Omit to read.
    #[serde(default)]
    scale: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AxleParams {
    /// Where, [x, y] m: on a part. It goes through the part's only socket (a gear's bore, a
    /// wheel's hub) or its socket nearest the point within 12 mm (a rod's hole), else right
    /// there.
    at: [f32; 2],
    /// The part that turns on it (default: the topmost part at `at`).
    #[serde(default)]
    part: Option<Entity>,
    /// Drive it (default false: a free axle).
    #[serde(default)]
    motor: bool,
    /// Motor speed, rad/s, counter-clockwise positive (default 0: parked, it locks the part
    /// until build.motor runs it).
    #[serde(default)]
    speed: Option<f32>,
    /// Motor torque limit while it runs, N·m (default 0.2).
    #[serde(default)]
    max_torque: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FixParams {
    /// Where, [x, y] m: on the part, over what it is fixed to (or touching it).
    at: [f32; 2],
    /// The part (default: the topmost part at `at`).
    #[serde(default)]
    part: Option<Entity>,
    /// The force it breaks at, N (1e-6..=1e6), as `joint.make {strength}` gives it: a weld
    /// breaks at a torque of strength x 5.5 mm (and bends from half of it), a screw at
    /// strength x 2.8 mm. Omit: it never breaks.
    #[serde(default)]
    strength: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RopeParams {
    /// Where it starts: [x, y] (the topmost body there, else the board) or {at, body}. A rope
    /// that starts (or ends) on a drum winds on it.
    from: RopePoint,
    /// Where it ends (the load).
    to: RopePoint,
    /// Points it runs over on the way, in order (a pulley at a boom's tip).
    #[serde(default)]
    via: Vec<RopePoint>,
    /// Rope beyond taut, m (default 0).
    #[serde(default)]
    slack: f32,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CableParams {
    /// A rope (`build.Cable`; build.state lists them under `cables`).
    cable: Entity,
    /// New length out, m (clamped to what its points take up plus 5 mm, and to 1 m). Omit to read.
    #[serde(default)]
    length: Option<f32>,
    /// Or change it by this much, m (negative winds it in).
    #[serde(default)]
    by: Option<f32>,
}

pub(crate) fn motor_from(method: &str, on: bool, speed: Option<f32>, max_torque: Option<f32>) -> Result<Option<PinMotor>, ApiError> {
    if !on {
        if speed.is_some() || max_torque.is_some() {
            return Err(ApiError::invalid(format!("{method}: speed and max_torque are for a motor")).hint("pass motor: true with them"));
        }
        return Ok(None);
    }
    // A new motor is parked: it holds its part still until it is run (build.motor, the Motors
    // panel), so a vehicle does not drive off when the simulation starts.
    let speed = speed.unwrap_or(0.0);
    let max_torque = max_torque.unwrap_or(MOTOR_TORQUE);
    if !(speed.is_finite() && speed.abs() <= 100.0) || !(max_torque.is_finite() && max_torque > 0.0 && max_torque <= 100.0) {
        return Err(ApiError::invalid(format!("{method}: speed must be within -100..=100 rad/s and max_torque within (0, 100] N·m"))
            .hint("e.g. {\"speed\": 3.0, \"max_torque\": 0.2}"));
    }
    Ok(Some(PinMotor { on: true, speed, max_torque }))
}

pub(crate) fn settled<P, R>(f: impl Fn(&mut App, P) -> Result<R, ApiError>) -> impl Fn(&mut App, P) -> Result<R, ApiError> {
    move |app, p| {
        let done = f(app, p)?;
        sync_world(&mut app.world);
        Ok(done)
    }
}

pub(crate) fn register(app: &mut App) {
    app.world.register_resource::<Workshop>(
        "How the workshop behaves: {scale} = parts act as if that many times their size (gravity 9.81 / scale); null leaves gravity alone.",
    );
    app.world.register::<Cable>(
        "A rope made with build.rope, on the entity of its physics.Joint: {ties, length, drum, segments}. A drum at its start winds it.",
    );
    let api = &mut app.api;
    api.add(
        "build.workshop",
        spec("build", "Read or set how big the parts feel: scale 1..=100 (gravity 9.81 / scale; the workshop runs at 10)")
            .mutates()
            .returns::<crate::results::Workshop>()
            .example(json!({"scale": 10})),
        settled(|app, p: WorkshopParams| {
            if let Some(s) = p.scale {
                if !(s.is_finite() && (SCALE_MIN..=SCALE_MAX).contains(&s)) {
                    return Err(ApiError::invalid(format!("build.workshop: scale {s} must be within {SCALE_MIN}..={SCALE_MAX}"))
                        .hint("1 = parts as small as they are (real gravity); 10 = ten times bigger (gravity 0.98 m/s²)"));
                }
                app.world.resource_mut::<Workshop>().scale = Some(s);
                apply_scale(app);
            }
            // With a scale, the gravity every step runs with is the scale's: tick 180 applies it
            // before the step. A scene's scale is not applied before the first tick, so the
            // physics world's own value would say 9.81 at tick 0 of the workshop (the agent
            // session over the use cases read "scale 10, gravity 9.81" there).
            let scale = app.world.resource::<Workshop>().scale;
            let gravity = match scale {
                Some(s) => gravity_for(s),
                None => app.world.resource::<PhysicsState>().gravity(),
            };
            Ok(json!({"scale": scale, "gravity": gravity}))
        }),
    );
    api.add(
        "build.axle",
        spec("build", "Put an axle through the part at a point: it turns on what is right behind it (or the board); motor: true drives it")
            .mutates()
            .returns::<crate::results::Axle>()
            .example(json!({"at": [0.1, 0.05], "motor": true, "speed": 2.0})),
        settled(|app, p: AxleParams| {
            let m = motor_from("build.axle", p.motor, p.speed, p.max_torque)?;
            axle(app, p.at, p.part, m)
        }),
    );
    api.add(
        "build.fix",
        spec("build", "Fix the part at a point to what is behind it there (screw) or what it touches on its layer (weld)")
            .mutates()
            .returns::<crate::results::Fixed>()
            .example(json!({"at": [0.1, 0.05]})),
        settled(|app, p: FixParams| fix(app, p.at, p.part, p.strength)),
    );
    api.add(
        "build.rope",
        spec("build", "Tie a rope from a point to a point over points between; started on a drum it winds as the drum turns")
            .mutates()
            .returns::<crate::results::Tied>()
            .example(json!({"from": [0.0, 0.1], "via": [[0.1, 0.2]], "to": [0.1, 0.05]})),
        settled(|app, p: RopeParams| rope(app, p.from, p.to, &p.via, p.slack)),
    );
    api.add(
        "build.motors",
        spec("build", "List the motors: the part each drives, its speed and whether it runs, the ropes a drum winds")
            .returns::<crate::results::Motors>()
            .example(json!({})),
        |app, _: NoParams| Ok(json!({"motors": motors(&app.world)})),
    );
    api.add(
        "build.cable",
        spec("build", "Read a rope, or wind it in or out: length (m) or by (m)")
            .mutates()
            .returns::<crate::results::Rope>()
            .example(json!({"cable": "40v0", "by": -0.02})),
        settled(|app, p: CableParams| {
            let Some(c) = app.world.get_cloned::<Cable>(p.cable) else {
                return Err(refused("build.cable", format!("{} is not a rope", p.cable), "build.state lists ropes under `cables`"));
            };
            match (p.length, p.by) {
                (Some(_), Some(_)) => {
                    Err(ApiError::invalid("build.cable: give length or by, not both").hint("length sets it, by changes it"))
                }
                (Some(l), None) => set_rope_length(app, p.cable, l),
                (None, Some(d)) => set_rope_length(app, p.cable, c.length + d),
                (None, None) => Ok(cable_json(&app.world, p.cable, &c)),
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_keeps_a_turn_between_minus_and_plus_half_a_turn() {
        assert!((wrap(0.1) - 0.1).abs() < 1e-6);
        assert!((wrap(TAU - 0.1) + 0.1).abs() < 1e-5);
        assert!((wrap(-TAU + 0.1) - 0.1).abs() < 1e-5);
        assert!((wrap(3.0 * PI) - PI).abs() < 1e-5 || (wrap(3.0 * PI) + PI).abs() < 1e-5);
    }

    #[test]
    fn a_point_near_a_stretch_is_measured_to_the_stretch_not_its_line() {
        assert!((segment_distance([0.5, 0.1], [0.0, 0.0], [1.0, 0.0]) - 0.1).abs() < 1e-6);
        assert!((segment_distance([2.0, 0.0], [0.0, 0.0], [1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!((segment_distance([0.0, 0.0], [1.0, 1.0], [1.0, 1.0]) - 2f32.sqrt()).abs() < 1e-6);
    }
}
