//! The `physics.World` resource: the whole rapier world plus the ECS bookkeeping needed to keep
//! it in sync (entity ↔ handle maps, the component values last applied, the poses/velocities
//! last written). Everything here is simulation state: it is serialized with snapshots, so a
//! restored world continues byte-exactly, including pending external edits.
//!
//! Serialization: binary (postcard) = `(format, rapier version, gravity, payload bytes)`; JSON
//! (`snapshot.export {full:true}`) = the same payload as base64. A world saved between a sync
//! and the next step also writes the island edits rapier keeps for that step and leaves out of
//! its own bytes ([`STATE_FORMAT_EDITS`]). A snapshot written by another
//! rapier version / format is not decoded: the world is rebuilt from the components instead.
//! Bodies are recreated at their current `core.Transform2D`; only bodies with a
//! `physics.Velocity` component keep their velocity (the others restart at rest); contacts,
//! sleeping state and joint warm-start are lost.
use crate::components::{Collider, Joint, MassProps, RigidBody, Velocity};
use base64::Engine as _;
use gv_core::{Entity, JsonSchema, Resource, Transform2D};
use rapier2d::dynamics::PendingIslandEdits;
use rapier2d::prelude::{ColliderHandle, ImpulseJointHandle, PhysicsWorld, RigidBodyHandle, Vector};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use std::collections::BTreeMap;

/// Envelope format of the serialized resource. Bump on layout changes of [`Payload`]: the
/// payload is postcard inside the resource's bytes, so the snapshot fingerprint does not see its
/// layout (a test pins it to this number; the rapier world is guarded by the rapier version, and
/// by this number where the vendored rapier's own layout changes without a version: format 5
/// added the applied impulse of a joint, third_party/rapier2d/VENDORED.md). Still format 5 with
/// the impact fields of `physics.Collider` and the spring joint: the spring is the last variant
/// (older joints keep their bytes), and a payload whose bytes did change holds colliders, so
/// its snapshot has a `physics.Collider` column, whose fingerprint (it changed with the fields)
/// refuses the snapshot by name before this payload is read.
pub const STATE_FORMAT: u32 = 5;

/// Envelope format of a world that was serialized while rapier held island edits for its next
/// step: the payload of [`STATE_FORMAT`], then those edits (`PendingIslandEdits` of the
/// vendored rapier, third_party/rapier2d/VENDORED.md patch 4).
///
/// rapier tells its island manager of a joint that was inserted, removed or rewired only at
/// the start of the next step, from a queue it does not serialize. A sync that is not followed
/// by a step leaves that queue filled: `build.delete` between two ticks, or the removal of a
/// destroyed body after the tick's step. Without the queue a restored world kept the island
/// link of a joint that was gone (and never linked a joint made between two old bodies): its
/// `physics.World` differed from the run that went on at the next tick, and rapier's island
/// check panicked hundreds of ticks later. The queue is state, so it is written, and hashed.
///
/// A world with nothing pending (every world after a tick whose PostTick removed nothing, and
/// every world before this format) is written as [`STATE_FORMAT`], byte for byte as before: no
/// state hash of such a world changed. A format 6 payload without edits is refused, so a state
/// has one encoding.
pub const STATE_FORMAT_EDITS: u32 = 6;

/// Largest gravity component (m/s²) `physics.set_gravity` accepts, and a snapshot whose world is
/// rebuilt from components may carry in its envelope.
pub(crate) const MAX_GRAVITY: f32 = 1e6;

/// Collider build status of a body entry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub(crate) enum ColState {
    /// No physics.Collider on the entity.
    #[default]
    None,
    /// Collider exists in rapier.
    Ready,
    /// Waiting for an asset (Priority::Critical) to finish loading.
    Pending(String),
    /// Could not build the collider (bad shape, missing asset...). The body exists without it.
    Error(String),
}

