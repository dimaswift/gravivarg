//! Shape construction: component `Shape` → rapier `SharedShape` (incl. cooked `Collider2D`
//! assets), collider builders and mass-property helpers. Pure functions of their inputs (plus the
//! asset cache), so they are deterministic.
use crate::{
    components::{Collider, MassMode, MassProps, Shape},
    state::PhysicsRuntime,
};
use gv_assets::{Assets, Collider2D, LoadState, Priority};
use gv_core::{Transform2D, World};
use rapier2d::prelude::*;
use std::sync::Arc;

/// Result of building a shape.
pub(crate) enum Built {
    Ready(SharedShape),
    /// Asset still loading (message names it).
    Pending(String),
    Error(String),
}

pub(crate) fn v2(p: [f32; 2]) -> Vector {
    Vector::new(p[0], p[1])
}

/// Unit vector along `v`, or None when `v` is not finite or not longer than `min_len`. Robust
/// against f32 overflow of x² + y² (e.g. [3e38, 3e38]): such vectors are rescaled by their larger
/// component first. Ordinary inputs take the plain formula, so their result is bit-identical to it.
pub(crate) fn unit_dir(v: [f32; 2], min_len: f32) -> Option<Vector> {
    if !(v[0].is_finite() && v[1].is_finite()) {
        return None;
    }
    let len = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if len.is_finite() {
        return (len > min_len).then(|| Vector::new(v[0] / len, v[1] / len));
    }
    let m = v[0].abs().max(v[1].abs());
    let s = [v[0] / m, v[1] / m];
    let l = (s[0] * s[0] + s[1] * s[1]).sqrt();
    Some(Vector::new(s[0] / l, s[1] / l))
}

/// Convex polygon from arbitrary points (hull). Errors on degenerate input. Runs for component
/// shapes and for decoded `Collider2D` parts (.gvcol from mods, inserted colliders), so it must
/// never panic: `check_points` rejects what makes parry's hull assert, and a panic that still
/// happens (native builds unwind) becomes an error instead of killing `physics.sync`.
fn hull(points: &[[f32; 2]], what: &str) -> Result<SharedShape, String> {
    crate::components::check::check_points(points).map_err(|e| format!("{what}: {e}"))?;
    let pts: Vec<Vector> = points.iter().map(|p| v2(*p)).collect();
    match std::panic::catch_unwind(|| SharedShape::convex_hull(&pts)) {
        Ok(Some(s)) => Ok(s),
        Ok(None) => Err(format!("{what}: points are degenerate (all on one line or coincident); give at least 3 non-collinear points")),
        Err(_) => {
            Err(format!("{what}: the convex hull of these points could not be built; give at least 3 well-separated, non-collinear points"))
        }
    }
}

fn parts_shape(parts: &[Vec<[f32; 2]>], what: &str) -> Result<SharedShape, String> {
    if parts.is_empty() {
        return Err(format!("{what}: no convex parts"));
    }
    let mut shapes = Vec::with_capacity(parts.len());
    for (i, p) in parts.iter().enumerate() {
        shapes.push((Pose::IDENTITY, hull(p, &format!("{what} part {i}"))?));
    }
    if shapes.len() == 1 {
        return Ok(shapes.pop().map(|s| s.1).expect("one part"));
    }
    Ok(SharedShape::compound(shapes))
}

