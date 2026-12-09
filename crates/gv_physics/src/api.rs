//! The `physics.*` API methods (agents over MCP, Lua via `gv.call`, Rust tests via `app.call`).
//!
//! - Queries (raycast, query_point, query_aabb, contacts, body, joint, stats, debug_shapes) are
//!   deterministic: they test every collider in entity order against its body's current pose (no
//!   stale broad-phase), ties broken by entity id. Between ticks they never sync or change state;
//!   inside a tick (scripts, game systems) they first apply pending component edits, like the
//!   mutations do, so what one caller sees never depends on another caller's physics.* calls.
//! - Mutations (apply_impulse, set_velocity, set_gravity, settings, joint_motor) first run the
//!   ECS → rapier sync, so they also work on entities spawned earlier in the same tick / control
//!   batch.
use crate::{
    components::{BodyKind, Collider, DepthLayer, Joint, JointKind, Motor, MotorModel, RigidBody, Shape, Velocity, check},
    debug::{self, Outline},
    layers,
    settings::Settings,
    shapes::{self, unit_dir, v2},
    state::{BodyEntry, ColState, JointLoad, PhysicsRuntime, PhysicsState},
    sync,
};
use gv_core::{ApiError, App, Entity, JsonSchema, Stage, Time, Value, World, json, spec};
use rapier2d::parry::bounding_volume::BoundingVolume;
use rapier2d::prelude as rp;
use rapier2d::prelude::{Pose, Vector};
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}
fn default_max_dist() -> f32 {
    1000.0
}
fn default_contact_limit() -> u32 {
    256
}
fn default_debug_limit() -> u32 {
    4096
}

// ------------------------------------------------------------------------------------ helpers

const QUERY_HINT: &str = "find physics entities with world.query {\"with\": [\"physics.RigidBody\"]} or {\"with\": [\"physics.Collider\"]}";

fn require_alive(world: &World, e: Entity) -> Result<(), ApiError> {
    if world.is_alive(e) {
        Ok(())
    } else {
        Err(ApiError::not_found("entity", e).hint(format!("the entity was despawned or never existed; {QUERY_HINT}")))
    }
}

/// Error for an alive entity without a rapier body.
fn no_body(world: &World, e: Entity) -> ApiError {
    if world.has::<RigidBody>(e) || world.has::<Collider>(e) {
        ApiError::bad_state(format!("entity {e} has physics components but its body is not created yet"))
            .hint("bodies are created by physics.sync at Tick 490: run sim.step {\"ticks\": 1} first (MCP: the step tool)")
    } else {
        ApiError::bad_state(format!("entity {e} has no physics body")).hint(format!(
            "add physics.RigidBody and/or physics.Collider, e.g. entity.set {{\"entity\": \"{e}\", \"components\": {{\"physics.RigidBody\": {{}}, \"physics.Collider\": {{\"shape\": {{\"circle\": {{\"radius\": 0.5}}}}}}}}}}"
        ))
    }
}

fn kind_name(k: BodyKind) -> &'static str {
    match k {
        BodyKind::Dynamic => "dynamic",
        BodyKind::Fixed => "fixed",
        BodyKind::KinematicPosition => "kinematic_position",
        BodyKind::KinematicVelocity => "kinematic_velocity",
    }
}

fn body_kind(b: &rp::RigidBody) -> BodyKind {
    match b.body_type() {
        rp::RigidBodyType::Dynamic => BodyKind::Dynamic,
        rp::RigidBodyType::Fixed => BodyKind::Fixed,
        rp::RigidBodyType::KinematicPositionBased => BodyKind::KinematicPosition,
        rp::RigidBodyType::KinematicVelocityBased => BodyKind::KinematicVelocity,
        // Soft-body frames are never created by gv_physics.
        _ => BodyKind::Dynamic,
    }
}

fn p2(v: Vector) -> [f32; 2] {
    [v.x, v.y]
}

fn raw(h: (u32, u32)) -> [u32; 2] {
    [h.0, h.1]
}

/// Inside a simulation tick (scripts, game systems), apply pending component edits before a
/// read-only method answers. Mutating methods always sync, so without this a query's result
/// would depend on whether some earlier, unrelated caller in the same tick happened to call one.
/// Between ticks (agents, tools) read-only methods never sync and never change state, and
/// neither do they for read-only callers (a script's top-level code runs again after a restore,
/// so a sync there would apply edits at a different point than in the uninterrupted run).
fn sync_if_in_tick(app: &mut App) {
    if !app.in_read_only_call() && matches!(app.running_stage(), Some(Stage::PreTick | Stage::Tick | Stage::PostTick)) {
        sync::sync_world(&mut app.world);
    }
}

/// Largest gravity component physics.set_gravity accepts (m/s²).
const MAX_GRAVITY: f32 = crate::state::MAX_GRAVITY;
/// Largest |linvel| component (m/s) and |angvel| (rad/s) physics.set_velocity accepts.
const MAX_SPEED: f32 = 1e6;

/// Sync pending component changes, then return `e`'s body handle (alive + has a body).
fn synced_body(app: &mut App, e: Entity) -> Result<rp::RigidBodyHandle, ApiError> {
    require_alive(&app.world, e)?;
    sync::sync_world(&mut app.world);
    let h = {
        let st = app.world.resource::<PhysicsState>();
        st.body_handle(e).filter(|h| st.world.bodies.contains(*h))
    };
    h.ok_or_else(|| no_body(&app.world, e))
}

/// Mirror a body's velocity into its physics.Velocity component (if any) and the sync entry, so
/// the next sync does not mistake it for an external write.
fn mirror_velocity(world: &World, st: &mut PhysicsState, e: Entity, h: rp::RigidBodyHandle) -> ([f32; 2], f32) {
    let b = &st.world.bodies[h];
    let v = Velocity { linvel: p2(b.linvel()), angvel: b.angvel() };
    if let Some(slot) = world.store_mut::<Velocity>().get_mut(e) {
        *slot = v;
        if let Some(entry) = st.bodies.get_mut(&e) {
            entry.vel = Some(v);
        }
    }
    (v.linvel, v.angvel)
}

/// Filters shared by the spatial queries.
struct Filter<'a> {
    mask: Option<u32>,
    exclude: &'a [Entity],
    sensors: bool,
    /// Only colliders a body on this depth layer could touch: that layer and those on every layer.
    depth: Option<i32>,
}

impl Filter<'_> {
    fn accepts(&self, e: Entity, co: &rp::Collider) -> bool {
        co.is_enabled()
            && (self.sensors || !co.is_sensor())
            && self.mask.is_none_or(|m| co.collision_groups().memberships.bits() & m != 0)
            && self.depth.is_none_or(|l| layers::layers_meet(Some(l), layers::layer_of(co.user_data)))
            && !self.exclude.contains(&e)
    }
}

/// Every accepted collider with its CURRENT world pose (body pose × local offset), entity order.
fn colliders<'a>(st: &'a PhysicsState, f: &'a Filter<'a>) -> impl Iterator<Item = (Entity, &'a rp::Collider, Pose)> + 'a {
    st.bodies.iter().filter_map(move |(e, entry)| {
        let co = st.world.colliders.get(entry.collider?)?;
        let body = st.world.bodies.get(entry.body)?;
        if !f.accepts(*e, co) {
            return None;
        }
        let local = co.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY);
        Some((*e, co, *body.position() * local))
    })
}

const QUARANTINE_HINT: &str = "rapier disabled it because its state became non-finite (huge forces/impulses/velocities, extreme mass or density). Fix the cause, then write any of the entity's physics components (e.g. teleport it via core.Transform2D) to re-enable it";

/// Is the entry's rapier body (or its own collider) disabled? gv_physics never disables
/// anything, so that means rapier quarantined it: (body, collider).
fn quarantine_of(st: &PhysicsState, entry: &BodyEntry) -> (bool, bool) {
    let body = st.world.bodies.get(entry.body).is_some_and(|b| !b.is_enabled());
    let collider = entry.collider.and_then(|ch| st.world.colliders.get(ch)).is_some_and(|c| !c.is_enabled());
    (body, collider)
}

const STALE_HINT: &str = "the asset was reloaded after this collider was built; existing bodies keep the old shape (new spawns get the new one). To rebuild it, remove physics.Collider (entity.remove), step one tick, then set it again (entity.set), or respawn the entity";

/// Provenance of an asset collider: the asset generation it was built from (null when unknown,
/// e.g. after a restore) vs. the asset's current one. `stale` = a hot reload replaced the asset
/// after the collider was built (the body keeps the old shape until its collider is rebuilt).
fn asset_build_info(world: &World, e: Entity, entry: &BodyEntry) -> Option<serde_json::Value> {
    let Some(Collider { shape: Shape::Asset { path, .. }, .. }) = entry.col.as_ref() else { return None };
    let id = gv_assets::AssetPath::parse(path).ok()?.id();
    let current = world.runtime::<gv_assets::Assets>().map(|a| a.generation(id));
    let built = if entry.col_state == ColState::Ready {
        world.runtime::<PhysicsRuntime>().and_then(|rt| rt.asset_builds.get(&e).filter(|b| b.0 == id.0).map(|b| b.1))
    } else {
        None
    };
    let stale = match (built, current) {
        (Some(b), Some(c)) => Some(b != c),
        _ => None,
    };
    Some(json!({
        "path": path,
        "built_generation": built,
        "current_generation": current,
        "stale": stale,
        "hint": (stale == Some(true)).then_some(STALE_HINT),
    }))
}

