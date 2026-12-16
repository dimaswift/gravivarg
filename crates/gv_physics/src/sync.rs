//! The three simulation systems: ECS → rapier sync (Tick 490), step (Tick 500), rapier → ECS
//! write-back (Tick 510), plus contact/sensor signals and impacts ([`Impact`]). All iteration is
//! over sorted entity lists or BTreeMaps, so rapier objects are created/updated in the same order
//! on every platform.
use crate::{
    components::{
        BodyKind, Collider, DepthLayer, Joint, JointKind, MIN_SPRING_GAIN, MassProps, Motor, MotorModel, RigidBody, Shape, Velocity,
    },
    layers,
    settings::{SUBSTEPS, Settings},
    shapes::{self, Built, v2},
    state::{BodyEntry, ColState, JointEntry, JointLoad, PhysicsRuntime, PhysicsState, RemovedCollider},
};
use gv_core::{App, Entity, Events, Serialize, Signal, Time, Transform2D, World, json};
use rapier2d::prelude as rp;
use rapier2d::prelude::{Pose, Rotation, Vector};
use std::{borrow::Cow, collections::BTreeMap, f32::consts::PI, sync::Mutex};

const TAU: f32 = 2.0 * PI;

fn body_type(k: BodyKind) -> rp::RigidBodyType {
    match k {
        BodyKind::Dynamic => rp::RigidBodyType::Dynamic,
        BodyKind::Fixed => rp::RigidBodyType::Fixed,
        BodyKind::KinematicPosition => rp::RigidBodyType::KinematicPositionBased,
        BodyKind::KinematicVelocity => rp::RigidBodyType::KinematicVelocityBased,
    }
}

/// The RigidBody spec of an entity: its component, or an implicit fixed body for collider-only.
fn rb_or_fixed(rb: Option<&RigidBody>) -> RigidBody {
    rb.cloned().unwrap_or(RigidBody { kind: BodyKind::Fixed, ..RigidBody::default() })
}

fn pose_of(t: &Transform2D) -> Pose {
    Pose::new(v2(t.pos), t.rot)
}

fn finite_tf(t: &Transform2D) -> bool {
    t.pos[0].is_finite() && t.pos[1].is_finite() && t.rot.is_finite()
}

/// Entities that need a physics body: have RigidBody or Collider. Sorted, unique.
fn body_candidates(world: &World) -> Vec<Entity> {
    let mut v: Vec<Entity> = world.store::<RigidBody>().entities().to_vec();
    v.extend_from_slice(world.store::<Collider>().entities());
    v.sort_unstable();
    v.dedup();
    v
}

/// The versions of the columns [`sync_world`] reads ([`World::store_version`]), core.Transform2D
/// first.
fn columns(world: &World) -> [u64; 7] {
    [
        world.store_version::<Transform2D>(),
        world.store_version::<Velocity>(),
        world.store_version::<RigidBody>(),
        world.store_version::<Collider>(),
        world.store_version::<MassProps>(),
        world.store_version::<DepthLayer>(),
        world.store_version::<Joint>(),
    ]
}

/// A moment at which the physics world agreed with the components it is built from: a
/// [`sync_world`] then would have done nothing. Taken by [`agreement`], for [`sync_written`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agreement([u64; 7]);

/// Some when the physics world agrees with the components: nothing [`sync_world`] reads was
/// written since it last ran, or since the [`writeback`] after it (which leaves them agreeing),
/// and no collider waits for its asset (a sync would try it again). None after a restore. The
/// core.Transform2D column is not compared: the caller vouches that no body's transform was
/// written since (a game system may write the transforms of entities that are not bodies, such
/// as markers that follow a joint, between the write-back and its own sync).
pub fn agreement(world: &World) -> Option<Agreement> {
    let agreed = world.runtime::<PhysicsRuntime>()?.agreed?;
    let now = columns(world);
    (agreed[1..] == now[1..]).then_some(Agreement(now))
}

/// Does the physics world agree with every column [`sync_world`] reads, core.Transform2D
/// included: would a [`sync_world`] now do nothing? For a reader between the write-back and the
/// next sync that cannot vouch for the transforms ([`agreement`] can be told to): true only when
/// nothing it reads was written since physics last agreed (a game system that wrote a marker's
/// transform makes it false too) and no collider waits for its asset. False after a restore.
pub fn in_sync(world: &World) -> bool {
    let agreed = world.runtime::<PhysicsRuntime>().and_then(|rt| rt.agreed);
    agreed.is_some_and(|a| a == columns(world)) && !world.resource::<PhysicsState>().rebuild_pending
}

/// What [`sync_world`] does after writes that, since `agreed` ([`agreement`]), were of the
/// core.Transform2D of `bodies` and the physics.Joint of `joints` and nothing else (a game system
/// that turns a few bodies and sets the rest angles of their joints): the same for those alone,
/// in the same order (by entity), so that what it costs grows with them, not with the world.
/// When `agreed` is None, or anything else it reads was written since (another column), it is
/// [`sync_world`]. Returns whether it was (false: only `bodies` and `joints` were brought in).
pub fn sync_written(world: &mut World, agreed: Option<Agreement>, bodies: &[Entity], joints: &[Entity]) -> bool {
    let now = columns(world);
    let only = agreed.is_some_and(|a| a.0[1..6] == now[1..6]) && !world.resource::<PhysicsState>().rebuild_pending;
    if !only {
        sync_world(world);
        return true;
    }
    let mut bodies = bodies.to_vec();
    bodies.sort_unstable();
    bodies.dedup();
    let mut joints = joints.to_vec();
    joints.sort_unstable();
    joints.dedup();
    let world: &World = world;
    let mut st_ref = world.resource_mut::<PhysicsState>();
    let st = &mut *st_ref;
    apply_settings(st, world);
    let moved;
    {
        let PhysicsState { world: pw, bodies: entries, removed, .. } = &mut *st;
        let mut cx = Ctx { pw, removed, moved: Vec::new() };
        let rbs = world.store::<RigidBody>();
        let cols = world.store::<Collider>();
        let masses = world.store::<MassProps>();
        let layers = world.store::<DepthLayer>();
        // Read: velocities are written back only where the sync must reset one (a fixed body),
        // so a sync that changes nothing leaves the column's write version alone.
        let vels = world.store::<Velocity>();
        let mut vel_writes = Vec::new();
        let mut tfs = world.store_mut::<Transform2D>();
        for &e in &bodies {
            let (Some(entry), Some(tf)) = (entries.get_mut(&e), tfs.get_mut(e)) else { continue };
            let layer = layers.get(e).map(|l| l.index);
            let vel = vels.get(e).copied();
            if let Some(v) = update_body(&mut cx, world, e, entry, rbs.get(e), cols.get(e), masses.get(e), layer, tf, vel) {
                vel_writes.push((e, v));
            }
        }
        drop(vels);
        write_velocities(world, vel_writes);
        moved = cx.moved;
    }
    {
        let joints_store = world.store::<Joint>();
        for je in joints {
            sync_joint(st, &joints_store, je);
        }
    }
    if let Some(mut rt) = world.runtime_mut::<PhysicsRuntime>() {
        for e in moved {
            rt.moves.push(e);
        }
        rt.agreed = Some(columns(world));
    }
    false
}

