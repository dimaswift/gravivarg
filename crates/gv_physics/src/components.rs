//! Physics components (by NAME). Plain data: agents write minimal JSON such as
//! `{"physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}` and every omitted field takes its
//! documented default. The sync system (Tick 490) turns them into rapier objects and re-applies
//! any later change.
//!
//! Units: metres, radians (CCW), seconds, kilograms. Positions/anchors are in the entity's local
//! frame (origin = `core.Transform2D.pos`) unless a field says "world".
use gv_core::{Component, Entity, JsonSchema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

// ------------------------------------------------------------------------------------ validators

/// Field validators used through `deserialize_with`: bad values are rejected when the component is
/// written (entity.spawn/set/patch, Lua), with a message naming the constraint.
pub(crate) mod check {
    use super::*;

    pub fn finite<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        let v = f32::deserialize(d)?;
        if v.is_finite() { Ok(v) } else { Err(D::Error::custom(format!("expected a finite number, got {v}"))) }
    }
    pub fn positive<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        let v = f32::deserialize(d)?;
        if v.is_finite() && v > 0.0 { Ok(v) } else { Err(D::Error::custom(format!("expected a number > 0, got {v}"))) }
    }
    pub fn non_negative<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        let v = f32::deserialize(d)?;
        if v.is_finite() && v >= 0.0 { Ok(v) } else { Err(D::Error::custom(format!("expected a number >= 0, got {v}"))) }
    }
    pub fn vec2<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        let v = <[f32; 2]>::deserialize(d)?;
        if v.iter().all(|x| x.is_finite()) { Ok(v) } else { Err(D::Error::custom(format!("expected finite [x, y], got {v:?}"))) }
    }
    pub fn positive2<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        let v = <[f32; 2]>::deserialize(d)?;
        if v.iter().all(|x| x.is_finite() && *x > 0.0) {
            Ok(v)
        } else {
            Err(D::Error::custom(format!("expected [x, y] with both > 0, got {v:?}")))
        }
    }
    pub fn points<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<[f32; 2]>, D::Error> {
        let v = Vec::<[f32; 2]>::deserialize(d)?;
        check_points(&v).map_err(D::Error::custom)?;
        Ok(v)
    }
    pub fn parts<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<[f32; 2]>>, D::Error> {
        let v = Vec::<Vec<[f32; 2]>>::deserialize(d)?;
        if v.is_empty() {
            return Err(D::Error::custom("convex_parts needs at least one part"));
        }
        for (i, p) in v.iter().enumerate() {
            check_points(p).map_err(|e| D::Error::custom(format!("part {i}: {e}")))?;
        }
        Ok(v)
    }
    pub fn opt_limits<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[f32; 2]>, D::Error> {
        let v = Option::<[f32; 2]>::deserialize(d)?;
        match v {
            Some([lo, hi]) if !(lo.is_finite() && hi.is_finite() && lo <= hi) => {
                Err(D::Error::custom(format!("limits must be finite [min, max] with min <= max, got [{lo}, {hi}]")))
            }
            _ => Ok(v),
        }
    }
    pub fn opt_finite<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        let v = Option::<f32>::deserialize(d)?;
        match v {
            Some(x) if !x.is_finite() => Err(D::Error::custom(format!("expected a finite number, got {x}"))),
            _ => Ok(v),
        }
    }
    pub fn opt_positive<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        let v = Option::<f32>::deserialize(d)?;
        match v {
            Some(x) if !(x.is_finite() && x > 0.0) => Err(D::Error::custom(format!("expected a number > 0, got {x}"))),
            _ => Ok(v),
        }
    }
    pub fn opt_non_negative<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        let v = Option::<f32>::deserialize(d)?;
        match v {
            Some(x) if !(x.is_finite() && x >= 0.0) => Err(D::Error::custom(format!("expected a number >= 0, got {x}"))),
            _ => Ok(v),
        }
    }
    pub fn opt_vec2<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[f32; 2]>, D::Error> {
        let v = Option::<[f32; 2]>::deserialize(d)?;
        match v {
            Some(p) if !p.iter().all(|x| x.is_finite()) => Err(D::Error::custom(format!("expected finite [x, y], got {p:?}"))),
            _ => Ok(v),
        }
    }
    pub fn opt_impact_threshold<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        match Option::<f32>::deserialize(d)? {
            Some(x) => impact_threshold(x).map(Some).map_err(D::Error::custom),
            None => Ok(None),
        }
    }
    /// A usable `physics.Collider.impact_threshold`: finite, above 0, at most [`MAX_IMPACT_THRESHOLD`].
    pub(crate) fn impact_threshold(x: f32) -> Result<f32, String> {
        if x.is_finite() && x > 0.0 && x <= MAX_IMPACT_THRESHOLD {
            Ok(x)
        } else {
            Err(format!(
                "impact_threshold must be a force in newtons, > 0 and <= {MAX_IMPACT_THRESHOLD:e}, got {x:e} (omit it, or null, for a collider that reports no impacts)"
            ))
        }
    }
    /// `v` is finite and within `lo..=hi`, or exactly 0 when `zero_ok`.
    fn bounded(v: f32, lo: f32, hi: f32, zero_ok: bool, what: &str) -> Result<f32, String> {
        if (zero_ok && v == 0.0) || (v.is_finite() && (lo..=hi).contains(&v)) {
            return Ok(v);
        }
        let zero = if zero_ok { "0 or " } else { "" };
        Err(format!(
            "{what} must be {zero}{lo:e}..={hi:e}, got {v:e} (smaller or larger values make the solver's inverse mass/inertia non-finite and rapier disables the body)"
        ))
    }
    pub fn mass<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        bounded(f32::deserialize(d)?, MIN_MASS, MAX_MASS, false, "mass (kg)").map_err(D::Error::custom)
    }
    pub fn opt_inertia<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        match Option::<f32>::deserialize(d)? {
            Some(x) => bounded(x, MIN_INERTIA, MAX_INERTIA, true, "inertia (kg·m²)").map(Some).map_err(D::Error::custom),
            None => Ok(None),
        }
    }
    pub fn density<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        bounded(f32::deserialize(d)?, MIN_DENSITY, MAX_DENSITY, true, "density (kg/m²)").map_err(D::Error::custom)
    }
    pub fn restitution<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        let v = f32::deserialize(d)?;
        if v.is_finite() && (0.0..=1.0).contains(&v) {
            Ok(v)
        } else {
            Err(D::Error::custom(format!("restitution must be 0..=1, got {v} (above 1 every bounce adds energy until the body blows up)")))
        }
    }
    /// At least 3 finite points that span an area: not (nearly) coincident, not all on one line.
    /// Checked in f64 (exact for f32 inputs, no overflow). parry's convex hull panics on
    /// coincident input instead of failing, so nothing degenerate may reach it.
    pub(crate) fn check_points(p: &[[f32; 2]]) -> Result<(), String> {
        if p.len() < 3 {
            return Err(format!("a polygon needs at least 3 points, got {}", p.len()));
        }
        if !p.iter().flatten().all(|x| x.is_finite()) {
            return Err("polygon points must be finite".into());
        }
        let q: Vec<[f64; 2]> = p.iter().map(|v| [v[0] as f64, v[1] as f64]).collect();
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for v in &q {
            for k in 0..2 {
                lo[k] = lo[k].min(v[k]);
                hi[k] = hi[k].max(v[k]);
            }
        }
        // All values below are finite: the points are finite f32s, widened to f64.
        let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]);
        if extent < MIN_POLYGON_EXTENT as f64 {
            return Err(format!(
                "polygon points are (nearly) coincident: they span {extent:e} m; give at least 3 points spanning >= {MIN_POLYGON_EXTENT:e} m"
            ));
        }
        // The point farthest from the first one, then the largest area any point spans with them.
        let d2 = |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2);
        let a = q[0];
        let b = q.iter().copied().fold(a, |best, v| if d2(a, v) > d2(a, best) { v } else { best });
        let ab = [b[0] - a[0], b[1] - a[1]];
        let area2 = q.iter().map(|v| (ab[0] * (v[1] - a[1]) - ab[1] * (v[0] - a[0])).abs()).fold(0.0f64, f64::max);
        if area2 <= 1e-12 * d2(a, b) {
            return Err("polygon points all lie on one line; give at least 3 points that are not collinear".into());
        }
        Ok(())
    }
}