fn check_mask(method: &str, mask: Option<u32>) -> Result<(), ApiError> {
    if mask == Some(0) {
        return Err(ApiError::invalid(format!("{method}: mask 0 matches no category"))
            .hint("omit mask to test every category, or give the physics.Collider `layer` bits to hit (e.g. 1 = bit 0); for depth layers use depth_layer"));
    }
    Ok(())
}

// ------------------------------------------------------------------------------------ params

/// physics.raycast params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RaycastParams {
    /// Ray start, world [x, y] metres.
    #[serde(deserialize_with = "check::vec2")]
    pub origin: [f32; 2],
    /// Ray direction, world [dx, dy]; any non-zero length (normalized internally).
    #[serde(deserialize_with = "check::vec2")]
    pub dir: [f32; 2],
    /// Maximum distance along the ray in metres (default 1000).
    #[serde(default = "default_max_dist", deserialize_with = "check::positive")]
    pub max_dist: f32,
    /// Only hit colliders whose category (`layer`) bits intersect this mask (default: all).
    #[serde(default)]
    pub mask: Option<u32>,
    /// Only colliders a body on this depth layer (physics.DepthLayer index) could touch: the ones
    /// on that layer and the ones on every layer (default: all depth layers).
    #[serde(default)]
    pub depth_layer: Option<i32>,
    /// Entities to ignore (e.g. the shooter itself).
    #[serde(default)]
    pub exclude: Vec<Entity>,
    /// Also hit sensor colliders (default false).
    #[serde(default)]
    pub include_sensors: bool,
    /// Return every hit sorted by distance in `hits` (default false: only the closest, in `hit`).
    #[serde(default)]
    pub all: bool,
    /// true (default): a ray starting inside a shape hits it at distance 0. false: it hits the
    /// shape's boundary from the inside.
    #[serde(default = "yes")]
    pub solid: bool,
}

/// physics.query_point params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryPointParams {
    /// World point [x, y] metres.
    #[serde(deserialize_with = "check::vec2")]
    pub point: [f32; 2],
    /// Only colliders whose category (`layer`) bits intersect this mask (default: all).
    #[serde(default)]
    pub mask: Option<u32>,
    /// Only colliders a body on this depth layer (physics.DepthLayer index) could touch: the ones
    /// on that layer and the ones on every layer (default: all depth layers).
    #[serde(default)]
    pub depth_layer: Option<i32>,
    /// Entities to ignore.
    #[serde(default)]
    pub exclude: Vec<Entity>,
    /// Include sensor colliders (default true).
    #[serde(default = "yes")]
    pub include_sensors: bool,
}

/// physics.query_aabb params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryAabbParams {
    /// Lower-left world corner [x, y].
    #[serde(deserialize_with = "check::vec2")]
    pub min: [f32; 2],
    /// Upper-right world corner [x, y] (each component >= min's).
    #[serde(deserialize_with = "check::vec2")]
    pub max: [f32; 2],
    /// Only colliders whose category (`layer`) bits intersect this mask (default: all).
    #[serde(default)]
    pub mask: Option<u32>,
    /// Only colliders a body on this depth layer (physics.DepthLayer index) could touch: the ones
    /// on that layer and the ones on every layer (default: all depth layers).
    #[serde(default)]
    pub depth_layer: Option<i32>,
    /// Entities to ignore.
    #[serde(default)]
    pub exclude: Vec<Entity>,
    /// Include sensor colliders (default true).
    #[serde(default = "yes")]
    pub include_sensors: bool,
    /// true (default): exact shape-vs-box overlap. false: bounding boxes only (faster,
    /// conservative): the collider's world box, the `collider.aabb` of physics.body, against the
    /// query box.
    #[serde(default = "yes")]
    pub exact: bool,
}

/// physics.query_circle params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryCircleParams {
    /// Circle centre, world [x, y] metres.
    #[serde(deserialize_with = "check::vec2")]
    pub center: [f32; 2],
    /// Circle radius in metres (0 = a point).
    #[serde(deserialize_with = "check::non_negative")]
    pub radius: f32,
    /// Only colliders whose category (`layer`) bits intersect this mask (default: all).
    #[serde(default)]
    pub mask: Option<u32>,
    /// Only colliders a body on this depth layer (physics.DepthLayer index) could touch: the ones
    /// on that layer and the ones on every layer (default: all depth layers).
    #[serde(default)]
    pub depth_layer: Option<i32>,
    /// With depth_layer: leave out colliders that are on every layer (default false).
    #[serde(default)]
    pub layered_only: bool,
    /// Entities to ignore.
    #[serde(default)]
    pub exclude: Vec<Entity>,
    /// Include sensor colliders (default true).
    #[serde(default = "yes")]
    pub include_sensors: bool,
}

/// physics.snap_layer params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapLayerParams {
    /// Entity with a physics body.
    pub entity: Entity,
    /// Depth layer to move to. Give `to` or `delta`.
    #[serde(default)]
    pub to: Option<i32>,
    /// Layers to move from the current one (1 = the next layer, -1 = the previous one).
    #[serde(default)]
    pub delta: Option<i32>,
    /// Move even when a body on the target layer overlaps this one (default false); the solver
    /// then pushes them apart.
    #[serde(default)]
    pub force: bool,
    /// Overlap in metres that still counts as free (default: twice the solver's allowed
    /// penetration, so touching bodies never block).
    #[serde(default, deserialize_with = "check::opt_non_negative")]
    pub tolerance: Option<f32>,
    /// Only test whether the move is possible; change nothing (default false).
    #[serde(default)]
    pub dry_run: bool,
}

/// physics.apply_impulse params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyImpulseParams {
    /// Dynamic body entity.
    pub entity: Entity,
    /// Linear impulse [ix, iy] in N·s, world frame (velocity change = impulse / mass).
    #[serde(default, deserialize_with = "check::vec2")]
    pub impulse: [f32; 2],
    /// World point where the impulse is applied (default: centre of mass, no spin).
    #[serde(default, deserialize_with = "check::opt_vec2")]
    pub point: Option<[f32; 2]>,
    /// Extra angular impulse in N·m·s (CCW positive).
    #[serde(default, deserialize_with = "check::opt_finite")]
    pub angular_impulse: Option<f32>,
}

/// physics.set_velocity params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetVelocityParams {
    /// Dynamic or kinematic_velocity body entity.
    pub entity: Entity,
    /// New linear velocity [vx, vy] m/s, world frame (omit = keep).
    #[serde(default, deserialize_with = "check::opt_vec2")]
    pub linvel: Option<[f32; 2]>,
    /// New angular velocity rad/s, CCW positive (omit = keep).
    #[serde(default, deserialize_with = "check::opt_finite")]
    pub angvel: Option<f32>,
}

/// physics.set_gravity params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetGravityParams {
    /// World gravity [gx, gy] in m/s² (default world: [0, -9.81]).
    #[serde(deserialize_with = "check::vec2")]
    pub gravity: [f32; 2],
}

/// physics.joint_motor params. Edits the motor inside the joint's physics.Joint component
/// (creating one with defaults if it has none) and applies it immediately.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JointMotorParams {
    /// Joint entity (the one carrying physics.Joint, not a body).
    pub joint: Entity,
    /// Target velocity: rad/s (revolute) or m/s (prismatic).
    #[serde(default, deserialize_with = "check::opt_finite")]
    pub target_vel: Option<f32>,
    /// Target position: rad (revolute) or m (prismatic). Needs stiffness > 0 to act.
    #[serde(default, deserialize_with = "check::opt_finite")]
    pub target_pos: Option<f32>,
    /// Spring gain toward target_pos (>= 0; 0 = velocity motor).
    #[serde(default, deserialize_with = "check::opt_non_negative")]
    pub stiffness: Option<f32>,
    /// Gain toward target_vel (>= 0; default for a new motor: 50).
    #[serde(default, deserialize_with = "check::opt_non_negative")]
    pub damping: Option<f32>,
    /// Maximum torque (N·m) or force (N) the motor may apply (> 0).
    #[serde(default, deserialize_with = "check::opt_positive")]
    pub max_force: Option<f32>,
    /// acceleration | force (gain units; see physics.Joint docs).
    #[serde(default)]
    pub model: Option<MotorModel>,
    /// true: remove the motor (the joint moves freely). Other fields must then be omitted.
    #[serde(default)]
    pub remove: bool,
}

/// Params with a joint entity.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JointParams {
    /// Joint entity (the one carrying physics.Joint).
    pub joint: Entity,
}

/// physics.contacts params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContactsParams {
    /// Only pairs involving this entity (it is then always `a`, and `normal` points away from it).
    #[serde(default)]
    pub entity: Option<Entity>,
    /// Include sensor overlaps (default true).
    #[serde(default = "yes")]
    pub include_sensors: bool,
    /// Maximum pairs returned (default 256).
    #[serde(default = "default_contact_limit")]
    pub limit: u32,
}

