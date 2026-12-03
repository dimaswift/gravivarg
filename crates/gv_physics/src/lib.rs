//! # gv_physics — rapier2d, deterministic (native == wasm, bit for bit)
//!
//! **Status: stub.** To implement (docs/ARCHITECTURE.md §6, spike: physics-lua-determinism):
//! - Components (by NAME): `physics.RigidBody` (kind dynamic/fixed/kinematic, damping, ccd,
//!   gravity scale, initial velocity), `physics.Collider` (shape: circle/box/capsule/polygon/
//!   convex parts/asset `Collider2D`; density/friction/restitution; sensor; layer membership +
//!   filter; z slab), `physics.Joint` (revolute/prismatic/fixed between two entities; anchors;
//!   limits; motor velocity/position/max force), `physics.Velocity` (read/write linvel/angvel).
//! - `physics.World` resource (opaque, INSPECT=false): rapier sets + pipeline state serialized
//!   with snapshots (postcard via serde-serialize); restore → continuation is byte-exact.
//! - Systems: sync ECS→rapier (create/remove/teleport on external change) at Tick 490, step at
//!   Tick 500 with `core.Time.dt`, write back `core.Transform2D` + velocity at Tick 510, send
//!   `core::Signal` contact_begin/contact_end/sensor_enter/sensor_exit (data: other entity,
//!   point, normal, impulse).
//! - API: physics.raycast, physics.query_point, physics.query_aabb, physics.apply_impulse,
//!   physics.set_velocity, physics.set_gravity, physics.joint_motor, physics.contacts,
//!   physics.stats, physics.debug_shapes (for render debug overlay).
//!
//! CONTRACT: [`PhysicsPlugin`]; component NAMEs above once implemented.
#[derive(Default)]
pub struct PhysicsPlugin {}
impl gv_core::Plugin for PhysicsPlugin {
    fn name(&self) -> &'static str {
        "physics"
    }
    fn build(&self, _app: &mut gv_core::App) {
        log::debug!(target: "physics", "PhysicsPlugin: stub (not implemented yet)");
    }
}
