//! # gv_physics — rapier2d, deterministic (native == wasm, bit for bit)
//!
//! Plain-data components drive a rapier2d world that lives in the serialized `physics.World`
//! resource (docs/systems/physics.md has the full reference):
//!
//! - Components (by NAME): `physics.RigidBody`, `physics.Velocity`, `physics.Collider`,
//!   `physics.MassProps`, `physics.Joint` (on its own entity), `physics.DepthLayer` (the plane of
//!   interaction: bodies touch only within a layer, joints connect across). See [`components`]
//!   and [`layers`].
//! - Resource `physics.World` (opaque, INSPECT=false): rapier sets + pipeline state + entity maps,
//!   serialized with snapshots (postcard), so restore → continuation is byte-exact.
//! - Resource `physics.Settings` ([`Settings`]): rapier integration parameters (`length_unit`,
//!   solver iteration counts, CCD substeps, joint warm-start, contact recycling); applied to the
//!   rapier world by the sync system whenever they differ (also after restores/imports).
//! - Systems: `physics.sync` (Tick 490, ECS → rapier: create/update/remove, teleports, velocity
//!   writes), `physics.step` (Tick 500, `core.Time.dt`, contact/sensor `core::Signal`s to both
//!   entities, impacts, the load of every joint), `physics.writeback` (Tick 510, `core.Transform2D` +
//!   `physics.Velocity`), `physics.post_restore` (PostRestore); the "physics" prefetcher
//!   requests collider assets.
//! - Joint load: [`PhysicsState::joint_load`] is the force and torque a joint applied to its
//!   second body in the last tick ([`JointLoad`]; `physics.joint` shows it). It needs the
//!   vendored rapier (third_party/rapier2d/VENDORED.md). Joint kinds: revolute, prismatic,
//!   fixed, rope and spring ([`JointKind`]).
//! - Impacts: a collider with `impact_threshold` (newtons) reports every hit harder than that
//!   once, as the tick-local event [`Impact`] (`app.events::<Impact>()`, sorted by entity pair)
//!   and, with `impact_signal`, as the signal `impact` to its entity.
//! - World boxes: [`collider_box`] is the tight box a collider would take at a pose, without a
//!   body in the world (room for a prefab before it is spawned); `physics.body` reports the same
//!   box for a live collider.
//! - API (`physics.*`): raycast, query_point, query_aabb, query_circle, snap_layer, apply_impulse,
//!   set_velocity, set_gravity, settings, joint_motor, joint, contacts, body, stats, debug_shapes.
//!
//! CONTRACT: [`PhysicsPlugin`]; component NAMEs `physics.RigidBody`, `physics.Velocity`,
//! `physics.Collider`, `physics.MassProps`, `physics.Joint`, `physics.DepthLayer`; resources
//! `physics.World`, `physics.Settings`.
//!
//! Determinism: every iteration is over sorted entity lists / BTreeMaps; rapier is built with
//! `enhanced-determinism` (libm math, no parallelism; its 4-wide solver rows are per-lane IEEE
//! arithmetic on every target); events are sorted canonically; the step uses the fixed
//! `core.Time.dt`. Nothing reads wall-clock time except perf counters.
pub mod api;
pub mod components;
mod debug;
pub mod layers;
pub mod settings;
mod shapes;
pub mod state;
mod sync;

pub use components::{
    BodyKind, Collider, DEFAULT_MOTOR_DAMPING, DepthLayer, Joint, JointKind, MAX_IMPACT_THRESHOLD, MIN_SPRING_GAIN, MassMode, MassProps,
    Motor, MotorModel, RigidBody, Shape, Velocity,
};
pub use settings::Settings;
pub use shapes::{NoBox, collider_box};
pub use state::{JointLoad, MOVES_KEPT, Moves, PhysicsRuntime, PhysicsState, STATE_FORMAT, STATE_FORMAT_EDITS};
pub use sync::{Agreement, Impact, agreement, in_sync, step, sync_world, sync_written, writeback};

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
        app.add_event::<Impact>();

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
        // Requested before every gate check (API ticks, each tick of a batch, engine frames).
        app.add_prefetch("physics", |app| prefetch_collider_assets(&app.world));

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
    // Bodies the next sync creates from components (the whole world after a rebuild or when the
    // restored physics.World is empty, e.g. reset by a compact JSON import), and how many of them
    // restart at rest (no physics.Velocity to carry their velocity).
    let (to_build, at_rest) = {
        let st = app.world.resource::<PhysicsState>();
        let rbs = app.world.store::<RigidBody>();
        let vels = app.world.store::<Velocity>();
        let new: Vec<_> = rbs.iter().filter(|(e, _)| !st.bodies.contains_key(e)).collect();
        let at_rest = new.iter().filter(|(e, rb)| rb.kind != BodyKind::Fixed && !vels.contains(*e)).count();
        (new.len(), at_rest)
    };
    if let Some(o) = rebuilt {
        let msg = format!(
            "restored physics.World was written by format {}/rapier {} (this build: {}/{}): it is rebuilt from components at the next sync ({to_build} bodies). Bodies keep their pose; only bodies with a physics.Velocity component keep their velocity ({at_rest} restart at rest); contacts, sleeping state and joint warm-start are reset. physics.stats.rebuild shows it",
            o.format,
            o.rapier,
            STATE_FORMAT,
            rapier2d::VERSION
        );
        log::warn!(target: "physics", "{msg}");
        app.world.note_restore(msg);
    } else if to_build > 0 && app.world.resource::<PhysicsState>().body_entities().next().is_none() {
        app.world.note_restore(format!(
            "physics.World was restored empty: {to_build} bodies are rebuilt from components at the next sync. They keep their pose; {at_rest} without physics.Velocity restart at rest; contacts, sleeping state, joint warm-start and a non-default gravity are reset"
        ));
    }
}

/// Request every `{"asset": {...}}` collider shape with `Priority::Critical`, so the loading
/// gate holds ticks until they are ready (no simulation state is touched). Registered as the
/// "physics" prefetcher ([`gv_core::App::add_prefetch`]): it runs before API ticks, after every
/// tick of a batch, after restores and in engine frames. Loaded or failed assets are not re-read.
pub fn prefetch_collider_assets(world: &gv_core::World) {
    let cols = world.store::<Collider>();
    let mut paths: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for e in cols.entities() {
        if let Some(Collider { shape: Shape::Asset { path, .. }, .. }) = cols.get(*e) {
            paths.insert(path);
        }
    }
    if paths.is_empty() {
        return;
    }
    let Some(mut assets) = world.runtime_mut::<gv_assets::Assets>() else { return };
    for path in paths {
        // Errors (bad path) are reported by the sync system with entity context.
        let _ = assets.request(path, gv_assets::Priority::Critical);
    }
}