/// physics.overlaps params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OverlapsParams {
    /// Only pairs involving this entity (it is then always `a`).
    #[serde(default)]
    pub entity: Option<Entity>,
    /// Report pairs that overlap deeper than this, metres (default: twice the penetration the
    /// solver allows between resting bodies, `tolerance` in the result).
    #[serde(default, deserialize_with = "check::opt_non_negative")]
    pub min_depth: Option<f32>,
    /// Maximum pairs returned (default 256), deepest first.
    #[serde(default = "default_contact_limit")]
    pub limit: u32,
}

/// Params with a body entity.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyParams {
    /// Entity with physics.RigidBody and/or physics.Collider.
    pub entity: Entity,
}

/// No parameters.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct StatsParams {}

/// physics.settings params: every field is optional; omitted fields keep their value. With no
/// field (and no `reset`) the call only reads the settings.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct SettingsParams {
    /// Size of a typical object in metres (> 0; rapier `length_unit`, default 1). ~0.05 for
    /// centimetre CAD parts. Scales prediction distance, allowed penetration, sleep thresholds.
    #[serde(default)]
    pub length_unit: Option<f32>,
    /// Solver iterations per step (1..=64, default 4).
    #[serde(default)]
    pub num_solver_iterations: Option<u32>,
    /// PGS sweeps per solver iteration (1..=16, default 1).
    #[serde(default)]
    pub num_internal_pgs_iterations: Option<u32>,
    /// Stabilization sweeps per solver iteration (0..=16, default 1).
    #[serde(default)]
    pub num_internal_stabilization_iterations: Option<u32>,
    /// Max CCD substeps (0..=16, default 1; 0 disables CCD).
    #[serde(default)]
    pub max_ccd_substeps: Option<u32>,
    /// Warm-start joint impulses (default false).
    #[serde(default)]
    pub warmstart_joints: Option<bool>,
    /// Recycle contacts of pairs that barely moved (default true).
    #[serde(default)]
    pub contact_recycling: Option<bool>,
    /// Physics steps per tick (1..=8, default 1), each over dt / substeps: less travel between
    /// collision checks, stiffer piles and machinery, about that many times the step time.
    #[serde(default)]
    pub substeps: Option<u32>,
    /// Contact stiffness: natural frequency of the contact spring, Hz (1..=1000, default 30). A
    /// resting body sinks g / (2π·f)² into its support: raise it (120..480) for small parts.
    #[serde(default)]
    pub contact_frequency: Option<f32>,
    /// Start from rapier's defaults (then apply the given fields).
    #[serde(default)]
    pub reset: bool,
}

/// physics.debug_shapes params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DebugShapesParams {
    /// Lower-left world corner of the region of interest (give with `max`; default: everything).
    #[serde(default, deserialize_with = "check::opt_vec2")]
    pub min: Option<[f32; 2]>,
    /// Upper-right world corner of the region of interest.
    #[serde(default, deserialize_with = "check::opt_vec2")]
    pub max: Option<[f32; 2]>,
    /// Maximum number of shapes (default 4096); `truncated` tells if more exist.
    #[serde(default = "default_debug_limit")]
    pub limit: u32,
    /// Include joint anchor lines (default true).
    #[serde(default = "yes")]
    pub joints: bool,
}

// ------------------------------------------------------------------------------------ results

/// A ray hit.
#[derive(Serialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct RayHit {
    /// The body (or collider entity) hit.
    pub entity: Entity,
    /// World hit point.
    pub point: [f32; 2],
    /// Surface normal at the hit (world, unit; zero when the ray starts inside a solid shape).
    pub normal: [f32; 2],
    /// Distance from origin in metres.
    pub distance: f32,
    /// A sensor (no contact forces).
    pub sensor: bool,
}

/// `physics.raycast`.
#[derive(Serialize, JsonSchema)]
struct RaycastResult {
    /// Closest hit (null = nothing).
    hit: Option<RayHit>,
    /// Every hit by distance (only with `all: true`).
    #[serde(skip_serializing_if = "Option::is_none")]
    hits: Option<Vec<RayHit>>,
}

#[derive(Serialize, JsonSchema)]
struct QueryHit {
    /// The collider's entity.
    entity: Entity,
    /// A sensor (no contact forces).
    sensor: bool,
    /// The collider's depth layer (absent: on every layer).
    #[serde(skip_serializing_if = "Option::is_none")]
    depth_layer: Option<i32>,
}

impl QueryHit {
    fn of(e: Entity, co: &rp::Collider) -> Self {
        QueryHit { entity: e, sensor: co.is_sensor(), depth_layer: layers::layer_of(co.user_data) }
    }
}

#[derive(Serialize, JsonSchema)]
struct CircleHitInfo {
    /// The collider's entity.
    entity: Entity,
    /// Distance from the centre to the collider in metres (0 = the centre is inside it).
    distance: f32,
    /// A sensor (no contact forces).
    sensor: bool,
    /// The collider's depth layer (absent: on every layer).
    #[serde(skip_serializing_if = "Option::is_none")]
    depth_layer: Option<i32>,
}

/// `physics.query_circle`.
#[derive(Serialize, JsonSchema)]
struct CircleResult {
    /// Nearest first (ties by entity).
    hits: Vec<CircleHitInfo>,
    /// Number of hits.
    count: usize,
}

/// `physics.snap_layer`.
#[derive(Serialize, JsonSchema)]
struct SnapLayerResult {
    /// The body.
    entity: Entity,
    /// Depth layer before the call (null: the body was on every layer).
    from: Option<i32>,
    /// The layer asked for.
    to: i32,
    /// The body is on `to` now (false: blocked, or dry_run).
    moved: bool,
    /// Bodies on `to` that overlap this one (empty = the layer is free there).
    blocked_by: Vec<Entity>,
}

/// `physics.query_point`, `physics.query_aabb`.
#[derive(Serialize, JsonSchema)]
struct QueryResult {
    /// In entity order.
    hits: Vec<QueryHit>,
    /// Number of hits.
    count: usize,
}

/// A touching pair (or a sensor overlap).
#[derive(Serialize, JsonSchema)]
struct ContactInfo {
    /// The entity asked about (or the lower id).
    a: Entity,
    /// The other one.
    b: Entity,
    /// A sensor overlap (no point, normal or impulse).
    sensor: bool,
    /// Average world contact point (null for sensors).
    point: Option<[f32; 2]>,
    /// World normal pointing from a to b (null for sensors).
    normal: Option<[f32; 2]>,
    /// Total normal impulse of the last step, N·s.
    impulse: f32,
    /// Number of contact points.
    points: usize,
}

/// `physics.contacts`.
#[derive(Serialize, JsonSchema)]
struct ContactsResult {
    /// Sorted by entities.
    contacts: Vec<ContactInfo>,
    /// All pairs found (`contacts` stops at `limit`).
    count: usize,
    /// More than `limit` were found.
    truncated: bool,
}

/// `physics.apply_impulse`, `physics.set_velocity`: the body's velocity now.
#[derive(Serialize, JsonSchema)]
struct VelocityResult {
    /// The body.
    entity: Entity,
    /// Linear velocity, m/s.
    linvel: [f32; 2],
    /// Angular velocity, rad/s (counter-clockwise positive).
    angvel: f32,
}

/// `physics.set_gravity`.
#[derive(Serialize, JsonSchema)]
struct GravityResult {
    /// The gravity now, m/s².
    gravity: [f32; 2],
    /// The gravity before the call.
    previous: [f32; 2],
}

/// `physics.settings`.
#[derive(Serialize, JsonSchema)]
struct SettingsResult {
    /// physics.Settings now.
    settings: Settings,
    /// physics.Settings before the call.
    previous: Settings,
    /// The call changed them.
    changed: bool,
    /// What rapier derives from them: prediction_distance, allowed_linear_error, ... (m).
    derived: Value,
}

/// Impulses of a joint's last step along its axis.
#[derive(Serialize, JsonSchema)]
struct AxisImpulse {
    /// Of the motor, N·s (N·m·s turning).
    motor: f32,
    /// Of the limits, N·s.
    limit: f32,
}

/// `physics.joint`, `physics.joint_motor`: a joint's state.
#[derive(Serialize, JsonSchema)]
struct JointInfo {
    /// The joint entity (the one carrying physics.Joint).
    joint: Entity,
    /// "revolute", "prismatic", "fixed", "rope" or "spring".
    kind: String,
    /// The first body.
    a: Entity,
    /// The second body.
    b: Entity,
    /// It is in the physics world (false: see `error`).
    active: bool,
    /// Why it is not active (not created yet, a missing body...).
    error: Option<String>,
    /// Position along its axis: rad (revolute), m (prismatic; a rope or a spring: the distance
    /// between the anchors). Null when inactive or for a fixed joint.
    position: Option<f32>,
    /// Velocity along its axis: rad/s or m/s.
    velocity: Option<f32>,
    /// [min, max] along the axis (a rope: [0, length]); null = free.
    limits: Option<[f32; 2]>,
    /// Its motor (revolute and prismatic joints), if it has one.
    motor: Option<Motor>,
    /// Impulses of the last step along the axis (null: inactive or no axis; a spring's force
    /// is in `load`).
    impulse: Option<AxisImpulse>,
    /// The load it carried in the last tick it was solved in: the force (N, world) and the
    /// torque about `anchors_world[1]` (N·m) it applied to `b` (null: inactive).
    load: Option<JointLoad>,
    /// Anchor points on a and on b, world (null: inactive).
    anchors_world: Option<[[f32; 2]; 2]>,
    /// The two bodies still collide with each other.
    contacts_enabled: bool,
}

