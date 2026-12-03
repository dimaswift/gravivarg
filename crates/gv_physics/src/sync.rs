//! The three simulation systems: ECS → rapier sync (Tick 490), step (Tick 500), rapier → ECS
//! write-back (Tick 510), plus contact/sensor signals. All iteration is over sorted entity lists
//! or BTreeMaps, so rapier objects are created/updated in the same order on every platform.
use crate::{
    components::{BodyKind, Collider, Joint, JointKind, MassProps, Motor, MotorModel, RigidBody, Shape, Velocity},
    settings::Settings,
    shapes::{self, Built, v2},
    state::{BodyEntry, ColState, JointEntry, PhysicsRuntime, PhysicsState},
};
use gv_core::{App, Entity, Signal, Time, Transform2D, World, json};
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
    {
        let PhysicsState { world: pw, bodies, removed, .. } = &mut *st;
        let mut cx = Ctx { pw, removed };

        // Bodies whose entity died or lost all physics components (merge of two sorted lists).
        let mut i = 0;
        bodies.retain(|e, entry| {
            while i < ents.len() && ents[i] < *e {
                i += 1;
            }
            let keep = i < ents.len() && ents[i] == *e;
            if !keep {
                remove_body(&mut cx, *e, entry);
            }
            keep
        });

        let rbs = world.store::<RigidBody>();
        let cols = world.store::<Collider>();
        let masses = world.store::<MassProps>();
        let vels = world.store::<Velocity>();
        let mut tfs = world.store_mut::<Transform2D>();
        // Merge-join: `bodies` keys are now a sorted subset of the sorted `ents`.
        let mut created = Vec::new();
        let mut existing = bodies.iter_mut().peekable();
        for &e in &ents {
            let rb = rbs.get(e);
            let col = cols.get(e);
            let mass = masses.get(e);
            let vel = vels.get(e).copied();
            let entry = existing.next_if(|(k, _)| **k == e).map(|(_, v)| v);
            let Some(tf) = tfs.get_mut(e) else { continue };
            match entry {
                Some(entry) => update_body(&mut cx, world, e, entry, rb, col, mass, tf, vel),
                None => {
                    if !finite_tf(tf) {
                        log::error!(target: "physics", "entity {e}: core.Transform2D is not finite ({tf:?}); reset to the origin");
                        *tf = Transform2D::default();
                    }
                    created.push((e, create_body(&mut cx, world, e, rb, col, mass, *tf, vel)));
                }
            }
        }
        drop(existing);
        bodies.extend(created);
    }
    sync_joints(st, world);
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
    removed: &'a mut BTreeMap<(u32, u32), Entity>,
}

fn remove_body(cx: &mut Ctx, e: Entity, entry: &BodyEntry) {
    if let Some(ch) = entry.collider {
        cx.removed.insert(ch.into_raw_parts(), e);
    }
    cx.pw.remove_body(entry.body);
}

#[allow(clippy::too_many_arguments)]
fn create_body(
    cx: &mut Ctx,
    world: &World,
    e: Entity,
    rb: Option<&RigidBody>,
    col: Option<&Collider>,
    mass: Option<&MassProps>,
    tf: Transform2D,
    vel: Option<Velocity>,
) -> BodyEntry {
    let spec = rb_or_fixed(rb);
    let mut b = rp::RigidBodyBuilder::new(body_type(spec.kind))
        .pose(pose_of(&tf))
        .linear_damping(spec.linear_damping)
        .angular_damping(spec.angular_damping)
        .gravity_scale(spec.gravity_scale)
        .ccd_enabled(spec.ccd)
        .can_sleep(spec.can_sleep)
        .user_data(e.to_bits() as u128);
    if spec.lock_rotation {
        b = b.lock_rotations();
    }
    if let (Some(v), false) = (vel, spec.kind == BodyKind::Fixed) {
        b = b.linvel(v2(v.linvel)).angvel(v.angvel);
    }
    let h = cx.pw.insert_body(b);
    let angle = cx.pw.bodies[h].rotation().angle();
    let mut entry =
        BodyEntry { body: h, collider: None, rb: rb.cloned(), col: None, col_state: ColState::None, mass: None, pose: tf, angle, vel };
    let changed = sync_collider(cx, world, e, &mut entry, col, mass);
    if changed || mass.is_some() {
        apply_mass(cx, &mut entry, mass);
    }
    entry
}