/// Per-entity bookkeeping for one rapier body.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct BodyEntry {
    pub body: RigidBodyHandle,
    pub collider: Option<ColliderHandle>,
    /// physics.RigidBody value last applied (None = implicit fixed body of a collider-only entity).
    pub rb: Option<RigidBody>,
    /// physics.Collider value last applied (or attempted).
    pub col: Option<Collider>,
    pub col_state: ColState,
    /// physics.MassProps value last applied.
    pub mass: Option<MassProps>,
    /// core.Transform2D last applied or written back (external edits are detected against it).
    pub pose: Transform2D,
    /// Body angle in (-pi, pi] at the last write-back; `pose.rot` is kept continuous from it.
    pub angle: f32,
    /// physics.Velocity last applied or written back (None = entity has no Velocity component).
    pub vel: Option<Velocity>,
    /// physics.DepthLayer index last applied (None = no component: the body is on every layer).
    pub layer: Option<i32>,
}

/// The load a joint carried: the wrench (force and torque) it applied to its **second** body
/// `b`, averaged over the physics steps of the last tick in which the solver worked on it.
/// Body `a` got the opposite force. Signs are those of the world axes: a weld that holds a
/// beam up reports `force[1] > 0`; a positive torque turns `b` counter-clockwise.
///
/// What is measured, and its limits: docs/systems/physics.md "Joint load".
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
pub struct JointLoad {
    /// Force on `b`, N: world x and y.
    pub force: [f32; 2],
    /// Torque on `b` about the joint's anchor on it (`anchor_b`, where it is in the world),
    /// N·m, counter-clockwise positive.
    pub torque: f32,
    /// The solver worked on the joint in the last tick. False while a body of it sleeps (or
    /// before its first step): `force` and `torque` are then the last values measured.
    pub solved: bool,
}

/// Per-joint-entity bookkeeping.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct JointEntry {
    /// rapier joint (None while one of the bodies is missing or the spec is invalid).
    pub handle: Option<ImpulseJointHandle>,
    /// physics.Joint value last applied.
    pub spec: Joint,
    /// Body handles the joint was created between.
    pub bodies: Option<(RigidBodyHandle, RigidBodyHandle)>,
    /// Why the joint does not exist (shown by physics.joint / physics.stats).
    pub error: Option<String>,
    /// Load of the last tick the joint was solved in (zero for a new rapier joint).
    pub load: JointLoad,
    /// `ImpulseJoint::applied.stamp` when the load was last sampled: rapier changes the stamp
    /// whenever its solver rewrites the applied impulse, so another value after a step means
    /// the joint was solved in it.
    pub seen: u32,
}

/// Owner of a collider removed since the last step: its entity, and whether that collider sent
/// signals (`physics.Collider.signals`). Serialized exactly like a plain `Entity` (its u64 bits)
/// with bit 63 set when `signals` was false, so the `physics.World` layout is unchanged (entity
/// generations never reach 2^31).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RemovedCollider {
    pub entity: Entity,
    pub signals: bool,
}

const QUIET_BIT: u64 = 1 << 63;

impl Serialize for RemovedCollider {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(self.entity.to_bits() | if self.signals { 0 } else { QUIET_BIT })
    }
}

impl<'de> Deserialize<'de> for RemovedCollider {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let bits = u64::deserialize(d)?;
        Ok(RemovedCollider { entity: Entity::from_bits(bits & !QUIET_BIT), signals: bits & QUIET_BIT == 0 })
    }
}

/// Why the world was rebuilt from components instead of decoded (see [`PhysicsState::rebuilt`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RebuildOrigin {
    /// Envelope format and rapier version the snapshot was written with.
    pub format: u32,
    pub rapier: String,
}

/// `physics.World`: opaque (not JSON-inspectable through world.resource); use physics.stats,
/// physics.body, physics.contacts... to look inside.
pub struct PhysicsState {
    /// The rapier world (bodies, colliders, joints, broad/narrow phase, islands, gravity, dt).
    pub world: PhysicsWorld,
    pub(crate) bodies: BTreeMap<Entity, BodyEntry>,
    pub(crate) joints: BTreeMap<Entity, JointEntry>,
    /// Colliders removed since the last step (their Stopped events arrive during the next step).
    pub(crate) removed: BTreeMap<(u32, u32), RemovedCollider>,
    /// Physics steps executed in this world.
    pub(crate) steps: u64,
    /// Set when the snapshot could not be decoded (other rapier version / format): the world is
    /// rebuilt from components. Kept until the next decode, for physics.stats.
    pub(crate) rebuilt: Option<RebuildOrigin>,
    /// The rebuild has not run yet (no sync since the decode). While set, the world serializes
    /// with its original envelope versions and no payload, so re-encoding it (JSON import →
    /// postcard → restore) decodes as a rebuild again instead of silently as an empty world.
    pub(crate) rebuild_pending: bool,
    /// No joint that exists in rapier has `load.solved` set, so a tick in which no joint is
    /// solved has nothing to mark. Derived from `joints` and not serialized: false after a
    /// decode and after a sync that wrote a joint, and the next such tick then looks.
    pub(crate) loads_unsolved: bool,
}