/// Two bodies inside each other.
#[derive(Serialize, JsonSchema)]
struct OverlapInfo {
    /// The lower entity id.
    a: Entity,
    /// The other one.
    b: Entity,
    /// How deep, m.
    depth: f32,
}

/// `physics.overlaps`.
#[derive(Serialize, JsonSchema)]
struct OverlapsResult {
    /// Deepest first.
    overlaps: Vec<OverlapInfo>,
    /// All pairs found (`overlaps` stops at `limit`).
    count: usize,
    /// The deepest overlap, m (0: none).
    deepest: f32,
    /// The depth asked for (default: the tolerance), m.
    min_depth: f32,
    /// What the solver allows anyway (its allowed penetration), m.
    tolerance: f32,
    /// More than `limit` were found.
    truncated: bool,
}

/// A world box.
#[derive(Serialize, JsonSchema)]
struct Aabb {
    /// Lower-left corner, m.
    min: [f32; 2],
    /// Upper-right corner, m.
    max: [f32; 2],
}

/// The collider of a body (`physics.body`).
#[derive(Serialize, JsonSchema)]
struct ColliderInfo {
    /// "none" (no collider), "ready", "pending" (an asset is loading) or "error".
    status: String,
    /// Why it is pending or failed.
    message: Option<String>,
    /// rapier handle [index, generation] (debugging).
    handle: Option<[u32; 2]>,
    /// A sensor (no contact forces).
    sensor: Option<bool>,
    /// Its world box now.
    aabb: Option<Aabb>,
    /// Its mass, kg.
    mass: Option<f32>,
    /// For an asset collider: {path, built_generation, current_generation, stale, hint}.
    asset: Option<Value>,
}

/// rapier handles (debugging).
#[derive(Serialize, JsonSchema)]
struct Handles {
    /// [index, generation].
    body: [u32; 2],
    /// [index, generation] (null: no collider).
    collider: Option<[u32; 2]>,
}

/// `physics.body`: a body's state.
#[derive(Serialize, JsonSchema)]
struct BodyInfo {
    /// The body.
    entity: Entity,
    /// "dynamic", "fixed", "kinematic_position" or "kinematic_velocity".
    kind: String,
    /// No physics.RigidBody: a collider alone makes a fixed body.
    implicit: bool,
    /// Position of its origin, m.
    pos: [f32; 2],
    /// Rotation, rad (as rapier has it).
    angle: f32,
    /// Rotation, rad, as last applied to or written to core.Transform2D.
    rot: f32,
    /// Linear velocity, m/s.
    linvel: [f32; 2],
    /// Angular velocity, rad/s (counter-clockwise positive).
    angvel: f32,
    /// Asleep (it wakes when touched or changed).
    sleeping: bool,
    /// rapier has it enabled.
    enabled: bool,
    /// Taken out of the simulation after it went non-finite (see `quarantine_hint`).
    quarantined: bool,
    /// What to do about a quarantined body.
    quarantine_hint: Option<String>,
    /// Mass, kg.
    mass: f32,
    /// Moment of inertia, kg·m².
    inertia: f32,
    /// Centre of mass, world, m.
    center_of_mass: [f32; 2],
    /// Centre of mass, body-local, m.
    local_center_of_mass: [f32; 2],
    /// Gravity multiplier.
    gravity_scale: f32,
    /// Linear damping.
    linear_damping: f32,
    /// Angular damping.
    angular_damping: f32,
    /// Continuous collision detection.
    ccd: bool,
    /// It may fall asleep.
    can_sleep: bool,
    /// It does not turn.
    lock_rotation: bool,
    /// Its depth layer (null: on every layer).
    depth_layer: Option<i32>,
    /// Its collider.
    collider: ColliderInfo,
    /// physics.MassProps, when set.
    mass_props: Option<crate::components::MassProps>,
    /// Joint entities that hold it.
    joints: Vec<Entity>,
    /// rapier handles (debugging).
    handles: Handles,
}

/// Bodies by kind.
#[derive(Serialize, JsonSchema)]
struct ByKind {
    dynamic: usize,
    fixed: usize,
    kinematic_position: usize,
    kinematic_velocity: usize,
}

/// A body whose collider is pending or failed.
#[derive(Serialize, JsonSchema)]
struct ColliderProblem {
    /// The body.
    entity: Entity,
    /// What is pending (`pending_colliders`) or what failed (`collider_errors`).
    message: String,
}

/// A joint that is not active.
#[derive(Serialize, JsonSchema)]
struct JointProblem {
    /// The joint entity.
    joint: Entity,
    /// Why.
    error: String,
}

/// A quarantined body.
#[derive(Serialize, JsonSchema)]
struct Quarantined {
    /// The body.
    entity: Entity,
    /// Its rigid body went non-finite.
    body: bool,
    /// Its collider did.
    collider: bool,
}

/// A body whose asset collider was built from an older version of the asset.
#[derive(Serialize, JsonSchema)]
struct StaleCollider {
    /// The body.
    entity: Entity,
    /// {path, built_generation, current_generation, stale, hint}.
    asset: Value,
}

/// What rapier runs with.
#[derive(Serialize, JsonSchema)]
struct Integration {
    /// The settings rapier has now.
    applied: Settings,
    /// What rapier derives from them (m).
    derived: Value,
}

/// `physics.stats`.
#[derive(Serialize, JsonSchema)]
struct StatsResult {
    /// rapier version.
    rapier: String,
    /// Physics state format (snapshots).
    format: u32,
    /// Physics steps run.
    steps: u64,
    /// Seconds per tick.
    dt: f32,
    /// m/s².
    gravity: [f32; 2],
    /// Bodies.
    bodies: usize,
    /// Bodies by kind.
    by_kind: ByKind,
    /// Bodies awake.
    awake: usize,
    /// Bodies asleep.
    sleeping: usize,
    /// Colliders.
    colliders: usize,
    /// Joints in rapier.
    joints: usize,
    /// Entities with physics.Joint.
    joint_entities: usize,
    /// Touching collider pairs.
    contact_pairs: usize,
    /// Colliders waiting for an asset.
    pending_colliders: Vec<ColliderProblem>,
    /// Colliders that could not be built.
    collider_errors: Vec<ColliderProblem>,
    /// Joints that are not active.
    joint_errors: Vec<JointProblem>,
    /// Bodies taken out after going non-finite.
    quarantined: Vec<Quarantined>,
    /// Asset colliders built from an older asset.
    stale_colliders: Vec<StaleCollider>,
    /// The physics world was rebuilt from the components (an older or foreign snapshot).
    rebuilt_from_components: bool,
    /// That rebuild: {format, rapier, pending}.
    rebuild: Option<Value>,
    /// physics.Settings (null: none).
    settings: Option<Settings>,
    /// physics.Settings differ from what rapier runs with (applied at the next sync).
    settings_pending: bool,
    /// What rapier runs with.
    integration: Integration,
    /// Step timings (ms) and signal counts (runtime only).
    timing: Option<Value>,
}

/// A joint's anchors (`physics.debug_shapes`).
#[derive(Serialize, JsonSchema)]
struct JointOutline {
    /// The joint entity.
    joint: Entity,
    /// "revolute", "prismatic", "fixed", "rope" or "spring".
    kind: String,
    /// The first body.
    a: Entity,
    /// The second body.
    b: Entity,
    /// Anchor on a, world.
    anchor_a: [f32; 2],
    /// Anchor on b, world.
    anchor_b: [f32; 2],
    /// Origin of a, world.
    body_a: [f32; 2],
    /// Origin of b, world.
    body_b: [f32; 2],
}

/// A collider's outlines (`physics.debug_shapes`).
#[derive(Serialize, JsonSchema)]
struct ShapeOutline {
    /// The collider's entity.
    entity: Entity,
    /// Its body's kind (null: no body).
    body: Option<String>,
    /// Its body is asleep.
    sleeping: bool,
    /// A sensor.
    sensor: bool,
    /// Circles and polylines, world.
    outlines: Vec<Outline>,
}

/// `physics.debug_shapes`.
#[derive(Serialize, JsonSchema)]
struct DebugShapes {
    /// In entity order.
    shapes: Vec<ShapeOutline>,
    /// Joint anchors (with `joints: true`).
    joints: Vec<JointOutline>,
    /// Number of shapes.
    count: usize,
    /// More than `limit` shapes.
    truncated: bool,
}

// ------------------------------------------------------------------------------------ handlers

