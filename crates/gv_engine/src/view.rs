//! Camera projection for input: which point of the z = 0 plane (the physics plane) is under a
//! normalized screen position, and where a plane point appears on screen.
//!
//! This is simulation code (`input.apply` stores the result in `input.State`), so it follows
//! the determinism rules: plain IEEE `f32` arithmetic in a fixed order (no SIMD, no fused
//! multiply-add), `libm` for the one transcendental function (`tanf`), and inputs taken from
//! simulation state only (the `render.Camera` component, the followed entity's current
//! `core.Transform2D`, the viewport stored in `input.State`), never interpolated poses.
//!
//! The geometry matches what gv_render draws (`gv_render::frame::CameraFrame`: right-handed
//! look-at with up +Y, `fov_y` clamped to 0.01..3, ortho `height` = visible world height,
//! `zoom` and `follow` applied as in extraction), so the cursor sits on the rendered point.
use gv_core::{Transform2D, World};
use gv_render::{Camera, Projection};

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// Unit vector, or `fallback` for (near-)zero or non-finite input.
fn normalize_or(a: V3, fallback: V3) -> V3 {
    let l2 = dot(a, a);
    if !(l2.is_finite() && l2 > 1e-20) {
        return fallback;
    }
    // sqrt is correctly rounded (IEEE 754) on every target: deterministic
    scale(a, 1.0 / l2.sqrt())
}
fn finite3(a: V3) -> bool {
    a.iter().all(|x| x.is_finite())
}

/// Lens of a [`PlaneView`] (zoom already applied).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lens {
    /// Vertical field of view in radians.
    Perspective { fov_y: f32 },
    /// Visible world height in metres.
    Ortho { height: f32 },
}

/// A resolved camera (follow and zoom applied) that maps between normalized screen positions
/// (0..1, origin top-left) and the z = 0 plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaneView {
    pub eye: V3,
    pub target: V3,
    pub lens: Lens,
    /// Far clip distance (m): where a cursor ray that never meets the plane is cut off.
    pub far: f32,
}

/// Orthonormal camera basis: (right, up, back), back = from the target toward the eye.
struct Basis {
    eye: V3,
    right: V3,
    up: V3,
    back: V3,
}

impl PlaneView {
    /// The view `camera` renders. `follow` is the current position of the followed entity
    /// (`camera.follow`), if it exists.
    pub fn from_camera(camera: &Camera, follow: Option<[f32; 2]>) -> PlaneView {
        let shift = follow.filter(|p| p[0].is_finite() && p[1].is_finite()).map_or([0.0; 3], |p| [p[0], p[1], 0.0]);
        let target = add(camera.target, shift);
        let mut eye = add(camera.position, shift);
        let zoom = if camera.zoom.is_finite() && camera.zoom > 1e-4 { camera.zoom } else { 1.0 };
        let lens = match camera.projection {
            Projection::Ortho { height } => Lens::Ortho { height: height / zoom },
            Projection::Perspective { fov_y } => {
                eye = add(target, scale(sub(eye, target), 1.0 / zoom));
                Lens::Perspective { fov_y }
            }
        };
        PlaneView { eye, target, lens, far: camera.far }
    }

