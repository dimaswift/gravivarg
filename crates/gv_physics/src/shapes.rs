//! Shape construction: component `Shape` → rapier `SharedShape` (incl. cooked `Collider2D`
//! assets), collider builders and mass-property helpers. Pure functions of their inputs (plus the
//! asset cache), so they are deterministic.
use crate::{
    components::{Collider, MassMode, MassProps, Shape},
    state::PhysicsRuntime,
};
use gv_assets::{Assets, Collider2D, LoadState, Priority};
use gv_core::World;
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

/// Convex polygon from arbitrary points (hull). Errors on degenerate input.
fn hull(points: &[[f32; 2]], what: &str) -> Result<SharedShape, String> {
    crate::components::check::check_points(points).map_err(|e| format!("{what}: {e}"))?;
    let pts: Vec<Vector> = points.iter().map(|p| v2(*p)).collect();
    SharedShape::convex_hull(&pts)
        .ok_or_else(|| format!("{what}: points are degenerate (all on one line or coincident); give at least 3 non-collinear points"))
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
    if let Some(c) = rt.as_ref().and_then(|rt| rt.asset_cache.get(&(id.0, generation))) {
        return Ok(Some(c.clone()));
    }
    let bytes =
        assets.bytes(id).ok_or_else(|| format!("asset '{path}' is not a Collider2D (expected a .gvcol file or an inserted collider)"))?;
    let c = Arc::new(gv_assets::decode_collider(&bytes).map_err(|e| format!("asset '{path}': {e}"))?);
    if let Some(rt) = rt.as_mut() {
        rt.asset_cache.insert((id.0, generation), c.clone());
    }
    Ok(Some(c))
}

/// Build the rapier shape of a `Shape` component value.
pub(crate) fn build_shape(world: &World, shape: &Shape) -> Built {
    let r = match shape {
        Shape::Circle { radius } => Ok(SharedShape::ball(*radius)),
        Shape::Cuboid { half_extents } => Ok(SharedShape::cuboid(half_extents[0], half_extents[1])),
        Shape::Capsule { half_height, radius } => Ok(SharedShape::capsule_y(*half_height, *radius)),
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
        Shape::Asset { path } => match lookup_asset(world, path) {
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

/// A complete rapier collider for a component value and a built shape.
pub(crate) fn collider_builder(c: &Collider, shape: SharedShape, mass: Option<&MassProps>, entity_bits: u64) -> ColliderBuilder {
    ColliderBuilder::new(shape)
        .position(collider_pose(c))
        .density(effective_density(c, mass))
        .friction(c.friction)
        .restitution(c.restitution)
        .sensor(c.sensor)
        .collision_groups(groups(c))
        .active_events(if c.signals { ActiveEvents::COLLISION_EVENTS } else { ActiveEvents::empty() })
        .active_collision_types(collision_types(c))
        .user_data(entity_bits as u128)
}

/// Apply every material/placement field of `c` to an existing rapier collider (shape untouched).
pub(crate) fn apply_collider_fields(co: &mut rapier2d::prelude::Collider, c: &Collider, mass: Option<&MassProps>) {
    co.set_position_wrt_parent(collider_pose(c));
    co.set_density(effective_density(c, mass));
    co.set_friction(c.friction);
    co.set_restitution(c.restitution);
    co.set_sensor(c.sensor);
    co.set_collision_groups(groups(c));
    co.set_active_events(if c.signals { ActiveEvents::COLLISION_EVENTS } else { ActiveEvents::empty() });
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