fn raycast(app: &mut App, p: RaycastParams) -> Result<RaycastResult, ApiError> {
    check_mask("physics.raycast", p.mask)?;
    let Some(dir) = unit_dir(p.dir, 1e-12) else {
        return Err(ApiError::invalid(format!("physics.raycast: dir must be a non-zero vector, got {:?}", p.dir))
            .hint("e.g. {\"origin\": [0, 10], \"dir\": [0, -1]} casts straight down"));
    };
    let ray = rp::Ray::new(v2(p.origin), dir);
    sync_if_in_tick(app);
    let st = app.world.resource::<PhysicsState>();
    let f = Filter { mask: p.mask, exclude: &p.exclude, sensors: p.include_sensors, depth: p.depth_layer };
    let mut hits: Vec<RayHit> = Vec::new();
    let mut best: Option<RayHit> = None;
    for (e, co, pose) in colliders(&st, &f) {
        let Some(i) = co.shape().cast_ray_and_get_normal(&pose, &ray, p.max_dist, p.solid) else { continue };
        let hit = RayHit {
            entity: e,
            point: p2(ray.point_at(i.time_of_impact)),
            normal: p2(i.normal),
            distance: i.time_of_impact,
            sensor: co.is_sensor(),
        };
        if best.as_ref().is_none_or(|b| hit.distance < b.distance) {
            best = Some(hit.clone());
        }
        if p.all {
            hits.push(hit);
        }
    }
    hits.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.entity.cmp(&b.entity)));
    Ok(RaycastResult { hit: best, hits: p.all.then_some(hits) })
}

fn query_point(app: &mut App, p: QueryPointParams) -> Result<QueryResult, ApiError> {
    check_mask("physics.query_point", p.mask)?;
    sync_if_in_tick(app);
    let st = app.world.resource::<PhysicsState>();
    let f = Filter { mask: p.mask, exclude: &p.exclude, sensors: p.include_sensors, depth: p.depth_layer };
    let pt = v2(p.point);
    let hits: Vec<QueryHit> =
        colliders(&st, &f).filter(|(_, co, pose)| co.shape().contains_point(pose, pt)).map(|(e, co, _)| QueryHit::of(e, co)).collect();
    Ok(QueryResult { count: hits.len(), hits })
}

/// A collider's world box as `physics.body` reports it ([`shapes::world_box`]), for box tests.
fn world_aabb(pose: &Pose, shape: &dyn rp::Shape) -> rp::Aabb {
    let [min, max] = shapes::world_box(pose, shape);
    rp::Aabb::new(v2(min), v2(max))
}

fn query_aabb(app: &mut App, p: QueryAabbParams) -> Result<QueryResult, ApiError> {
    check_mask("physics.query_aabb", p.mask)?;
    if p.min[0] > p.max[0] || p.min[1] > p.max[1] {
        return Err(ApiError::invalid(format!("physics.query_aabb: min {:?} must be <= max {:?} on both axes", p.min, p.max))
            .hint("min is the lower-left corner, max the upper-right one; swap the values"));
    }
    sync_if_in_tick(app);
    let st = app.world.resource::<PhysicsState>();
    let f = Filter { mask: p.mask, exclude: &p.exclude, sensors: p.include_sensors, depth: p.depth_layer };
    let qbox = rp::Aabb::new(v2(p.min), v2(p.max));
    let half = (qbox.maxs - qbox.mins) * 0.5;
    let qshape = rp::Cuboid::new(half);
    let qpose = Pose::from_translation(qbox.center());
    let hits: Vec<QueryHit> = colliders(&st, &f)
        .filter(|(_, co, pose)| {
            // The box `physics.body` reports as `collider.aabb` (tight for compounds and
            // polylines), so "bounding boxes only" and the reported box are the same box.
            if !world_aabb(pose, co.shape()).intersects(&qbox) {
                return false;
            }
            if !p.exact {
                return true;
            }
            // Unsupported shape pairs fall back to the (already passed) bounding-box test.
            rapier2d::parry::query::intersection_test(&qpose, &qshape, pose, co.shape()).map(|r| r.intersecting).unwrap_or(true)
        })
        .map(|(e, co, _)| QueryHit::of(e, co))
        .collect();
    Ok(QueryResult { count: hits.len(), hits })
}

fn query_circle(app: &mut App, p: QueryCircleParams) -> Result<CircleResult, ApiError> {
    check_mask("physics.query_circle", p.mask)?;
    if p.layered_only && p.depth_layer.is_none() {
        return Err(ApiError::invalid("physics.query_circle: layered_only needs depth_layer").hint(
            "give the depth layer to look at, e.g. {\"center\": [0, 1], \"radius\": 0.1, \"depth_layer\": 0, \"layered_only\": true}",
        ));
    }
    sync_if_in_tick(app);
    let st = app.world.resource::<PhysicsState>();
    let q = layers::CircleQuery {
        layer: p.depth_layer,
        layered_only: p.layered_only,
        mask: p.mask,
        exclude: &p.exclude,
        sensors: p.include_sensors,
    };
    let mut hits = layers::circle_hits(&st, p.center, p.radius, &q);
    hits.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.entity.cmp(&b.entity)));
    let hits: Vec<CircleHitInfo> = hits
        .into_iter()
        .map(|h| CircleHitInfo { entity: h.entity, distance: h.distance, sensor: h.sensor, depth_layer: h.layer })
        .collect();
    Ok(CircleResult { count: hits.len(), hits })
}

fn snap_layer(app: &mut App, p: SnapLayerParams) -> Result<SnapLayerResult, ApiError> {
    const EXAMPLE: &str =
        "e.g. {\"entity\": \"3v0\", \"delta\": 1} moves it one layer up, {\"entity\": \"3v0\", \"to\": 0} puts it on layer 0";
    if p.to.is_some() == p.delta.is_some() {
        return Err(ApiError::invalid("physics.snap_layer: give exactly one of `to` and `delta`").hint(EXAMPLE));
    }
    synced_body(app, p.entity)?;
    let from = app.world.get::<DepthLayer>(p.entity).map(|l| l.index);
    let to = match (p.to, p.delta, from) {
        (Some(to), _, _) => to,
        (None, Some(d), Some(f)) => f.checked_add(d).ok_or_else(|| {
            ApiError::invalid(format!("physics.snap_layer: layer {f} + delta {d} is out of range")).hint("depth layers are 32-bit integers")
        })?,
        _ => {
            return Err(ApiError::bad_state(format!(
                "physics.snap_layer: entity {} has no physics.DepthLayer (it is on every layer), so `delta` has nothing to start from",
                p.entity
            ))
            .hint("give the layer with `to`, e.g. {\"to\": 0}"));
        }
    };
    if from == Some(to) {
        return Ok(SnapLayerResult { entity: p.entity, from, to, moved: false, blocked_by: Vec::new() });
    }
    let blocked_by = {
        let st = app.world.resource::<PhysicsState>();
        let tolerance = p.tolerance.unwrap_or_else(|| layers::default_tolerance(&st));
        layers::blockers(&st, p.entity, to, tolerance)
    };
    let moved = !p.dry_run && (p.force || blocked_by.is_empty());
    if moved {
        app.world.insert(p.entity, DepthLayer { index: to });
        // Applied now, so queries later in this tick or batch already see the body on `to`.
        sync::sync_world(&mut app.world);
    }
    Ok(SnapLayerResult { entity: p.entity, from, to, moved, blocked_by })
}

fn apply_impulse(app: &mut App, p: ApplyImpulseParams) -> Result<VelocityResult, ApiError> {
    if p.impulse == [0.0, 0.0] && p.angular_impulse.is_none() {
        return Err(ApiError::invalid("physics.apply_impulse: impulse is zero and no angular_impulse given")
            .hint("e.g. {\"entity\": \"3v0\", \"impulse\": [0, 5]} kicks the body upward by 5 N·s"));
    }
    let h = synced_body(app, p.entity)?;
    let mut st = app.world.resource_mut::<PhysicsState>();
    {
        // Read through a shared borrow: rapier marks a body as modified (serialized state) as
        // soon as it is borrowed mutably, and a refused call must change nothing.
        let b = &st.world.bodies[h];
        if !b.is_dynamic() {
            let k = kind_name(body_kind(b));
            return Err(ApiError::bad_state(format!(
                "physics.apply_impulse: entity {} is a {k} body; impulses only move dynamic bodies",
                p.entity
            ))
            .hint("set physics.RigidBody.kind to \"dynamic\", or move kinematic bodies with physics.set_velocity / core.Transform2D"));
        }
        let kick = |b: &mut rp::RigidBody| {
            if p.impulse != [0.0, 0.0] {
                match p.point {
                    Some(pt) => b.apply_impulse_at_point(v2(p.impulse), v2(pt), true),
                    None => b.apply_impulse(v2(p.impulse), true),
                }
            }
            if let Some(t) = p.angular_impulse {
                b.apply_torque_impulse(t, true);
            }
        };
        // Tried on a copy first: a finite impulse can overflow the velocity of a light body, and
        // a velocity that is not a number must never reach the body or `physics.Velocity` (a
        // snapshot holding one is refused when it is read back).
        let mut probe = b.clone();
        kick(&mut probe);
        if !(probe.linvel().is_finite() && probe.angvel().is_finite()) {
            return Err(ApiError::invalid(format!(
                "physics.apply_impulse: impulse {:?}{} would take entity {} (mass {:e} kg) to a velocity that is not a finite number",
                p.impulse,
                p.angular_impulse.map(|t| format!(" with angular_impulse {t:e}")).unwrap_or_default(),
                p.entity,
                b.mass()
            ))
            .hint("an impulse of mass × Δv N·s changes the speed by Δv: give one that fits the body's mass (physics.body shows it); nothing was changed"));
        }
        kick(&mut st.world.bodies[h]);
    }
    let (linvel, angvel) = mirror_velocity(&app.world, &mut st, p.entity, h);
    Ok(VelocityResult { entity: p.entity, linvel, angvel })
}