/// Smallest extent (m) the points of a polygon / convex part may span; below it the convex hull
/// is numerically degenerate.
pub const MIN_POLYGON_EXTENT: f32 = 1e-6;
/// `physics.MassProps.mass` range in kg.
pub const MIN_MASS: f32 = 1e-9;
pub const MAX_MASS: f32 = 1e9;
/// `physics.MassProps.inertia` range in kg·m² (0 = never rotates is also allowed).
pub const MIN_INERTIA: f32 = 1e-15;
pub const MAX_INERTIA: f32 = 1e12;
/// `physics.Collider.density` range in kg/m² (0 = massless collider is also allowed).
pub const MIN_DENSITY: f32 = 1e-9;
pub const MAX_DENSITY: f32 = 1e9;
/// Largest `physics.Collider.impact_threshold` in newtons. No contact reaches it (the heaviest
/// body, 1e9 kg, stopped from 1e6 m/s within one 1/480 s step pushes with 5e17 N), so a larger
/// number is a mistake, not a threshold.
pub const MAX_IMPACT_THRESHOLD: f32 = 1e18;
/// A `spring` joint whose `stiffness` (N/m) and `damping` (N·s/m) are both below this applies
/// no force at all.
pub const MIN_SPRING_GAIN: f32 = 1e-6;