impl Default for PhysicsState {
    fn default() -> Self {
        PhysicsState {
            world: PhysicsWorld::new(),
            bodies: BTreeMap::new(),
            joints: BTreeMap::new(),
            removed: BTreeMap::new(),
            steps: 0,
            rebuilt: None,
            rebuild_pending: false,
            loads_unsolved: false,
        }
    }
}

impl Resource for PhysicsState {
    const NAME: &'static str = "physics.World";
    const INSPECT: bool = false;
}

impl JsonSchema for PhysicsState {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "PhysicsWorld".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "object",
            "description": "Opaque rapier2d world + entity maps (postcard; base64 in JSON exports). Inspect with physics.stats / physics.body / physics.contacts / physics.joint.",
            "properties": {
                "format": {"type": "integer"},
                "rapier": {"type": "string"},
                "gravity": {"type": "array", "items": {"type": "number"}},
                "postcard_base64": {"type": "string"}
            }
        })
    }
}

impl PhysicsState {
    pub fn gravity(&self) -> [f32; 2] {
        [self.world.gravity.x, self.world.gravity.y]
    }
    pub fn set_gravity(&mut self, g: [f32; 2]) {
        self.world.gravity = Vector::new(g[0], g[1]);
    }
    /// What gravity pulls on the body of entity `e` with: its mass times its gravity scale, kg,
    /// and its centre of mass, entity-local. None for a body that is not dynamic (gravity moves
    /// only those) or without a body.
    pub fn weight_of(&self, e: Entity) -> Option<(f32, [f32; 2])> {
        let rb = self.world.bodies.get(self.body_handle(e)?)?;
        if !rb.is_dynamic() {
            return None;
        }
        let c = rb.local_center_of_mass();
        Some((rb.mass() * rb.gravity_scale(), [c.x, c.y]))
    }
    /// Entity of a live body entry for this rapier body.
    pub fn entity_of_body(&self, h: RigidBodyHandle) -> Option<Entity> {
        self.world.bodies.get(h).map(|b| Entity::from_bits(b.user_data as u64))
    }
    /// Entity owning a collider (also for colliders removed since the last step).
    pub fn entity_of_collider(&self, h: ColliderHandle) -> Option<Entity> {
        match self.world.colliders.get(h) {
            Some(c) => Some(Entity::from_bits(c.user_data as u64)),
            None => self.removed.get(&h.into_raw_parts()).map(|r| r.entity),
        }
    }
    /// rapier body handle of an entity, if it has one.
    pub fn body_handle(&self, e: Entity) -> Option<RigidBodyHandle> {
        self.bodies.get(&e).map(|b| b.body)
    }
    pub fn collider_handle(&self, e: Entity) -> Option<ColliderHandle> {
        self.bodies.get(&e).and_then(|b| b.collider)
    }
    pub fn joint_handle(&self, e: Entity) -> Option<ImpulseJointHandle> {
        self.joints.get(&e).and_then(|j| j.handle)
    }
    /// The load the joint of entity `e` carried in the last tick it was solved in: the wrench it
    /// applied to its second body ([`JointLoad`]). `None` for an entity without a joint in the
    /// physics world (no `physics.Joint`, not synced yet, or a joint with an error). Read it
    /// after `physics.step` (Tick 500).
    pub fn joint_load(&self, e: Entity) -> Option<JointLoad> {
        let j = self.joints.get(&e)?;
        j.handle.map(|_| j.load)
    }
    /// Every joint's load is the one of rapier's last solve of it: no joint was solved since
    /// its load was read. Holds after every `physics.step` (which reads only the joints of
    /// bodies that are awake); the tests check it.
    pub fn joint_loads_are_current(&self) -> bool {
        self.joints.values().all(|j| j.handle.and_then(|h| self.world.impulse_joints.get(h)).is_none_or(|r| r.applied.stamp == j.seen))
    }
    /// Entities with a physics body, sorted.
    pub fn body_entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.bodies.keys().copied()
    }
    /// Slow the dynamic body of `e` down to `max` m/s when it moves faster, keeping its
    /// direction and its spin; returns whether it did. For a game's top speed: run it between
    /// `physics.sync` (Tick 490) and `physics.step` (500), so that it also catches a velocity
    /// written this tick (`physics.set_velocity`, `physics.Velocity`). Deterministic (a square
    /// root is exact in IEEE arithmetic).
    pub fn cap_linear_speed(&mut self, e: Entity, max: f32) -> bool {
        let Some(h) = self.body_handle(e) else { return false };
        let Some(b) = self.world.bodies.get_mut(h) else { return false };
        if !b.is_dynamic() || !b.is_enabled() {
            return false;
        }
        let v = b.linvel();
        let speed = (v.x * v.x + v.y * v.y).sqrt();
        // A NaN limit caps nothing (`speed <= NaN` is false, hence the explicit check).
        if !speed.is_finite() || max.is_nan() || max < 0.0 || speed <= max {
            return false;
        }
        let k = max / speed;
        b.set_linvel(Vector::new(v.x * k, v.y * k), true);
        true
    }
}

