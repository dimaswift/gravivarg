//! The `sense` plugin (ADR 0009 §7, stage 6 part A; docs/systems/sense.md): watches.
//!
//! A [`Watch`] on an entity reads one value in every tick ([`update`], Tick 207): a number (or
//! a boolean, as 1 and 0) in a component of the entity (`{component, pointer}`), or a quantity
//! of the joint the entity is (`{joint: position | speed | force | torque}`). It compares it
//! with `value` (`op`); when the comparison has come out the other way than `on` for `hold`
//! ticks in a row, the watch flips: `on` becomes the comparison, the entity is sent `rise`
//! (now true) or `fall` (now false), named by `signal`, and with `sets` the new `on` is written
//! into a boolean field of the entity. The machine relay brings the signal to the scripts of
//! the entity's machine. A button, a pressure plate, a fuse and a battery-low lamp are
//! watches, not code.
//!
//! Everything a watch is lives in the component (`on` and `count` are its state); what the
//! system keeps between ticks (the versions of the columns it last read, and the poses: the
//! poses column is written in every tick, at rest too) only spares it the reading of what did
//! not change, and is rebuilt after a restore.
use crate::build::{self, Anchor};
use crate::joint::Stress;
use crate::results;
use gv_core::{
    ApiError, App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Signal, Stage, Transform2D, Value, World, json, spec,
};
use gv_physics::{Joint, JointKind, PhysicsState};
use std::collections::BTreeMap;

/// Tick order of [`update`]: after the docks (205), before the power solver (210).
pub const ORDER: i32 = 207;
/// The most ticks a comparison must hold (a minute at 60 Hz).
pub const MAX_HOLD: u16 = 3600;
/// The longest signal name, component name and pointer, bytes.
pub const MAX_NAME: usize = 64;
pub const MAX_POINTER: usize = 256;

/// A number in a component of the watch's entity.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// The component, by NAME, e.g. "core.Transform2D" (the entity must have it).
    pub component: String,
    /// Where the number is in it, an RFC 6901 pointer, e.g. "/pos/1".
    pub pointer: String,
}

/// A quantity of a joint.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Quantity {
    /// A slide: how far its second body is along the axis from the rail's origin, m. A hinge:
    /// the angle of its second body against its first, rad (-pi..pi). Any other joint: the
    /// distance between its anchors, m (a spring's length).
    Position,
    /// How fast the position changes: m/s, rad/s.
    Speed,
    /// The force the joint carried in the last tick the solver worked on it, N: what
    /// `joint.Stress.load` says when the entity has a Stress (its share in a group of welds),
    /// else the size of the physics joint load.
    Force,
    /// The torque, N·m, the same way.
    Torque,
}

impl Quantity {
    pub fn name(self) -> &'static str {
        match self {
            Quantity::Position => "position",
            Quantity::Speed => "speed",
            Quantity::Force => "force",
            Quantity::Torque => "torque",
        }
    }
}

/// What a watch reads from the joint its entity is (a `physics.Joint`, or a pin: its lock).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointSource {
    /// position | speed | force | torque.
    pub joint: Quantity,
}

/// What a watch reads.
///
/// As JSON (the API, scenes, projects) it is one of the two forms, told apart by their fields;
/// in a binary snapshot (postcard, which cannot tell forms apart by their fields) it is tagged
/// by its form's index.
#[derive(JsonSchema, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Source {
    /// A number (or a boolean: 1 and 0) in a component of the entity: {component, pointer}.
    Field(Field),
    /// A quantity of the joint the entity is: {joint: position | speed | force | torque}.
    Joint(JointSource),
}

/// [`Source`] in a format that is not human readable.
#[derive(Serialize, Deserialize)]
enum Tagged {
    Field(Field),
    Joint(JointSource),
}

/// [`Source`] in a human-readable format.
#[derive(Deserialize)]
#[serde(untagged)]
enum Untagged {
    Field(Field),
    Joint(JointSource),
}

impl Serialize for Source {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match (s.is_human_readable(), self) {
            (true, Source::Field(f)) => f.serialize(s),
            (true, Source::Joint(j)) => j.serialize(s),
            (false, Source::Field(f)) => Tagged::Field(f.clone()).serialize(s),
            (false, Source::Joint(j)) => Tagged::Joint(j.clone()).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Source {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            Ok(match Untagged::deserialize(d)? {
                Untagged::Field(f) => Source::Field(f),
                Untagged::Joint(j) => Source::Joint(j),
            })
        } else {
            Ok(match Tagged::deserialize(d)? {
                Tagged::Field(f) => Source::Field(f),
                Tagged::Joint(j) => Source::Joint(j),
            })
        }
    }
}