    /// Same degenerate-case handling as `CameraFrame::view` (eye on the target → look along
    /// -Z; view direction parallel to +Y → up = +Z).
    fn basis(&self) -> Basis {
        let (mut eye, target) = (self.eye, self.target);
        if !finite3(eye) || !finite3(target) {
            eye = [0.0, 0.0, 12.0];
            return Basis { eye, right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], back: [0.0, 0.0, 1.0] };
        }
        if dot(sub(eye, target), sub(eye, target)) < 1e-12 {
            eye = add(target, [0.0, 0.0, 1.0]);
        }
        let back = normalize_or(sub(eye, target), [0.0, 0.0, 1.0]);
        let mut up = [0.0, 1.0, 0.0];
        let c = cross(back, up);
        if dot(c, c) < 1e-8 {
            up = if back[1].abs() > 0.9 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] };
        }
        let right = normalize_or(cross(up, back), [1.0, 0.0, 0.0]);
        Basis { eye, right, up: cross(back, right), back }
    }

    /// Half extents of the view at unit distance (perspective) or in metres (ortho).
    fn half_extents(&self, aspect: f32) -> (f32, f32) {
        let aspect = sane_aspect(aspect);
        let h = match self.lens {
            Lens::Perspective { fov_y } => {
                let f = if fov_y.is_finite() { fov_y.clamp(0.01, 3.0) } else { 0.6 };
                libm::tanf(f * 0.5)
            }
            Lens::Ortho { height } => {
                let h = if height.is_finite() { height.abs() } else { 10.0 };
                h.max(1e-4) * 0.5
            }
        };
        (h * aspect, h)
    }

    /// The point of the z = 0 plane under normalized screen position `screen` for a viewport
    /// of aspect ratio `aspect` (width / height). A perspective ray that does not meet the
    /// plane in front of the eye (cursor above the horizon) is cut off at `far` metres and
    /// dropped onto the plane; an ortho ray parallel to the plane uses the target's depth.
    pub fn screen_to_plane(&self, screen: [f32; 2], aspect: f32) -> [f32; 2] {
        self.screen_to_plane_z(screen, aspect, 0.0)
    }

    /// Like [`Self::screen_to_plane`] for the plane at height `z` (a depth layer drawn in front
    /// of or behind z = 0): the point of that plane under the screen position.
    pub fn screen_to_plane_z(&self, screen: [f32; 2], aspect: f32, z: f32) -> [f32; 2] {
        let b = self.basis();
        let (hw, hh) = self.half_extents(aspect);
        let nx = screen[0] * 2.0 - 1.0;
        let ny = 1.0 - screen[1] * 2.0;
        let (origin, dir) = match self.lens {
            Lens::Perspective { .. } => {
                let d = add(add(scale(b.back, -1.0), scale(b.right, nx * hw)), scale(b.up, ny * hh));
                (b.eye, normalize_or(d, scale(b.back, -1.0)))
            }
            Lens::Ortho { .. } => (add(add(b.eye, scale(b.right, nx * hw)), scale(b.up, ny * hh)), scale(b.back, -1.0)),
        };
        let t = if dir[2].abs() > 1e-9 { (z - origin[2]) / dir[2] } else { f32::NAN };
        let t = match self.lens {
            Lens::Perspective { .. } if !(t.is_finite() && t > 0.0) => {
                if self.far.is_finite() && self.far > 0.0 {
                    self.far
                } else {
                    500.0
                }
            }
            Lens::Ortho { .. } if !t.is_finite() => dot(sub(self.target, origin), dir),
            _ => t,
        };
        [origin[0] + dir[0] * t, origin[1] + dir[1] * t]
    }

    /// Where plane point `pos` (z = 0) appears: normalized screen position (0..1 inside the
    /// view, origin top-left), or None if it is behind a perspective eye.
    pub fn plane_to_screen(&self, pos: [f32; 2], aspect: f32) -> Option<[f32; 2]> {
        self.plane_to_screen_z(pos, aspect, 0.0)
    }

    /// Like [`Self::plane_to_screen`] for a point of the plane at height `z`.
    pub fn plane_to_screen_z(&self, pos: [f32; 2], aspect: f32, z: f32) -> Option<[f32; 2]> {
        let b = self.basis();
        let (hw, hh) = self.half_extents(aspect);
        let v = sub([pos[0], pos[1], z], b.eye);
        let (x, y, depth) = (dot(v, b.right), dot(v, b.up), -dot(v, b.back));
        let (nx, ny) = match self.lens {
            Lens::Perspective { .. } => {
                if depth.is_nan() || depth <= 1e-6 {
                    return None;
                }
                (x / (depth * hw), y / (depth * hh))
            }
            Lens::Ortho { .. } => (x / hw, y / hh),
        };
        let s = [(nx + 1.0) * 0.5, (1.0 - ny) * 0.5];
        (s[0].is_finite() && s[1].is_finite()).then_some(s)
    }
}

/// Width / height, with the renderer's fallback (16:9) for degenerate values.
pub fn sane_aspect(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 1e-4 { aspect } else { 16.0 / 9.0 }
}