#[allow(clippy::too_many_arguments)]
fn update_body(
    cx: &mut Ctx,
    world: &World,
    e: Entity,
    entry: &mut BodyEntry,
    rb: Option<&RigidBody>,
    col: Option<&Collider>,
    mass: Option<&MassProps>,
    tf: &mut Transform2D,
    vel: Option<Velocity>,
) {
    // RigidBody fields.
    if entry.rb.as_ref() != rb {
        let (old, new) = (rb_or_fixed(entry.rb.as_ref()), rb_or_fixed(rb));
        apply_rb_changes(&mut cx.pw.bodies[entry.body], &old, &new);
        entry.rb = rb.cloned();
    }
    // Collider (shape/material) and mass.
    // Asset shapes are retried while loading or failed (the asset may be inserted later).
    let retry = match (&entry.col_state, col) {
        (ColState::Pending(_), _) => true,
        (ColState::Error(_), Some(c)) => matches!(c.shape, Shape::Asset { .. }),
        _ => false,
    };
    let shape_changed = if entry.col.as_ref() != col || retry { sync_collider(cx, world, e, entry, col, mass) } else { false };
    if shape_changed || entry.mass.as_ref() != mass {
        apply_mass(cx, entry, mass);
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
        }
    }
    // External write of physics.Velocity.
    match (vel, entry.vel) {
        (Some(v), prev) if Some(v) != prev => {
            let body = &mut cx.pw.bodies[entry.body];
            if !body.is_fixed() {
                body.set_linvel(v2(v.linvel), true);
                body.set_angvel(v.angvel, true);
            }
            entry.vel = Some(v);
        }
        (None, Some(_)) => entry.vel = None,
        _ => {}
    }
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
    let Some(c) = col else {
        let had = entry.collider.take();
        if let Some(ch) = had {
            remove_collider(cx, ch, e);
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
    match shapes::build_shape(world, &c.shape) {
        Built::Ready(shape) => {
            if let Some(ch) = entry.collider.take() {
                remove_collider(cx, ch, e);
            }
            let b = shapes::collider_builder(c, shape, mass, e.to_bits());
            let ch = cx.pw.insert_collider(b, Some(entry.body));
            entry.collider = Some(ch);
            entry.col_state = ColState::Ready;
            true
        }
        Built::Pending(msg) => {
            let had = entry.collider.take();
            if let Some(ch) = had {
                remove_collider(cx, ch, e);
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
                remove_collider(cx, ch, e);
            }
            if spec_changed || entry.col_state != ColState::Error(msg.clone()) {
                log::warn!(target: "physics", "entity {e}: physics.Collider not built: {msg} (fix the component; physics.body shows the error)");
            }
            entry.col_state = ColState::Error(msg);
            had.is_some()
        }
    }
}

fn remove_collider(cx: &mut Ctx, ch: rp::ColliderHandle, e: Entity) {
    cx.removed.insert(ch.into_raw_parts(), e);
    cx.pw.remove_collider(ch);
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
        JointKind::Fixed { .. } => None,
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
            let len = (axis[0] * axis[0] + axis[1] * axis[1]).sqrt();
            if len.is_nan() || len <= 1e-6 {
                return Err(format!("prismatic axis must be a non-zero direction, got {axis:?}"));
            }
            let a = Vector::new(axis[0] / len, axis[1] / len);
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
    };
    g.contacts_enabled = spec.contacts_enabled;
    g.user_data = entity_bits as u128;
    Ok(g)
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
        let Some(spec) = joints.get(je) else { continue };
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
            continue;
        }
        let prev_handle = prev.and_then(|p| p.handle).filter(|h| st.world.impulse_joints.contains(*h));
        let prev_bodies = prev.and_then(|p| p.bodies);
        let prev_error = prev.and_then(|p| p.error.clone());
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
                let handle = match prev_handle {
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
                        h
                    }
                    other => {
                        if let Some(h) = other {
                            st.world.remove_impulse_joint(h);
                        }
                        st.world.insert_impulse_joint(a, b, g)
                    }
                };
                JointEntry { handle: Some(handle), spec: spec.clone(), bodies: Some((a, b)), error: None }
            }
            (result, _) => {
                let msg = result.err().unwrap_or_else(|| format!("joint {je}: bodies missing"));
                if let Some(h) = prev_handle {
                    st.world.remove_impulse_joint(h);
                }
                if prev_error.as_deref() != Some(msg.as_str()) {
                    log::warn!(target: "physics", "{msg}");
                }
                JointEntry { handle: None, spec: spec.clone(), bodies: None, error: Some(msg) }
            }
        };
        st.joints.insert(je, entry);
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