/// How the reading is compared with `value`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    #[serde(rename = ">")]
    Gt,
    #[serde(rename = ">=")]
    Ge,
    #[serde(rename = "<")]
    Lt,
    #[serde(rename = "<=")]
    Le,
    #[serde(rename = "==")]
    Eq,
    #[serde(rename = "!=")]
    Ne,
}

impl Op {
    pub fn holds(self, x: f32, v: f32) -> bool {
        match self {
            Op::Gt => x > v,
            Op::Ge => x >= v,
            Op::Lt => x < v,
            Op::Le => x <= v,
            Op::Eq => x == v,
            Op::Ne => x != v,
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Eq => "==",
            Op::Ne => "!=",
        }
    }
}

fn one() -> u16 {
    1
}
fn default_signal() -> [String; 2] {
    ["rise".into(), "fall".into()]
}

/// `sense.Watch`: on an entity, a value it watches.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    /// What it reads: {component, pointer} (a number of the entity) or {joint: position |
    /// speed | force | torque} (of the joint the entity is).
    pub source: Source,
    /// How the reading is compared with `value`: ">", ">=", "<", "<=", "==", "!=".
    pub op: Op,
    /// What it is compared with, in the reading's unit (finite).
    pub value: f32,
    /// The ticks in a row the comparison must come out the other way before the watch flips,
    /// 1..=3600 (default 1).
    #[serde(default = "one")]
    pub hold: u16,
    /// The signals it sends its entity: [when it becomes true, when it becomes false] (default
    /// ["rise", "fall"]; "" sends none). A name is a lower-case letter, then lower-case
    /// letters, digits and '_' (64 bytes at most).
    #[serde(default = "default_signal")]
    pub signal: [String; 2],
    /// A boolean field of the entity it writes `on` into when it flips, e.g. {"component":
    /// "render.Visual", "pointer": "/visible"} (null: none).
    #[serde(default)]
    pub sets: Option<Field>,
    /// State: the comparison as the watch has it (it flips after `hold` ticks of the other).
    #[serde(default)]
    pub on: bool,
    /// State: the ticks in a row the comparison has come out the other way, 0..hold.
    #[serde(default)]
    pub count: u16,
}