/// ECS → rapier. Creates, updates and removes bodies/colliders/joints so rapier matches the
/// components; detects external writes of core.Transform2D (teleport) and physics.Velocity.
/// Idempotent: running it twice without component changes does nothing.
pub fn sync_world(world: &mut World) {
    let ents = body_candidates(world);
    let missing: Vec<Entity> = {
        let tfs = world.store::<Transform2D>();
        ents.iter().filter(|e| !tfs.contains(**e)).copied().collect()
    };
    for e in missing {
        // A removed transform comes back at the body's current pose (not a teleport to the origin).
        let pose = world.resource::<PhysicsState>().bodies.get(&e).map(|b| b.pose).unwrap_or_default();
        world.insert(e, pose);
    }
    let world: &World = world;
    let mut st_ref = world.resource_mut::<PhysicsState>();
    let st = &mut *st_ref;
    apply_settings(st, world);
    let rebuilding = std::mem::take(&mut st.rebuild_pending);
    let mut gone = Vec::new();
    let moved;
    {
        let PhysicsState { world: pw, bodies, removed, .. } = &mut *st;
        let mut cx = Ctx { pw, removed, moved: Vec::new() };

        // Bodies whose entity died or lost all physics components (merge of two sorted lists).
        let mut i = 0;
        bodies.retain(|e, entry| {
            while i < ents.len() && ents[i] < *e {
                i += 1;
            }
            let keep = i < ents.len() && ents[i] == *e;
            if !keep {
                remove_body(&mut cx, *e, entry);
                gone.push(*e);
            }
            keep
        });

        let rbs = world.store::<RigidBody>();
        let cols = world.store::<Collider>();
        let masses = world.store::<MassProps>();
        let layers = world.store::<DepthLayer>();
        // Read: velocities are written back only where the sync must reset one (a fixed body),
        // so a sync that changes nothing leaves the column's write version alone.
        let vels = world.store::<Velocity>();
        let mut vel_writes = Vec::new();
        let mut tfs = world.store_mut::<Transform2D>();
        // Entity order. A new body's entry is recorded right after its rapier body exists (before
        // its collider is built), so nothing that fails later can leave an untracked rapier body.
        for &e in &ents {
            let rb = rbs.get(e);
            let col = cols.get(e);
            let mass = masses.get(e);
            let layer = layers.get(e).map(|l| l.index);
            let Some(tf) = tfs.get_mut(e) else { continue };
            let vel = vels.get(e).copied();
            match bodies.get_mut(&e) {
                Some(entry) => {
                    if let Some(v) = update_body(&mut cx, world, e, entry, rb, col, mass, layer, tf, vel) {
                        vel_writes.push((e, v));
                    }
                }
                None => {
                    if !finite_tf(tf) {
                        log::error!(target: "physics", "entity {e}: core.Transform2D is not finite ({tf:?}); reset to the origin");
                        *tf = Transform2D::default();
                    }
                    let (entry, write) = new_body(&mut cx, e, rb, *tf, vel, layer);
                    if let Some(v) = write {
                        vel_writes.push((e, v));
                    }
                    let entry = bodies.entry(e).or_insert(entry);
                    build_new_body(&mut cx, world, e, entry, col, mass);
                    cx.moved.push(e);
                }
            }
        }
        drop(vels);
        write_velocities(world, vel_writes);
        remove_orphan_bodies(&mut cx, bodies);
        moved = std::mem::take(&mut cx.moved);
        if rebuilding {
            let still: usize = bodies.values().filter(|b| b.vel.is_none() && rb_or_fixed(b.rb.as_ref()).kind != BodyKind::Fixed).count();
            log::warn!(
                target: "physics",
                "physics.World rebuilt from components: {} bodies recreated at their core.Transform2D; {still} moving bodies without physics.Velocity restart at rest; contacts, sleep and joint warm-start reset",
                bodies.len()
            );
        }
    }
    if !(gone.is_empty() && moved.is_empty())
        && let Some(mut rt) = world.runtime_mut::<PhysicsRuntime>()
    {
        for e in gone {
            rt.asset_builds.remove(&e);
            rt.moves.push(e);
        }
        for e in moved {
            rt.moves.push(e);
        }
    }
    sync_joints(st, world);
    // They agree now ([`agreement`]), unless a collider waits for its asset.
    let waiting = st.bodies.values().any(|b| matches!(b.col_state, ColState::Pending(_) | ColState::Error(_)));
    if let Some(mut rt) = world.runtime_mut::<PhysicsRuntime>() {
        rt.agreed = (!waiting).then(|| columns(world));
    }
}

/// Remove rapier bodies that no [`BodyEntry`] owns. None exist in a consistent world; older
/// builds could leave some behind when shape building panicked mid-sync (they would collide
/// invisibly and live on in snapshots). Cheap when consistent (one length comparison).
fn remove_orphan_bodies(cx: &mut Ctx, bodies: &BTreeMap<Entity, BodyEntry>) {
    if cx.pw.bodies.len() == bodies.len() {
        return;
    }
    let owned: std::collections::BTreeSet<(u32, u32)> = bodies.values().map(|b| b.body.into_raw_parts()).collect();
    let orphans: Vec<rp::RigidBodyHandle> = cx.pw.bodies.iter().map(|(h, _)| h).filter(|h| !owned.contains(&h.into_raw_parts())).collect();
    if orphans.is_empty() {
        return;
    }
    log::error!(
        target: "physics",
        "removed {} rapier bodies that belonged to no entity (left behind by an earlier failed sync); physics.stats.bodies counts entities again",
        orphans.len()
    );
    for h in orphans {
        cx.pw.remove_body(h);
    }
}

/// `physics.Settings` → rapier `IntegrationParameters`, whenever they differ (first sync, after an
/// edit, after a restore/import of a world written with other settings). A change wakes every
/// body: sleep thresholds scale with `length_unit`, and new solver settings should act at once.
/// Pure assignments in a fixed order, so it is deterministic. Without the resource (a bare
/// world in a unit test) nothing changes.
fn apply_settings(st: &mut PhysicsState, world: &World) {
    let Some(settings) = world.try_resource::<Settings>() else { return };
    if settings.apply(&mut st.world.integration_parameters) {
        log::debug!(target: "physics", "physics.Settings applied: {:?}", *settings);
        st.world.wake_up_all(true);
    }
}

/// The parts of [`PhysicsState`] the per-body sync mutates (disjoint from `bodies`, so entries are
/// updated in place).
struct Ctx<'a> {
    pw: &'a mut rp::PhysicsWorld,
    removed: &'a mut BTreeMap<(u32, u32), RemovedCollider>,
    /// Bodies whose solid box may have changed ([`crate::Moves`]): made, teleported, given
    /// another collider, re-enabled.
    moved: Vec<Entity>,
}

/// Does a collider built from this component value send contact/sensor signals
/// (`physics.Collider.signals`)? Asked of the component, not of rapier's event flags: a
/// collider with an impact threshold reports its contacts to rapier either way
/// (`shapes::active_events`).
fn spec_signals(col: Option<&Collider>) -> bool {
    col.is_none_or(|c| c.signals)
}

fn remove_body(cx: &mut Ctx, e: Entity, entry: &BodyEntry) {
    if let Some(ch) = entry.collider {
        cx.removed.insert(ch.into_raw_parts(), RemovedCollider { entity: e, signals: spec_signals(entry.col.as_ref()) });
    }
    cx.pw.remove_body(entry.body);
}

/// Velocities the sync reset (`(entity, value)`), written into the column: borrowed for writing
/// only when there are any.
fn write_velocities(world: &World, writes: Vec<(Entity, Velocity)>) {
    if writes.is_empty() {
        return;
    }
    let mut vels = world.store_mut::<Velocity>();
    for (e, v) in writes {
        if let Some(c) = vels.get_mut(e) {
            *c = v;
        }
    }
}

/// Insert the rapier body of a new entry (no collider yet; see [`build_new_body`]). A fixed body
/// does not move, so its `physics.Velocity` (if any) is zeroed like rapier's: the second value
/// is the velocity its component must be given, when it differs from what it holds.
fn new_body(
    cx: &mut Ctx,
    e: Entity,
    rb: Option<&RigidBody>,
    tf: Transform2D,
    vel: Option<Velocity>,
    layer: Option<i32>,
) -> (BodyEntry, Option<Velocity>) {
    let spec = rb_or_fixed(rb);
    let mut b = rp::RigidBodyBuilder::new(body_type(spec.kind))
        .pose(pose_of(&tf))
        .linear_damping(spec.linear_damping)
        .angular_damping(spec.angular_damping)
        .gravity_scale(spec.gravity_scale)
        .ccd_enabled(spec.ccd)
        .soft_ccd_prediction(spec.soft_ccd)
        .can_sleep(spec.can_sleep)
        .user_data(e.to_bits() as u128);
    if spec.lock_rotation {
        b = b.lock_rotations();
    }
    let mut write = None;
    let vel = match vel {
        Some(v) if spec.kind == BodyKind::Fixed => {
            if v != Velocity::default() {
                write = Some(Velocity::default());
            }
            Some(Velocity::default())
        }
        Some(v) => {
            b = b.linvel(v2(v.linvel)).angvel(v.angvel);
            Some(v)
        }
        None => None,
    };
    let h = cx.pw.insert_body(b);
    let angle = cx.pw.bodies[h].rotation().angle();
    (
        BodyEntry {
            body: h,
            collider: None,
            rb: rb.cloned(),
            col: None,
            col_state: ColState::None,
            mass: None,
            pose: tf,
            angle,
            vel,
            layer,
        },
        write,
    )
}

