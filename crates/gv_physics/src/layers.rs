//! Depth layers (`physics.DepthLayer`): the plane of interaction of a body.
//!
//! A collider's layer is kept in the high bits of its rapier `user_data` (the low 64 bits are
//! the entity), so the pair filter needs no lookup outside rapier and the layer is part of the
//! serialized rapier world. Colliders with a layer enable rapier's pair-filter hooks;
//! [`LayerHooks`] drops a pair when both colliders have a layer and the layers differ. Colliders
//! without one (no `physics.DepthLayer`) are on every layer. The filter is a pure function of
//! the two `user_data` values, so it is deterministic.
//!
//! Queries here ([`circle_hits`], [`blockers`], [`overlap`]) test colliders at their current
//! poses in entity order, like the `physics.*` queries; they never sync or change state. The
//! `_at` forms test one body at a pose to try instead of where it is.
use crate::{
    shapes::v2,
    state::{BodyEntry, PhysicsState},
};
use gv_core::{Entity, Transform2D};
use rapier2d::parry;
use rapier2d::prelude as rp;
use rapier2d::prelude::{Pose, Vector};

/// Set in a collider's `user_data` when it has a depth layer.
const HAS_LAYER: u128 = 1 << 127;
const LAYER_SHIFT: u32 = 64;

/// rapier `user_data` of a collider: the entity in the low 64 bits, the depth layer above.
pub(crate) fn user_data(entity_bits: u64, layer: Option<i32>) -> u128 {
    let l = match layer {
        Some(i) => HAS_LAYER | ((i as u32 as u128) << LAYER_SHIFT),
        None => 0,
    };
    entity_bits as u128 | l
}

/// The depth layer stored in a collider's `user_data` (None = on every layer).
pub(crate) fn layer_of(user_data: u128) -> Option<i32> {
    (user_data & HAS_LAYER != 0).then_some((user_data >> LAYER_SHIFT) as u32 as i32)
}

/// Two colliders can touch as far as depth layers go: same layer, or one is on every layer.
pub(crate) fn layers_meet(a: Option<i32>, b: Option<i32>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

/// Hooks a collider needs: the pair filters when it has a layer.
pub(crate) fn hooks_for(layer: Option<i32>) -> rp::ActiveHooks {
    match layer {
        Some(_) => rp::ActiveHooks::FILTER_CONTACT_PAIRS | rp::ActiveHooks::FILTER_INTERSECTION_PAIR,
        None => rp::ActiveHooks::empty(),
    }
}

/// The pair filter passed to every physics step.
pub(crate) struct LayerHooks;

impl LayerHooks {
    fn meet(cx: &rp::PairFilterContext) -> bool {
        let layer = |h| cx.colliders.get(h).and_then(|c: &rp::Collider| layer_of(c.user_data));
        layers_meet(layer(cx.collider1), layer(cx.collider2))
    }
}

impl rp::PhysicsHooks for LayerHooks {
    fn filter_contact_pair(&self, cx: &rp::PairFilterContext) -> Option<rp::SolverFlags> {
        Self::meet(cx).then(rp::SolverFlags::default)
    }
    fn filter_intersection_pair(&self, cx: &rp::PairFilterContext) -> bool {
        Self::meet(cx)
    }
}

/// Put an existing collider on `layer`: its pairs are re-filtered at the next step, and the
/// bodies it touched are woken (what rested on it must fall once it is gone from their layer).
pub(crate) fn apply_layer(pw: &mut rp::PhysicsWorld, entry: &BodyEntry, entity_bits: u64, layer: Option<i32>) {
    let Some(ch) = entry.collider else { return };
    let touching: Vec<rp::RigidBodyHandle> = pw
        .narrow_phase
        .contact_pairs_with(ch)
        .filter(|p| p.has_any_active_contact())
        .flat_map(|p| [p.collider1, p.collider2])
        .filter_map(|c| pw.colliders.get(c).and_then(|c| c.parent()))
        .collect();
    if let Some(co) = pw.colliders.get_mut(ch) {
        co.user_data = user_data(entity_bits, layer);
        co.set_active_hooks(hooks_for(layer));
        // Re-setting the parent pose flags the collider as changed: rapier then runs a full
        // narrow-phase update of its pairs (and the filter) instead of skipping or recycling them.
        if let Some(p) = co.position_wrt_parent().copied() {
            co.set_position_wrt_parent(p);
        }
    }
    pw.wake_up(entry.body, true);
    for h in touching {
        pw.wake_up(h, true);
    }
}

/// Collider and current world pose of an entity's body, if it has both.
fn collider_of<'a>(st: &'a PhysicsState, entry: &BodyEntry) -> Option<(&'a rp::Collider, Pose)> {
    let co = st.world.colliders.get(entry.collider?)?;
    let body = st.world.bodies.get(entry.body)?;
    let local = co.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY);
    Some((co, *body.position() * local))
}