fn set_velocity(app: &mut App, p: SetVelocityParams) -> Result<VelocityResult, ApiError> {
    if p.linvel.is_none() && p.angvel.is_none() {
        return Err(ApiError::invalid("physics.set_velocity: give linvel and/or angvel")
            .hint("e.g. {\"entity\": \"3v0\", \"linvel\": [2, 0]}; read the current velocity with physics.body"));
    }
    if p.linvel.iter().flatten().chain(p.angvel.iter()).any(|v| v.abs() > MAX_SPEED) {
        return Err(ApiError::invalid(format!(
            "physics.set_velocity: linvel {:?} / angvel {:?} exceeds {MAX_SPEED:e} (m/s, rad/s)",
            p.linvel, p.angvel
        ))
        .hint("such speeds overflow the solver and rapier disables the body; use realistic values"));
    }
    let h = synced_body(app, p.entity)?;
    let mut st = app.world.resource_mut::<PhysicsState>();
    {
        // The kind is read through a shared borrow: a mutable one marks the body as modified
        // in rapier (serialized state), and a refused call must change nothing.
        match body_kind(&st.world.bodies[h]) {
            BodyKind::Fixed => {
                return Err(ApiError::bad_state(format!("physics.set_velocity: entity {} is a fixed body", p.entity))
                    .hint("make it dynamic or kinematic_velocity (physics.RigidBody.kind), or teleport it via core.Transform2D"));
            }
            BodyKind::KinematicPosition => {
                return Err(ApiError::bad_state(format!(
                    "physics.set_velocity: entity {} is kinematic_position (velocity is derived from its moves)",
                    p.entity
                ))
                .hint("move it by writing core.Transform2D every tick, or switch physics.RigidBody.kind to kinematic_velocity"));
            }
            BodyKind::Dynamic | BodyKind::KinematicVelocity => {}
        }
        let b = &mut st.world.bodies[h];
        if let Some(v) = p.linvel {
            b.set_linvel(v2(v), true);
        }
        if let Some(w) = p.angvel {
            b.set_angvel(w, true);
        }
    }
    let (linvel, angvel) = mirror_velocity(&app.world, &mut st, p.entity, h);
    Ok(VelocityResult { entity: p.entity, linvel, angvel })
}

fn set_gravity(app: &mut App, p: SetGravityParams) -> Result<GravityResult, ApiError> {
    if p.gravity.iter().any(|g| g.abs() > MAX_GRAVITY) {
        return Err(ApiError::invalid(format!("physics.set_gravity: gravity {:?} exceeds {MAX_GRAVITY:e} m/s² per component", p.gravity))
            .hint("Earth gravity is {\"gravity\": [0, -9.81]}; much larger values freeze or explode every body"));
    }
    let mut st = app.world.resource_mut::<PhysicsState>();
    let previous = st.gravity();
    st.set_gravity(p.gravity);
    if previous != p.gravity {
        // Sleeping bodies would otherwise ignore the new gravity until touched.
        st.world.wake_up_all(true);
    }
    Ok(GravityResult { gravity: p.gravity, previous })
}

fn settings(app: &mut App, p: SettingsParams) -> Result<SettingsResult, ApiError> {
    let previous = app.world.resource::<Settings>().clone();
    let mut next = if p.reset { Settings::default() } else { previous.clone() };
    if let Some(v) = p.length_unit {
        next.length_unit = v;
    }
    if let Some(v) = p.num_solver_iterations {
        next.num_solver_iterations = v;
    }
    if let Some(v) = p.num_internal_pgs_iterations {
        next.num_internal_pgs_iterations = v;
    }
    if let Some(v) = p.num_internal_stabilization_iterations {
        next.num_internal_stabilization_iterations = v;
    }
    if let Some(v) = p.max_ccd_substeps {
        next.max_ccd_substeps = v;
    }
    if let Some(v) = p.warmstart_joints {
        next.warmstart_joints = v;
    }
    if let Some(v) = p.contact_recycling {
        next.contact_recycling = v;
    }
    if let Some(v) = p.substeps {
        next.substeps = v;
    }
    if let Some(v) = p.contact_frequency {
        next.contact_frequency = v;
    }
    next.validate().map_err(|e| {
        ApiError::invalid(format!("physics.settings: {}", e.message))
            .hint(e.hint)
            .with("field", json!(e.field))
            .with("current", json!(previous))
    })?;
    let changed = next != previous;
    if changed {
        *app.world.resource_mut::<Settings>() = next.clone();
    }
    // Apply now (the sync copies the resource into rapier and wakes bodies on a change).
    sync::sync_world(&mut app.world);
    let st = app.world.resource::<PhysicsState>();
    let ip = &st.world.integration_parameters;
    Ok(SettingsResult { settings: next, previous, changed, derived: Settings::derived_json(ip) })
}

fn joint_component(world: &World, j: Entity) -> Result<Joint, ApiError> {
    require_alive(world, j)?;
    world.get_cloned::<Joint>(j).ok_or_else(|| {
        let hint = if world.has::<RigidBody>(j) || world.has::<Collider>(j) {
            "this is a body entity; a joint lives on its own entity with physics.Joint {a, b, kind}: find joints with world.query {\"with\": [\"physics.Joint\"]}"
        } else {
            "find joints with world.query {\"with\": [\"physics.Joint\"]}"
        };
        ApiError::bad_state(format!("entity {j} has no physics.Joint")).hint(hint)
    })
}

/// State of a joint entity (physics.joint / physics.joint_motor result).
fn joint_info(world: &World, j: Entity, spec: &Joint) -> JointInfo {
    let st = world.resource::<PhysicsState>();
    let entry = st.joints.get(&j);
    let rj = entry.and_then(|e| e.handle).and_then(|h| st.world.impulse_joints.get(h));
    let (position, velocity) = match rj.and_then(|rj| sync::joint_position(&st.world, rj, spec)) {
        Some((p, v)) => (Some(p), Some(v)),
        None => (None, None),
    };
    let anchors = rj.and_then(|rj| {
        let b1 = st.world.bodies.get(rj.body1())?;
        let b2 = st.world.bodies.get(rj.body2())?;
        Some([
            p2(b1.position().transform_point(rj.data.local_frame1.translation)),
            p2(b2.position().transform_point(rj.data.local_frame2.translation)),
        ])
    });
    let (limits, impulse) = match (rj, sync::joint_axis(spec)) {
        (Some(rj), Some(axis)) => {
            let i = axis as usize;
            (spec_limits(spec), Some(AxisImpulse { motor: rj.data.motors[i].impulse, limit: rj.data.limits[i].impulse }))
        }
        _ => (spec_limits(spec), None),
    };
    let error = match entry {
        Some(e) => e.error.clone(),
        None => Some("not created yet: joints are created by physics.sync at Tick 490 (sim.step {\"ticks\": 1})".to_string()),
    };
    JointInfo {
        joint: j,
        kind: spec.kind_name().into(),
        a: spec.a,
        b: spec.b,
        active: rj.is_some(),
        error,
        position,
        velocity,
        limits,
        motor: spec.motor().cloned(),
        impulse,
        load: st.joint_load(j),
        anchors_world: anchors,
        contacts_enabled: spec.contacts_enabled,
    }
}

fn spec_limits(spec: &Joint) -> Option<[f32; 2]> {
    match &spec.kind {
        JointKind::Revolute { limits, .. } | JointKind::Prismatic { limits, .. } => *limits,
        JointKind::Rope { length, .. } => Some([0.0, *length]),
        JointKind::Fixed { .. } | JointKind::Spring { .. } => None,
    }
}

fn joint(app: &mut App, p: JointParams) -> Result<JointInfo, ApiError> {
    let spec = joint_component(&app.world, p.joint)?;
    sync_if_in_tick(app);
    Ok(joint_info(&app.world, p.joint, &spec))
}

fn joint_motor(app: &mut App, p: JointMotorParams) -> Result<JointInfo, ApiError> {
    let mut spec = joint_component(&app.world, p.joint)?;
    let any = p.target_vel.is_some()
        || p.target_pos.is_some()
        || p.stiffness.is_some()
        || p.damping.is_some()
        || p.max_force.is_some()
        || p.model.is_some();
    if p.remove && any {
        return Err(ApiError::invalid("physics.joint_motor: remove: true cannot be combined with motor fields")
            .hint("send {\"joint\": ..., \"remove\": true} alone to drop the motor"));
    }
    if !p.remove && !any {
        return Err(ApiError::invalid("physics.joint_motor: nothing to change").hint(
            "give target_vel, target_pos, stiffness, damping, max_force or model (or remove: true); read the joint with physics.joint",
        ));
    }
    let kind = spec.kind_name();
    let is_spring = matches!(spec.kind, JointKind::Spring { .. });
    let Some(slot) = spec.motor_mut() else {
        let hint = if is_spring {
            "a spring is driven by its own fields: change rest_length, stiffness or damping with entity.patch {\"entity\": <joint>, \"component\": \"physics.Joint\", \"pointer\": \"/kind/spring/rest_length\", \"value\": 0.5}; motors exist on revolute (rad/s) and prismatic (m/s) joints"
        } else {
            "motors exist on revolute (rad/s) and prismatic (m/s) joints"
        };
        return Err(
            ApiError::unsupported(format!("physics.joint_motor: joint {} is a {kind} joint, which has no motor axis", p.joint)).hint(hint)
        );
    };
    if p.remove {
        *slot = None;
    } else {
        let m = slot.get_or_insert_with(Default::default);
        if let Some(v) = p.target_vel {
            m.target_vel = v;
        }
        if let Some(v) = p.target_pos {
            m.target_pos = v;
        }
        if let Some(v) = p.stiffness {
            m.stiffness = v;
        }
        if let Some(v) = p.damping {
            m.damping = v;
        }
        if let Some(v) = p.max_force {
            m.max_force = Some(v);
        }
        if let Some(v) = p.model {
            m.model = v;
        }
    }
    app.world.insert(p.joint, spec.clone());
    sync::sync_world(&mut app.world);
    Ok(joint_info(&app.world, p.joint, &spec))
}