/// Collider and mass of a body just inserted by [`new_body`].
fn build_new_body(cx: &mut Ctx, world: &World, e: Entity, entry: &mut BodyEntry, col: Option<&Collider>, mass: Option<&MassProps>) {
    let changed = sync_collider(cx, world, e, entry, col, mass);
    if changed || mass.is_some() {
        apply_mass(cx, entry, mass);
    }
}

/// Bring a body's rapier body up to date with its components (what was written to them since
/// the last sync). Returns the velocity its `physics.Velocity` must be given (a fixed body's is
/// reset to zero), when it differs from what the component holds.
#[allow(clippy::too_many_arguments)]
fn update_body(
    cx: &mut Ctx,
    world: &World,
    e: Entity,
    entry: &mut BodyEntry,
    rb: Option<&RigidBody>,
    col: Option<&Collider>,
    mass: Option<&MassProps>,
    layer: Option<i32>,
    tf: &mut Transform2D,
    vel: Option<Velocity>,
) -> Option<Velocity> {
    // The velocity its component must be given (a body made fixed), when it differs.
    let mut write = None;
    // Any external edit of the entity's physics components (re-enables a quarantined body).
    let mut edited = false;
    // Depth layer: recorded first, so a collider (re)built below is created on it.
    let layer_changed = entry.layer != layer;
    entry.layer = layer;
    // RigidBody fields.
    if entry.rb.as_ref() != rb {
        let (old, new) = (rb_or_fixed(entry.rb.as_ref()), rb_or_fixed(rb));
        apply_rb_changes(&mut cx.pw.bodies[entry.body], &old, &new);
        entry.rb = rb.cloned();
        edited = true;
        if new.kind == BodyKind::Fixed && old.kind != BodyKind::Fixed {
            // rapier zeroed the velocity and write-back skips fixed bodies: zero the component too.
            if let Some(v) = vel {
                if v != Velocity::default() {
                    write = Some(Velocity::default());
                }
                entry.vel = Some(Velocity::default());
            }
        }
    }
    // Collider (shape/material) and mass.
    // Asset shapes are retried while loading or failed (the asset may be inserted later).
    let retry = match (&entry.col_state, col) {
        (ColState::Pending(_), _) => true,
        (ColState::Error(_), Some(c)) => matches!(c.shape, Shape::Asset { .. }),
        _ => false,
    };
    let col_edited = entry.col.as_ref() != col;
    edited |= col_edited;
    let shape_changed = if col_edited || retry { sync_collider(cx, world, e, entry, col, mass) } else { false };
    if col_edited || shape_changed {
        cx.moved.push(e);
    }
    if shape_changed || entry.mass.as_ref() != mass {
        edited |= entry.mass.as_ref() != mass;
        let h = entry.body;
        let com = |pw: &rp::PhysicsWorld| pw.bodies[h].mass_properties().local_mprops.local_com;
        let before = com(cx.pw);
        apply_mass(cx, entry, mass);
        if com(cx.pw) != before {
            refresh_contacts(cx, entry);
        }
    }
    if layer_changed {
        // A collider built just above already carries the layer; an existing one moves now.
        layers::apply_layer(cx.pw, entry, e.to_bits(), layer);
        edited = true;
    }
    // External write of core.Transform2D = teleport.
    if *tf != entry.pose {
        if !finite_tf(tf) {
            log::error!(target: "physics", "entity {e}: core.Transform2D set to a non-finite value {tf:?}; ignored (restored)");
            *tf = entry.pose;
        } else {
            let pose = pose_of(tf);
            let body = &mut cx.pw.bodies[entry.body];
            if body.body_type() == rp::RigidBodyType::KinematicPositionBased {
                body.set_next_kinematic_position(pose);
            } else {
                body.set_position(pose, true);
            }
            entry.pose = *tf;
            entry.angle = pose.rotation.angle();
            edited = true;
            cx.moved.push(e);
        }
    }
    // External write of physics.Velocity (a reset above counts as the value now).
    let vel = write.or(vel);
    match (vel, entry.vel) {
        (Some(v), prev) if Some(v) != prev => {
            let body = &mut cx.pw.bodies[entry.body];
            if !body.is_fixed() {
                body.set_linvel(v2(v.linvel), true);
                body.set_angvel(v.angvel, true);
                entry.vel = Some(v);
            } else {
                // A fixed body never moves: zero the component (as rapier's velocity is) rather
                // than keep a value that looks applied but is not.
                if v != Velocity::default() {
                    log::warn!(
                        target: "physics",
                        "entity {e}: physics.Velocity {v:?} written to a fixed body was reset to zero (fixed bodies do not move; make it physics.RigidBody {{\"kind\": \"dynamic\"}} or \"kinematic_velocity\" to move it)"
                    );
                }
                if v != Velocity::default() {
                    write = Some(Velocity::default());
                }
                entry.vel = Some(Velocity::default());
            }
            edited = true;
        }
        (None, Some(_)) => entry.vel = None,
        _ => {}
    }
    if edited {
        recover_quarantined(cx, e, entry);
    }
    write
}

/// rapier freezes recycled contacts' solver arms (contact point relative to the centre of mass)
/// and treats a mass-property change as safe for recycling, so a resting body would keep its old
/// centre of mass in every contact. Re-setting the collider's parent pose forces a full
/// narrow-phase update of its pairs.
fn refresh_contacts(cx: &mut Ctx, entry: &BodyEntry) {
    if let Some(co) = entry.collider.and_then(|ch| cx.pw.colliders.get_mut(ch))
        && let Some(p) = co.position_wrt_parent().copied()
    {
        co.set_position_wrt_parent(p);
    }
}

/// rapier disables a body (or collider) whose state became non-finite ("quarantine") and never
/// re-enables it. gv_physics never disables anything itself, so a disabled body/collider is a
/// quarantined one: an external edit of the entity's physics components re-enables it (at its
/// last finite pose). If its state is still invalid, rapier quarantines it again next step.
fn recover_quarantined(cx: &mut Ctx, e: Entity, entry: &BodyEntry) {
    let col_off = entry.collider.and_then(|ch| cx.pw.colliders.get(ch)).is_some_and(|co| !co.is_enabled());
    let body = &mut cx.pw.bodies[entry.body];
    if body.is_enabled() && !col_off {
        return;
    }
    if !body.position().is_finite() {
        let pose = pose_of(&entry.pose);
        if body.body_type() == rp::RigidBodyType::KinematicPositionBased {
            body.set_next_kinematic_position(pose);
        }
        body.set_position(pose, false);
    }
    body.set_enabled(true);
    body.wake_up(true);
    if let Some(co) = entry.collider.and_then(|ch| cx.pw.colliders.get_mut(ch)) {
        co.set_enabled(true);
    }
    cx.moved.push(e);
    log::info!(target: "physics", "entity {e}: re-enabled after rapier quarantined it (non-finite state); it is disabled again if the state is still invalid");
}

fn apply_rb_changes(b: &mut rp::RigidBody, old: &RigidBody, new: &RigidBody) {
    if old.kind != new.kind {
        b.set_body_type(body_type(new.kind), true);
    }
    if old.linear_damping != new.linear_damping {
        b.set_linear_damping(new.linear_damping);
    }
    if old.angular_damping != new.angular_damping {
        b.set_angular_damping(new.angular_damping);
    }
    if old.gravity_scale != new.gravity_scale {
        b.set_gravity_scale(new.gravity_scale, true);
    }
    if old.ccd != new.ccd {
        b.enable_ccd(new.ccd);
    }
    if old.soft_ccd != new.soft_ccd {
        b.set_soft_ccd_prediction(new.soft_ccd);
    }
    if old.can_sleep != new.can_sleep {
        let a = b.activation_mut();
        if new.can_sleep {
            a.normalized_linear_threshold = rp::RigidBodyActivation::default_normalized_linear_threshold();
            a.angular_threshold = rp::RigidBodyActivation::default_angular_threshold();
        } else {
            a.normalized_linear_threshold = -1.0;
            a.angular_threshold = -1.0;
        }
        b.wake_up(true);
    }
    if old.lock_rotation != new.lock_rotation {
        b.lock_rotations(new.lock_rotation, true);
    }
}

