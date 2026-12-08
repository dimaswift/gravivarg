//! World-space outlines of colliders and joints (`physics.debug_shapes`), for the render debug
//! overlay and for agents that want to "see" the physics geometry. Not simulation state: the
//! output is only read, never fed back.
use rapier2d::parry::shape::TypedShape;
use rapier2d::prelude::{Pose, Rotation, Shape, Vector};
use serde::Serialize;
use std::f32::consts::PI;

/// Segments used for each capsule cap.
const CAP_SEGMENTS: usize = 8;

/// One outline: a circle or a polyline (closed for polygons/boxes/capsules).
#[derive(Serialize, schemars::JsonSchema, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outline {
    /// A circle.
    Circle {
        /// World centre.
        center: [f32; 2],
        /// m.
        radius: f32,
        /// World rotation of the shape (draw a radius line to show spin).
        angle: f32,
    },
    /// A polyline (a polygon when closed).
    Polyline {
        /// World points.
        points: Vec<[f32; 2]>,
        /// Last point connects back to the first.
        closed: bool,
    },
}

fn p2(v: Vector) -> [f32; 2] {
    [v.x, v.y]
}

fn poly(pose: &Pose, pts: impl IntoIterator<Item = Vector>, closed: bool) -> Outline {
    Outline::Polyline { points: pts.into_iter().map(|p| p2(pose.transform_point(p))).collect(), closed }
}

/// Outlines of `shape` placed at world `pose`, appended to `out`.
pub(crate) fn outlines(shape: &dyn Shape, pose: &Pose, out: &mut Vec<Outline>) {
    match shape.as_typed_shape() {
        TypedShape::Ball(b) => {
            out.push(Outline::Circle { center: p2(pose.translation), radius: b.radius, angle: pose.rotation.angle() });
        }
        TypedShape::Cuboid(c) => {
            let h = c.half_extents;
            let pts = [Vector::new(-h.x, -h.y), Vector::new(h.x, -h.y), Vector::new(h.x, h.y), Vector::new(-h.x, h.y)];
            out.push(poly(pose, pts, true));
        }
        TypedShape::Capsule(c) => {
            let (a, b, r) = (c.segment.a, c.segment.b, c.radius);
            let d = b - a;
            let dir = if d.length_squared() > 0.0 { d.normalize() } else { Vector::Y };
            let n = Vector::new(-dir.y, dir.x);
            let mut pts = Vec::with_capacity(2 * (CAP_SEGMENTS + 1));
            // Cap around b sweeps -n -> dir -> n; cap around a sweeps n -> -dir -> -n (CCW).
            for (centre, start) in [(b, -n), (a, n)] {
                for i in 0..=CAP_SEGMENTS {
                    let rot = Rotation::new(PI * i as f32 / CAP_SEGMENTS as f32);
                    pts.push(centre + rot.transform_vector(start) * r);
                }
            }
            out.push(poly(pose, pts, true));
        }
        TypedShape::Segment(s) => out.push(poly(pose, [s.a, s.b], false)),
        TypedShape::Triangle(t) => out.push(poly(pose, [t.a, t.b, t.c], true)),
        TypedShape::ConvexPolygon(p) => out.push(poly(pose, p.points().iter().copied(), true)),
        TypedShape::Polyline(p) => out.push(poly(pose, p.vertices().iter().copied(), false)),
        TypedShape::Compound(c) => {
            for (sub_pose, sub) in c.shapes() {
                outlines(sub.as_ref(), &(*pose * *sub_pose), out);
            }
        }
        _ => {
            // Other parry shapes are never created by gv_physics; draw their bounding box.
            let a = shape.compute_local_aabb();
            let pts = [a.mins, Vector::new(a.maxs.x, a.mins.y), a.maxs, Vector::new(a.mins.x, a.maxs.y)];
            out.push(poly(pose, pts, true));
        }
    }
}