// ------------------------------------------------------------------------------------ serde

/// What [`PhysicsState`] writes: the fields of [`Payload`], in its order.
#[derive(Serialize)]
struct PayloadRef<'a> {
    world: &'a PhysicsWorld,
    bodies: &'a BTreeMap<Entity, BodyEntry>,
    joints: &'a BTreeMap<Entity, JointEntry>,
    removed: &'a BTreeMap<(u32, u32), RemovedCollider>,
    steps: u64,
}

/// The postcard payload of the resource. Generic over the rapier world so its layout can be
/// traced without rapier's (see the pin test): `W` is [`PhysicsWorld`] everywhere else.
#[derive(Deserialize)]
struct Payload<W = PhysicsWorld> {
    world: W,
    bodies: BTreeMap<Entity, BodyEntry>,
    joints: BTreeMap<Entity, JointEntry>,
    removed: BTreeMap<(u32, u32), RemovedCollider>,
    steps: u64,
}

#[derive(Serialize, Deserialize)]
struct BinEnvelope {
    format: u32,
    rapier: String,
    gravity: [f32; 2],
    payload: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonEnvelope {
    format: u32,
    rapier: String,
    gravity: [f32; 2],
    bytes: usize,
    postcard_base64: String,
}

impl PhysicsState {
    fn payload_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        postcard::to_stdvec(&PayloadRef {
            world: &self.world,
            bodies: &self.bodies,
            joints: &self.joints,
            removed: &self.removed,
            steps: self.steps,
        })
    }
    fn from_payload(format: u32, rapier: &str, gravity: [f32; 2], payload: &[u8]) -> Result<Self, String> {
        let with_edits = format == STATE_FORMAT_EDITS;
        if !(format == STATE_FORMAT || with_edits) || rapier != rapier2d::VERSION {
            // The envelope's gravity is all that is taken from such a snapshot, and it is taken
            // as it is: it has to be one `physics.set_gravity` would accept.
            if !gravity.iter().all(|g| g.is_finite() && g.abs() <= MAX_GRAVITY) {
                return Err(format!(
                    "physics.World gravity {gravity:?} must be finite and at most {MAX_GRAVITY:e} m/s² per component (Earth gravity is [0, -9.81])"
                ));
            }
            log::warn!(
                target: "physics",
                "physics.World snapshot was written by format {format}/rapier {rapier} (this build: {STATE_FORMAT}/rapier {}); rebuilding the physics world from components",
                rapier2d::VERSION
            );
            let mut s = PhysicsState {
                rebuilt: Some(RebuildOrigin { format, rapier: rapier.to_string() }),
                rebuild_pending: true,
                ..Default::default()
            };
            s.set_gravity(gravity);
            return Ok(s);
        }
        let (mut p, mut rest): (Payload, _) =
            postcard::take_from_bytes(payload).map_err(|e| format!("corrupt physics.World payload: {e}"))?;
        if with_edits {
            let (edits, after): (PendingIslandEdits, _) =
                postcard::take_from_bytes(rest).map_err(|e| format!("corrupt physics.World payload (pending island edits): {e}"))?;
            if edits.is_empty() {
                return Err(format!(
                    "corrupt physics.World payload: format {STATE_FORMAT_EDITS} without pending island edits (such a world is format {STATE_FORMAT})"
                ));
            }
            p.world.impulse_joints.set_pending_island_edits(edits);
            rest = after;
        }
        if !rest.is_empty() {
            return Err(format!("corrupt physics.World payload: {} bytes left after it", rest.len()));
        }
        Ok(PhysicsState {
            world: p.world,
            bodies: p.bodies,
            joints: p.joints,
            removed: p.removed,
            steps: p.steps,
            rebuilt: None,
            rebuild_pending: false,
            loads_unsolved: false,
        })
    }
    /// Envelope versions and payload to write: a world still waiting for its rebuild keeps the
    /// versions it was written with (and no payload), so it decodes as a rebuild again. The
    /// island edits rapier keeps for its next step follow the payload when there are some
    /// ([`STATE_FORMAT_EDITS`]).
    fn envelope(&self) -> Result<(u32, String, Vec<u8>), postcard::Error> {
        match (&self.rebuilt, self.rebuild_pending) {
            (Some(o), true) => Ok((o.format, o.rapier.clone(), Vec::new())),
            _ => {
                let mut payload = self.payload_bytes()?;
                let joints = &self.world.impulse_joints;
                if !joints.has_pending_island_edits() {
                    return Ok((STATE_FORMAT, rapier2d::VERSION.into(), payload));
                }
                payload.extend_from_slice(&postcard::to_stdvec(&joints.pending_island_edits())?);
                Ok((STATE_FORMAT_EDITS, rapier2d::VERSION.into(), payload))
            }
        }
    }
    /// rapier holds island edits for its next step (joints inserted, removed or changed by a
    /// sync since the last one): the world is then written as [`STATE_FORMAT_EDITS`].
    pub fn has_pending_island_edits(&self) -> bool {
        self.world.impulse_joints.has_pending_island_edits()
    }
}

