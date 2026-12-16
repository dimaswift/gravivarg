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
    shapes::{v2, world_box},
    state::{BodyEntry, PhysicsState},
};
use gv_core::{Entity, Transform2D};
use rapier2d::parry;
use rapier2d::prelude as rp;
use rapier2d::prelude::{Pose, Vector};
use std::collections::{BTreeMap, BTreeSet};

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

/// Has the body of `e` a joint in the physics world (any physics.Joint: a fastener, a pin, a
/// hand's grip, a rope's link)? What the joints of that one body cost, not the world's.
pub fn jointed(st: &PhysicsState, e: Entity) -> bool {
    st.bodies.get(&e).is_some_and(|b| st.world.impulse_joints.attached_joints(b.body).next().is_some())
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
    st.bodies.iter().filter_map(|(e, entry)| circle_hit(st, *e, entry, center, radius, q)).collect()
}

/// [`circle_hits`] among the bodies `among` alone (sorted by entity, as [`Boxes::near_point`]
/// gives them): what it would find of them, in entity order. With the bodies a [`Boxes`] up to
/// date with the world puts near the circle (its solid colliders) it is what [`circle_hits`]
/// finds without sensors, at the cost of what is near instead of the world.
pub fn circle_hits_among(st: &PhysicsState, center: [f32; 2], radius: f32, q: &CircleQuery, among: &[Entity]) -> Vec<CircleHit> {
    among.iter().filter_map(|e| circle_hit(st, *e, st.bodies.get(e)?, center, radius, q)).collect()
}

/// The hit of one body of [`circle_hits`], if it is one.
fn circle_hit(st: &PhysicsState, e: Entity, entry: &BodyEntry, center: [f32; 2], radius: f32, q: &CircleQuery) -> Option<CircleHit> {
    let (co, pose) = collider_of(st, entry)?;
    let layer = layer_of(co.user_data);
    if !co.is_enabled()
        || (!q.sensors && co.is_sensor())
        || q.exclude.contains(&e)
        || q.mask.is_some_and(|m| co.collision_groups().memberships.bits() & m == 0)
        || q.layer.is_some_and(|l| !layers_meet(Some(l), layer) || (q.layered_only && layer.is_none()))
    {
        return None;
    }
    // Cheap reject on the bounding box before the exact distance.
    let pt = v2(center);
    let aabb = co.shape().compute_aabb(&pose);
    let d = (pt - aabb.center()).abs() - aabb.half_extents();
    if d.x > radius || d.y > radius {
        return None;
    }
    let distance = co.shape().distance_to_point(&pose, pt, true);
    (distance <= radius).then_some(CircleHit { entity: e, distance, sensor: co.is_sensor(), layer })
}

/// How much further than `depth` a collider must reach into a box for [`box_hits`] to count it
/// by reach: a micron, so that a box exactly `depth` deep in a body (which the overlap depth
/// lets through) is not refused by rounding.
const REACH_SLACK: f32 = 1.0e-6;

/// Colliders a box would be inside by more than `depth` metres: half extents `half`, centred on
/// `center` and turned by `rot` (world). For the room a new box-shaped body needs: unlike a
/// circle around it, the box may rest on what it touches. Same filters as [`circle_hits`];
/// entity order.
///
/// "Inside by more than `depth`" is either of two measures. The first is the overlap depth
/// ([`penetration`]: how far the two would have to move apart). It is not always what it says:
/// the contact query gives a fraction of a millimetre for a box whose corner is millimetres
/// inside the finely faceted round end of a rod, and for a compound it is taken part by part
/// (each part alone may be easy to leave). So a collider also counts when it **reaches** more
/// than `depth` into the box: when the box without a rim of `depth` (and [`REACH_SLACK`]) still
/// overlaps it ([`part_overlaps`]). That is a statement about the body as a whole, and it
/// never says more than the true depth would: a point that far from every side of the box
/// cannot leave it by less.
pub fn box_hits(st: &PhysicsState, center: [f32; 2], half: [f32; 2], rot: f32, depth: f32, q: &CircleQuery) -> Vec<Entity> {
    let half = [half[0].abs(), half[1].abs()];
    let cuboid = rp::SharedShape::cuboid(half[0], half[1]);
    let pose = Pose::new(v2(center), rot);
    let aabb = cuboid.compute_aabb(&pose);
    // The box without its rim: nothing is left of a box thinner than two rims.
    let rim = depth.max(0.0) + REACH_SLACK;
    let core = (half[0] > rim && half[1] > rim).then(|| rp::SharedShape::cuboid(half[0] - rim, half[1] - rim));
    let mut out = Vec::new();
    for (e, entry) in st.bodies.iter() {
        let Some((co, cpose)) = collider_of(st, entry) else { continue };
        let layer = layer_of(co.user_data);
        if !co.is_enabled()
            || (!q.sensors && co.is_sensor())
            || q.exclude.contains(e)
            || q.mask.is_some_and(|m| co.collision_groups().memberships.bits() & m == 0)
            || q.layer.is_some_and(|l| !layers_meet(Some(l), layer) || (q.layered_only && layer.is_none()))
            || !aabb_overlap(&aabb, &co.shape().compute_aabb(&cpose))
        {
            continue;
        }
        let reached = || core.as_ref().is_some_and(|core| part_overlaps(&pose, &**core, &cpose, co.shape()));
        if penetration(&pose, &*cuboid, &cpose, co.shape()) > depth || reached() {
            out.push(*e);
        }
    }
    out
}