fn one() -> f32 {
    1.0
}
fn half() -> f32 {
    0.5
}
fn yes() -> bool {
    true
}
fn default_layer() -> u32 {
    1
}
fn default_mask() -> u32 {
    u32::MAX
}
fn default_motor_damping() -> f32 {
    DEFAULT_MOTOR_DAMPING
}

/// Default velocity gain of joint motors (acceleration model): reaches ~95% of `target_vel`
/// within a few ticks at 60 Hz for typical masses.
pub const DEFAULT_MOTOR_DAMPING: f32 = 50.0;

// ------------------------------------------------------------------------------------ RigidBody

/// How a body moves.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    /// Simulated: gravity, contacts, joints, impulses.
    #[default]
    Dynamic,
    /// Never moves by itself (ground, walls). Writing core.Transform2D still teleports it.
    Fixed,
    /// Moved by writing core.Transform2D each tick (velocity is derived, so it pushes dynamic
    /// bodies properly). Ignores gravity and contacts.
    KinematicPosition,
    /// Moved by its velocity (physics.Velocity / physics.set_velocity). Ignores gravity and contacts.
    KinematicVelocity,
}

/// `physics.RigidBody`: makes the entity a simulated body at `core.Transform2D`. Every field is
/// optional: `{}` is a dynamic body. Entities with only a `physics.Collider` get an implicit
/// fixed body.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct RigidBody {
    /// dynamic (default) | fixed | kinematic_position | kinematic_velocity.
    pub kind: BodyKind,
    /// Linear velocity damping in 1/s (0 = none). Like air drag.
    #[serde(deserialize_with = "check::non_negative")]
    pub linear_damping: f32,
    /// Angular velocity damping in 1/s (0 = none).
    #[serde(deserialize_with = "check::non_negative")]
    pub angular_damping: f32,
    /// Multiplier on world gravity (1 = normal, 0 = floats, -1 = falls up).
    #[serde(deserialize_with = "check::finite")]
    pub gravity_scale: f32,
    /// Bullet mode: also sweep against moving bodies. Fast bodies always sweep fixed geometry.
    /// The sweep ignores joints with `contacts: false`, so a bullet is stopped by a body it is
    /// jointed to; for jointed parts use `soft_ccd`.
    pub ccd: bool,
    /// Soft CCD: how far ahead of the body, in metres, contacts are predicted along its motion
    /// in one physics step (0 = off, the default). The solver then stops the body at what it is
    /// about to hit, so a fast body does not end up inside or behind a moving body. Give it the
    /// distance the body may travel in one step (speed × step time): beyond that it can still
    /// tunnel. Unlike `ccd` it honours depth layers, category bits and joints with
    /// `contacts: false`. Costs more contact pairs while the body moves fast.
    #[serde(deserialize_with = "check::non_negative")]
    pub soft_ccd: f32,
    /// May fall asleep when at rest (default true). Sleeping bodies cost nothing until touched.
    pub can_sleep: bool,
    /// Never rotate (characters, sliders).
    pub lock_rotation: bool,
}
impl Default for RigidBody {
    fn default() -> Self {
        RigidBody {
            kind: BodyKind::Dynamic,
            linear_damping: 0.0,
            angular_damping: 0.0,
            gravity_scale: 1.0,
            ccd: false,
            soft_ccd: 0.0,
            can_sleep: true,
            lock_rotation: false,
        }
    }
}
impl Component for RigidBody {
    const NAME: &'static str = "physics.RigidBody";
}