impl Serialize for PhysicsState {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error as _;
        let (format, rapier, payload) = self.envelope().map_err(S::Error::custom)?;
        if s.is_human_readable() {
            JsonEnvelope {
                format,
                rapier,
                gravity: self.gravity(),
                bytes: payload.len(),
                postcard_base64: base64::engine::general_purpose::STANDARD.encode(&payload),
            }
            .serialize(s)
        } else {
            BinEnvelope { format, rapier, gravity: self.gravity(), payload }.serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for PhysicsState {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let env = JsonEnvelope::deserialize(d)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&env.postcard_base64)
                .map_err(|e| D::Error::custom(format!("bad base64: {e}")))?;
            PhysicsState::from_payload(env.format, &env.rapier, env.gravity, &bytes).map_err(D::Error::custom)
        } else {
            let env = BinEnvelope::deserialize(d)?;
            PhysicsState::from_payload(env.format, &env.rapier, env.gravity, &env.payload).map_err(D::Error::custom)
        }
    }
}

/// Non-serialized runtime data: timings and per-step counters for physics.stats / perf.
#[derive(Default, Debug, Clone)]
pub struct PhysicsRuntime {
    pub last_step_ms: f64,
    pub avg_step_ms: f64,
    pub max_step_ms: f64,
    pub last_sync_ms: f64,
    pub last_writeback_ms: f64,
    pub last_signals: usize,
    pub total_signals: u64,
    /// Decoded collider assets by asset id: (generation, collider). Only the latest generation
    /// is kept, so hot reloads do not accumulate copies.
    pub(crate) asset_cache: BTreeMap<u64, (u64, std::sync::Arc<gv_assets::Collider2D>)>,
    /// Asset collider builds by entity: (asset id, generation the rapier collider was built from).
    /// Reporting only (physics.body / physics.stats staleness after a hot reload); not simulation
    /// state, so it is empty after a restore (unknown until the collider is rebuilt).
    pub(crate) asset_builds: BTreeMap<gv_core::Entity, (u64, u64)>,
    /// The bodies whose solid box may have changed, in the order they did.
    pub moves: Moves,
    /// The versions of the columns [`crate::sync_world`] reads when the physics world last
    /// agreed with them ([`crate::agreement`]); None: not known to agree.
    pub(crate) agreed: Option<[u64; 7]>,
}