/// Bring the entity's rapier collider in line with `col`. Returns true when the collider was
/// created, rebuilt or removed (mass properties must be recomputed).
fn sync_collider(cx: &mut Ctx, world: &World, e: Entity, entry: &mut BodyEntry, col: Option<&Collider>, mass: Option<&MassProps>) -> bool {
    // Of the collider that exists now (built from the previous value of the component).
    let signals = spec_signals(entry.col.as_ref());
    let Some(c) = col else {
        let had = entry.collider.take();
        if let Some(ch) = had {
            remove_collider(cx, ch, e, signals);
            note_asset_build(world, e, None);
        }
        entry.col = None;
        entry.col_state = ColState::None;
        return had.is_some();
    };
    let rebuild = match (&entry.col, &entry.col_state) {
        (_, ColState::Pending(_) | ColState::Error(_)) | (None, _) => true,
        (Some(prev), _) => prev.shape != c.shape,
    };
    let spec_changed = entry.col.as_ref() != Some(c);
    entry.col = Some(c.clone());
    if !rebuild {
        if let Some(ch) = entry.collider
            && let Some(co) = cx.pw.colliders.get_mut(ch)
        {
            shapes::apply_collider_fields(co, c, mass);
            return true;
        }
        return false;
    }
    let built = shapes::build_shape(world, &c.shape);
    note_asset_build(world, e, matches!(built, Built::Ready(_)).then_some(&c.shape));
    match built {
        Built::Ready(shape) => {
            if let Some(ch) = entry.collider.take() {
                remove_collider(cx, ch, e, signals);
            }
            let b = shapes::collider_builder(c, shape, mass, e.to_bits(), entry.layer);
            let ch = cx.pw.insert_collider(b, Some(entry.body));
            entry.collider = Some(ch);
            entry.col_state = ColState::Ready;
            true
        }
        Built::Pending(msg) => {
            let had = entry.collider.take();
            if let Some(ch) = had {
                remove_collider(cx, ch, e, signals);
            }
            if !matches!(entry.col_state, ColState::Pending(_)) {
                log::debug!(target: "physics", "entity {e}: {msg}");
            }
            entry.col_state = ColState::Pending(msg);
            had.is_some()
        }
        Built::Error(msg) => {
            let had = entry.collider.take();
            if let Some(ch) = had {
                remove_collider(cx, ch, e, signals);
            }
            if spec_changed || entry.col_state != ColState::Error(msg.clone()) {
                log::warn!(target: "physics", "entity {e}: physics.Collider not built: {msg} (fix the component; physics.body shows the error)");
            }
            entry.col_state = ColState::Error(msg);
            had.is_some()
        }
    }
}

/// Remove a collider; `signals`: whether its entity asked for contact/sensor signals.
fn remove_collider(cx: &mut Ctx, ch: rp::ColliderHandle, e: Entity, signals: bool) {
    cx.removed.insert(ch.into_raw_parts(), RemovedCollider { entity: e, signals });
    cx.pw.remove_collider(ch);
}

/// Remember which asset generation an asset collider was built from (`shape` = the shape just
/// built, None = no asset collider now). Reporting only (stale colliders after a hot reload);
/// never read by the simulation.
fn note_asset_build(world: &World, e: Entity, shape: Option<&Shape>) {
    let build = match shape {
        Some(Shape::Asset { path, .. }) => gv_assets::AssetPath::parse(path).ok().map(|p| {
            let id = p.id();
            (id.0, world.runtime::<gv_assets::Assets>().map_or(0, |a| a.generation(id)))
        }),
        _ => None,
    };
    let Some(mut rt) = world.runtime_mut::<PhysicsRuntime>() else { return };
    match build {
        Some(b) => {
            rt.asset_builds.insert(e, b);
        }
        None => {
            rt.asset_builds.remove(&e);
        }
    }
}

/// Apply (or clear) MassProps and recompute the body's mass from its collider.
fn apply_mass(cx: &mut Ctx, entry: &mut BodyEntry, mass: Option<&MassProps>) {
    let unit = entry.collider.and_then(|ch| cx.pw.colliders.get(ch)).map(shapes::unit_mass_properties);
    if let (Some(ch), Some(c)) = (entry.collider, entry.col.as_ref())
        && let Some(co) = cx.pw.colliders.get_mut(ch)
    {
        co.set_density(shapes::effective_density(c, mass));
    }
    let props = match mass {
        Some(m) => shapes::mass_properties(m, unit),
        None => rp::MassProperties::default(),
    };
    let rp::PhysicsWorld { bodies, colliders, .. } = &mut *cx.pw;
    let body = &mut bodies[entry.body];
    body.set_additional_mass_properties(props, true);
    body.recompute_mass_properties_from_colliders(colliders);
    entry.mass = mass.cloned();
}

// ------------------------------------------------------------------------------------ joints

fn apply_motor(g: &mut rp::GenericJoint, axis: rp::JointAxis, m: &Motor) {
    g.set_motor(axis, m.target_pos, m.target_vel, m.stiffness, m.damping);
    g.set_motor_max_force(axis, m.max_force.unwrap_or(f32::MAX));
    g.set_motor_model(
        axis,
        match m.model {
            MotorModel::Acceleration => rp::MotorModel::AccelerationBased,
            MotorModel::Force => rp::MotorModel::ForceBased,
        },
    );
}

/// The joint's free axis (where limits and motors act).
pub(crate) fn joint_axis(spec: &Joint) -> Option<rp::JointAxis> {
    match spec.kind {
        JointKind::Revolute { .. } => Some(rp::JointAxis::AngX),
        JointKind::Prismatic { .. } => Some(rp::JointAxis::LinX),
        JointKind::Fixed { .. } | JointKind::Rope { .. } | JointKind::Spring { .. } => None,
    }
}

/// rapier joint data for a component value.
pub(crate) fn build_joint(spec: &Joint, entity_bits: u64) -> Result<rp::GenericJoint, String> {
    let mut g: rp::GenericJoint = match &spec.kind {
        JointKind::Revolute { anchor_a, anchor_b, limits, motor } => {
            let mut j = rp::RevoluteJointBuilder::new().local_anchor1(v2(*anchor_a)).local_anchor2(v2(*anchor_b));
            if let Some(l) = limits {
                j = j.limits(*l);
            }
            let mut g: rp::GenericJoint = j.into();
            if let Some(m) = motor {
                apply_motor(&mut g, rp::JointAxis::AngX, m);
            }
            g
        }
        JointKind::Prismatic { axis, anchor_a, anchor_b, limits, motor } => {
            let Some(a) = shapes::unit_dir(*axis, 1e-6) else {
                return Err(format!("prismatic axis must be a non-zero direction, got {axis:?}"));
            };
            let mut j = rp::PrismaticJointBuilder::new(a).local_anchor1(v2(*anchor_a)).local_anchor2(v2(*anchor_b));
            if let Some(l) = limits {
                j = j.limits(*l);
            }
            let mut g: rp::GenericJoint = j.into();
            if let Some(m) = motor {
                apply_motor(&mut g, rp::JointAxis::LinX, m);
            }
            g
        }
        JointKind::Fixed { anchor_a, anchor_b, angle } => {
            rp::FixedJointBuilder::new().local_frame1(Pose::new(v2(*anchor_a), *angle)).local_frame2(Pose::new(v2(*anchor_b), 0.0)).into()
        }
        JointKind::Rope { anchor_a, anchor_b, length } => {
            if !(length.is_finite() && *length > 0.0) {
                return Err(format!("rope length must be a positive number of metres, got {length}"));
            }
            rp::RopeJointBuilder::new(*length).local_anchor1(v2(*anchor_a)).local_anchor2(v2(*anchor_b)).into()
        }
        JointKind::Spring { anchor_a, anchor_b, rest_length, stiffness, damping } => {
            for (what, v) in [("rest_length", rest_length), ("stiffness", stiffness), ("damping", damping)] {
                if !(v.is_finite() && *v >= 0.0) {
                    return Err(format!("spring {what} must be a number >= 0, got {v}"));
                }
            }
            let mut g: rp::GenericJoint = rp::SpringJointBuilder::new(*rest_length, *stiffness, *damping)
                .local_anchor1(v2(*anchor_a))
                .local_anchor2(v2(*anchor_b))
                .into();
            if *stiffness < MIN_SPRING_GAIN && *damping < MIN_SPRING_GAIN {
                // rapier turns a force-based motor whose gains are (next to) zero into a rigid
                // lock of the distance (its soft-constraint terms become 1 / 0 = 0). A spring
                // without stiffness and damping applies no force: no motor row at all.
                g.motor_axes = rp::JointAxesMask::empty();
            }
            g
        }
    };
    g.contacts_enabled = spec.contacts_enabled;
    g.user_data = entity_bits as u128;
    Ok(g)
}