/// A signal name: empty, or a lower-case letter, then lower-case letters, digits and '_'.
pub fn signal_ok(s: &str) -> bool {
    s.is_empty()
        || (s.len() <= MAX_NAME
            && s.as_bytes()[0].is_ascii_lowercase()
            && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
}

fn field_ok(what: &str, f: &Field) -> Result<(), String> {
    if f.component.is_empty() || f.component.len() > MAX_NAME || f.component.chars().any(char::is_control) {
        return Err(format!("{what}.component \"{}\" must be a component's NAME, e.g. \"core.Transform2D\"", f.component));
    }
    if f.pointer.len() > MAX_POINTER || !(f.pointer.is_empty() || f.pointer.starts_with('/')) || f.pointer.chars().any(char::is_control) {
        return Err(format!("{what}.pointer \"{}\" must be an RFC 6901 pointer, e.g. \"/pos/1\"", f.pointer));
    }
    Ok(())
}

impl Component for Watch {
    const NAME: &'static str = "sense.Watch";
    fn check_invariants(&self) -> Result<(), String> {
        if !self.value.is_finite() {
            return Err(format!("value {} must be a finite number", self.value));
        }
        if !(1..=MAX_HOLD).contains(&self.hold) {
            return Err(format!("hold {} must be within 1..={MAX_HOLD} ticks", self.hold));
        }
        if self.count >= self.hold {
            return Err(format!("count {} must be below hold ({})", self.count, self.hold));
        }
        for s in &self.signal {
            if !signal_ok(s) {
                return Err(format!(
                    "signal \"{s}\" must be \"\" or a lower-case letter, then lower-case letters, digits and '_' ({MAX_NAME} bytes at most)"
                ));
            }
        }
        if let Source::Field(f) = &self.source {
            field_ok("source", f)?;
        }
        if let Some(f) = &self.sets {
            field_ok("sets", f)?;
            if f.component == Watch::NAME {
                return Err("sets writes into the watch itself: name another component of the entity".into());
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------ reading

/// What a watch reads in a tick.
#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    Value(f32),
    /// Nothing to read now (a component the entity does not have, a null, a pin without a part,
    /// a joint not solved yet): the watch waits.
    Nothing,
    /// Never anything to read: the watch is taken away (hostile data).
    Bad(String),
}

/// The joint entity `e` is (it has `physics.Joint`), or holds (a pin: its lock joint).
/// Err: it is no joint. Ok(None): a pin without a part.
fn joint_of(world: &World, e: Entity) -> Result<Option<Entity>, String> {
    if world.has::<Joint>(e) {
        return Ok(Some(e));
    }
    if let Some(a) = world.get::<Anchor>(e) {
        return Ok(a.lock.map(|l| l.joint).filter(|j| world.has::<Joint>(*j)));
    }
    Err(format!("{e} is no joint (no physics.Joint) and no pin"))
}

/// The velocity of body `e` at world point `p` (0 for a body without one in the physics world).
fn velocity_at(st: &PhysicsState, e: Entity, p: [f32; 2]) -> ([f32; 2], f32) {
    let Some(b) = st.body_handle(e).and_then(|h| st.world.bodies.get(h)) else { return ([0.0, 0.0], 0.0) };
    let (v, w, c) = (b.linvel(), b.angvel(), b.center_of_mass());
    let r = [p[0] - c.x, p[1] - c.y];
    ([v.x - w * r[1], v.y + w * r[0]], w)
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

/// A body of the joint moves: it is in the physics world, can move and is awake.
fn awake(st: &PhysicsState, e: Entity) -> bool {
    st.body_handle(e).and_then(|h| st.world.bodies.get(h)).is_some_and(|b| !b.is_fixed() && !b.is_sleeping())
}

/// The two bodies of the joint `e` is (or holds), when it has them.
fn bodies_of(world: &World, e: Entity) -> Option<(Entity, Entity)> {
    let j = joint_of(world, e).ok()??;
    world.get::<Joint>(j).map(|j| (j.a, j.b))
}

/// What the watch of entity `e` reads now.
pub fn read(world: &World, st: &PhysicsState, e: Entity, source: &Source) -> Reading {
    match source {
        Source::Field(f) => match world.get_json_at(e, &f.component, &f.pointer) {
            Ok(Some(Value::Number(n))) => n.as_f64().map(|x| x as f32).filter(|x| x.is_finite()).map_or(Reading::Nothing, Reading::Value),
            Ok(Some(Value::Bool(b))) => Reading::Value(if b { 1.0 } else { 0.0 }),
            Ok(Some(Value::Null)) => Reading::Nothing,
            Ok(Some(_)) => Reading::Bad(format!("{} {} is no number", f.component, f.pointer)),
            Ok(None) => Reading::Bad(format!("{} has nothing at {}", f.component, f.pointer)),
            Err(gv_core::ReflectError::MissingComponent { .. }) => Reading::Nothing,
            Err(gv_core::ReflectError::UnknownComponent { name, .. }) => Reading::Bad(format!("there is no component {name}")),
            Err(err) => Reading::Bad(err.to_string()),
        },
        Source::Joint(js) => {
            let j = match joint_of(world, e) {
                Err(why) => return Reading::Bad(why),
                Ok(None) => return Reading::Nothing,
                Ok(Some(j)) => j,
            };
            let Some(joint) = world.get::<Joint>(j).map(|j| j.clone()) else { return Reading::Nothing };
            let x = match js.joint {
                Quantity::Force | Quantity::Torque => {
                    let load = match world.get::<Stress>(e) {
                        Some(s) => Some((s.load.force, s.load.torque)),
                        None => st.joint_load(j).map(|l| ((l.force[0] * l.force[0] + l.force[1] * l.force[1]).sqrt(), l.torque.abs())),
                    };
                    let Some((f, t)) = load else { return Reading::Nothing };
                    if js.joint == Quantity::Force { f } else { t }
                }
                Quantity::Position | Quantity::Speed => {
                    let (Some(ta), Some(tb)) = (build::pose(world, joint.a), build::pose(world, joint.b)) else { return Reading::Nothing };
                    position_or_speed(st, &joint, &ta, &tb, js.joint == Quantity::Speed)
                }
            };
            if x.is_finite() { Reading::Value(x) } else { Reading::Nothing }
        }
    }
}

fn position_or_speed(st: &PhysicsState, joint: &Joint, ta: &Transform2D, tb: &Transform2D, speed: bool) -> f32 {
    let anchors = |aa: [f32; 2], ab: [f32; 2]| (build::to_world(ta, aa), build::to_world(tb, ab));
    match &joint.kind {
        JointKind::Revolute { .. } => {
            if speed {
                velocity_at(st, joint.b, tb.pos).1 - velocity_at(st, joint.a, ta.pos).1
            } else {
                crate::dock::wrap(tb.rot - ta.rot)
            }
        }
        JointKind::Prismatic { axis, anchor_a, anchor_b, .. } => {
            let (pa, pb) = anchors(*anchor_a, *anchor_b);
            let l = (axis[0] * axis[0] + axis[1] * axis[1]).sqrt();
            let u = if l > 1e-9 { [axis[0] / l, axis[1] / l] } else { [1.0, 0.0] };
            let ax = build::rotate(u, ta.rot);
            let d = [pb[0] - pa[0], pb[1] - pa[1]];
            if speed {
                let ((va, wa), (vb, _)) = (velocity_at(st, joint.a, pa), velocity_at(st, joint.b, pb));
                // The axis turns with body a.
                dot([vb[0] - va[0], vb[1] - va[1]], ax) + wa * dot(d, [-ax[1], ax[0]])
            } else {
                dot(d, ax)
            }
        }
        JointKind::Fixed { anchor_a, anchor_b, .. }
        | JointKind::Rope { anchor_a, anchor_b, .. }
        | JointKind::Spring { anchor_a, anchor_b, .. } => {
            let (pa, pb) = anchors(*anchor_a, *anchor_b);
            let d = [pb[0] - pa[0], pb[1] - pa[1]];
            let len = dot(d, d).sqrt();
            if !speed {
                return len;
            }
            if len < 1e-9 {
                return 0.0;
            }
            let ((va, _), (vb, _)) = (velocity_at(st, joint.a, pa), velocity_at(st, joint.b, pb));
            dot([vb[0] - va[0], vb[1] - va[1]], [d[0] / len, d[1] / len])
        }
    }
}

// ------------------------------------------------------------------------------------ the system

/// Runtime (never state): what the system read last, so that it reads again only what may have
/// changed. A watch whose comparison agrees with its `on` (`count` 0) and whose source is as it
/// was reads as it read then, so it is not read: a field whose component's column was not
/// written (of `core.Transform2D`: whose entity is where it was), a joint whose bodies are
/// both asleep or fixed and where they were, with the columns of joints, loads and pins not
/// written.
#[derive(Default)]
struct Seen {
    /// The version of the watches' column at the end of the last pass.
    watches: Option<u64>,
    /// The versions of the columns a joint's reading comes from (but the poses) at the end of
    /// the last pass.
    joints: Option<[u64; 3]>,
    /// For a watch of a component: the version of that component's column when it was read
    /// (for `core.Transform2D`, which is written in every tick at rest too: the pose itself).
    fields: BTreeMap<Entity, FieldKey>,
    /// For a watch of a joint: its bodies' poses when it was read.
    poses: BTreeMap<Entity, [Option<[u32; 3]>; 2]>,
}

/// What a field watch's reading depends on, beyond the watch.
#[derive(Clone, Copy, PartialEq, Debug)]
enum FieldKey {
    Version(u64),
    Pose(Option<[u32; 3]>),
}

fn field_key(world: &World, e: Entity, component: &str) -> Option<FieldKey> {
    if component == Transform2D::NAME {
        return Some(FieldKey::Pose(pose_bits(world, e)));
    }
    world.store_version_named(component).map(FieldKey::Version)
}

fn joint_key(world: &World) -> [u64; 3] {
    [world.store_version::<Joint>(), world.store_version::<Stress>(), world.store_version::<Anchor>()]
}

fn pose_bits(world: &World, e: Entity) -> Option<[u32; 3]> {
    world.get::<Transform2D>(e).map(|t| [t.pos[0].to_bits(), t.pos[1].to_bits(), t.rot.to_bits()])
}

/// Write `on` into the field `sets` names. Err: it is no boolean field of the entity.
fn write(app: &mut App, e: Entity, f: &Field, on: bool) -> Result<(), String> {
    match app.world.get_json_at(e, &f.component, &f.pointer) {
        Ok(Some(Value::Bool(_))) => {}
        Ok(Some(v)) => return Err(format!("{} {} is no boolean ({v})", f.component, f.pointer)),
        Ok(None) => return Err(format!("{} has nothing at {}", f.component, f.pointer)),
        Err(err) => return Err(err.to_string()),
    }
    app.world.patch_json(e, &f.component, &f.pointer, json!(on)).map_err(|err| err.to_string())
}

/// Tick 207: every watch reads its source; one whose comparison came out the other way for
/// `hold` ticks flips (`rise` / `fall` to its entity, `sets` written). Watches whose source did
/// not change since they were read last are not read again.
pub fn update(app: &mut App) {
    if app.world.store::<Watch>().is_empty() {
        return;
    }
    // In entity order; only the watches that are read are copied out.
    let mut ids: Vec<Entity> = app.world.store::<Watch>().iter().map(|(e, _)| e).collect();
    ids.sort_unstable();
    let (wv, jk) = (app.world.store_version::<Watch>(), joint_key(&app.world));
    let (same_watches, same_joints) = app.world.runtime::<Seen>().map_or((false, false), |s| (s.watches == Some(wv), s.joints == Some(jk)));
    let mut readings: Vec<(Entity, Watch, Reading)> = Vec::new();
    let mut fields_read: Vec<(Entity, FieldKey)> = Vec::new();
    let mut joints_read: Vec<(Entity, [Option<[u32; 3]>; 2])> = Vec::new();
    {
        let w = &app.world;
        let st = w.resource::<PhysicsState>();
        let seen = w.runtime::<Seen>();
        let watches = w.store::<Watch>();
        for e in ids {
            let Some(watch) = watches.get(e) else { continue };
            let settled = watch.count == 0 && same_watches;
            match &watch.source {
                Source::Field(f) => {
                    let k = field_key(w, e, &f.component);
                    if settled && k.is_some() && seen.as_ref().and_then(|s| s.fields.get(&e)).copied() == k {
                        continue;
                    }
                    if let Some(k) = k {
                        fields_read.push((e, k));
                    }
                }
                Source::Joint(_) => {
                    let bodies = bodies_of(w, e);
                    let poses = bodies.map(|(a, b)| [pose_bits(w, a), pose_bits(w, b)]);
                    let still = bodies.is_some_and(|(a, b)| !awake(&st, a) && !awake(&st, b));
                    if settled && same_joints && still && poses.is_some() && seen.as_ref().and_then(|s| s.poses.get(&e)) == poses.as_ref() {
                        continue;
                    }
                    if let Some(p) = poses {
                        joints_read.push((e, p));
                    }
                }
            }
            let r = read(w, &st, e, &watch.source);
            readings.push((e, watch.clone(), r));
        }
    }
    for (e, mut watch, r) in readings {
        let x = match r {
            Reading::Bad(why) => {
                log::warn!(target: "sense", "sense.Watch on {e}: {why}: removed (sense.watch says what it can watch)");
                app.world.remove::<Watch>(e);
                continue;
            }
            Reading::Nothing => None,
            Reading::Value(x) => Some(x),
        };
        let now = x.map(|x| watch.op.holds(x, watch.value));
        let before = (watch.on, watch.count);
        match now {
            Some(c) if c != watch.on => {
                watch.count += 1;
                if watch.count >= watch.hold {
                    watch.on = c;
                    watch.count = 0;
                }
            }
            _ => watch.count = 0,
        }
        if (watch.on, watch.count) == before {
            continue;
        }
        let flipped = watch.on != before.0;
        if flipped
            && let Some(f) = watch.sets.clone()
            && let Err(why) = write(app, e, &f, watch.on)
        {
            log::warn!(target: "sense", "sense.Watch on {e}: sets {} {}: {why}: no longer set", f.component, f.pointer);
            watch.sets = None;
        }
        if let Some(mut w) = app.world.get_mut::<Watch>(e) {
            w.on = watch.on;
            w.count = watch.count;
            w.sets = watch.sets.clone();
        }
        let name = &watch.signal[if watch.on { 0 } else { 1 }];
        if flipped && !name.is_empty() {
            let data = json!({"value": x, "on": watch.on, "op": watch.op.text(), "than": watch.value});
            app.send_event(Signal { entity: e, name: name.clone().into(), data });
        }
    }
    let (wv, jk) = (app.world.store_version::<Watch>(), joint_key(&app.world));
    if let Some(mut s) = app.world.runtime_mut::<Seen>() {
        s.watches = Some(wv);
        s.joints = Some(jk);
        for (e, v) in fields_read {
            s.fields.insert(e, v);
        }
        for (e, p) in joints_read {
            s.poses.insert(e, p);
        }
        let n = app.world.store::<Watch>().len();
        if s.fields.len() + s.poses.len() > 4 * n + 64 {
            let w = &app.world;
            s.fields.retain(|e, _| w.has::<Watch>(*e));
            s.poses.retain(|e, _| w.has::<Watch>(*e));
        }
    }
}

// ------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WatchParams {
    /// The entity it watches and signals (a body, a joint, a pin, a socket...).
    entity: Entity,
    /// What it reads: {component, pointer} (a number or boolean of the entity, e.g.
    /// {"component": "core.Transform2D", "pointer": "/pos/1"}) or {joint: position | speed |
    /// force | torque} (of the joint the entity is).
    source: Source,
    /// ">", ">=", "<", "<=", "==" or "!=".
    op: Op,
    /// What the reading is compared with (finite; m, rad, m/s, rad/s, N, N·m or the field's
    /// unit).
    value: f32,
    /// Ticks in a row the comparison must come out the other way before the watch flips,
    /// 1..=3600 (default 1).
    #[serde(default = "one")]
    hold: u16,
    /// [the signal when it becomes true, when it becomes false] (default ["rise", "fall"]; ""
    /// sends none).
    #[serde(default = "default_signal")]
    signal: [String; 2],
    /// A boolean field of the entity it writes its state into when it flips, e.g.
    /// {"component": "render.Visual", "pointer": "/visible"}.
    #[serde(default)]
    sets: Option<Field>,
    /// Its state to start with (default: the comparison now, so it starts without a signal;
    /// false when there is nothing to read yet).
    #[serde(default)]
    on: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EntityParams {
    /// The entity of the watch.
    entity: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// The most to list (default 256, 1..=2048); `count` says how many there are.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2048))]
    limit: Option<usize>,
}

/// A watch as the methods show it, with what it reads now.
fn shown(app: &App, e: Entity) -> Option<results::SenseWatch> {
    let w = &app.world;
    let watch = w.get::<Watch>(e)?.clone();
    let reading = match read(w, &w.resource::<PhysicsState>(), e, &watch.source) {
        Reading::Value(x) => Some(x),
        _ => None,
    };
    Some(results::SenseWatch {
        entity: e,
        holds: reading.map(|x| watch.op.holds(x, watch.value)),
        reading,
        source: watch.source,
        op: watch.op,
        value: watch.value,
        hold: watch.hold,
        signal: watch.signal,
        sets: watch.sets,
        on: watch.on,
        count: watch.count,
    })
}

fn refused(m: &str, why: impl Into<String>, hint: impl Into<String>) -> ApiError {
    ApiError::invalid(format!("{m}: {}", why.into())).hint(hint)
}

/// The field `f` of entity `e` is there and holds what `ok` takes.
fn check_field(app: &App, m: &str, what: &str, e: Entity, f: &Field, boolean: bool) -> Result<(), ApiError> {
    let w = &app.world;
    match w.has_component_named(e, &f.component) {
        Err(gv_core::ReflectError::UnknownComponent { name, similar }) => {
            return Err(refused(m, format!("{what}: there is no component {name}"), "a component by NAME, e.g. \"core.Transform2D\"")
                .with("similar", json!(similar)));
        }
        Err(err) => return Err(refused(m, format!("{what}: {err}"), "a component by NAME, e.g. \"core.Transform2D\"")),
        Ok(false) => {
            return Err(ApiError::bad_state(format!("{m}: {what}: {e} has no {}", f.component))
                .hint("entity.get lists what it has: a watch reads its own entity's components"));
        }
        Ok(true) => {}
    }
    let got = w.get_json_at(e, &f.component, &f.pointer).map_err(|err| refused(m, format!("{what}: {err}"), "e.g. \"/pos/1\""))?;
    let fits = match &got {
        Some(Value::Bool(_)) => true,
        Some(Value::Number(_)) => !boolean,
        _ => false,
    };
    if !fits {
        let want = if boolean { "a boolean (true | false)" } else { "a number (or a boolean)" };
        let at = got.map_or("nothing".to_string(), |v| v.to_string());
        return Err(refused(
            m,
            format!("{what}: {} {} holds {at}, not {want}", f.component, f.pointer),
            format!("point at {want}: entity.get {{\"entity\": \"{e}\", \"components\": [\"{}\"]}} shows the component", f.component),
        ));
    }
    Ok(())
}

fn watch(app: &mut App, p: WatchParams) -> Result<results::SenseWatched, ApiError> {
    const M: &str = "sense.watch";
    let e = p.entity;
    if !app.world.is_alive(e) {
        return Err(ApiError::not_found("entity", e).hint("world.query lists the entities"));
    }
    if !p.value.is_finite() {
        return Err(refused(M, format!("value {} is not a finite number", p.value), "e.g. 0.002"));
    }
    if !(1..=MAX_HOLD).contains(&p.hold) {
        return Err(refused(M, format!("hold {} must be within 1..={MAX_HOLD} ticks", p.hold), "1 flips at once; 60 waits a second"));
    }
    for s in &p.signal {
        if !signal_ok(s) {
            return Err(refused(
                M,
                format!("signal \"{s}\" is no signal name"),
                "a lower-case letter, then lower-case letters, digits and '_' (e.g. \"pressed\"), or \"\" for none",
            ));
        }
    }
    match &p.source {
        Source::Field(f) => {
            field_ok("source", f).map_err(|why| refused(M, why, "e.g. {\"component\": \"core.Transform2D\", \"pointer\": \"/pos/1\"}"))?;
            if f.component == Watch::NAME {
                return Err(refused(M, "the source is the watch itself", "watch another component of the entity"));
            }
            check_field(app, M, "source", e, f, false)?;
        }
        Source::Joint(_) => {
            joint_of(&app.world, e).map_err(|why| {
                ApiError::bad_state(format!("{M}: {why}"))
                    .hint("a joint source watches the joint the entity is: give a slide, a hinge's pin, a weld... (joint.list lists them)")
            })?;
        }
    }
    if let Some(f) = &p.sets {
        field_ok("sets", f).map_err(|why| refused(M, why, "e.g. {\"component\": \"render.Visual\", \"pointer\": \"/visible\"}"))?;
        if f.component == Watch::NAME {
            return Err(refused(M, "sets writes into the watch itself", "name another component of the entity"));
        }
        check_field(app, M, "sets", e, f, true)?;
    }
    let reading = match read(&app.world, &app.world.resource::<PhysicsState>(), e, &p.source) {
        Reading::Value(x) => Some(x),
        Reading::Nothing => None,
        Reading::Bad(why) => return Err(ApiError::bad_state(format!("{M}: {why}")).hint("sense.watch {source} reads a number")),
    };
    let on = p.on.unwrap_or_else(|| reading.is_some_and(|x| p.op.holds(x, p.value)));
    let replaced = app.world.has::<Watch>(e);
    let w = Watch { source: p.source, op: p.op, value: p.value, hold: p.hold, signal: p.signal, sets: p.sets, on, count: 0 };
    w.check_invariants().map_err(|why| refused(M, why, "sense.watch's schema: rpc.discover {\"method\": \"sense.watch\"}"))?;
    app.world.insert(e, w);
    let watch = shown(app, e).ok_or_else(|| ApiError::internal(format!("{M}: the watch on {e} is not there")))?;
    Ok(results::SenseWatched { watch, replaced })
}

fn no_watch(m: &str, e: Entity) -> ApiError {
    ApiError::bad_state(format!("{m}: {e} has no watch")).hint("sense.list lists the watches; sense.watch adds one")
}

fn info(app: &mut App, p: EntityParams) -> Result<results::SenseWatch, ApiError> {
    if !app.world.is_alive(p.entity) {
        return Err(ApiError::not_found("entity", p.entity).hint("sense.list lists the watches"));
    }
    shown(app, p.entity).ok_or_else(|| no_watch("sense.info", p.entity))
}

fn list(app: &mut App, p: ListParams) -> Result<results::SenseList, ApiError> {
    let limit = p.limit.unwrap_or(256);
    if !(1..=2048).contains(&limit) {
        return Err(refused("sense.list", format!("limit {limit} must be within 1..=2048"), "leave it out for 256"));
    }
    let mut all: Vec<Entity> = app.world.store::<Watch>().iter().map(|(e, _)| e).collect();
    all.sort_unstable();
    let count = all.len();
    let on = app.world.store::<Watch>().iter().filter(|(_, w)| w.on).count();
    let watches = all.into_iter().take(limit).filter_map(|e| shown(app, e)).collect();
    Ok(results::SenseList { watches, count, on })
}

fn clear(app: &mut App, p: EntityParams) -> Result<results::SenseWatch, ApiError> {
    if !app.world.is_alive(p.entity) {
        return Err(ApiError::not_found("entity", p.entity).hint("sense.list lists the watches"));
    }
    let was = shown(app, p.entity).ok_or_else(|| no_watch("sense.clear", p.entity))?;
    app.world.remove::<Watch>(p.entity);
    Ok(was)
}

fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "sense.watch",
        spec("sense", "Watch a value of an entity (a field, or the position, speed, force or torque of the joint it is): a signal when the comparison flips")
            .mutates()
            .returns::<results::SenseWatched>()
            .example(json!({"entity": "0v0", "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": "<", "value": 0.02, "hold": 3, "signal": ["low", "high"]})),
        watch,
    );
    api.add(
        "sense.info",
        spec("sense", "An entity's watch: what it reads now, its comparison, its state and its count")
            .returns::<results::SenseWatch>()
            .example(json!({"entity": "24v0"})),
        info,
    );
    api.add(
        "sense.list",
        spec("sense", "The watches of the world, by entity, with what each reads now")
            .returns::<results::SenseList>()
            .example(json!({"limit": 16})),
        list,
    );
    api.add(
        "sense.clear",
        spec("sense", "Take an entity's watch away (it sends nothing more); answers the watch as it was")
            .mutates()
            .returns::<results::SenseWatch>()
            .example(json!({"entity": "24v0"})),
        clear,
    );
}

// ------------------------------------------------------------------------------------ plugin

/// The `sense` plugin: `sense.Watch`, `sense.update` (Tick 207) and the `sense.*` methods.
pub struct SensePlugin;

impl Plugin for SensePlugin {
    fn name(&self) -> &'static str {
        "sense"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Watch>(
            "A watch on its entity: {source: {component, pointer} | {joint: position|speed|force|torque}, op, value, hold, signal: [rise, fall], sets; on, count}. Tick 207 reads it; after hold ticks of the other comparison it flips and signals.",
        );
        app.world.insert_runtime(Seen::default());
        app.add_system(Stage::Tick, "sense.update", ORDER, update);
        register(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch() -> Watch {
        Watch {
            source: Source::Joint(JointSource { joint: Quantity::Position }),
            op: Op::Lt,
            value: 0.002,
            hold: 2,
            signal: ["pressed".into(), "released".into()],
            sets: None,
            on: false,
            count: 0,
        }
    }

    #[test]
    fn a_watch_refuses_what_it_cannot_be() {
        assert!(watch().check_invariants().is_ok());
        let field = |c: &str, p: &str| Source::Field(Field { component: c.into(), pointer: p.into() });
        for bad in [
            Watch { value: f32::NAN, ..watch() },
            Watch { value: f32::INFINITY, ..watch() },
            Watch { hold: 0, ..watch() },
            Watch { hold: MAX_HOLD + 1, ..watch() },
            Watch { count: 2, ..watch() },
            Watch { signal: ["Pressed".into(), "".into()], ..watch() },
            Watch { signal: ["1x".into(), "".into()], ..watch() },
            Watch { source: field("", "/pos/0"), ..watch() },
            Watch { source: field("core.Transform2D", "pos"), ..watch() },
            Watch { sets: Some(Field { component: "sense.Watch".into(), pointer: "/on".into() }), ..watch() },
        ] {
            assert!(bad.check_invariants().is_err(), "{bad:?}");
        }
        // The two forms of a source, as JSON.
        let j: Source = serde_json::from_value(json!({"joint": "force"})).unwrap();
        assert_eq!(j, Source::Joint(JointSource { joint: Quantity::Force }));
        let f: Source = serde_json::from_value(json!({"component": "core.Transform2D", "pointer": "/pos/1"})).unwrap();
        assert_eq!(f, field("core.Transform2D", "/pos/1"));
        assert!(serde_json::from_value::<Source>(json!({"joint": "force", "x": 1})).is_err());
        assert!(serde_json::from_value::<Watch>(json!({"source": {"joint": "speed"}, "op": "=>", "value": 1})).is_err());
    }

    #[test]
    fn comparisons() {
        assert!(Op::Gt.holds(2.0, 1.0) && !Op::Gt.holds(1.0, 1.0) && Op::Ge.holds(1.0, 1.0));
        assert!(Op::Lt.holds(0.0, 1.0) && Op::Le.holds(1.0, 1.0) && Op::Eq.holds(1.0, 1.0) && Op::Ne.holds(0.0, 1.0));
    }
}