/// [`collider_of`] with the body at pose `at` instead of where it is, when given.
fn collider_at<'a>(st: &'a PhysicsState, entry: &BodyEntry, at: Option<&Transform2D>) -> Option<(&'a rp::Collider, Pose)> {
    let (co, pose) = collider_of(st, entry)?;
    let pose = match at {
        Some(t) => Pose::new(v2(t.pos), t.rot) * co.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY),
        None => pose,
    };
    Some((co, pose))
}

/// The depth layer of an entity's body as physics last applied it (None: on every layer, or the
/// entity has no body).
pub fn applied_layer(st: &PhysicsState, e: Entity) -> Option<i32> {
    st.bodies.get(&e).and_then(|b| b.layer)
}

/// One collider found by [`circle_hits`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircleHit {
    pub entity: Entity,
    /// Distance from the circle's centre to the collider (0 when the centre is inside it).
    pub distance: f32,
    pub sensor: bool,
    /// The collider's depth layer (None = on every layer).
    pub layer: Option<i32>,
}

/// What a circle query looks at.
#[derive(Clone, Copy, Debug, Default)]
pub struct CircleQuery<'a> {
    /// Only colliders on this depth layer, plus those on every layer (None: all layers).
    pub layer: Option<i32>,
    /// With `layer`: skip colliders that are on every layer.
    pub layered_only: bool,
    /// Only colliders whose category (`layer`) bits intersect this mask.
    pub mask: Option<u32>,
    pub exclude: &'a [Entity],
    pub sensors: bool,
}

/// Colliders within `radius` of `center` (world metres), in entity order.
pub fn circle_hits(st: &PhysicsState, center: [f32; 2], radius: f32, q: &CircleQuery) -> Vec<CircleHit> {
    let pt = v2(center);
    let mut out = Vec::new();
    for (e, entry) in st.bodies.iter() {
        let Some((co, pose)) = collider_of(st, entry) else { continue };
        let layer = layer_of(co.user_data);
        if !co.is_enabled()
            || (!q.sensors && co.is_sensor())
            || q.exclude.contains(e)
            || q.mask.is_some_and(|m| co.collision_groups().memberships.bits() & m == 0)
            || q.layer.is_some_and(|l| !layers_meet(Some(l), layer) || (q.layered_only && layer.is_none()))
        {
            continue;
        }
        // Cheap reject on the bounding box before the exact distance.
        let aabb = co.shape().compute_aabb(&pose);
        let d = (pt - aabb.center()).abs() - aabb.half_extents();
        if d.x > radius || d.y > radius {
            continue;
        }
        let distance = co.shape().distance_to_point(&pose, pt, true);
        if distance <= radius {
            out.push(CircleHit { entity: *e, distance, sensor: co.is_sensor(), layer });
        }
    }
    out
}

/// How deep two shapes overlap (0 = apart or just touching). Compounds are tested part by part.
fn penetration(p1: &Pose, s1: &dyn rp::Shape, p2: &Pose, s2: &dyn rp::Shape) -> f32 {
    if let Some(c) = s1.as_compound() {
        return c.shapes().iter().map(|(lp, s)| penetration(&(*p1 * *lp), &**s, p2, s2)).fold(0.0, f32::max);
    }
    if let Some(c) = s2.as_compound() {
        return c.shapes().iter().map(|(lp, s)| penetration(p1, s1, &(*p2 * *lp), &**s)).fold(0.0, f32::max);
    }
    match parry::query::contact(p1, s1, p2, s2, 0.0) {
        Ok(Some(c)) => (-c.dist).max(0.0),
        Ok(None) => 0.0,
        // Shape pairs without a contact query (polylines): any intersection counts as blocking.
        Err(_) => match parry::query::intersection_test(p1, s1, p2, s2) {
            Ok(r) if r.intersecting => f32::MAX,
            _ => 0.0,
        },
    }
}