/// A joint the solver has no row for (no locked axis, no limit, no motor): a spring whose
/// stiffness and damping are both under [`MIN_SPRING_GAIN`]. It applies no force, rapier never
/// rewrites its applied impulse, so its load is zero and stays `solved: false`.
fn applies_nothing(g: &rp::GenericJoint) -> bool {
    g.locked_axes.is_empty() && g.limit_axes.is_empty() && g.motor_axes.is_empty()
}

fn sync_joints(st: &mut PhysicsState, world: &World) {
    let joints = world.store::<Joint>();
    // Removed joint components / despawned joint entities.
    let gone: Vec<Entity> = st.joints.keys().filter(|e| !joints.contains(**e)).copied().collect();
    for je in gone {
        if let Some(j) = st.joints.remove(&je)
            && let Some(h) = j.handle
        {
            st.world.remove_impulse_joint(h);
        }
    }
    let mut ents: Vec<Entity> = joints.entities().to_vec();
    ents.sort_unstable();
    for je in ents {
        sync_joint(st, &joints, je);
    }
}

/// The rapier joint of joint entity `je` made to match its physics.Joint (nothing when it does).
fn sync_joint(st: &mut PhysicsState, joints: &gv_core::Store<Joint>, je: Entity) {
    {
        let Some(spec) = joints.get(je) else { return };
        let ba = st.bodies.get(&spec.a).map(|b| b.body);
        let bb = st.bodies.get(&spec.b).map(|b| b.body);
        let bodies = match (ba, bb) {
            (Some(a), Some(b)) if spec.a != spec.b => Some((a, b)),
            _ => None,
        };
        let prev = st.joints.get(&je);
        let live = |h: Option<rp::ImpulseJointHandle>| h.is_some_and(|h| st.world.impulse_joints.contains(h));
        if let Some(p) = prev
            && p.spec == *spec
            && ((p.bodies == bodies && bodies.is_some() && live(p.handle)) || (bodies.is_none() && p.handle.is_none()))
        {
            return;
        }
        let prev_handle = prev.and_then(|p| p.handle).filter(|h| st.world.impulse_joints.contains(*h));
        let prev_bodies = prev.and_then(|p| p.bodies);
        let prev_error = prev.and_then(|p| p.error.clone());
        let prev_load = prev.map(|p| (p.load, p.seen));
        let result = match bodies {
            None if spec.a == spec.b => Err(format!("joint {je}: a and b are the same entity {}", spec.a)),
            None => {
                let missing: Vec<String> =
                    [(spec.a, ba), (spec.b, bb)].iter().filter(|(_, h)| h.is_none()).map(|(e, _)| e.to_string()).collect();
                Err(format!(
                    "joint {je}: entity {} has no physics body (needs physics.RigidBody or physics.Collider)",
                    missing.join(" and ")
                ))
            }
            Some(_) => build_joint(spec, je.to_bits()),
        };
        let entry = match (result, bodies) {
            (Ok(g), Some((a, b))) => {
                // The load read-out belongs to the rapier joint: kept when the joint is updated
                // in place, zero for a new one (whose applied-impulse stamp starts at 0).
                let (handle, (load, seen)) = match prev_handle {
                    Some(h) if prev_bodies == Some((a, b)) => {
                        // Same bodies: update in place, keeping warm-start impulses.
                        if let Some(j) = st.world.impulse_joints.get_mut(h, true) {
                            let mut g = g;
                            for i in 0..j.data.limits.len() {
                                g.limits[i].impulse = j.data.limits[i].impulse;
                                g.motors[i].impulse = j.data.motors[i].impulse;
                            }
                            j.data = g;
                        }
                        let (load, seen) = prev_load.unwrap_or_default();
                        // A joint without a row applies nothing and the solver never visits it
                        // again: the load it carried before the edit is not its load any more.
                        (h, if applies_nothing(&g) { (JointLoad::default(), seen) } else { (load, seen) })
                    }
                    other => {
                        if let Some(h) = other {
                            st.world.remove_impulse_joint(h);
                        }
                        (st.world.insert_impulse_joint(a, b, g), Default::default())
                    }
                };
                JointEntry { handle: Some(handle), spec: spec.clone(), bodies: Some((a, b)), error: None, load, seen }
            }
            (result, _) => {
                let msg = result.err().unwrap_or_else(|| format!("joint {je}: bodies missing"));
                if let Some(h) = prev_handle {
                    st.world.remove_impulse_joint(h);
                }
                if prev_error.as_deref() != Some(msg.as_str()) {
                    log::warn!(target: "physics", "{msg}");
                }
                JointEntry { handle: None, spec: spec.clone(), bodies: None, error: Some(msg), load: JointLoad::default(), seen: 0 }
            }
        };
        st.joints.insert(je, entry);
        st.loads_unsolved = false;
    }
}

// ------------------------------------------------------------------------------------ step

#[derive(Clone, Copy)]
struct RawEvent {
    c1: rp::ColliderHandle,
    c2: rp::ColliderHandle,
    started: bool,
    flags: rp::CollisionEventFlags,
}

/// An impact as rapier reported it, before its colliders are mapped to entities.
#[derive(Clone, Copy)]
struct RawImpact {
    c1: rp::ColliderHandle,
    c2: rp::ColliderHandle,
    point: Vector,
    /// World, unit, from `c1` to `c2`.
    normal: Vector,
    force: f32,
    impulse: f32,
}

/// What rapier reports during the rapier steps of one tick. rapier wants a `Sync` handler, hence
/// the mutexes; it calls it from one thread, in a fixed order.
#[derive(Default)]
struct Collector {
    events: Mutex<Vec<RawEvent>>,
    impacts: Mutex<Vec<RawImpact>>,
}

impl Collector {
    /// How many impacts the rapier steps so far reported.
    fn impact_count(&self) -> usize {
        self.impacts.lock().map_or(0, |v| v.len())
    }

    /// After a rapier step: the impulse it gave the pairs of the first `known` impacts (those of
    /// the tick's earlier steps) is added to them. A pair that stopped touching adds nothing.
    fn add_impulses(&self, pw: &rp::PhysicsWorld, known: usize) {
        let Ok(mut impacts) = self.impacts.lock() else { return };
        for i in impacts.iter_mut().take(known) {
            let more = pw.narrow_phase.contact_pair(i.c1, i.c2).map_or(0.0, |pair| pair_contact(pair, &pw.bodies).impulse);
            if more.is_finite() {
                i.impulse += more;
            }
        }
    }
}

impl rp::EventHandler for Collector {
    fn handle_collision_event(&self, _: &rp::RigidBodySet, _: &rp::ColliderSet, ev: rp::CollisionEvent, _: Option<&rp::ContactPair>) {
        let r = match ev {
            rp::CollisionEvent::Started(c1, c2, flags) => RawEvent { c1, c2, started: true, flags },
            rp::CollisionEvent::Stopped(c1, c2, flags) => RawEvent { c1, c2, started: false, flags },
        };
        if let Ok(mut v) = self.events.lock() {
            v.push(r);
        }
    }
    /// rapier calls this after every step for every pair whose normal force is above the pair's
    /// threshold (the lower of the two colliders'), and keeps per pair whether it already was
    /// in the step before. An impact is the step in which the force rose above it; a tick keeps
    /// the first one of a pair.
    fn handle_contact_force_event(&self, dt: f32, bodies: &rp::RigidBodySet, _: &rp::ColliderSet, pair: &rp::ContactPair, force: f32) {
        if !rp::ContactForceEvent::from_contact_pair(dt, pair, force).started {
            return;
        }
        let Ok(mut impacts) = self.impacts.lock() else { return };
        let (c1, c2) = (pair.collider1, pair.collider2);
        if impacts.iter().any(|i| (i.c1, i.c2) == (c1, c2) || (i.c1, i.c2) == (c2, c1)) {
            return;
        }
        let c = pair_contact(pair, bodies);
        // Nothing non-finite is published (a pair of bodies rapier is about to quarantine).
        if let (Some(point), Some(normal)) = (c.point, c.normal)
            && force.is_finite()
            && c.impulse.is_finite()
            && point.is_finite()
        {
            impacts.push(RawImpact { c1, c2, point, normal, force, impulse: c.impulse });
        }
    }
    fn handle_soft_body_tear_event(&self, _: &rp::SoftBodySet, _: &rp::SoftBodyTearEvent) {}
}