/// Look up (and request) a cooked collider asset. `Ok(None)` = still loading.
pub(crate) fn lookup_asset(world: &World, path: &str) -> Result<Option<Arc<Collider2D>>, String> {
    let Some(mut assets) = world.runtime_mut::<Assets>() else {
        return Err(format!(
            "collider asset '{path}' needs the gv_assets Assets runtime resource; add gv_assets::AssetsPlugin before PhysicsPlugin"
        ));
    };
    let id = assets.request(path, Priority::Critical)?;
    match assets.state(id) {
        LoadState::Ready => {}
        LoadState::Queued | LoadState::Loading | LoadState::Unknown => return Ok(None),
        LoadState::Failed(e) => return Err(format!("collider asset '{path}' failed to load: {e}")),
    }
    let generation = assets.generation(id);
    if let Some(c) = assets.collider(id) {
        return Ok(Some(c));
    }
    let mut rt = world.runtime_mut::<PhysicsRuntime>();
    if let Some((_, c)) = rt.as_ref().and_then(|rt| rt.asset_cache.get(&id.0)).filter(|(g, _)| *g == generation) {
        return Ok(Some(c.clone()));
    }
    let bytes =
        assets.bytes(id).ok_or_else(|| format!("asset '{path}' is not a Collider2D (expected a .gvcol file or an inserted collider)"))?;
    let c = Arc::new(gv_assets::decode_collider(&bytes).map_err(|e| format!("asset '{path}': {e}"))?);
    if let Some(rt) = rt.as_mut() {
        // One decoded copy per asset: a new generation (hot reload) replaces the old one.
        rt.asset_cache.insert(id.0, (generation, c.clone()));
    }
    Ok(Some(c))
}

/// Twice the signed area of a loop (> 0 = counter-clockwise).
fn area2(l: &[[f32; 2]]) -> f32 {
    (0..l.len()).map(|i| (l[i], l[(i + 1) % l.len()])).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum()
}

/// Does a counter-clockwise loop turn left (or go straight) at every corner?
fn is_convex(l: &[[f32; 2]]) -> bool {
    (0..l.len()).all(|i| {
        let (a, b, c) = (l[i], l[(i + 1) % l.len()], l[(i + 2) % l.len()]);
        let (u, v) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
        let len = ((u[0] * u[0] + u[1] * u[1]) * (v[0] * v[0] + v[1] * v[1])).sqrt();
        u[0] * v[1] - u[1] * v[0] >= -1e-4 * len
    })
}

/// The convex parts of a cooked collider with its holes filled (`Shape::Asset.solid`): the one
/// outer loop itself when it is convex, else the cooked parts plus the hull of every hole loop.
/// Without outlines (an asset that has none) the cooked parts as they are.
fn solid_parts(c: &Collider2D) -> Vec<Vec<[f32; 2]>> {
    let loops = || c.outlines.iter().filter(|l| l.len() >= 3);
    let outer: Vec<&Vec<[f32; 2]>> = loops().filter(|l| area2(l) > 0.0).collect();
    if let [one] = outer[..]
        && is_convex(one)
    {
        return vec![one.clone()];
    }
    let mut parts = c.convex_parts.clone();
    parts.extend(loops().filter(|l| area2(l) < 0.0).cloned());
    parts
}

/// A size of a shape, as the component's validators want it: a number above 0 (or 0 too when
/// `zero_ok`). A `Shape` written from Rust has not passed them, and parry builds a ball of a
/// negative radius without complaint (its box is then inside out).
fn size(v: f32, zero_ok: bool, what: &str) -> Result<f32, String> {
    if v.is_finite() && (v > 0.0 || (zero_ok && v == 0.0)) {
        Ok(v)
    } else {
        Err(format!("{what} must be a number {} 0, got {v}", if zero_ok { ">=" } else { ">" }))
    }
}