fn contacts(app: &mut App, p: ContactsParams) -> Result<ContactsResult, ApiError> {
    if p.limit == 0 {
        return Err(ApiError::invalid("physics.contacts: limit must be >= 1").hint("omit limit for the default (256)"));
    }
    sync_if_in_tick(app);
    if let Some(e) = p.entity {
        require_alive(&app.world, e)?;
        if app.world.resource::<PhysicsState>().body_handle(e).is_none() {
            return Err(no_body(&app.world, e));
        }
    }
    let st = app.world.resource::<PhysicsState>();
    let pw = &st.world;
    let live = |c: rp::ColliderHandle| pw.colliders.get(c).is_some();
    let mut out: Vec<ContactInfo> = Vec::new();
    let mut push = |c1: rp::ColliderHandle, c2: rp::ColliderHandle, sensor: bool| {
        let (Some(e1), Some(e2)) = (st.entity_of_collider(c1), st.entity_of_collider(c2)) else { return };
        // Orient: the requested entity first, else the smaller entity first.
        let (a, b, ca, cb) = match p.entity {
            Some(e) if e == e2 && e != e1 => (e2, e1, c2, c1),
            Some(e) if e != e1 => return,
            None if e2 < e1 => (e2, e1, c2, c1),
            _ => (e1, e2, c1, c2),
        };
        if sensor {
            out.push(ContactInfo { a, b, sensor, point: None, normal: None, impulse: 0.0, points: 0 });
        } else if let Some((point, normal, impulse, n)) = sync::contact_info(pw, ca, cb) {
            out.push(ContactInfo { a, b, sensor, point: Some(point), normal: Some(normal), impulse, points: n });
        }
    };
    for pair in pw.narrow_phase.contact_pairs() {
        if pair.has_any_active_contact() && live(pair.collider1) && live(pair.collider2) {
            push(pair.collider1, pair.collider2, false);
        }
    }
    if p.include_sensors {
        for (c1, c2, touching) in pw.narrow_phase.intersection_pairs() {
            if touching && live(c1) && live(c2) {
                push(c1, c2, true);
            }
        }
    }
    out.sort_by_key(|x| (x.a, x.b, x.sensor));
    let total = out.len();
    out.truncate(p.limit as usize);
    Ok(ContactsResult { contacts: out, count: total, truncated: total > p.limit as usize })
}

fn overlaps(app: &mut App, p: OverlapsParams) -> Result<OverlapsResult, ApiError> {
    if p.limit == 0 {
        return Err(ApiError::invalid("physics.overlaps: limit must be >= 1").hint("omit limit for the default (256)"));
    }
    sync_if_in_tick(app);
    if let Some(e) = p.entity {
        require_alive(&app.world, e)?;
        if app.world.resource::<PhysicsState>().body_handle(e).is_none() {
            return Err(no_body(&app.world, e));
        }
    }
    let st = app.world.resource::<PhysicsState>();
    let tolerance = layers::default_tolerance(&st);
    let min_depth = p.min_depth.unwrap_or(tolerance);
    let found = layers::overlaps(&st, p.entity, min_depth);
    let total = found.len();
    let list: Vec<_> = found.iter().take(p.limit as usize).map(|o| OverlapInfo { a: o.a, b: o.b, depth: o.depth }).collect();
    Ok(OverlapsResult {
        overlaps: list,
        count: total,
        deepest: found.first().map_or(0.0, |o| o.depth),
        min_depth,
        tolerance,
        truncated: total > p.limit as usize,
    })
}

fn body(app: &mut App, p: BodyParams) -> Result<BodyInfo, ApiError> {
    require_alive(&app.world, p.entity)?;
    sync_if_in_tick(app);
    let st = app.world.resource::<PhysicsState>();
    let Some(entry) = st.bodies.get(&p.entity) else {
        drop(st);
        return Err(no_body(&app.world, p.entity));
    };
    let Some(b) = st.world.bodies.get(entry.body) else {
        return Err(ApiError::internal(format!("physics.body: rapier body of {} is missing", p.entity))
            .hint("the physics world is inconsistent; report a bug. Despawning and respawning the entity rebuilds it"));
    };
    let mp = b.mass_properties().local_mprops;
    let collider = entry.collider.and_then(|ch| st.world.colliders.get(ch));
    let (status, message) = match &entry.col_state {
        ColState::None => ("none", None),
        ColState::Ready => ("ready", None),
        ColState::Pending(m) => ("pending", Some(m.clone())),
        ColState::Error(m) => ("error", Some(m.clone())),
    };
    let col = ColliderInfo {
        status: status.into(),
        message,
        handle: entry.collider.map(|h| raw(h.into_raw_parts())),
        sensor: collider.map(|c| c.is_sensor()),
        aabb: collider.map(|c| {
            let [min, max] = shapes::world_box(c.position(), c.shape());
            Aabb { min, max }
        }),
        mass: collider.map(|c| c.mass()),
        asset: asset_build_info(&app.world, p.entity, entry),
    };
    let (q_body, q_col) = quarantine_of(&st, entry);
    let quarantined = q_body || q_col;
    let joints: Vec<Entity> = st.joints.iter().filter(|(_, j)| j.spec.a == p.entity || j.spec.b == p.entity).map(|(e, _)| *e).collect();
    let rb = entry.rb.clone().unwrap_or(RigidBody { kind: BodyKind::Fixed, ..RigidBody::default() });
    Ok(BodyInfo {
        entity: p.entity,
        kind: kind_name(body_kind(b)).into(),
        implicit: entry.rb.is_none(),
        pos: p2(b.translation()),
        angle: b.rotation().angle(),
        rot: entry.pose.rot,
        linvel: p2(b.linvel()),
        angvel: b.angvel(),
        sleeping: b.is_sleeping(),
        enabled: b.is_enabled(),
        quarantined,
        quarantine_hint: quarantined.then(|| QUARANTINE_HINT.to_string()),
        mass: b.mass(),
        inertia: mp.principal_inertia(),
        center_of_mass: p2(b.center_of_mass()),
        local_center_of_mass: p2(mp.local_com),
        gravity_scale: b.gravity_scale(),
        linear_damping: rb.linear_damping,
        angular_damping: rb.angular_damping,
        ccd: rb.ccd,
        can_sleep: rb.can_sleep,
        lock_rotation: rb.lock_rotation,
        depth_layer: entry.layer,
        collider: col,
        mass_props: entry.mass.clone(),
        joints,
        handles: Handles { body: raw(entry.body.into_raw_parts()), collider: entry.collider.map(|h| raw(h.into_raw_parts())) },
    })
}