/// How many entries [`Moves`] keeps before it starts over (a reader that is further behind
/// rebuilds what it keeps).
pub const MOVES_KEPT: usize = 1 << 16;

/// The bodies whose solid collider box (where physics has it) may have changed, in the order
/// they did: moved by a step (the write-back sees it), teleported, made, removed, given another
/// collider, quarantined or re-enabled by a sync. A spatial index of the bodies is brought up to
/// date with the entries logged since it last read them (a game system that checks moved
/// bodies against their neighbours every tick) instead of being rebuilt over the world. Runtime only:
/// not state, never saved; a restore (and a log that grew past [`MOVES_KEPT`]) starts a new one
/// whose reader rebuilds. A body that stays where it is logs nothing.
#[derive(Debug, Clone)]
pub struct Moves {
    id: u64,
    start: u64,
    log: Vec<Entity>,
}

impl Default for Moves {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Moves { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), start: 0, log: Vec::new() }
    }
}

impl Moves {
    /// Which log this is: a reader that read another one rebuilds. Only equality means anything.
    pub fn id(&self) -> u64 {
        self.id
    }
    /// The number of the next entry: what a reader that is up to date has read.
    pub fn end(&self) -> u64 {
        self.start + self.log.len() as u64
    }
    /// The bodies logged from entry `seq` on; None when they are not all kept any more.
    pub fn since(&self, seq: u64) -> Option<&[Entity]> {
        (seq >= self.start && seq <= self.end()).then(|| &self.log[(seq - self.start) as usize..])
    }
    pub(crate) fn push(&mut self, e: Entity) {
        if self.log.len() >= MOVES_KEPT {
            self.start += self.log.len() as u64;
            self.log.clear();
        }
        self.log.push(e);
    }
}

impl PhysicsRuntime {
    pub(crate) fn record_step(&mut self, ms: f64) {
        self.avg_step_ms =
            if self.last_step_ms == 0.0 && self.avg_step_ms == 0.0 { ms } else { self.avg_step_ms + 0.05 * (ms - self.avg_step_ms) };
        self.last_step_ms = ms;
        self.max_step_ms = self.max_step_ms.max(ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The payload's layout with the rapier world left out (rapier's version guards it), pinned
    /// to [`STATE_FORMAT`]: a layout change there would be misread from old snapshots, and only
    /// the format number catches it.
    #[test]
    fn payload_layout_is_pinned_to_the_state_format() {
        let t = gv_core::registry::layout_trace::<Payload<()>>();
        assert!(t.complete, "{}", t.text);
        let pin = (STATE_FORMAT, format!("{:016x}", gv_core::snapshot::fnv1a(t.text.as_bytes())));
        assert_eq!(
            pin,
            (5, "1205879a99f51a3f".to_string()),
            "physics.World payload layout changed: bump STATE_FORMAT and update this pin\n{}",
            t.text
        );
    }

    /// The layout of what follows the payload in a format 6 world: the vendored rapier's own
    /// type, which neither rapier's version nor the payload pin sees.
    #[test]
    fn pending_island_edits_layout_is_pinned_to_its_format() {
        let t = gv_core::registry::layout_trace::<PendingIslandEdits>();
        assert!(t.complete, "{}", t.text);
        let pin = (STATE_FORMAT_EDITS, format!("{:016x}", gv_core::snapshot::fnv1a(t.text.as_bytes())));
        assert_eq!(
            pin,
            (6, "2e7c436a2f4dbf91".to_string()),
            "the pending island edits changed their layout: give STATE_FORMAT_EDITS another number and update this pin\n{}",
            t.text
        );
    }
}