/// Build the rapier shape of a `Shape` component value.
pub(crate) fn build_shape(world: &World, shape: &Shape) -> Built {
    let r = match shape {
        Shape::Circle { radius } => size(*radius, false, "circle: radius").map(SharedShape::ball),
        Shape::Cuboid { half_extents: [hx, hy] } => size(*hx, false, "cuboid: half_extents[0]")
            .and_then(|hx| Ok(SharedShape::cuboid(hx, size(*hy, false, "cuboid: half_extents[1]")?))),
        Shape::Capsule { half_height, radius } => size(*half_height, true, "capsule: half_height")
            .and_then(|h| Ok(SharedShape::capsule_y(h, size(*radius, false, "capsule: radius")?))),
        Shape::Polygon { points } => hull(points, "polygon"),
        Shape::ConvexParts { parts } => parts_shape(parts, "convex_parts"),
        Shape::Segment { a, b } => {
            if a == b {
                Err("segment: a and b are the same point".to_string())
            } else {
                Ok(SharedShape::segment(v2(*a), v2(*b)))
            }
        }
        Shape::Polyline { points } => {
            if points.len() < 2 || !points.iter().flatten().all(|x| x.is_finite()) {
                Err(format!("polyline: needs at least 2 finite points, got {}", points.len()))
            } else {
                Ok(SharedShape::polyline(points.iter().map(|p| v2(*p)).collect(), None))
            }
        }
        Shape::Asset { path, solid } => match lookup_asset(world, path) {
            Ok(Some(c)) if *solid => parts_shape(&solid_parts(&c), &format!("asset '{path}' (solid)")),
            Ok(Some(c)) => parts_shape(&c.convex_parts, &format!("asset '{path}'")),
            Ok(None) => return Built::Pending(format!("waiting for collider asset '{path}'")),
            Err(e) => Err(e),
        },
    };
    match r {
        Ok(s) => Built::Ready(s),
        Err(e) => Built::Error(e),
    }
}

/// The axis-aligned world box `[[min x, min y], [max x, max y]]` of a shape at `pose`, as tight
/// as the shape allows: part by part for a compound and corner by corner for a polyline, whose
/// own boxes are their local boxes turned (as loose as a turned box is).
pub(crate) fn world_box(pose: &Pose, shape: &dyn rapier2d::prelude::Shape) -> [[f32; 2]; 2] {
    let grow = |out: [[f32; 2]; 2], lo: [f32; 2], hi: [f32; 2]| {
        [[out[0][0].min(lo[0]), out[0][1].min(lo[1])], [out[1][0].max(hi[0]), out[1][1].max(hi[1])]]
    };
    let empty = [[f32::MAX; 2], [f32::MIN; 2]];
    if let Some(c) = shape.as_compound() {
        return c.shapes().iter().fold(empty, |out, (lp, s)| {
            let [lo, hi] = world_box(&(*pose * *lp), &**s);
            grow(out, lo, hi)
        });
    }
    if let Some(l) = shape.as_polyline() {
        return l.vertices().iter().fold(empty, |out, v| {
            let p = pose.transform_point(*v);
            grow(out, [p.x, p.y], [p.x, p.y])
        });
    }
    let w = shape.compute_aabb(pose);
    [[w.mins.x, w.mins.y], [w.maxs.x, w.maxs.y]]
}

/// Why [`collider_box`] has no box to give.
#[derive(Clone, Debug, PartialEq)]
pub enum NoBox {
    /// The collider's asset is still loading (it is requested, as a spawn would): ask again
    /// once it is there.
    Loading(String),
    /// The collider or the pose cannot be built; the message says why.
    Invalid(String),
}
impl std::fmt::Display for NoBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoBox::Loading(m) | NoBox::Invalid(m) => f.write_str(m),
        }
    }
}

