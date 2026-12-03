//! # gv_physics — rapier2d, deterministic (native == wasm, bit for bit)
//!
//! Plain-data components drive a rapier2d world that lives in the serialized `physics.World`
//! resource (docs/systems/physics.md has the full reference):
//!
//! - Components (by NAME): `physics.RigidBody`, `physics.Velocity`, `physics.Collider`,
//!   `physics.MassProps`, `physics.Joint` (on its own entity). See [`components`].
//! - Resource `physics.World` (opaque, INSPECT=false): rapier sets + pipeline state + entity maps,
//!   serialized with snapshots (postcard), so restore → continuation is byte-exact.
//! - Resource `physics.Settings` ([`Settings`]): rapier integration parameters (`length_unit`,
//!   solver iteration counts, CCD substeps, joint warm-start, contact recycling); applied to the
//!   rapier world by the sync system whenever they differ (also after restores/imports).
//! - Systems: `physics.sync` (Tick 490, ECS → rapier: create/update/remove, teleports, velocity
//!   writes), `physics.step` (Tick 500, `core.Time.dt`, contact/sensor `core::Signal`s to both
//!   entities), `physics.writeback` (Tick 510, `core.Transform2D` + `physics.Velocity`),
//!   `physics.post_restore` (PostRestore), `physics.prefetch` (Frame: requests collider assets).
//! - API (`physics.*`): raycast, query_point, query_aabb, apply_impulse, set_velocity,
//!   set_gravity, settings, joint_motor, joint, contacts, body, stats, debug_shapes.
//!
//! CONTRACT: [`PhysicsPlugin`]; component NAMEs `physics.RigidBody`, `physics.Velocity`,
//! `physics.Collider`, `physics.MassProps`, `physics.Joint`; resources `physics.World`,
//! `physics.Settings`.
//!
//! Determinism: every iteration is over sorted entity lists / BTreeMaps; rapier is built with
//! `enhanced-determinism` (libm math, no SIMD/parallelism); events are sorted canonically; the
//! step uses the fixed `core.Time.dt`. Nothing reads wall-clock time except perf counters.
pub mod api;
pub mod components;
mod debug;
pub mod settings;
mod shapes;
pub mod state;
mod sync;

pub use components::{
    BodyKind, Collider, DEFAULT_MOTOR_DAMPING, Joint, JointKind, MassMode, MassProps, Motor, MotorModel, RigidBody, Shape, Velocity,
};
pub use settings::Settings;
pub use state::{PhysicsRuntime, PhysicsState, STATE_FORMAT};
pub use sync::{step, sync_world, writeback};

use gv_core::{App, Plugin, Stage};

/// Tick order of the ECS → rapier sync system.
pub const ORDER_SYNC: i32 = 490;
/// Tick order of the physics step (also emits contact/sensor signals).
pub const ORDER_STEP: i32 = 500;
/// Tick order of the rapier → ECS write-back.
pub const ORDER_WRITEBACK: i32 = 510;

/// The physics plugin. Add it after gv_assets' plugin if colliders use `{"asset": {...}}` shapes.
#[derive(Default)]
pub struct PhysicsPlugin {}

impl Plugin for PhysicsPlugin {
    fn name(&self) -> &'static str {
        "physics"
    }
    fn build(&self, app: &mut App) {
        components::register(&mut app.world);
        app.world.register_resource::<PhysicsState>(
            "Opaque rapier2d world (bodies, colliders, joints, contacts, gravity) + entity maps; serialized with snapshots. Inspect with physics.stats/body/contacts/joint.",
        );
        app.world.register_resource::<Settings>(
            "rapier integration parameters: length_unit (typical object size, m; ~0.05 for cm CAD parts), num_solver_iterations, num_internal_pgs_iterations, num_internal_stabilization_iterations, max_ccd_substeps, warmstart_joints, contact_recycling. Applied at the next physics sync; physics.settings reads/sets it.",
        );
        app.world.insert_runtime(PhysicsRuntime::default());

        app.add_system(Stage::Tick, "physics.sync", ORDER_SYNC, |app| {
            let t0 = gv_core::perf::now();
            sync_world(&mut app.world);
            let ms = (gv_core::perf::now() - t0) * 1000.0;
            app.world.runtime_or_default::<PhysicsRuntime>().last_sync_ms = ms;
        });
        app.add_system(Stage::Tick, "physics.step", ORDER_STEP, step);
        app.add_system(Stage::Tick, "physics.writeback", ORDER_WRITEBACK, |app| {
            let t0 = gv_core::perf::now();
            writeback(&app.world);
            let ms = (gv_core::perf::now() - t0) * 1000.0;
            app.world.runtime_or_default::<PhysicsRuntime>().last_writeback_ms = ms;
        });
        app.add_system(Stage::PostRestore, "physics.post_restore", 0, post_restore);
        app.add_system(Stage::Frame, "physics.prefetch", 0, |app| prefetch_collider_assets(&app.world));

        api::register(app);
        log::debug!(target: "physics", "PhysicsPlugin built (rapier2d {})", rapier2d::VERSION);
    }
}

/// After a restore: reset timing stats (runtime only) and report a rebuilt world. The restored
/// `physics.World` already holds everything the simulation needs.
fn post_restore(app: &mut App) {
    let rebuilt = app.world.resource::<PhysicsState>().rebuilt.clone();
    {
        let mut rt = app.world.runtime_or_default::<PhysicsRuntime>();
        let cache = std::mem::take(&mut rt.asset_cache);
        *rt = PhysicsRuntime { asset_cache: cache, ..Default::default() };
    }
    if let Some(o) = rebuilt {
        log::warn!(
            target: "physics",
            "restored physics.World was written by format {}/rapier {} (this build: {}/{}): it is rebuilt from components at the next sync. Bodies keep their pose; only bodies with a physics.Velocity component keep their velocity (the others restart at rest); contacts, sleeping state and joint warm-start are reset. physics.stats.rebuild shows it",
            o.format,
            o.rapier,
            STATE_FORMAT,
            rapier2d::VERSION
        );
    }
}

/// Request every `{"asset": {...}}` collider shape with `Priority::Critical`, so the engine's
/// loading gate holds ticks until they are ready. Runs in the Frame stage (no simulation state
/// is touched); drivers may also call it right after spawning a scene, before the gate check.
pub fn prefetch_collider_assets(world: &gv_core::World) {
    let Some(mut assets) = world.runtime_mut::<gv_assets::Assets>() else { return };
    let cols = world.store::<Collider>();
    for e in cols.entities() {
        if let Some(Collider { shape: Shape::Asset { path }, .. }) = cols.get(*e) {
            // Errors (bad path) are reported by the sync system with entity context.
            let _ = assets.request(path, gv_assets::Priority::Critical);
        }
    }
}
