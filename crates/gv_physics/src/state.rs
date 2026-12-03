//! The `physics.World` resource: the whole rapier world plus the ECS bookkeeping needed to keep
//! it in sync (entity ↔ handle maps, the component values last applied, the poses/velocities
//! last written). Everything here is simulation state: it is serialized with snapshots, so a
//! restored world continues byte-exactly, including pending external edits.
//!
//! Serialization: binary (postcard) = `(format, rapier version, gravity, payload bytes)`; JSON
//! (`snapshot.export {full:true}`) = the same payload as base64. A snapshot written by another
//! rapier version is not decoded: the world is rebuilt from the components instead (bodies are
//! recreated at their current `core.Transform2D`/`physics.Velocity`; contacts/warm-start are lost).
use crate::components::{Collider, Joint, MassProps, RigidBody, Velocity};
use base64::Engine as _;
use gv_core::{Entity, JsonSchema, Resource, Transform2D};
use rapier2d::prelude::{ColliderHandle, ImpulseJointHandle, PhysicsWorld, RigidBodyHandle, Vector};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use std::collections::BTreeMap;

/// Envelope format of the serialized resource. Bump on layout changes of [`Payload`].
pub const STATE_FORMAT: u32 = 1;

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
}

/// `physics.World`: opaque (not JSON-inspectable through world.resource); use physics.stats,
/// physics.body, physics.contacts... to look inside.
pub struct PhysicsState {
    /// The rapier world (bodies, colliders, joints, broad/narrow phase, islands, gravity, dt).
    pub world: PhysicsWorld,
    pub(crate) bodies: BTreeMap<Entity, BodyEntry>,
    pub(crate) joints: BTreeMap<Entity, JointEntry>,
    /// Colliders removed since the last step (their Stopped events arrive during the next step).
    pub(crate) removed: BTreeMap<(u32, u32), Entity>,
    /// Bodies/colliders were created, moved or reshaped since the last step: the broad-phase BVH
    /// is out of date, so queries scan all colliders instead.
    pub(crate) stale: bool,
    /// Physics steps executed in this world.
    pub(crate) steps: u64,
    /// Set when the snapshot could not be decoded (other rapier version): rebuilt from components.
    pub(crate) rebuilt: bool,
}

impl Default for PhysicsState {
    fn default() -> Self {
        PhysicsState {
            world: PhysicsWorld::new(),
            bodies: BTreeMap::new(),
            joints: BTreeMap::new(),
            removed: BTreeMap::new(),
            stale: false,
            steps: 0,
            rebuilt: false,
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
    /// Entity of a live body entry for this rapier body.
    pub fn entity_of_body(&self, h: RigidBodyHandle) -> Option<Entity> {
        self.world.bodies.get(h).map(|b| Entity::from_bits(b.user_data as u64))
    }
    /// Entity owning a collider (also for colliders removed since the last step).
    pub fn entity_of_collider(&self, h: ColliderHandle) -> Option<Entity> {
        match self.world.colliders.get(h) {
            Some(c) => Some(Entity::from_bits(c.user_data as u64)),
            None => self.removed.get(&h.into_raw_parts()).copied(),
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
    /// Entities with a physics body, sorted.
    pub fn body_entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.bodies.keys().copied()
    }
}

// ------------------------------------------------------------------------------------ serde

#[derive(Serialize)]
struct PayloadRef<'a> {
    world: &'a PhysicsWorld,
    bodies: &'a BTreeMap<Entity, BodyEntry>,
    joints: &'a BTreeMap<Entity, JointEntry>,
    removed: &'a BTreeMap<(u32, u32), Entity>,
    stale: bool,
    steps: u64,
}

#[derive(Deserialize)]
struct Payload {
    world: PhysicsWorld,
    bodies: BTreeMap<Entity, BodyEntry>,
    joints: BTreeMap<Entity, JointEntry>,
    removed: BTreeMap<(u32, u32), Entity>,
    stale: bool,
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
            stale: self.stale,
            steps: self.steps,
        })
    }
    fn from_payload(format: u32, rapier: &str, gravity: [f32; 2], payload: &[u8]) -> Result<Self, String> {
        if format != STATE_FORMAT || rapier != rapier2d::VERSION {
            log::warn!(
                target: "physics",
                "physics.World snapshot was written by format {format}/rapier {rapier} (this build: {STATE_FORMAT}/rapier {}); rebuilding the physics world from components",
                rapier2d::VERSION
            );
            let mut s = PhysicsState { rebuilt: true, ..Default::default() };
            s.set_gravity(gravity);
            return Ok(s);
        }
        let p: Payload = postcard::from_bytes(payload).map_err(|e| format!("corrupt physics.World payload: {e}"))?;
        Ok(PhysicsState {
            world: p.world,
            bodies: p.bodies,
            joints: p.joints,
            removed: p.removed,
            stale: p.stale,
            steps: p.steps,
            rebuilt: false,
        })
    }
}

impl Serialize for PhysicsState {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error as _;
        let payload = self.payload_bytes().map_err(S::Error::custom)?;
        if s.is_human_readable() {
            JsonEnvelope {
                format: STATE_FORMAT,
                rapier: rapier2d::VERSION.into(),
                gravity: self.gravity(),
                bytes: payload.len(),
                postcard_base64: base64::engine::general_purpose::STANDARD.encode(&payload),
            }
            .serialize(s)
        } else {
            BinEnvelope { format: STATE_FORMAT, rapier: rapier2d::VERSION.into(), gravity: self.gravity(), payload }.serialize(s)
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
    /// Decoded collider assets by (asset id, generation).
    pub(crate) asset_cache: BTreeMap<(u64, u64), std::sync::Arc<gv_assets::Collider2D>>,
}

impl PhysicsRuntime {
    pub(crate) fn record_step(&mut self, ms: f64) {
        self.avg_step_ms =
            if self.last_step_ms == 0.0 && self.avg_step_ms == 0.0 { ms } else { self.avg_step_ms + 0.05 * (ms - self.avg_step_ms) };
        self.last_step_ms = ms;
        self.max_step_ms = self.max_step_ms.max(ms);
    }
}