/// The axis-aligned world box `[[min x, min y], [max x, max y]]` a `physics.Collider` would
/// take with its entity at `at`: the same box `physics.body` reports as `collider.aabb` once
/// the entity is spawned there, without a body in the physics world. For checking that there is
/// room for something before spawning it. Reads no simulation state and changes none (an asset
/// shape is requested from gv_assets, like the "physics" prefetcher does).
pub fn collider_box(world: &World, collider: &Collider, at: &Transform2D) -> Result<[[f32; 2]; 2], NoBox> {
    let finite = |v: &[f32]| v.iter().all(|x| x.is_finite());
    if !(finite(&at.pos) && at.rot.is_finite()) {
        return Err(NoBox::Invalid(format!("the pose {at:?} is not finite")));
    }
    if !(finite(&collider.offset) && collider.rotation.is_finite()) {
        return Err(NoBox::Invalid(format!(
            "the collider's offset {:?} and rotation {} must be finite",
            collider.offset, collider.rotation
        )));
    }
    let shape = match build_shape(world, &collider.shape) {
        Built::Ready(s) => s,
        Built::Pending(m) => return Err(NoBox::Loading(m)),
        Built::Error(m) => return Err(NoBox::Invalid(m)),
    };
    let pose = Pose::new(v2(at.pos), at.rot) * collider_pose(collider);
    let b = world_box(&pose, &*shape);
    if b.iter().all(|c| finite(c)) { Ok(b) } else { Err(NoBox::Invalid(format!("the collider's box at {at:?} is not finite: {b:?}"))) }
}

/// Interaction groups from layer/mask bits.
pub(crate) fn groups(c: &Collider) -> InteractionGroups {
    InteractionGroups::new(Group::from_bits_retain(c.layer), Group::from_bits_retain(c.mask), InteractionTestMode::And)
}

/// Body-type pairs a collider interacts with. Sensors also detect kinematic bodies against fixed
/// ones (a kinematic character entering a fixed trigger zone), which rapier skips by default.
pub(crate) fn collision_types(c: &Collider) -> ActiveCollisionTypes {
    if c.sensor {
        ActiveCollisionTypes::default() | ActiveCollisionTypes::KINEMATIC_FIXED | ActiveCollisionTypes::KINEMATIC_KINEMATIC
    } else {
        ActiveCollisionTypes::default()
    }
}

/// Effective collider density: 0 when MassProps(replace) owns the body's mass.
pub(crate) fn effective_density(c: &Collider, mass: Option<&MassProps>) -> f32 {
    match mass {
        Some(m) if m.mode == MassMode::Replace => 0.0,
        _ => c.density,
    }
}

pub(crate) fn collider_pose(c: &Collider) -> Pose {
    Pose::new(v2(c.offset), c.rotation)
}

/// The impact threshold a collider takes part with: `physics.Collider.impact_threshold` when it
/// is a usable force. A value written from Rust past the component's validation (NaN, zero,
/// negative, above the maximum) counts as none, so nothing invalid reaches rapier.
pub(crate) fn impact_threshold(c: &Collider) -> Option<f32> {
    c.impact_threshold.and_then(|t| crate::components::check::impact_threshold(t).ok())
}

/// What rapier reports for a collider: begin/end of contacts and overlaps when it sends
/// signals, contact forces when it has an impact threshold.
///
/// A collider with a threshold reports begin/end too, whatever `signals` says: rapier forgets
/// that a pair's force was above its threshold when the pair stops touching only for pairs
/// that report it, and one that is not forgotten hides the pair's next impact. Whether the
/// entity gets the signals is decided from the component (`sync::wants_signals`), not from
/// this flag.
fn active_events(c: &Collider) -> ActiveEvents {
    let impacts = impact_threshold(c).is_some();
    let mut events = ActiveEvents::empty();
    events.set(ActiveEvents::COLLISION_EVENTS, c.signals || impacts);
    events.set(ActiveEvents::CONTACT_FORCE_EVENTS, impacts);
    events
}

/// rapier's contact-force threshold of a collider. Without an impact threshold it is rapier's
/// default (which nothing reads while the collider reports no contact forces), so a collider
/// that never had one and one that lost it are the same.
fn force_threshold(c: &Collider) -> f32 {
    impact_threshold(c).unwrap_or(0.0)
}