// ------------------------------------------------------------------------------------ Velocity

/// `physics.Velocity`: optional. Physics writes the body's velocity here after every tick;
/// writing it yourself sets the body's velocity (the change is detected at the next sync).
/// Also used as the initial velocity when the body is created.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Velocity {
    /// Linear velocity [vx, vy] in m/s (world frame).
    #[serde(deserialize_with = "check::vec2")]
    pub linvel: [f32; 2],
    /// Angular velocity in rad/s (CCW positive).
    #[serde(deserialize_with = "check::finite")]
    pub angvel: f32,
}
impl Component for Velocity {
    const NAME: &'static str = "physics.Velocity";
}

// ------------------------------------------------------------------------------------ Collider

/// Collision shape in the collider's local frame (metres). Externally tagged:
/// `{"circle": {"radius": 0.5}}`, `{"cuboid": {"half_extents": [1, 0.25]}}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    /// Circle centred on the collider origin.
    Circle {
        /// Radius in metres (> 0).
        #[serde(deserialize_with = "check::positive")]
        radius: f32,
    },
    /// Axis-aligned box (rotate it with Collider.rotation).
    Cuboid {
        /// Half width and half height [hx, hy] (> 0). A 1 m crate is [0.5, 0.5].
        #[serde(deserialize_with = "check::positive2")]
        half_extents: [f32; 2],
    },
    /// Capsule along the local Y axis (a pill standing up).
    Capsule {
        /// Distance from the origin to each cap centre (>= 0). Total height = 2*(half_height+radius).
        #[serde(deserialize_with = "check::non_negative")]
        half_height: f32,
        /// Cap radius (> 0).
        #[serde(deserialize_with = "check::positive")]
        radius: f32,
    },
    /// Convex hull of the points (order does not matter; concave input is convexified).
    Polygon {
        /// At least 3 local [x, y] points, not all on one line.
        #[serde(deserialize_with = "check::points")]
        points: Vec<[f32; 2]>,
    },
    /// Union of convex polygons (one compound collider). Gaps between parts stay empty, so a ring
    /// built from parts keeps its hole. Each part is convexified: split concave areas yourself.
    ConvexParts {
        /// Convex polygons, each at least 3 local [x, y] points.
        #[serde(deserialize_with = "check::parts")]
        parts: Vec<Vec<[f32; 2]>>,
    },
    /// Zero-thickness segment from `a` to `b` (static edges, ground lines).
    Segment {
        /// Start point (local).
        #[serde(deserialize_with = "check::vec2")]
        a: [f32; 2],
        /// End point (local).
        #[serde(deserialize_with = "check::vec2")]
        b: [f32; 2],
    },
    /// Open chain of segments through the points (static terrain). Zero thickness.
    Polyline {
        /// At least 2 local [x, y] points.
        points: Vec<[f32; 2]>,
    },
    /// Cooked 2D collider asset (gv_assets `Collider2D`: `.gvcol` file or an in-memory asset),
    /// e.g. "core:/parts/gear_32.gvcol". Loaded with Priority::Critical; exact convex parts with
    /// holes preserved, unless `solid`.
    Asset {
        /// Asset path "<package>:/<path>" or "/<path>".
        path: String,
        /// Fill the holes (default false): nothing can sit inside the part, and a part whose
        /// outline is convex (a beam with pin holes) becomes one polygon instead of the many
        /// thin pieces around its holes, which lock into each other once two such parts overlap.
        /// For parts whose holes only take pins (joints); needs the asset's `outlines`.
        #[serde(default)]
        solid: bool,
    },
}