/// Entities whose solid collider on depth layer `layer` overlaps `e`'s collider by more than
/// `tolerance` metres: what `e` would be pushed out of if it moved to that layer as it is.
/// Colliders on every layer are not counted (`e` meets them where it is; [`blockers_at`] with a
/// pose counts them). Category bits are respected, and
/// bodies joined to `e` with contacts disabled never block. Entity order.
pub fn blockers(st: &PhysicsState, e: Entity, layer: i32, tolerance: f32) -> Vec<Entity> {
    blockers_at(st, e, None, layer, tolerance)
}

/// [`blockers`] with `e`'s body at pose `at` instead of where it is, when given: what would
/// block it there (for trying poses without moving the body). At a pose to try, colliders on
/// every layer count too: the body meets them where it is, not where it would be put (a part
/// seated on a pin a little lower must not end up in the bench).
pub fn blockers_at(st: &PhysicsState, e: Entity, at: Option<&Transform2D>, layer: i32, tolerance: f32) -> Vec<Entity> {
    blocker_depths_at(st, e, at, layer, tolerance).into_iter().map(|(b, _)| b).collect()
}

/// [`blockers_at`] with how deep (metres, more than `tolerance`) each blocker and `e` would be
/// inside each other: for choosing the best of several poses. A pair of shapes without a depth
/// (polylines) that intersects counts as `f32::MAX`.
pub fn blocker_depths_at(st: &PhysicsState, e: Entity, at: Option<&Transform2D>, layer: i32, tolerance: f32) -> Vec<(Entity, f32)> {
    let Some(mine) = st.bodies.get(&e) else { return Vec::new() };
    let Some((co, pose)) = collider_at(st, mine, at) else { return Vec::new() };
    if co.is_sensor() || !co.is_enabled() {
        return Vec::new();
    }
    let aabb = co.shape().compute_aabb(&pose);
    let joined: Vec<rp::RigidBodyHandle> = st
        .world
        .impulse_joints
        .iter()
        .filter(|(_, j)| !j.data.contacts_enabled && (j.body1() == mine.body || j.body2() == mine.body))
        .map(|(_, j)| if j.body1() == mine.body { j.body2() } else { j.body1() })
        .collect();
    let mut out = Vec::new();
    for (other, entry) in st.bodies.iter() {
        if *other == e || joined.contains(&entry.body) {
            continue;
        }
        let Some((oc, opose)) = collider_of(st, entry) else { continue };
        let on = layer_of(oc.user_data);
        if oc.is_sensor()
            || !oc.is_enabled()
            || !(on == Some(layer) || (on.is_none() && at.is_some()))
            || !co.collision_groups().test(oc.collision_groups())
            || !aabb_overlap(&aabb, &oc.shape().compute_aabb(&opose))
        {
            continue;
        }
        let depth = penetration(&pose, co.shape(), &opose, oc.shape());
        if depth > tolerance {
            out.push((*other, depth));
        }
    }
    out
}

/// Whether the solid colliders of `a` and `b` overlap by more than `tolerance` metres, whatever
/// their layers and whatever joins them (category bits are respected). For a caller about to
/// remove the joint between the two: [`blockers`] never counts joined bodies.
pub fn overlap(st: &PhysicsState, a: Entity, b: Entity, tolerance: f32) -> bool {
    overlap_at(st, a, None, b, tolerance)
}

/// [`overlap`] with `a`'s body at pose `at` instead of where it is, when given.
pub fn overlap_at(st: &PhysicsState, a: Entity, at: Option<&Transform2D>, b: Entity, tolerance: f32) -> bool {
    overlap_depth_at(st, a, at, b) > tolerance
}

/// How deep (metres) the solid colliders of `a` (at pose `at`, when given) and `b` are inside
/// each other; 0 when they are apart or do not collide at all. See [`overlap`].
pub fn overlap_depth_at(st: &PhysicsState, a: Entity, at: Option<&Transform2D>, b: Entity) -> f32 {
    let (Some(ea), Some(eb)) = (st.bodies.get(&a), st.bodies.get(&b)) else { return 0.0 };
    let (Some((ca, pa)), Some((cb, pb))) = (collider_at(st, ea, at), collider_of(st, eb)) else { return 0.0 };
    let solid = |c: &rp::Collider| !c.is_sensor() && c.is_enabled();
    if a != b
        && solid(ca)
        && solid(cb)
        && ca.collision_groups().test(cb.collision_groups())
        && aabb_overlap(&ca.shape().compute_aabb(&pa), &cb.shape().compute_aabb(&pb))
    {
        penetration(&pa, ca.shape(), &pb, cb.shape())
    } else {
        0.0
    }
}