/// The contacts the solver worked on in the last rapier step, as one: see [`pair_contact`].
struct PairContact {
    /// Sum of their normal impulses, N·s.
    impulse: f32,
    /// Where the impulse acted: the contact points weighted by their impulses (their plain
    /// mean when no contact carried any). None without a contact.
    point: Option<Vector>,
    /// Unit direction of the summed impulse on the pair's second collider, world (the first
    /// contact normal when the impulses cancel out). None without a contact.
    normal: Option<Vector>,
}

/// Sum up the active contacts of a pair. Only the contacts the solver worked on count: a
/// manifold point it left out keeps the impulse of an earlier step.
fn pair_contact(pair: &rp::ContactPair, bodies: &rp::RigidBodySet) -> PairContact {
    let (mut impulse, mut n) = (0.0f32, 0usize);
    let (mut weighted, mut plain, mut push, mut first) = (Vector::ZERO, Vector::ZERO, Vector::ZERO, None);
    for m in pair.solver_manifolds() {
        for sc in &m.data.solver_contacts {
            let id = sc.contact_indices()[0] as usize;
            let j = m.points.get(id).map_or(0.0, |p| p.data.impulse);
            let (p1, p2) = m.data.solver_contact_world_points(sc, bodies);
            let p = (p1 + p2) * 0.5;
            impulse += j;
            weighted += p * j;
            plain += p;
            push += m.data.normal * j;
            n += 1;
        }
        if first.is_none() && !m.data.solver_contacts.is_empty() {
            first = Some(m.data.normal);
        }
    }
    if n == 0 {
        return PairContact { impulse: 0.0, point: None, normal: None };
    }
    let point = if impulse > 0.0 { weighted / impulse } else { plain / n as f32 };
    let len = push.length();
    let normal = if len.is_finite() && len > 0.0 { Some(push / len) } else { first };
    PairContact { impulse, point: Some(point), normal: normal.filter(|v| v.is_finite()) }
}

/// A hard contact: the normal force between the colliders of two entities rose above their
/// impact threshold (`physics.Collider.impact_threshold`; the lower one when both have one) in
/// this tick. Tick-local event (`app.events::<Impact>()`, read it after `physics.step`, Tick
/// 500); a pair gives at most one per tick, and the next only after its force fell back under
/// the threshold. In a tick they are ordered by `(a, b)`.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    /// The entity with the lower id of the two.
    pub a: Entity,
    /// The other entity.
    pub b: Entity,
    /// Where they hit, world [x, y] m: the contact points weighted by their impulses.
    pub point: [f32; 2],
    /// Unit normal of the hit, world, pointing from `a` to `b`.
    pub normal: [f32; 2],
    /// Normal force in newtons in the physics step where it rose above the threshold: that
    /// step's contact impulse divided by its length (`core.Time.dt` / `physics.Settings.substeps`).
    pub force: f32,
    /// Normal impulse in N·s the pair exchanged from that step to the end of the tick: the
    /// tick's part of the hit. For a body the hit stops within the tick that is about its mass
    /// × its change of speed. A slow hit can take two physics steps (braked in one, stopped
    /// in the next): when the tick ends between them the impact holds what its own tick took,
    /// and the rest gives no second impact.
    pub impulse: f32,
}

/// Map the tick's raw impacts to entities, oriented from the lower entity to the higher one and
/// ordered by the entity pair.
fn make_impacts(st: &PhysicsState, raw: Vec<RawImpact>) -> Vec<Impact> {
    let mut out: Vec<Impact> = raw
        .into_iter()
        .filter_map(|r| {
            let e1 = st.entity_of_collider(r.c1)?;
            let e2 = st.entity_of_collider(r.c2)?;
            let (a, b, n) = if e1 <= e2 { (e1, e2, r.normal) } else { (e2, e1, -r.normal) };
            Some(Impact { a, b, point: [r.point.x, r.point.y], normal: [n.x, n.y], force: r.force, impulse: r.impulse })
        })
        .collect();
    out.sort_by_key(|i| (i.a, i.b));
    out
}

/// The `impact` signals of the tick's impacts: one to each of the two entities whose collider
/// asked for it (`physics.Collider.impact_signal`), with the normal pointing to the other one.
fn impact_signals(st: &PhysicsState, impacts: &[Impact], alive: impl Fn(Entity) -> bool) -> Vec<Signal> {
    let asked = |e: Entity| st.bodies.get(&e).and_then(|b| b.col.as_ref()).is_some_and(|c| c.impact_signal);
    let mut out = Vec::new();
    for i in impacts {
        for (me, other, normal) in [(i.a, i.b, i.normal), (i.b, i.a, [-i.normal[0], -i.normal[1]])] {
            if alive(me) && asked(me) {
                out.push(Signal {
                    entity: me,
                    name: Cow::Borrowed("impact"),
                    data: json!({"other": other, "point": i.point, "normal": normal, "force": i.force, "impulse": i.impulse}),
                });
            }
        }
    }
    out
}

/// Contact point (world), normal (world, pointing from `c1` to `c2`) and total normal impulse.
pub(crate) fn contact_info(
    pw: &rp::PhysicsWorld,
    c1: rp::ColliderHandle,
    c2: rp::ColliderHandle,
) -> Option<([f32; 2], [f32; 2], f32, usize)> {
    let pair = pw.narrow_phase.contact_pair(c1, c2)?;
    let flip = pair.collider1 != c1;
    let mut sum = Vector::ZERO;
    let mut n = 0usize;
    let mut normal = Vector::ZERO;
    for m in pair.solver_manifolds() {
        for sc in &m.data.solver_contacts {
            let (p1, p2) = m.data.solver_contact_world_points(sc, &pw.bodies);
            sum += (p1 + p2) * 0.5;
            n += 1;
        }
        if normal == Vector::ZERO && !m.data.solver_contacts.is_empty() {
            normal = m.data.normal;
        }
    }
    if n == 0 {
        return None;
    }
    let p = sum / n as f32;
    let normal = if flip { -normal } else { normal };
    Some(([p.x, p.y], [normal.x, normal.y], pair.total_impulse_magnitude(), n))
}

/// `physics.Collider.signals` of a live collider, or of one removed since the last step.
fn wants_signals(st: &PhysicsState, c: rp::ColliderHandle) -> bool {
    match st.world.colliders.get(c) {
        Some(co) => match st.entity_of_collider(c).and_then(|e| st.bodies.get(&e)) {
            Some(entry) => spec_signals(entry.col.as_ref()),
            None => co.active_events().contains(rp::ActiveEvents::COLLISION_EVENTS),
        },
        None => st.removed.get(&c.into_raw_parts()).is_none_or(|r| r.signals),
    }
}