/// `physics.Collider`: collision geometry and material of the entity's body. Minimal form:
/// `{"shape": {"circle": {"radius": 0.5}}}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collider {
    /// The shape: circle | cuboid | capsule | polygon | convex_parts | segment | polyline | asset.
    pub shape: Shape,
    /// Shape offset from the entity origin, [x, y] metres in the entity frame.
    #[serde(default, deserialize_with = "check::vec2")]
    pub offset: [f32; 2],
    /// Shape rotation relative to the entity, radians CCW.
    #[serde(default, deserialize_with = "check::finite")]
    pub rotation: f32,
    /// Mass density in kg/m² (default 1; 0 or 1e-9..=1e9). Mass = density × area unless
    /// physics.MassProps overrides it.
    #[serde(default = "one", deserialize_with = "check::density")]
    pub density: f32,
    /// Coulomb friction coefficient (default 0.5; pairs combine by average).
    #[serde(default = "half", deserialize_with = "check::non_negative")]
    pub friction: f32,
    /// Bounciness 0..=1 (default 0; pairs combine by average).
    #[serde(default, deserialize_with = "check::restitution")]
    pub restitution: f32,
    /// Sensor (trigger): detects overlaps (sensor_enter/sensor_exit signals) but never pushes.
    #[serde(default)]
    pub sensor: bool,
    /// Membership (category) bits: which collision categories this collider is in (default 1).
    /// Not the depth layer: that is `physics.DepthLayer`.
    #[serde(default = "default_layer")]
    pub layer: u32,
    /// Filter bits: which categories it collides with (default all). Two colliders interact only
    /// if each one's `layer` bits intersect the other's `mask` (and their depth layers match).
    #[serde(default = "default_mask")]
    pub mask: u32,
    /// Send contact_begin/contact_end/sensor_enter/sensor_exit signals to this entity (default true).
    #[serde(default = "yes")]
    pub signals: bool,
    /// Impact threshold in newtons (> 0, at most 1e18; default none = this collider asks for no
    /// impacts). A contact whose normal force rises above the threshold is published once as a
    /// `physics::Impact` event (Rust) with its point, normal, force and the impulse of the tick,
    /// and again only after the force fell back under it. Two touching colliders use the LOWER
    /// of their thresholds; one without a threshold takes the other's. The force is the contact
    /// impulse of one physics step divided by that step's length (`core.Time.dt` /
    /// `physics.Settings.substeps`), so the same hit reads `substeps` times higher with more
    /// substeps: choose the threshold for the project's settings. A resting body pushes with its
    /// weight (m·g), so keep the threshold above that. Sensors report no impacts.
    #[serde(default, deserialize_with = "check::opt_impact_threshold")]
    pub impact_threshold: Option<f32>,
    /// Also send the `impact` signal {other, point, normal, force, impulse} to this entity for
    /// every impact of its collider (default false). Needs a threshold on this collider or on
    /// the one it hits.
    #[serde(default)]
    pub impact_signal: bool,
}
impl Collider {
    /// A collider with default material for `shape`.
    pub fn new(shape: Shape) -> Self {
        Collider {
            shape,
            offset: [0.0; 2],
            rotation: 0.0,
            density: 1.0,
            friction: 0.5,
            restitution: 0.0,
            sensor: false,
            layer: 1,
            mask: u32::MAX,
            signals: true,
            impact_threshold: None,
            impact_signal: false,
        }
    }
}
impl Component for Collider {
    const NAME: &'static str = "physics.Collider";
}

// ------------------------------------------------------------------------------------ MassProps

/// How `physics.MassProps` combines with collider-derived mass.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MassMode {
    /// These values ARE the body's mass properties; collider densities are ignored.
    #[default]
    Replace,
    /// Added on top of the mass computed from collider densities.
    Add,
}

/// `physics.MassProps`: explicit mass properties, e.g. from a cooked `PartDef` (CAD mass,
/// centre of mass, inertia). Minimal form: `{"mass": 2.5}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MassProps {
    /// Mass in kg (1e-9..=1e9).
    #[serde(deserialize_with = "check::mass")]
    pub mass: f32,
    /// Centre of mass, entity-local [x, y] m. Default: the colliders' centroid (replace) or [0, 0] (add).
    #[serde(default, deserialize_with = "check::opt_vec2")]
    pub center: Option<[f32; 2]>,
    /// Moment of inertia about the centre of mass in kg·m² (0 or 1e-15..=1e12). Default: the
    /// colliders' shape inertia scaled to `mass` (replace) or 0 (add). 0 with no collider = never rotates.
    #[serde(default, deserialize_with = "check::opt_inertia")]
    pub inertia: Option<f32>,
    /// replace (default) | add.
    #[serde(default)]
    pub mode: MassMode,
}
impl Component for MassProps {
    const NAME: &'static str = "physics.MassProps";
}

// ------------------------------------------------------------------------------------ Joint

/// Motor model for joint motors.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MotorModel {
    /// Gains are accelerations: the same values work for light and heavy bodies (default).
    #[default]
    Acceleration,
    /// Gains are forces/torques: heavier bodies respond more slowly.
    Force,
}