fn stats(app: &mut App, _: StatsParams) -> Result<StatsResult, ApiError> {
    sync_if_in_tick(app);
    let dt = app.world.resource::<Time>().dt;
    let st = app.world.resource::<PhysicsState>();
    let mut kinds = [0usize; 4];
    for (_, b) in st.world.bodies.iter() {
        kinds[body_kind(b) as usize] += 1;
    }
    let sleeping = st.world.bodies.iter().filter(|(_, b)| b.is_sleeping()).count();
    let mut pending = Vec::new();
    let mut col_errors = Vec::new();
    let mut quarantined = Vec::new();
    let mut stale = Vec::new();
    for (e, entry) in &st.bodies {
        match &entry.col_state {
            ColState::Pending(m) => pending.push(ColliderProblem { entity: *e, message: m.clone() }),
            ColState::Error(m) => col_errors.push(ColliderProblem { entity: *e, message: m.clone() }),
            _ => {}
        }
        let (q_body, q_col) = quarantine_of(&st, entry);
        if q_body || q_col {
            quarantined.push(Quarantined { entity: *e, body: q_body, collider: q_col });
        }
        if let Some(a) = asset_build_info(&app.world, *e, entry)
            && a["stale"] == json!(true)
        {
            stale.push(StaleCollider { entity: *e, asset: a });
        }
    }
    let joint_errors: Vec<_> =
        st.joints.iter().filter_map(|(e, j)| j.error.as_ref().map(|m| JointProblem { joint: *e, error: m.clone() })).collect();
    let contacts = st.world.narrow_phase.contact_pairs().filter(|p| p.has_any_active_contact()).count();
    let settings = app.world.try_resource::<Settings>().map(|s| s.clone());
    let ip = &st.world.integration_parameters;
    // `substeps` is read from the resource at every step: never pending.
    let applied = Settings { substeps: settings.as_ref().map_or(1, |s| s.substeps), ..Settings::from_params(ip) };
    let rt = app.world.runtime::<PhysicsRuntime>();
    let timing = rt.as_ref().map(|rt| {
        json!({
            "step_ms": {"last": rt.last_step_ms, "avg": rt.avg_step_ms, "max": rt.max_step_ms},
            "sync_ms": rt.last_sync_ms,
            "writeback_ms": rt.last_writeback_ms,
            "signals": {"last_step": rt.last_signals, "total": rt.total_signals},
        })
    });
    let settings_pending = settings.as_ref().is_some_and(|s| *s != applied);
    Ok(StatsResult {
        rapier: rapier2d::VERSION.into(),
        format: crate::STATE_FORMAT,
        steps: st.steps,
        dt,
        gravity: st.gravity(),
        bodies: st.world.bodies.len(),
        by_kind: ByKind { dynamic: kinds[0], fixed: kinds[1], kinematic_position: kinds[2], kinematic_velocity: kinds[3] },
        awake: st.world.islands.active_bodies().count(),
        sleeping,
        colliders: st.world.colliders.len(),
        joints: st.world.impulse_joints.len(),
        joint_entities: st.joints.len(),
        contact_pairs: contacts,
        pending_colliders: pending,
        collider_errors: col_errors,
        joint_errors,
        quarantined,
        stale_colliders: stale,
        rebuilt_from_components: st.rebuilt.is_some(),
        rebuild: st.rebuilt.as_ref().map(|o| json!({"format": o.format, "rapier": o.rapier, "pending": st.rebuild_pending})),
        settings,
        settings_pending,
        integration: Integration { applied, derived: Settings::derived_json(ip) },
        timing,
    })
}

fn debug_shapes(app: &mut App, p: DebugShapesParams) -> Result<DebugShapes, ApiError> {
    let region = match (p.min, p.max) {
        (None, None) => None,
        (Some(min), Some(max)) => {
            if min[0] > max[0] || min[1] > max[1] {
                return Err(ApiError::invalid(format!("physics.debug_shapes: min {min:?} must be <= max {max:?} on both axes"))
                    .hint("min is the lower-left corner, max the upper-right one"));
            }
            Some(rp::Aabb::new(v2(min), v2(max)))
        }
        _ => {
            return Err(ApiError::invalid("physics.debug_shapes: give both min and max, or neither")
                .hint("e.g. {\"min\": [-10, -10], \"max\": [10, 10]}; omit both for the whole world"));
        }
    };
    if p.limit == 0 {
        return Err(ApiError::invalid("physics.debug_shapes: limit must be >= 1").hint("omit limit for the default (4096)"));
    }
    sync_if_in_tick(app);
    let st = app.world.resource::<PhysicsState>();
    let f = Filter { mask: None, exclude: &[], sensors: true, depth: None };
    let mut shapes = Vec::new();
    let mut truncated = false;
    for (e, co, pose) in colliders(&st, &f) {
        if let Some(r) = &region
            && !world_aabb(&pose, co.shape()).intersects(r)
        {
            continue;
        }
        if shapes.len() >= p.limit as usize {
            truncated = true;
            break;
        }
        let parent = co.parent().and_then(|h| st.world.bodies.get(h));
        let mut outlines: Vec<Outline> = Vec::new();
        debug::outlines(co.shape(), &pose, &mut outlines);
        shapes.push(ShapeOutline {
            entity: e,
            body: parent.map(|b| kind_name(body_kind(b)).to_string()),
            sleeping: parent.is_some_and(|b| b.is_sleeping()),
            sensor: co.is_sensor(),
            outlines,
        });
    }
    let mut joints = Vec::new();
    if p.joints {
        for (je, entry) in &st.joints {
            let Some(rj) = entry.handle.and_then(|h| st.world.impulse_joints.get(h)) else { continue };
            let (Some(b1), Some(b2)) = (st.world.bodies.get(rj.body1()), st.world.bodies.get(rj.body2())) else { continue };
            let a = b1.position().transform_point(rj.data.local_frame1.translation);
            let b = b2.position().transform_point(rj.data.local_frame2.translation);
            if let Some(r) = &region
                && !r.contains_local_point(a)
                && !r.contains_local_point(b)
            {
                continue;
            }
            joints.push(JointOutline {
                joint: *je,
                kind: entry.spec.kind_name().into(),
                a: entry.spec.a,
                b: entry.spec.b,
                anchor_a: p2(a),
                anchor_b: p2(b),
                body_a: p2(b1.translation()),
                body_b: p2(b2.translation()),
            });
        }
    }
    let count = shapes.len();
    Ok(DebugShapes { shapes, joints, count, truncated })
}

// ------------------------------------------------------------------------------------ registry

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "physics.raycast",
        spec("physics", "Cast a ray; closest hit (or all hits) with entity, point, normal, distance")
            .returns::<RaycastResult>()
            .example(json!({"origin": [0.0, 10.0], "dir": [0.0, -1.0], "max_dist": 50.0})),
        raycast,
    );
    api.add(
        "physics.query_point",
        spec("physics", "Entities whose collider contains a world point").returns::<QueryResult>().example(json!({"point": [1.0, 0.5]})),
        query_point,
    );
    api.add(
        "physics.query_aabb",
        spec("physics", "Entities whose collider overlaps a world box")
            .returns::<QueryResult>()
            .example(json!({"min": [-2.0, 0.0], "max": [2.0, 3.0]})),
        query_aabb,
    );
    api.add(
        "physics.query_circle",
        spec("physics", "Colliders within a radius of a point, nearest first, with distance and depth layer")
            .returns::<CircleResult>()
            .example(json!({"center": [0.0, 1.0], "radius": 0.05, "depth_layer": 0})),
        query_circle,
    );
    api.add(
        "physics.snap_layer",
        spec("physics", "Move a body to another depth layer (to | delta) if nothing overlaps it there; reports what blocks it")
            .mutates()
            .returns::<SnapLayerResult>()
            .example(json!({"entity": "3v0", "delta": 1})),
        snap_layer,
    );
    api.add(
        "physics.apply_impulse",
        spec("physics", "Apply a linear (and/or angular) impulse to a dynamic body")
            .mutates()
            .returns::<VelocityResult>()
            .example(json!({"entity": "3v0", "impulse": [0.0, 5.0]})),
        apply_impulse,
    );
    api.add(
        "physics.set_velocity",
        spec("physics", "Set a body's linear and/or angular velocity")
            .mutates()
            .returns::<VelocityResult>()
            .example(json!({"entity": "3v0", "linvel": [2.0, 0.0]})),
        set_velocity,
    );
    api.add(
        "physics.set_gravity",
        spec("physics", "Set world gravity (m/s²); wakes sleeping bodies")
            .mutates()
            .returns::<GravityResult>()
            .example(json!({"gravity": [0.0, -9.81]})),
        set_gravity,
    );
    api.add(
        "physics.settings",
        spec("physics", "Read or set physics.Settings (length_unit, solver iterations, CCD substeps, ...); applied at once")
            .mutates()
            .returns::<SettingsResult>()
            .example(json!({"length_unit": 0.05, "num_solver_iterations": 8})),
        settings,
    );
    api.add(
        "physics.joint_motor",
        spec("physics", "Set or remove a revolute/prismatic joint motor (velocity or servo)")
            .mutates()
            .returns::<JointInfo>()
            .example(json!({"joint": "5v0", "target_vel": 3.0, "max_force": 500.0})),
        joint_motor,
    );
    api.add(
        "physics.joint",
        spec("physics", "Joint state: active, error, position/velocity along its axis, motor, anchors")
            .returns::<JointInfo>()
            .example(json!({"joint": "5v0"})),
        joint,
    );
    api.add(
        "physics.contacts",
        spec(
            "physics",
            "Touching pairs and sensor overlaps (all, or of one entity) as the last step found them: from the poses at its start, one step behind core.Transform2D",
        )
        .returns::<ContactsResult>()
            .example(json!({"entity": "3v0"})),
        contacts,
    );
    api.add(
        "physics.overlaps",
        spec(
            "physics",
            "Solid bodies stuck inside each other: pairs that overlap deeper than min_depth, deepest first, measured on the shapes now",
        )
        .returns::<OverlapsResult>()
        .example(json!({"min_depth": 0.001})),
        overlaps,
    );
    api.add(
        "physics.body",
        spec("physics", "Body state: kind, pose, velocity, mass, inertia, centre of mass, sleeping, collider status")
            .returns::<BodyInfo>()
            .example(json!({"entity": "3v0"})),
        body,
    );
    api.add(
        "physics.stats",
        spec("physics", "Physics counts, gravity, errors and step timings").host().returns::<StatsResult>().example(json!({})),
        stats,
    );
    api.add(
        "physics.debug_shapes",
        spec("physics", "World-space collider outlines (circles/polylines) and joint anchors for debug drawing")
            .returns::<DebugShapes>()
            .example(json!({"min": [-10.0, -10.0], "max": [10.0, 10.0]})),
        debug_shapes,
    );
}