/// The active `render.Camera` (highest `priority`, ties: first in storage order — the rule
/// gv_render uses) and its resolved view. None without an active camera.
pub fn active_camera_view(world: &World) -> Option<(gv_core::Entity, PlaneView)> {
    if !world.is_registered::<Camera>() {
        return None;
    }
    let (e, cam) = {
        let cams = world.store::<Camera>();
        let mut best: Option<(i32, gv_core::Entity)> = None;
        for (e, c) in cams.iter() {
            if c.active && best.is_none_or(|(p, _)| c.priority > p) {
                best = Some((c.priority, e));
            }
        }
        let e = best?.1;
        (e, cams.get(e)?.clone())
    };
    let follow = cam.follow.filter(|_| world.is_registered::<Transform2D>()).and_then(|f| world.get::<Transform2D>(f).map(|t| t.pos));
    Some((e, PlaneView::from_camera(&cam, follow)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gv_render::frame::CameraFrame;

    fn cam(projection: Projection, position: V3, target: V3, zoom: f32) -> Camera {
        Camera { projection, position, target, zoom, ..Camera::default() }
    }

    fn close(a: [f32; 2], b: [f32; 2], tol: f32) -> bool {
        (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol
    }

    /// Plane points around the view target (all in front of the camera).
    fn near_target(v: &PlaneView) -> [[f32; 2]; 4] {
        let t = v.target;
        [[t[0], t[1]], [t[0] + 0.5, t[1] - 0.4], [t[0] - 0.6, t[1] + 0.3], [t[0] + 0.2, t[1] + 0.45]]
    }

    fn cameras() -> Vec<(Camera, Option<[f32; 2]>)> {
        vec![
            (Camera::default(), None),
            (cam(Projection::Perspective { fov_y: 0.56 }, [0.9, 1.4, 10.0], [0.0, -0.05, 0.0], 1.0), None),
            (cam(Projection::Perspective { fov_y: 1.1 }, [-3.0, 2.0, 6.0], [1.0, 0.5, 0.0], 2.5), Some([4.0, -1.5])),
            (cam(Projection::Ortho { height: 8.0 }, [0.0, 0.0, 20.0], [0.0, 0.0, 0.0], 1.0), None),
            (cam(Projection::Ortho { height: 12.0 }, [2.0, -3.0, 15.0], [1.0, 1.0, 0.0], 0.5), Some([-2.0, 3.0])),
        ]
    }

    #[test]
    fn screen_plane_round_trip() {
        for (c, follow) in cameras() {
            let v = PlaneView::from_camera(&c, follow);
            for aspect in [16.0 / 9.0, 1.0, 0.6] {
                for s in [[0.5, 0.5], [0.0, 0.0], [1.0, 1.0], [0.25, 0.75], [0.9, 0.1]] {
                    let p = v.screen_to_plane(s, aspect);
                    let back = v.plane_to_screen(p, aspect).unwrap_or_else(|| panic!("{c:?}: {p:?} not visible"));
                    assert!(close(back, s, 1e-4), "{c:?} aspect {aspect}: {s:?} → {p:?} → {back:?}");
                }
                for p in near_target(&v) {
                    let s = v.plane_to_screen(p, aspect).unwrap();
                    let w = v.screen_to_plane(s, aspect);
                    assert!(close(w, p, 1e-3), "{c:?} aspect {aspect}: {p:?} → {s:?} → {w:?}");
                }
            }
        }
    }

    /// The mapping agrees with what the renderer draws (gv_render's glam projection).
    #[test]
    fn matches_the_renderer_projection() {
        for (c, follow) in cameras() {
            let v = PlaneView::from_camera(&c, follow);
            let projection = match v.lens {
                Lens::Perspective { fov_y } => Projection::Perspective { fov_y },
                Lens::Ortho { height } => Projection::Ortho { height },
            };
            let frame =
                CameraFrame { eye: v.eye.into(), target: v.target.into(), projection, near: c.near, far: c.far, ..CameraFrame::default() };
            let (w, h) = (1600.0, 900.0);
            for p in near_target(&v) {
                let (px, _) = frame.project([p[0], p[1], 0.0].into(), w, h).unwrap();
                let s = v.plane_to_screen(p, w / h).unwrap();
                assert!(close(s, [px.x / w, px.y / h], 1e-4), "{c:?}: {p:?} renderer {px:?} vs {s:?}");
            }
        }
    }

    /// Planes in front of and behind z = 0 (depth layers): round trip, agreement with the
    /// renderer, and z = 0 is exactly the plain mapping.
    #[test]
    fn other_depth_planes_round_trip_and_match_the_renderer() {
        for (c, follow) in cameras() {
            let v = PlaneView::from_camera(&c, follow);
            let projection = match v.lens {
                Lens::Perspective { fov_y } => Projection::Perspective { fov_y },
                Lens::Ortho { height } => Projection::Ortho { height },
            };
            let frame =
                CameraFrame { eye: v.eye.into(), target: v.target.into(), projection, near: c.near, far: c.far, ..CameraFrame::default() };
            let (w, h) = (1600.0, 900.0);
            for z in [-0.4, -0.016, 0.008, 0.3] {
                for s in [[0.5, 0.5], [0.1, 0.2], [0.8, 0.9]] {
                    let p = v.screen_to_plane_z(s, w / h, z);
                    let back = v.plane_to_screen_z(p, w / h, z).unwrap();
                    assert!(close(back, s, 1e-4), "{c:?} z {z}: {s:?} → {p:?} → {back:?}");
                    let (px, _) = frame.project([p[0], p[1], z].into(), w, h).unwrap();
                    assert!(close(s, [px.x / w, px.y / h], 1e-4), "{c:?} z {z}: renderer {px:?} vs {s:?}");
                }
            }
            for s in [[0.5, 0.5], [0.0, 1.0], [0.3, 0.7]] {
                assert_eq!(v.screen_to_plane_z(s, 1.5, 0.0), v.screen_to_plane(s, 1.5));
                let p = v.screen_to_plane(s, 1.5);
                assert_eq!(v.plane_to_screen_z(p, 1.5, 0.0), v.plane_to_screen(p, 1.5));
            }
        }
        // a perspective camera straight above the origin: a nearer plane is hit closer to the axis
        let c = cam(Projection::Perspective { fov_y: 0.6 }, [0.0, 0.0, 1.0], [0.0; 3], 1.0);
        let v = PlaneView::from_camera(&c, None);
        let far = v.screen_to_plane_z([1.0, 0.5], 1.0, 0.0)[0];
        let near = v.screen_to_plane_z([1.0, 0.5], 1.0, 0.5)[0];
        assert!((near - far * 0.5).abs() < 1e-5, "{near} vs {far}");
    }

    #[test]
    fn centre_of_the_screen_is_the_target_and_zoom_magnifies() {
        let c = cam(Projection::Perspective { fov_y: 0.6 }, [1.0, 2.0, 12.0], [1.0, 2.0, 0.0], 1.0);
        let v = PlaneView::from_camera(&c, None);
        assert!(close(v.screen_to_plane([0.5, 0.5], 1.5), [1.0, 2.0], 1e-6));
        let edge = v.screen_to_plane([1.0, 0.5], 1.0)[0] - 1.0;
        assert!((edge - 12.0 * libm::tanf(0.3)).abs() < 1e-4, "{edge}");
        let zoomed = PlaneView::from_camera(&Camera { zoom: 2.0, ..c.clone() }, None).screen_to_plane([1.0, 0.5], 1.0)[0] - 1.0;
        assert!((zoomed - edge * 0.5).abs() < 1e-4, "{zoomed} vs {edge}");
        // follow shifts eye and target
        let f = PlaneView::from_camera(&c, Some([10.0, -1.0]));
        assert!(close(f.screen_to_plane([0.5, 0.5], 1.5), [11.0, 1.0], 1e-5));
        // ortho: y spans exactly `height / zoom`, x the same times the aspect
        let o = PlaneView::from_camera(&cam(Projection::Ortho { height: 10.0 }, [0.0, 0.0, 30.0], [0.0; 3], 2.0), None);
        assert!(close(o.screen_to_plane([0.0, 0.0], 2.0), [-5.0, 2.5], 1e-5));
    }

    #[test]
    fn rays_that_miss_the_plane_are_finite() {
        // camera looking along the plane: the upper half of the screen never meets z = 0
        let c = cam(Projection::Perspective { fov_y: 0.8 }, [0.0, -10.0, 1.0], [0.0, 10.0, 1.0], 1.0);
        let v = PlaneView::from_camera(&c, None);
        let p = v.screen_to_plane([0.5, 0.1], 1.0);
        assert!(p[0].is_finite() && p[1] > 0.0, "{p:?}");
        assert_eq!(v.plane_to_screen([0.0, -20.0], 1.0), None, "behind the eye");
        // degenerate cameras never produce NaN
        for bad in [
            cam(Projection::Perspective { fov_y: f32::NAN }, [0.0; 3], [0.0; 3], 0.0),
            cam(Projection::Ortho { height: 0.0 }, [0.0, 5.0, 0.0], [0.0; 3], f32::INFINITY),
            cam(Projection::Perspective { fov_y: 0.6 }, [f32::NAN, 0.0, 1.0], [0.0; 3], 1.0),
        ] {
            let p = PlaneView::from_camera(&bad, None).screen_to_plane([0.3, 0.6], f32::NAN);
            assert!(p[0].is_finite() && p[1].is_finite(), "{bad:?} → {p:?}");
        }
    }
}