/// Does the convex `s1` overlap the collider shape `s2`? A compound is asked part by part,
/// which for this question is the same as the whole.
fn part_overlaps(p1: &Pose, s1: &dyn rp::Shape, p2: &Pose, s2: &dyn rp::Shape) -> bool {
    if let Some(c) = s2.as_compound() {
        return c.shapes().iter().any(|(lp, s)| part_overlaps(p1, s1, &(*p2 * *lp), &**s));
    }
    if penetration(p1, s1, p2, s2) > 0.0 {
        return true;
    }
    // An overlap the contact query finds no depth for. Between flat-sided shapes the
    // intersection test is exact and finds it; of a round one it says "meets" from a few
    // hundredths of a millimetre away (measured: up to 42 µm for a capsule of the workshop's
    // sizes), so a round shape is left to its depth.
    let flat = s2.as_convex_polygon().is_some() || s2.as_cuboid().is_some() || s2.as_triangle().is_some();
    flat && matches!(parry::query::intersection_test(p1, s1, p2, s2), Ok(r) if r.intersecting)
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
    depths_among(st, e, at, layer, tolerance, st.bodies.iter())
}

/// [`blocker_depths_at`] against the bodies of `among` only (sorted; others are not looked at):
/// the same answer when `among` holds every body whose box meets the box of `e`'s collider at
/// `at`, as [`Boxes::near`] with no margin gives them. For many checks in one edit (a sliding
/// move of a whole machine checks each of its bodies at each step of the way): each costs what
/// is near it, not the world.
pub fn blocker_depths_among(
    st: &PhysicsState,
    e: Entity,
    at: Option<&Transform2D>,
    layer: i32,
    tolerance: f32,
    among: &[Entity],
) -> Vec<(Entity, f32)> {
    depths_among(st, e, at, layer, tolerance, among.iter().filter_map(|o| st.bodies.get_key_value(o)))
}

/// The bodies a joint without contacts joins to `mine` (they never block each other): the
/// joints attached to it, not every joint of the world.
fn joined_to(st: &PhysicsState, mine: &BodyEntry) -> Vec<rp::RigidBodyHandle> {
    st.world
        .impulse_joints
        .attached_joints(mine.body)
        .filter(|(_, _, _, j)| !j.data.contacts_enabled)
        .map(|(_, _, _, j)| if j.body1() == mine.body { j.body2() } else { j.body1() })
        .collect()
}