/// Turn raw rapier events into signals for both entities, in a canonical order (sorted by the
/// entity pair; rapier's order is kept within a pair).
fn make_signals(st: &PhysicsState, raw: Vec<RawEvent>, alive: impl Fn(Entity) -> bool) -> Vec<Signal> {
    let mut evs: Vec<(Entity, Entity, RawEvent)> = raw
        .into_iter()
        .filter_map(|r| {
            let e1 = st.entity_of_collider(r.c1)?;
            let e2 = st.entity_of_collider(r.c2)?;
            Some(if e1 <= e2 { (e1, e2, r) } else { (e2, e1, RawEvent { c1: r.c2, c2: r.c1, ..r }) })
        })
        .collect();
    evs.sort_by_key(|(a, b, _)| (*a, *b));
    let mut out = Vec::with_capacity(evs.len() * 2);
    for (e1, e2, r) in evs {
        let sensor = r.flags.contains(rp::CollisionEventFlags::SENSOR);
        let removed = r.flags.contains(rp::CollisionEventFlags::REMOVED);
        let name: &'static str = match (sensor, r.started) {
            (false, true) => "contact_begin",
            (false, false) => "contact_end",
            (true, true) => "sensor_enter",
            (true, false) => "sensor_exit",
        };
        let info = if sensor { None } else { contact_info(&st.world, r.c1, r.c2) };
        let (point, normal, impulse) = match info {
            Some((p, n, i, _)) => (json!(p), Some(n), i),
            None => (serde_json::Value::Null, None, 0.0),
        };
        for (me, other, c, flip) in [(e1, e2, r.c1, false), (e2, e1, r.c2, true)] {
            if !alive(me) || !wants_signals(st, c) {
                continue;
            }
            let n = normal.map(|n| if flip { json!([-n[0], -n[1]]) } else { json!(n) }).unwrap_or(serde_json::Value::Null);
            out.push(Signal {
                entity: me,
                name: Cow::Borrowed(name),
                data: json!({"other": other, "point": point, "normal": n, "impulse": impulse, "removed": removed}),
            });
        }
    }
    out
}

/// The pose a share `f` (0..=1) of the way from `a` to `b` (the rotation takes the short way).
fn pose_between(a: &Pose, b: &Pose, f: f32) -> Pose {
    let mut d = b.rotation.angle() - a.rotation.angle();
    if d > PI {
        d -= TAU;
    } else if d < -PI {
        d += TAU;
    }
    Pose::new(a.translation + (b.translation - a.translation) * f, a.rotation.angle() + d * f)
}

// ------------------------------------------------------------------------------------ joint load

/// One joint's load over a tick: the sum of what was measured after each rapier step.
struct LoadSample {
    /// rapier's applied-impulse stamp at the last sample ([`JointEntry::seen`]).
    seen: u32,
    force: Vector,
    torque: f32,
    /// rapier steps of this tick in which the joint was solved (and its numbers were finite).
    n: u32,
}

/// The samples of a tick: one per joint that exists in rapier, in entity order, and where
/// each one is by the index of its rapier handle.
struct Loads {
    samples: Vec<LoadSample>,
    /// Index into `samples` by `ImpulseJointHandle::into_raw_parts().0`; `u32::MAX` = none.
    slot: Vec<u32>,
}

/// From the point rapier's solver takes as the origin of the joint's second body to the
/// joint's anchor on that body, world axes. The origin is the body's centre of mass, or the
/// world origin for a fixed body (rapier writes the rows of a fixed side in world space):
/// `ImpulseJoint::applied.angular` is the angular impulse about that point. rapier computes
/// the same before a step (`ImpulseJoint::applied.arm`, the vendored patch).
fn joint_arm(pw: &rp::PhysicsWorld, j: &rp::ImpulseJoint) -> Option<Vector> {
    let b2 = pw.bodies.get(j.body2())?;
    let anchor = j.data.local_frame2.translation;
    Some(if b2.is_fixed() {
        b2.position().transform_point(anchor)
    } else {
        b2.position().rotation.transform_vector(anchor - b2.mass_properties().local_mprops.local_com)
    })
}

/// A sample for every joint that exists in rapier, in entity order.
fn begin_loads(st: &PhysicsState) -> Loads {
    let mut loads = Loads { samples: Vec::with_capacity(st.joints.len()), slot: Vec::new() };
    for (h, seen) in st.joints.values().filter_map(|j| Some((j.handle?, j.seen))) {
        let index = h.into_raw_parts().0 as usize;
        if loads.slot.len() <= index {
            loads.slot.resize(index + 1, u32::MAX);
        }
        loads.slot[index] = loads.samples.len() as u32;
        loads.samples.push(LoadSample { seen, force: Vector::ZERO, torque: 0.0, n: 0 });
    }
    loads
}

/// After a rapier step: add the wrench of every joint the solver worked on in it.
///
/// rapier leaves in `ImpulseJoint::applied` the impulse the joint gave its second body in the
/// last solver iteration of the step, `slice` seconds long, the joint's arm ([`joint_arm`])
/// as it was before the step, and a new stamp; a joint it did not solve (a body asleep, the
/// joint disabled) keeps its stamp. The torque is moved from the solver's origin of the body
/// to the joint's anchor: `τ_anchor = τ - arm × F`, with the arm where that last iteration saw
/// it, `late` of the way from before the step to after it.
///
/// The solver works only on joints of bodies that are awake when the step ends (it puts
/// bodies to sleep before it solves, never after), so only their joints are looked at: a
/// sleeping joint costs nothing here, and a tick in which no joint was solved builds no
/// samples at all.
fn sample_loads(st: &PhysicsState, loads: &mut Option<Loads>, slice: f32, late: f32) {
    let pw = &st.world;
    for body in pw.islands.active_bodies() {
        // A joint between two awake bodies comes twice; its stamp is known the second time.
        for (_, _, h, j) in pw.impulse_joints.attached_joints(body) {
            let applied = j.applied;
            let Some(loads) = (match loads {
                Some(loads) => Some(loads),
                // No joint was solved in this tick so far: the samples are built for the first.
                None => {
                    let seen = st.joints.get(&Entity::from_bits(j.data.user_data as u64)).filter(|e| e.handle == Some(h)).map(|e| e.seen);
                    if seen.is_none_or(|seen| seen == applied.stamp) {
                        continue;
                    }
                    Some(loads.insert(begin_loads(st)))
                }
            }) else {
                continue;
            };
            let slot = loads.slot.get(h.into_raw_parts().0 as usize).copied().unwrap_or(u32::MAX);
            let Some(s) = loads.samples.get_mut(slot as usize) else { continue };
            if applied.stamp == s.seen {
                continue;
            }
            s.seen = applied.stamp;
            let arm = match joint_arm(pw, j) {
                Some(after) if late > 0.0 => applied.arm + (after - applied.arm) * late,
                _ => applied.arm,
            };
            let force = applied.linear / slice;
            let torque = (applied.angular - (arm.x * applied.linear.y - arm.y * applied.linear.x)) / slice;
            if force.x.is_finite() && force.y.is_finite() && torque.is_finite() {
                s.force += force;
                s.torque += torque;
                s.n += 1;
            }
        }
    }
}

/// After the tick's last rapier step: the mean over the steps a joint was solved in becomes
/// its load. A joint that was not solved keeps its numbers and is marked so. Nothing
/// non-finite is stored.
fn store_loads(st: &mut PhysicsState, loads: Option<Loads>) {
    let unsolved = std::mem::replace(&mut st.loads_unsolved, loads.is_none());
    let entries = st.joints.values_mut().filter(|j| j.handle.is_some());
    let Some(loads) = loads else {
        // No joint was solved in this tick: they are marked so, once.
        if !unsolved {
            for entry in entries {
                entry.load.solved = false;
            }
        }
        return;
    };
    // The samples were made from these entries, in this order.
    for (entry, s) in entries.zip(loads.samples) {
        entry.seen = s.seen;
        let n = s.n as f32;
        let (force, torque) = (s.force / n, s.torque / n);
        if s.n > 0 && force.x.is_finite() && force.y.is_finite() && torque.is_finite() {
            entry.load = JointLoad { force: [force.x, force.y], torque, solved: true };
        } else {
            entry.load.solved = false;
        }
    }
}