/// A complete rapier collider for a component value and a built shape.
pub(crate) fn collider_builder(
    c: &Collider,
    shape: SharedShape,
    mass: Option<&MassProps>,
    entity_bits: u64,
    layer: Option<i32>,
) -> ColliderBuilder {
    ColliderBuilder::new(shape)
        .position(collider_pose(c))
        .density(effective_density(c, mass))
        .friction(c.friction)
        .restitution(c.restitution)
        .sensor(c.sensor)
        .collision_groups(groups(c))
        .active_events(active_events(c))
        .contact_force_event_threshold(force_threshold(c))
        .active_collision_types(collision_types(c))
        .active_hooks(crate::layers::hooks_for(layer))
        .user_data(crate::layers::user_data(entity_bits, layer))
}

/// Apply every material/placement field of `c` to an existing rapier collider (shape untouched).
pub(crate) fn apply_collider_fields(co: &mut rapier2d::prelude::Collider, c: &Collider, mass: Option<&MassProps>) {
    co.set_position_wrt_parent(collider_pose(c));
    co.set_density(effective_density(c, mass));
    co.set_friction(c.friction);
    co.set_restitution(c.restitution);
    co.set_sensor(c.sensor);
    co.set_collision_groups(groups(c));
    co.set_active_events(active_events(c));
    co.set_contact_force_event_threshold(force_threshold(c));
    co.set_active_collision_types(collision_types(c));
}

/// Additional (rapier) mass properties for a MassProps component. `unit` = the collider's mass
/// properties at density 1 in the body frame (None when the entity has no collider).
pub(crate) fn mass_properties(m: &MassProps, unit: Option<MassProperties>) -> MassProperties {
    match m.mode {
        MassMode::Add => MassProperties::new(v2(m.center.unwrap_or([0.0; 2])), m.mass, m.inertia.unwrap_or(0.0)),
        MassMode::Replace => {
            let unit = unit.filter(|u| u.inv_mass > 0.0);
            let shape_com = unit.map(|u| u.local_com).unwrap_or(Vector::ZERO);
            let com = m.center.map(v2).unwrap_or(shape_com);
            let inertia = match (m.inertia, unit) {
                (Some(i), _) => i,
                (None, Some(u)) => {
                    // Shape inertia scaled to the requested mass, moved to `com` (parallel axis).
                    let unit_mass = u.mass();
                    let i_com = u.principal_inertia() * (m.mass / unit_mass);
                    let d = com - shape_com;
                    i_com + m.mass * d.length_squared()
                }
                (None, None) => 0.0,
            };
            MassProperties::new(com, m.mass, inertia)
        }
    }
}

/// Unit-density mass properties of a collider in its body's frame.
pub(crate) fn unit_mass_properties(co: &rapier2d::prelude::Collider) -> MassProperties {
    let pose = co.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY);
    co.shape().mass_properties(1.0).transform_by(&pose)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A collider asset that decodes as plain bytes (cooked data under another extension) is
    /// decoded once per generation, and a hot reload replaces the cached copy instead of adding one.
    #[test]
    fn decoded_asset_cache_keeps_one_copy_per_asset() {
        let mut app = gv_core::App::new();
        app.add_plugin(gv_assets::AssetsPlugin { roots: vec![] });
        app.add_plugin(crate::PhysicsPlugin::default());
        let tri = |s: f32| Collider2D { convex_parts: vec![vec![[0.0, 0.0], [s, 0.0], [0.0, s]]], ..Default::default() };
        for i in 1..=4 {
            let bytes = gv_assets::encode_collider(&tri(i as f32));
            app.world.runtime_mut::<Assets>().unwrap().insert_bytes("test:/tri.col", bytes).unwrap();
            let a = lookup_asset(&app.world, "test:/tri.col").unwrap().expect("ready");
            let b = lookup_asset(&app.world, "test:/tri.col").unwrap().expect("ready");
            assert!(Arc::ptr_eq(&a, &b), "the same generation is decoded once");
            assert_eq!(a.convex_parts[0][1], [i as f32, 0.0], "the latest generation is used");
            let rt = app.world.runtime::<PhysicsRuntime>().unwrap();
            assert_eq!(rt.asset_cache.len(), 1, "one cached copy per asset after {i} loads");
        }
    }
}