fn depths_among<'a>(
    st: &'a PhysicsState,
    e: Entity,
    at: Option<&Transform2D>,
    layer: i32,
    tolerance: f32,
    others: impl Iterator<Item = (&'a Entity, &'a BodyEntry)>,
) -> Vec<(Entity, f32)> {
    let Some(mine) = st.bodies.get(&e) else { return Vec::new() };
    let Some((co, pose)) = collider_at(st, mine, at) else { return Vec::new() };
    if co.is_sensor() || !co.is_enabled() {
        return Vec::new();
    }
    let aabb = co.shape().compute_aabb(&pose);
    let joined = joined_to(st, mine);
    let mut out = Vec::new();
    for (other, entry) in others {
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

/// What a copy of `e`'s collider at pose `at` on depth layer `layer` would be inside by more
/// than `tolerance` (m), with how deep: every solid collider whose category bits meet its own
/// and whose layer meets `layer` (colliders on every layer count), `e` itself where it is
/// included, and none left out for a joint: a copy is joined to nothing yet. Entity order. A
/// pair of shapes without a depth (polylines) that intersects counts as `f32::MAX`.
pub fn copy_blockers_at(st: &PhysicsState, e: Entity, at: &Transform2D, layer: i32, tolerance: f32) -> Vec<(Entity, f32)> {
    let Some(mine) = st.bodies.get(&e) else { return Vec::new() };
    let Some((co, pose)) = collider_at(st, mine, Some(at)) else { return Vec::new() };
    if co.is_sensor() || !co.is_enabled() {
        return Vec::new();
    }
    let aabb = co.shape().compute_aabb(&pose);
    let mut out = Vec::new();
    for (other, entry) in st.bodies.iter() {
        let Some((oc, opose)) = collider_of(st, entry) else { continue };
        if oc.is_sensor()
            || !oc.is_enabled()
            || !layers_meet(Some(layer), layer_of(oc.user_data))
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

/// The bounding outline of `e`'s collider with the body at pose `at` (or where it is): the
/// bounding box of the collider turned with its body, cut down to the axis-aligned world box of
/// the shape. So a round part's outline does not grow as it turns and a turned bar's stays slim.
/// Convex, counter-clockwise, 3 to 8 corners in the world. None without a collider.
pub fn box_outline_at(st: &PhysicsState, e: Entity, at: Option<&Transform2D>) -> Option<Vec<[f32; 2]>> {
    let (_, outline) = box_of(st, st.bodies.get(&e)?, at)?;
    Some(outline)
}

fn box_of<'a>(st: &'a PhysicsState, entry: &BodyEntry, at: Option<&Transform2D>) -> Option<(&'a rp::Collider, Vec<[f32; 2]>)> {
    let (co, pose) = collider_at(st, entry, at)?;
    let a = co.shape().compute_local_aabb();
    let turned = [a.mins, Vector::new(a.maxs.x, a.mins.y), a.maxs, Vector::new(a.mins.x, a.maxs.y)].map(|p| {
        let w = pose.transform_point(p);
        [w.x, w.y]
    });
    let [lo, hi] = world_box(&pose, co.shape());
    let upright = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
    let cut = clip_convex(&turned, &upright);
    Some((co, if cut.len() >= 3 { cut } else { turned.to_vec() }))
}

fn finite(pts: &[[f32; 2]]) -> bool {
    pts.iter().all(|p| p[0].is_finite() && p[1].is_finite())
}

fn signed_area(pts: &[[f32; 2]]) -> f32 {
    let mut s = 0.0f32;
    for i in 0..pts.len() {
        let (p, q) = (pts[i], pts[(i + 1) % pts.len()]);
        s += p[0] * q[1] - q[0] * p[1];
    }
    s * 0.5
}

/// The part of convex polygon `a` inside convex polygon `b` (either way round; Sutherland-
/// Hodgman), without repeated corners. Empty when they share no area.
fn clip_convex(a: &[[f32; 2]], b: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let turn = signed_area(b);
    if !(finite(a) && finite(b)) || turn == 0.0 || signed_area(a) == 0.0 {
        return Vec::new();
    }
    let dir = turn.signum();
    let mut poly: Vec<[f32; 2]> = a.to_vec();
    for i in 0..b.len() {
        let (p0, p1) = (b[i], b[(i + 1) % b.len()]);
        let side = |q: [f32; 2]| dir * ((p1[0] - p0[0]) * (q[1] - p0[1]) - (p1[1] - p0[1]) * (q[0] - p0[0]));
        let input = std::mem::take(&mut poly);
        for j in 0..input.len() {
            let (cur, next) = (input[j], input[(j + 1) % input.len()]);
            let (sc, sn) = (side(cur), side(next));
            if sc >= 0.0 {
                poly.push(cur);
            }
            if (sc >= 0.0) != (sn >= 0.0) {
                let t = sc / (sc - sn);
                poly.push([cur[0] + (next[0] - cur[0]) * t, cur[1] + (next[1] - cur[1]) * t]);
            }
        }
        if poly.len() < 3 {
            return Vec::new();
        }
    }
    let same = |p: [f32; 2], q: [f32; 2]| (p[0] - q[0]).abs() <= 1e-6 && (p[1] - q[1]).abs() <= 1e-6;
    let mut out: Vec<[f32; 2]> = Vec::with_capacity(poly.len());
    for p in poly {
        if out.last().is_none_or(|q| !same(p, *q)) {
            out.push(p);
        }
    }
    while out.len() > 1 && same(out[0], out[out.len() - 1]) {
        out.pop();
    }
    if out.len() < 3 || signed_area(&out) == 0.0 { Vec::new() } else { out }
}

/// How deep two convex polygons (corners in order, e.g. [`box_outline_at`]) are inside each
/// other: their overlap along the edge normal that separates them most (separating axes).
/// 0 when they do not overlap; a degenerate or non-finite polygon overlaps nothing.
pub fn box_depth(a: &[[f32; 2]], b: &[[f32; 2]]) -> f32 {
    if !(finite(a) && finite(b)) || a.len() < 3 || b.len() < 3 {
        return 0.0;
    }
    let mut depth = f32::MAX;
    for poly in [a, b] {
        for i in 0..poly.len() {
            let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
            let (ex, ey) = (q[0] - p[0], q[1] - p[1]);
            let len = (ex * ex + ey * ey).sqrt();
            if len < 1e-9 {
                continue; // a zero-length edge (a flat box) has no normal of its own
            }
            let n = [-ey / len, ex / len];
            let span = |pts: &[[f32; 2]]| {
                pts.iter().map(|p| p[0] * n[0] + p[1] * n[1]).fold((f32::MAX, f32::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)))
            };
            let ((alo, ahi), (blo, bhi)) = (span(a), span(b));
            let overlap = ahi.min(bhi) - alo.max(blo);
            if overlap <= 0.0 {
                return 0.0;
            }
            depth = depth.min(overlap);
        }
    }
    if depth == f32::MAX { 0.0 } else { depth }
}

/// The area two convex polygons (corners in order, either way round) share: unlike
/// [`box_depth`], it keeps growing as one goes deeper into the other. 0 when they do not overlap
/// or one is degenerate or not finite.
pub fn box_overlap_area(a: &[[f32; 2]], b: &[[f32; 2]]) -> f32 {
    signed_area(&clip_convex(a, b)).abs()
}

/// [`blocker_depths_at`] with bounding outlines ([`box_outline_at`]) instead of shapes: coarse and
/// cheap, what a layout editor checks. The same rules: colliders on `layer`, and those on every
/// layer when `at` is given; category bits respected; sensors and bodies joined to `e` with
/// contacts disabled never block. Entity order.
pub fn box_blocker_depths_at(st: &PhysicsState, e: Entity, at: Option<&Transform2D>, layer: i32, tolerance: f32) -> Vec<(Entity, f32)> {
    box_depths_among(st, e, at, layer, tolerance, st.bodies.iter())
}

/// [`box_blocker_depths_at`] against the bodies of `among` only (sorted): the same answer when
/// `among` holds every body whose box meets the box of `e`'s collider at `at` (an outline lies
/// inside its collider's box), as [`Boxes::near`] with no margin gives them.
pub fn box_blocker_depths_among(
    st: &PhysicsState,
    e: Entity,
    at: Option<&Transform2D>,
    layer: i32,
    tolerance: f32,
    among: &[Entity],
) -> Vec<(Entity, f32)> {
    box_depths_among(st, e, at, layer, tolerance, among.iter().filter_map(|o| st.bodies.get_key_value(o)))
}

fn box_depths_among<'a>(
    st: &'a PhysicsState,
    e: Entity,
    at: Option<&Transform2D>,
    layer: i32,
    tolerance: f32,
    others: impl Iterator<Item = (&'a Entity, &'a BodyEntry)>,
) -> Vec<(Entity, f32)> {
    let Some(mine) = st.bodies.get(&e) else { return Vec::new() };
    let Some((co, outline)) = box_of(st, mine, at) else { return Vec::new() };
    if co.is_sensor() || !co.is_enabled() {
        return Vec::new();
    }
    let joined = joined_to(st, mine);
    let mut out = Vec::new();
    for (other, entry) in others {
        if *other == e || joined.contains(&entry.body) {
            continue;
        }
        let Some((oc, other_outline)) = box_of(st, entry, None) else { continue };
        let on = layer_of(oc.user_data);
        if oc.is_sensor()
            || !oc.is_enabled()
            || !(on == Some(layer) || (on.is_none() && at.is_some()))
            || !co.collision_groups().test(oc.collision_groups())
        {
            continue;
        }
        let depth = box_depth(&outline, &other_outline);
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
    overlap_depth_between(st, a, at, b, None)
}

/// The point of `a`'s collider (at pose `at_a`, when given) that is deepest inside `b`'s (at
/// pose `at_b`, when given), world, and how deep it is (metres, > 0). None when they are apart
/// or touch, or do not collide at all (sensors, category bits). Like [`overlap_depth_at`],
/// whatever their layers and whatever joins them: for a caller that moves a body joined to
/// another with contacts disabled and must not push it into that one. A pair of shapes without
/// a contact query (polylines) has no point: None.
pub fn deepest_point_between(
    st: &PhysicsState,
    a: Entity,
    at_a: Option<&Transform2D>,
    b: Entity,
    at_b: Option<&Transform2D>,
) -> Option<([f32; 2], f32)> {
    let (ea, eb) = (st.bodies.get(&a)?, st.bodies.get(&b)?);
    let ((ca, pa), (cb, pb)) = (collider_at(st, ea, at_a)?, collider_at(st, eb, at_b)?);
    let solid = |c: &rp::Collider| !c.is_sensor() && c.is_enabled();
    if a == b
        || !solid(ca)
        || !solid(cb)
        || !ca.collision_groups().test(cb.collision_groups())
        || !aabb_overlap(&ca.shape().compute_aabb(&pa), &cb.shape().compute_aabb(&pb))
    {
        return None;
    }
    deepest(&pa, ca.shape(), &pb, cb.shape()).filter(|(p, d)| *d > 0.0 && d.is_finite() && p[0].is_finite() && p[1].is_finite())
}

/// [`penetration`] with the point of shape 1 that is deepest (world).
fn deepest(p1: &Pose, s1: &dyn rp::Shape, p2: &Pose, s2: &dyn rp::Shape) -> Option<([f32; 2], f32)> {
    let pick = |best: Option<([f32; 2], f32)>, x: Option<([f32; 2], f32)>| match (best, x) {
        (Some(b), Some(x)) => Some(if x.1 > b.1 { x } else { b }),
        (b, x) => b.or(x),
    };
    if let Some(c) = s1.as_compound() {
        return c.shapes().iter().map(|(lp, s)| deepest(&(*p1 * *lp), &**s, p2, s2)).fold(None, pick);
    }
    if let Some(c) = s2.as_compound() {
        return c.shapes().iter().map(|(lp, s)| deepest(p1, s1, &(*p2 * *lp), &**s)).fold(None, pick);
    }
    match parry::query::contact(p1, s1, p2, s2, 0.0) {
        Ok(Some(c)) if c.dist < 0.0 => Some(([c.point1.x, c.point1.y], -c.dist)),
        _ => None,
    }
}

/// The world boxes of the solid colliders on a grid, for many "what is near this box" queries
/// in one tick ([`Boxes::near`]), each a few cells instead of every body: built from the poses
/// the colliders have now; a body moved since with [`Boxes::put`]. Entity order: deterministic.
#[derive(Default)]
pub struct Boxes {
    grid: BTreeMap<(i32, i32), Vec<Entity>>,
    /// The cells of each body: [x0, y0, x1, y1] (None: in `big`).
    cells: BTreeMap<Entity, Option<[i32; 4]>>,
    /// Bodies over [`BOXES_MOST_CELLS`] cells (a floor), or without a finite box: near everything.
    big: BTreeSet<Entity>,
}

/// The side of a cell of [`Boxes`], m.
pub const BOXES_CELL: f32 = 0.05;
/// A body over this many cells of [`Boxes`] is near every box.
pub const BOXES_MOST_CELLS: i64 = 256;

impl Boxes {
    /// The boxes of every solid collider where it is.
    pub fn new(st: &PhysicsState) -> Boxes {
        let mut b = Boxes::default();
        for (e, entry) in st.bodies.iter() {
            if let Some(bb) = solid_box(st, entry, None) {
                b.insert(*e, bb);
            }
        }
        b
    }

    /// Body `e` is where physics has it now (or has no solid collider any more): what
    /// [`Boxes::new`] would hold of it. A [`crate::Moves`] reader brings the boxes up to date
    /// with this for every body logged since it last read.
    pub fn refresh(&mut self, st: &PhysicsState, e: Entity) {
        self.remove(e);
        if let Some(bb) = st.bodies.get(&e).and_then(|entry| solid_box(st, entry, None)) {
            self.insert(e, bb);
        }
    }

    /// Body `e` is left out (until it is [`Boxes::put`] or [`Boxes::refresh`]ed again): a
    /// caller that checks a set of bodies about to move together against the rest of the world.
    pub fn leave_out(&mut self, e: Entity) {
        self.remove(e);
    }

    /// Body `e` is at pose `at` now.
    pub fn put(&mut self, st: &PhysicsState, e: Entity, at: &Transform2D) {
        self.remove(e);
        if let Some(bb) = st.bodies.get(&e).and_then(|entry| solid_box(st, entry, Some(at))) {
            self.insert(e, bb);
        }
    }

    /// The bodies whose box comes within `margin` m of the box of `e`'s collider at pose `at`
    /// (or where it is), `e` left out; sorted. Empty when `e` has no solid collider.
    pub fn near(&self, st: &PhysicsState, e: Entity, at: Option<&Transform2D>, margin: f32) -> Vec<Entity> {
        let Some(bb) = st.bodies.get(&e).and_then(|entry| solid_box(st, entry, at)) else { return Vec::new() };
        let bb = [bb[0] - margin, bb[1] - margin, bb[2] + margin, bb[3] + margin];
        let mut out: Vec<Entity> = self.big.iter().copied().collect();
        match cells_of(bb) {
            Some(c) => {
                for x in c[0]..=c[2] {
                    for y in c[1]..=c[3] {
                        if let Some(v) = self.grid.get(&(x, y)) {
                            out.extend(v.iter().copied());
                        }
                    }
                }
            }
            None => out.extend(self.cells.keys().copied()),
        }
        out.sort_unstable();
        out.dedup();
        out.retain(|x| *x != e);
        out
    }

    /// The bodies whose box comes within `radius` m of point `center`: those whose solid
    /// collider may be within `radius` of it ([`circle_hits_among`] tells which are); sorted.
    pub fn near_point(&self, center: [f32; 2], radius: f32) -> Vec<Entity> {
        let r = radius.max(0.0);
        let bb = [center[0] - r, center[1] - r, center[0] + r, center[1] + r];
        let mut out: Vec<Entity> = self.big.iter().copied().collect();
        match cells_of(bb) {
            Some(c) => {
                for x in c[0]..=c[2] {
                    for y in c[1]..=c[3] {
                        if let Some(v) = self.grid.get(&(x, y)) {
                            out.extend(v.iter().copied());
                        }
                    }
                }
            }
            None => out.extend(self.cells.keys().copied()),
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn insert(&mut self, e: Entity, bb: [f32; 4]) {
        let c = cells_of(bb);
        match c {
            Some(c) => {
                for x in c[0]..=c[2] {
                    for y in c[1]..=c[3] {
                        self.grid.entry((x, y)).or_default().push(e);
                    }
                }
            }
            None => {
                self.big.insert(e);
            }
        }
        self.cells.insert(e, c);
    }

    fn remove(&mut self, e: Entity) {
        match self.cells.remove(&e) {
            Some(Some(c)) => {
                for x in c[0]..=c[2] {
                    for y in c[1]..=c[3] {
                        if let Some(v) = self.grid.get_mut(&(x, y)) {
                            v.retain(|y| *y != e);
                            // Kept between ticks: cells that bodies left do not pile up.
                            if v.is_empty() {
                                self.grid.remove(&(x, y));
                            }
                        }
                    }
                }
            }
            Some(None) => {
                self.big.remove(&e);
            }
            None => {}
        }
    }
}

/// The world box of a body's solid collider at pose `at` (or where it is): [x0, y0, x1, y1].
fn solid_box(st: &PhysicsState, entry: &BodyEntry, at: Option<&Transform2D>) -> Option<[f32; 4]> {
    let (co, pose) = collider_at(st, entry, at)?;
    if co.is_sensor() || !co.is_enabled() {
        return None;
    }
    let a = co.shape().compute_aabb(&pose);
    Some([a.mins.x, a.mins.y, a.maxs.x, a.maxs.y])
}

/// The cells of [`Boxes`] a box covers (None: too many, or not a finite box).
fn cells_of(bb: [f32; 4]) -> Option<[i32; 4]> {
    if !bb.iter().all(|v| v.is_finite() && v.abs() < 1.0e6) {
        return None;
    }
    let c = bb.map(|v| (v / BOXES_CELL).floor() as i32);
    let n = (c[2] as i64 - c[0] as i64 + 1) * (c[3] as i64 - c[1] as i64 + 1);
    (n <= BOXES_MOST_CELLS).then_some(c)
}

/// How deep body `a` at pose `at_a` and body `b` at `at_b` (where they are when None) would
/// be inside each other, m, when they push each other apart: both solid, category bits that
/// meet, depth layers that meet, and no joint between them with contacts disabled. 0 otherwise.
pub fn push_depth_between(st: &PhysicsState, a: Entity, at_a: Option<&Transform2D>, b: Entity, at_b: Option<&Transform2D>) -> f32 {
    let (Some(ea), Some(eb)) = (st.bodies.get(&a), st.bodies.get(&b)) else { return 0.0 };
    if !layers_meet(ea.layer, eb.layer) || st.world.impulse_joints.joints_between(ea.body, eb.body).any(|(_, j)| !j.data.contacts_enabled) {
        return 0.0;
    }
    overlap_depth_between(st, a, at_a, b, at_b)
}

/// How far world point `p` is from the collider of `e` at pose `at` (where it is when None),
/// metres: 0 inside it. None: `e` has no collider.
pub fn point_distance_at(st: &PhysicsState, e: Entity, at: Option<&Transform2D>, p: [f32; 2]) -> Option<f32> {
    let (co, pose) = collider_at(st, st.bodies.get(&e)?, at)?;
    Some(co.shape().distance_to_point(&pose, v2(p), true))
}

/// [`overlap_depth_at`] with both bodies at poses to try, when given.
pub fn overlap_depth_between(st: &PhysicsState, a: Entity, at_a: Option<&Transform2D>, b: Entity, at_b: Option<&Transform2D>) -> f32 {
    let (Some(ea), Some(eb)) = (st.bodies.get(&a), st.bodies.get(&b)) else { return 0.0 };
    let (Some((ca, pa)), Some((cb, pb))) = (collider_at(st, ea, at_a), collider_at(st, eb, at_b)) else { return 0.0 };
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

/// A body that body `e` touches or nearly touches ([`touching`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    /// The body it touches.
    pub other: Entity,
    /// The point of `other` closest to `e` (deepest in it when they overlap), world.
    pub point: [f32; 2],
    /// Unit, world, from `e` into `other`: the way `e` pushes it.
    pub normal: [f32; 2],
}

/// The solid bodies the collider of `e` touches or comes within `gap` m of, where they are now,
/// and that it pushes when it does (same depth layer or one on every layer, category bits that
/// meet, no joint with contacts disabled between them): what it presses on, measured on the
/// shapes, not read from the solver (whose last sub-step may have just pushed them apart).
/// Entity order; for a compound the closest part.
pub fn touching(st: &PhysicsState, e: Entity, gap: f32) -> Vec<Touch> {
    let Some(mine) = st.bodies.get(&e) else { return Vec::new() };
    let Some((co, pose)) = collider_of(st, mine) else { return Vec::new() };
    if co.is_sensor() || !co.is_enabled() || gap.is_nan() || gap < 0.0 {
        return Vec::new();
    }
    let apart = joined_to(st, mine);
    let mut bb = co.shape().compute_aabb(&pose);
    bb.mins -= Vector::splat(gap);
    bb.maxs += Vector::splat(gap);
    let mut out = Vec::new();
    for (o, entry) in st.bodies.iter() {
        if *o == e || entry.body == mine.body || apart.contains(&entry.body) {
            continue;
        }
        let Some((oc, op)) = collider_of(st, entry) else { continue };
        if oc.is_sensor()
            || !oc.is_enabled()
            || !layers_meet(layer_of(co.user_data), layer_of(oc.user_data))
            || !co.collision_groups().test(oc.collision_groups())
            || !aabb_overlap(&bb, &oc.shape().compute_aabb(&op))
        {
            continue;
        }
        if let Some((point, normal, _)) = closest(&pose, co.shape(), &op, oc.shape(), gap) {
            out.push(Touch { other: *o, point, normal });
        }
    }
    out
}

/// The contact of shape 1 with shape 2 within `gap`: the point of shape 2, the unit normal out
/// of shape 1 and the distance (negative inside). Compounds part by part, the closest.
fn closest(p1: &Pose, s1: &dyn rp::Shape, p2: &Pose, s2: &dyn rp::Shape, gap: f32) -> Option<([f32; 2], [f32; 2], f32)> {
    let pick = |best: Option<([f32; 2], [f32; 2], f32)>, x: Option<([f32; 2], [f32; 2], f32)>| match (best, x) {
        (Some(b), Some(x)) => Some(if x.2 < b.2 { x } else { b }),
        (b, x) => b.or(x),
    };
    if let Some(c) = s1.as_compound() {
        return c.shapes().iter().map(|(lp, s)| closest(&(*p1 * *lp), &**s, p2, s2, gap)).fold(None, pick);
    }
    if let Some(c) = s2.as_compound() {
        return c.shapes().iter().map(|(lp, s)| closest(p1, s1, &(*p2 * *lp), &**s, gap)).fold(None, pick);
    }
    match parry::query::contact(p1, s1, p2, s2, gap) {
        Ok(Some(c)) => {
            let n = c.normal1;
            let ok = c.dist <= gap && c.point2.x.is_finite() && c.point2.y.is_finite() && n.x.is_finite() && n.y.is_finite();
            ok.then_some(([c.point2.x, c.point2.y], [n.x, n.y], c.dist))
        }
        _ => None,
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

    fn quad(c: [f32; 2], h: [f32; 2], rot: f32) -> [[f32; 2]; 4] {
        let (s, k) = (rot.sin(), rot.cos());
        [[-h[0], -h[1]], [h[0], -h[1]], [h[0], h[1]], [-h[0], h[1]]].map(|p| [c[0] + k * p[0] - s * p[1], c[1] + s * p[0] + k * p[1]])
    }

    #[test]
    fn box_depth_is_the_least_overlap_along_the_separating_axes() {
        let a = quad([0.0, 0.0], [1.0, 1.0], 0.0);
        assert!((box_depth(&a, &quad([1.5, 0.0], [1.0, 1.0], 0.0)) - 0.5).abs() < 1e-6);
        assert!((box_depth(&a, &quad([0.0, 1.9], [1.0, 1.0], 0.0)) - 0.1).abs() < 1e-6);
        assert_eq!(box_depth(&a, &quad([2.5, 0.0], [1.0, 1.0], 0.0)), 0.0, "apart");
        assert_eq!(box_depth(&a, &quad([2.0, 0.0], [1.0, 1.0], 0.0)), 0.0, "touching");
        // a thin bar turned 45° whose axis-aligned boxes would overlap, but not the bar itself
        let bar = quad([1.3, 1.3], [1.0, 0.05], -std::f32::consts::FRAC_PI_4);
        assert_eq!(box_depth(&a, &bar), 0.0, "an oriented box is no wider than its part");
        assert!(box_depth(&a, &quad([1.02, 1.02], [1.0, 0.05], -std::f32::consts::FRAC_PI_4)) > 0.0);
        let flat = [[0.0, 0.0]; 4];
        assert_eq!(box_depth(&flat, &flat), 0.0);
        assert_eq!(box_depth(&a, &quad([f32::NAN, 0.0], [1.0, 1.0], 0.0)), 0.0);
    }

    #[test]
    fn box_overlap_area_grows_where_the_depth_stops_growing() {
        let a = quad([0.0, 0.0], [1.0, 1.0], 0.0);
        assert!((box_overlap_area(&a, &quad([1.5, 0.0], [1.0, 1.0], 0.0)) - 1.0).abs() < 1e-5);
        assert!((box_overlap_area(&a, &a) - 4.0).abs() < 1e-5);
        // a thin bar going into the square: the depth stays its thickness, the area grows
        let bar = |x: f32| quad([x, 0.0], [1.0, 0.05], 0.0);
        assert!((box_depth(&a, &bar(1.5)) - box_depth(&a, &bar(1.0))).abs() < 1e-6, "the depth saturates");
        assert!((box_overlap_area(&a, &bar(1.5)) - 0.05).abs() < 1e-5);
        assert!((box_overlap_area(&a, &bar(1.0)) - 0.1).abs() < 1e-5);
        // either way round, turned, apart, touching, flat, not finite
        let mut rev = quad([1.5, 0.0], [1.0, 1.0], 0.0);
        rev.reverse();
        assert!((box_overlap_area(&a, &rev) - 1.0).abs() < 1e-5 && (box_overlap_area(&rev, &a) - 1.0).abs() < 1e-5);
        let diamond = quad([0.0, 0.0], [1.0, 1.0], std::f32::consts::FRAC_PI_4);
        let octagon = 8.0 * (std::f32::consts::SQRT_2 - 1.0); // a square and its turned copy share a regular octagon
        assert!((box_overlap_area(&a, &diamond) - octagon).abs() < 1e-4, "{}", box_overlap_area(&a, &diamond));
        assert_eq!(box_overlap_area(&a, &quad([2.5, 0.0], [1.0, 1.0], 0.0)), 0.0);
        assert_eq!(box_overlap_area(&a, &quad([2.0, 0.0], [1.0, 1.0], 0.0)), 0.0);
        assert_eq!(box_overlap_area(&[[0.0, 0.0]; 4], &a), 0.0);
        assert_eq!(box_overlap_area(&a, &quad([f32::INFINITY, 0.0], [1.0, 1.0], 0.0)), 0.0);
    }
}