#[derive(Default)]
struct Collector(Mutex<Vec<RawEvent>>);

impl rp::EventHandler for Collector {
    fn handle_collision_event(&self, _: &rp::RigidBodySet, _: &rp::ColliderSet, ev: rp::CollisionEvent, _: Option<&rp::ContactPair>) {
        let r = match ev {
            rp::CollisionEvent::Started(c1, c2, flags) => RawEvent { c1, c2, started: true, flags },
            rp::CollisionEvent::Stopped(c1, c2, flags) => RawEvent { c1, c2, started: false, flags },
        };
        if let Ok(mut v) = self.0.lock() {
            v.push(r);
        }
    }
    fn handle_contact_force_event(&self, _: f32, _: &rp::RigidBodySet, _: &rp::ColliderSet, _: &rp::ContactPair, _: f32) {}
    fn handle_soft_body_tear_event(&self, _: &rp::SoftBodySet, _: &rp::SoftBodyTearEvent) {}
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

fn wants_signals(pw: &rp::PhysicsWorld, c: rp::ColliderHandle) -> bool {
    pw.colliders.get(c).is_none_or(|co| co.active_events().contains(rp::ActiveEvents::COLLISION_EVENTS))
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
            if !alive(me) || !wants_signals(&st.world, c) {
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

/// One physics step at `core.Time.dt`; emits contact/sensor signals.
pub fn step(app: &mut App) {
    let dt = app.world.resource::<Time>().dt;
    if !(dt.is_finite() && dt > 0.0) {
        log::error!(target: "physics", "core.Time.dt = {dt} is invalid; physics step skipped (use sim.set {{\"dt\": 0.016667}})");
        return;
    }
    let t0 = gv_core::perf::now();
    let collector = Collector::default();
    let (signals, quarantined, counts) = {
        let mut st = app.world.resource_mut::<PhysicsState>();
        st.world.integration_parameters.dt = dt;
        st.world.step_with_events(&(), &collector);
        st.steps += 1;
        let raw = collector.0.into_inner().unwrap_or_else(|p| p.into_inner());
        let sigs = make_signals(&st, raw, |e| app.world.is_alive(e));
        let q: Vec<Entity> = st.world.quarantine().bodies().iter().filter_map(|h| st.entity_of_body(*h)).collect();
        st.removed.clear();
        let counts =
            (st.world.bodies.len(), st.world.colliders.len(), st.world.impulse_joints.len(), st.world.islands.active_bodies().count());
        (sigs, q, counts)
    };
    if !quarantined.is_empty() {
        log::error!(target: "physics", "bodies of entities {quarantined:?} reached non-finite state and were disabled by rapier (check forces/impulses/teleports)");
    }
    let ms = (gv_core::perf::now() - t0) * 1000.0;
    let n = signals.len();
    for s in signals {
        app.send_event(s);
    }
    {
        let mut rt = app.world.runtime_or_default::<PhysicsRuntime>();
        rt.record_step(ms);
        rt.last_signals = n;
        rt.total_signals += n as u64;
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
    let mut st_ref = world.resource_mut::<PhysicsState>();
    let PhysicsState { world: pw, bodies, .. } = &mut *st_ref;
    let mut tfs = world.store_mut::<Transform2D>();
    let mut vels = world.store_mut::<Velocity>();
    for (e, entry) in bodies.iter_mut() {
        let Some(b) = pw.bodies.get(entry.body) else { continue };
        if b.is_fixed() {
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
        entry.pose = pose;
        entry.angle = a;
        if let Some(tf) = tfs.get_mut(*e) {
            *tf = pose;
        }
        if let Some(v) = vels.get_mut(*e) {
            let lv = b.linvel();
            let nv = Velocity { linvel: [lv.x, lv.y], angvel: b.angvel() };
            *v = nv;
            entry.vel = Some(nv);
        }
    }
}

/// Relative joint position: angle (revolute) or translation along the axis (prismatic).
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
        JointKind::Fixed { .. } => None,
    }
}