/// Two solid colliders that are inside each other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Overlap {
    pub a: Entity,
    pub b: Entity,
    /// How deep they overlap, metres.
    pub depth: f32,
}

/// Pairs of solid colliders that push each other apart (same depth layer or one of them on
/// every layer, category bits that meet, no joint with contacts disabled between them) and
/// overlap by more than `min_depth` metres, measured on the shapes where they are now, not
/// read from the solver: what is stuck inside what. With `only`, just the pairs of that entity
/// (it is then `a`). Deepest first, then entity order.
pub fn overlaps(st: &PhysicsState, only: Option<Entity>, min_depth: f32) -> Vec<Overlap> {
    struct Solid<'a> {
        e: Entity,
        body: rp::RigidBodyHandle,
        co: &'a rp::Collider,
        pose: Pose,
        aabb: rp::Aabb,
        fixed: bool,
    }
    let solids: Vec<Solid> = st
        .bodies
        .iter()
        .filter_map(|(e, entry)| {
            let (co, pose) = collider_of(st, entry)?;
            let fixed = st.world.bodies.get(entry.body).is_none_or(|b| b.is_fixed());
            (!co.is_sensor() && co.is_enabled()).then(|| Solid {
                e: *e,
                body: entry.body,
                co,
                pose,
                aabb: co.shape().compute_aabb(&pose),
                fixed,
            })
        })
        .collect();
    let apart: Vec<(rp::RigidBodyHandle, rp::RigidBodyHandle)> =
        st.world.impulse_joints.iter().filter(|(_, j)| !j.data.contacts_enabled).map(|(_, j)| (j.body1(), j.body2())).collect();
    let joined = |a: rp::RigidBodyHandle, b: rp::RigidBodyHandle| apart.iter().any(|p| *p == (a, b) || *p == (b, a));
    let mut out = Vec::new();
    for (i, a) in solids.iter().enumerate() {
        for b in &solids[i + 1..] {
            if only.is_some_and(|e| e != a.e && e != b.e) || (a.fixed && b.fixed) || !aabb_overlap(&a.aabb, &b.aabb) {
                continue;
            }
            if !layers_meet(layer_of(a.co.user_data), layer_of(b.co.user_data))
                || !a.co.collision_groups().test(b.co.collision_groups())
                || joined(a.body, b.body)
            {
                continue;
            }
            let depth = penetration(&a.pose, a.co.shape(), &b.pose, b.co.shape());
            if depth > min_depth {
                let (a, b) = if only == Some(b.e) { (b.e, a.e) } else { (a.e, b.e) };
                out.push(Overlap { a, b, depth });
            }
        }
    }
    out.sort_by(|x, y| y.depth.total_cmp(&x.depth).then((x.a, x.b).cmp(&(y.a, y.b))));
    out
}

fn aabb_overlap(a: &rp::Aabb, b: &rp::Aabb) -> bool {
    let sep: Vector = (a.center() - b.center()).abs() - (a.half_extents() + b.half_extents());
    sep.x <= 0.0 && sep.y <= 0.0
}

/// Penetration (m) below which [`blockers`] ignores an overlap by default: twice what the solver
/// tolerates between resting bodies, so parts that merely touch never block a snap.
pub fn default_tolerance(st: &PhysicsState) -> f32 {
    let p = &st.world.integration_parameters;
    2.0 * p.normalized_allowed_linear_error * p.length_unit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_data_keeps_entity_and_layer() {
        for layer in [None, Some(0), Some(1), Some(-1), Some(i32::MAX), Some(i32::MIN)] {
            let u = user_data(0xdead_beef_0123_4567, layer);
            assert_eq!(u as u64, 0xdead_beef_0123_4567);
            assert_eq!(layer_of(u), layer);
        }
        assert!(layers_meet(None, Some(3)) && layers_meet(Some(3), Some(3)) && layers_meet(None, None));
        assert!(!layers_meet(Some(3), Some(4)));
    }
}