/// The physics of one tick: `physics.Settings.substeps` rapier steps over `core.Time.dt` in
/// all; emits the contact/sensor signals of all of them (in step order within a pair), then
/// the tick's impacts ([`Impact`] events and `impact` signals), and measures the load of every
/// joint ([`JointLoad`]).
pub fn step(app: &mut App) {
    let dt = app.world.resource::<Time>().dt;
    if !(dt.is_finite() && dt > 0.0) {
        log::error!(target: "physics", "core.Time.dt = {dt} is invalid; physics step skipped (use sim.set {{\"dt\": 0.016667}})");
        return;
    }
    let substeps = app.world.try_resource::<Settings>().map_or(1, |s| s.substeps.clamp(SUBSTEPS.0, SUBSTEPS.1));
    let t0 = gv_core::perf::now();
    let collector = Collector::default();
    let (signals, impacts, quarantined, counts) = {
        let mut st = app.world.resource_mut::<PhysicsState>();
        st.world.integration_parameters.dt = dt / substeps as f32;
        // A kinematic-position body goes to its new pose over the whole tick, an equal share per
        // substep: left to rapier it would jump there in the first one, at `substeps` times the
        // speed, and push what it touches that much harder.
        let moving: Vec<(rp::RigidBodyHandle, Pose, Pose)> = if substeps > 1 {
            let kinematic = |b: &rp::RigidBody| b.body_type() == rp::RigidBodyType::KinematicPositionBased && b.is_enabled();
            st.world
                .bodies
                .iter()
                .filter(|(_, b)| kinematic(b) && b.position() != b.next_position())
                .map(|(h, b)| (h, *b.position(), *b.next_position()))
                .collect()
        } else {
            Vec::new()
        };
        // Joint loads: rapier reports the impulse of the last of its `num_solver_iterations`
        // solver iterations of a step, each `slice` seconds long (see `sample_loads`).
        let iterations = st.world.integration_parameters.num_solver_iterations.max(1) as f32;
        let slice = dt / substeps as f32 / iterations;
        let late = (iterations - 1.0) / iterations;
        let mut loads: Option<Loads> = None;
        // rapier reports what it quarantined per step: keep the reports of every substep.
        let mut q: Vec<Entity> = Vec::new();
        for i in 1..=substeps {
            for (h, from, to) in &moving {
                let pose = if i == substeps { *to } else { pose_between(from, to, i as f32 / substeps as f32) };
                st.world.bodies[*h].set_next_kinematic_position(pose);
            }
            let known_impacts = collector.impact_count();
            st.world.step_with_events(&layers::LayerHooks, &collector);
            collector.add_impulses(&st.world, known_impacts);
            sample_loads(&st, &mut loads, slice, late);
            let quarantine = st.world.quarantine();
            q.extend(quarantine.bodies().iter().filter_map(|h| st.entity_of_body(*h)));
            q.extend(quarantine.colliders().iter().filter_map(|h| st.entity_of_collider(*h)));
        }
        store_loads(&mut st, loads);
        st.world.integration_parameters.dt = dt;
        st.steps += substeps as u64;
        let raw = collector.events.into_inner().unwrap_or_else(|p| p.into_inner());
        let mut sigs = make_signals(&st, raw, |e| app.world.is_alive(e));
        let impacts = make_impacts(&st, collector.impacts.into_inner().unwrap_or_else(|p| p.into_inner()));
        sigs.extend(impact_signals(&st, &impacts, |e| app.world.is_alive(e)));
        q.sort_unstable();
        q.dedup();
        st.removed.clear();
        let counts =
            (st.world.bodies.len(), st.world.colliders.len(), st.world.impulse_joints.len(), st.world.islands.active_bodies().count());
        (sigs, impacts, q, counts)
    };
    if !quarantined.is_empty() {
        log::error!(
            target: "physics",
            "bodies/colliders of entities {quarantined:?} reached a non-finite state and were disabled by rapier (quarantine; physics.stats.quarantined lists them). Fix the cause (huge forces, impulses or velocities, extreme mass or density), then write any of the entity's physics components (e.g. teleport it via core.Transform2D) to re-enable it"
        );
    }
    let ms = (gv_core::perf::now() - t0) * 1000.0;
    let n = signals.len();
    for s in signals {
        app.send_event(s);
    }
    // Registered by PhysicsPlugin; a world stepped without the plugin has no queue for them.
    if !impacts.is_empty()
        && let Some(mut queue) = app.world.runtime_mut::<Events<Impact>>()
    {
        queue.0.extend(impacts);
    }
    {
        let mut rt = app.world.runtime_or_default::<PhysicsRuntime>();
        rt.record_step(ms);
        rt.last_signals = n;
        rt.total_signals += n as u64;
        // A quarantined collider is not solid any more ([`crate::Moves`]).
        for e in &quarantined {
            rt.moves.push(*e);
        }
    }
    app.perf.record_span("physics.step", ms / 1000.0);
    app.perf.gauge("physics.bodies", counts.0 as f64);
    app.perf.gauge("physics.colliders", counts.1 as f64);
    app.perf.gauge("physics.joints", counts.2 as f64);
    app.perf.gauge("physics.awake", counts.3 as f64);
}

/// rapier → ECS: write core.Transform2D (continuous `rot`: turns accumulate past ±π) and
/// physics.Velocity of every non-fixed body.
pub fn writeback(world: &World) {
    // What the columns were before it wrote them: when the physics world agreed with them, it
    // still does after ([`agreement`]).
    let before = columns(world);
    let mut st_ref = world.resource_mut::<PhysicsState>();
    let PhysicsState { world: pw, bodies, .. } = &mut *st_ref;
    let mut tfs = world.store_mut::<Transform2D>();
    // Velocities are read first and written only where they changed: a world at rest leaves
    // the column's write version alone.
    let vels = world.store::<Velocity>();
    let mut vel_writes: Vec<(Entity, Velocity)> = Vec::new();
    // What moved ([`crate::Moves`]); a world stepped without the plugin keeps no log.
    let mut rt = world.runtime_mut::<PhysicsRuntime>();
    for (e, entry) in bodies.iter_mut() {
        let Some(b) = pw.bodies.get(entry.body) else { continue };
        // A body rapier quarantined may hold a non-finite pose: keep the last finite one.
        if b.is_fixed() || !b.position().is_finite() {
            continue;
        }
        let t = b.translation();
        let a = b.rotation().angle();
        let mut d = a - entry.angle;
        if d > PI {
            d -= TAU;
        } else if d < -PI {
            d += TAU;
        }
        let pose = Transform2D { pos: [t.x, t.y], rot: entry.pose.rot + d };
        if pose != entry.pose
            && let Some(rt) = rt.as_deref_mut()
        {
            rt.moves.push(*e);
        }
        entry.pose = pose;
        entry.angle = a;
        if let Some(tf) = tfs.get_mut(*e) {
            *tf = pose;
        }
        if let Some(v) = vels.get(*e) {
            let lv = b.linvel();
            let nv = Velocity { linvel: [lv.x, lv.y], angvel: b.angvel() };
            if *v != nv {
                vel_writes.push((*e, nv));
            }
            entry.vel = Some(nv);
        }
    }
    drop(vels);
    if !vel_writes.is_empty() {
        let mut vels = world.store_mut::<Velocity>();
        for (e, nv) in vel_writes {
            if let Some(v) = vels.get_mut(e) {
                *v = nv;
            }
        }
    }
    if let Some(rt) = rt.as_deref_mut() {
        rt.agreed = (rt.agreed == Some(before)).then(|| columns(world));
    }
}

/// Relative joint position: angle (revolute), translation along the axis (prismatic) or the
/// distance between the anchors (rope, spring), with its rate.
pub(crate) fn joint_position(pw: &rp::PhysicsWorld, j: &rp::ImpulseJoint, spec: &Joint) -> Option<(f32, f32)> {
    let b1 = pw.bodies.get(j.body1())?;
    let b2 = pw.bodies.get(j.body2())?;
    match spec.kind {
        JointKind::Revolute { .. } => {
            let rot1: Rotation = *b1.rotation() * j.data.local_frame1.rotation;
            let rot2: Rotation = *b2.rotation() * j.data.local_frame2.rotation;
            let angle = (rot1.inverse() * rot2).angle();
            Some((angle, b2.angvel() - b1.angvel()))
        }
        JointKind::Prismatic { .. } => {
            let f1 = b1.position() * j.data.local_frame1;
            let f2 = b2.position() * j.data.local_frame2;
            let axis = f1.rotation.transform_vector(Vector::X);
            let p = (f2.translation - f1.translation).dot(axis);
            let v = (b2.velocity_at_point(f2.translation) - b1.velocity_at_point(f2.translation)).dot(axis);
            Some((p, v))
        }
        JointKind::Rope { .. } | JointKind::Spring { .. } => {
            let p1 = (b1.position() * j.data.local_frame1).translation;
            let p2 = (b2.position() * j.data.local_frame2).translation;
            let d = p2 - p1;
            let len = d.length();
            let v = b2.velocity_at_point(p2) - b1.velocity_at_point(p1);
            Some((len, if len > 1e-9 { v.dot(d / len) } else { 0.0 }))
        }
        JointKind::Fixed { .. } => None,
    }
}