/// Joint motor. Velocity motor: set `target_vel` (+ `damping` as the gain). Position (servo)
/// motor: set `target_pos` and `stiffness` > 0 (+ `damping`).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Motor {
    /// Target velocity: rad/s (revolute) or m/s (prismatic, along the axis).
    #[serde(default, deserialize_with = "check::finite")]
    pub target_vel: f32,
    /// Target position: rad (revolute; relative angle of b w.r.t. a in [-pi, pi]) or m (prismatic).
    #[serde(default, deserialize_with = "check::finite")]
    pub target_pos: f32,
    /// Spring gain toward `target_pos` (0 = pure velocity motor).
    #[serde(default, deserialize_with = "check::non_negative")]
    pub stiffness: f32,
    /// Gain toward `target_vel` (default 50).
    #[serde(default = "default_motor_damping", deserialize_with = "check::non_negative")]
    pub damping: f32,
    /// The most torque (N·m, revolute) or force (N, prismatic) the motor applies: a limit on
    /// the torque or force itself, whatever the tick length. Omit for unlimited.
    #[serde(default, deserialize_with = "check::opt_positive")]
    pub max_force: Option<f32>,
    /// acceleration (default) | force.
    #[serde(default)]
    pub model: MotorModel,
}
impl Default for Motor {
    fn default() -> Self {
        Motor {
            target_vel: 0.0,
            target_pos: 0.0,
            stiffness: 0.0,
            damping: DEFAULT_MOTOR_DAMPING,
            max_force: None,
            model: MotorModel::Acceleration,
        }
    }
}

/// Joint type and parameters. Anchors are in each body's local frame (entity origin), metres.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum JointKind {
    /// Hinge: b rotates about a shared pivot (wheels, cranks, gears on axles).
    Revolute {
        /// Pivot in a's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_a: [f32; 2],
        /// Pivot in b's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_b: [f32; 2],
        /// Angle limits [min, max] in radians (relative angle of b w.r.t. a). Omit = free.
        #[serde(default, deserialize_with = "check::opt_limits")]
        limits: Option<[f32; 2]>,
        /// Optional motor (rad/s, rad).
        #[serde(default)]
        motor: Option<Motor>,
    },
    /// Slider: b translates along `axis` (in a's frame); relative rotation is locked.
    Prismatic {
        /// Slide direction in a's local frame (normalized; must not be zero).
        #[serde(deserialize_with = "check::vec2")]
        axis: [f32; 2],
        /// Rail origin in a's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_a: [f32; 2],
        /// Attachment point in b's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_b: [f32; 2],
        /// Travel limits [min, max] in metres along the axis. Omit = unlimited.
        #[serde(default, deserialize_with = "check::opt_limits")]
        limits: Option<[f32; 2]>,
        /// Optional motor (m/s, m).
        #[serde(default)]
        motor: Option<Motor>,
    },
    /// Weld: b keeps its pose relative to a.
    Fixed {
        /// Weld point in a's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_a: [f32; 2],
        /// Weld point in b's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_b: [f32; 2],
        /// Rotation of b relative to a, radians.
        #[serde(default, deserialize_with = "check::finite")]
        angle: f32,
    },
    /// Rope: the anchors stay at most `length` apart. Closer, the rope is slack and pulls
    /// nothing; both bodies turn freely (cranes, pendulums, tethers). Change `length` to wind
    /// it in or out.
    Rope {
        /// Rope end in a's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_a: [f32; 2],
        /// Rope end in b's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_b: [f32; 2],
        /// Longest distance between the anchors, m (> 0).
        #[serde(deserialize_with = "check::positive")]
        length: f32,
    },
    /// Spring with a damper: pulls the anchors together when they are farther apart than
    /// `rest_length` and pushes them apart when closer, with the force
    /// `stiffness × (distance − rest_length) + damping × (rate of the distance)` along the line
    /// between them; both bodies turn freely (suspensions, bumpers, catapults). It has no motor
    /// and no limits: edit `rest_length`, `stiffness` or `damping` to drive it. While the
    /// anchors coincide the line has no direction and the spring applies nothing.
    Spring {
        /// Spring end in a's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_a: [f32; 2],
        /// Spring end in b's local frame.
        #[serde(default, deserialize_with = "check::vec2")]
        anchor_b: [f32; 2],
        /// Distance between the anchors at which the spring is relaxed, m (>= 0).
        #[serde(deserialize_with = "check::non_negative")]
        rest_length: f32,
        /// Spring constant in N/m (>= 0): the force per metre of stretch, whatever the masses.
        /// A weight m hangs m·g / stiffness below the rest length.
        #[serde(deserialize_with = "check::non_negative")]
        stiffness: f32,
        /// Damper constant in N·s/m (>= 0, default 0): the force per m/s of stretching. With
        /// `stiffness` 0 the joint is a pure damper; with both below 1e-6 it applies no force.
        #[serde(default, deserialize_with = "check::non_negative")]
        damping: f32,
    },
}

/// `physics.Joint`: put it on its OWN entity; it connects the bodies of entities `a` and `b`
/// (both need physics.RigidBody or physics.Collider). Despawn the joint entity to break it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Joint {
    /// First body's entity (anchors `anchor_a`, prismatic axis frame).
    pub a: Entity,
    /// Second body's entity.
    pub b: Entity,
    /// revolute | prismatic | fixed | rope | spring, e.g. {"revolute": {"anchor_a": [0, 1]}}.
    pub kind: JointKind,
    /// Let a and b collide with each other (default false).
    #[serde(default)]
    pub contacts_enabled: bool,
}
impl Joint {
    pub fn motor(&self) -> Option<&Motor> {
        match &self.kind {
            JointKind::Revolute { motor, .. } | JointKind::Prismatic { motor, .. } => motor.as_ref(),
            JointKind::Fixed { .. } | JointKind::Rope { .. } | JointKind::Spring { .. } => None,
        }
    }
    pub fn motor_mut(&mut self) -> Option<&mut Option<Motor>> {
        match &mut self.kind {
            JointKind::Revolute { motor, .. } | JointKind::Prismatic { motor, .. } => Some(motor),
            JointKind::Fixed { .. } | JointKind::Rope { .. } | JointKind::Spring { .. } => None,
        }
    }
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            JointKind::Revolute { .. } => "revolute",
            JointKind::Prismatic { .. } => "prismatic",
            JointKind::Fixed { .. } => "fixed",
            JointKind::Rope { .. } => "rope",
            JointKind::Spring { .. } => "spring",
        }
    }
}
impl Component for Joint {
    const NAME: &'static str = "physics.Joint";
}

// ------------------------------------------------------------------------------------ DepthLayer

/// `physics.DepthLayer`: the depth layer (plane of interaction) of the entity's body. Colliders
/// touch only colliders on the same layer, and colliders of entities without this component,
/// which are on every layer (ground, walls). Bodies on different layers interact only through a
/// `physics.Joint`. Changing `index` moves the body to that layer at the next sync, whatever is
/// there (`physics.snap_layer` checks first). Independent of `physics.Collider.layer` / `mask`
/// (category bits), which must also match.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct DepthLayer {
    /// Layer index (..., -1, 0, 1, ...); adjacent layers differ by 1.
    pub index: i32,
}
impl Component for DepthLayer {
    const NAME: &'static str = "physics.DepthLayer";
}

pub(crate) fn register(world: &mut gv_core::World) {
    world
        .register::<RigidBody>(
            "Simulated body at core.Transform2D. kind: dynamic|fixed|kinematic_position|kinematic_velocity; damping, gravity_scale, ccd, can_sleep, lock_rotation. {} = dynamic.",
        )
        .register::<Velocity>(
            "Body velocity {linvel:[vx,vy] m/s, angvel rad/s}. Written by physics every tick; writing it sets the velocity. Optional.",
        )
        .register::<Collider>(
            "Collision shape + material: shape circle|cuboid|capsule|polygon|convex_parts|segment|polyline|asset{path}; offset, rotation, density, friction, restitution, sensor, layer/mask bits, signals, impact_threshold (N) + impact_signal.",
        )
        .register::<MassProps>(
            "Explicit mass {mass kg, center?, inertia?, mode: replace|add}, e.g. from a cooked PartDef. Replace ignores collider densities.",
        )
        .register::<Joint>(
            "Joint on its own entity between bodies a and b: revolute{anchor_a, anchor_b, limits?, motor?} | prismatic{axis, ...} | fixed{...} | rope{length} | spring{rest_length, stiffness, damping}.",
        )
        .register::<DepthLayer>(
            "Depth layer {index}: the body touches only bodies on the same layer and bodies without this component (on every layer). Joints connect across layers. physics.snap_layer moves a body to another layer if nothing blocks it there.",
        );
}
