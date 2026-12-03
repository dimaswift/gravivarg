//! `render.debug {"physics": true}`: the physics colliders and joints drawn as outlines every
//! frame. gv_render and gv_physics are siblings that do not know each other; the engine asks
//! `physics.debug_shapes` (by name, read-only) and hands the outlines to the renderer as
//! [`gv_render::OverlayLines`] before the extraction.
//!
//! The outlines show the physics state of the current tick; drawn meshes are interpolated
//! between the last two ticks (`app.alpha()`), so while running an outline can lead its mesh
//! by up to one tick. While paused they coincide.
use gv_core::{App, Value, json};
use gv_render::{DebugToggles, OverlayLines, settings::DebugLine};

/// Stage::Frame order: before `render.extract` (0).
pub const ORDER: i32 = -10;
/// Shapes asked for per frame (physics.debug_shapes `limit`).
const MAX_SHAPES: u32 = 4096;
/// Segments of a circle outline.
const CIRCLE_SEGMENTS: usize = 24;

const DYNAMIC: [f32; 4] = [0.35, 1.0, 0.45, 1.0];
const SLEEPING: [f32; 4] = [0.45, 0.6, 0.45, 0.8];
const FIXED: [f32; 4] = [0.55, 0.7, 1.0, 1.0];
const KINEMATIC: [f32; 4] = [1.0, 0.6, 0.2, 1.0];
const SENSOR: [f32; 4] = [1.0, 0.9, 0.2, 0.7];
const JOINT: [f32; 4] = [1.0, 0.35, 1.0, 1.0];

/// The Frame system: fill [`OverlayLines`] from `physics.debug_shapes` while the toggle is on,
/// empty it when it is off.
pub fn physics_overlay(app: &mut App) {
    let on = app.world.runtime::<DebugToggles>().is_some_and(|d| d.physics);
    let has_lines = app.world.runtime::<OverlayLines>().is_some_and(|o| !o.lines.is_empty());
    if !on {
        if has_lines {
            app.world.runtime_or_default::<OverlayLines>().lines.clear();
        }
        return;
    }
    let lines = match app.call_read_only("physics.debug_shapes", json!({"limit": MAX_SHAPES})) {
        Ok(v) => outline_lines(&v),
        Err(e) => {
            log::debug!(target: "engine", "render.debug physics: physics.debug_shapes failed: {e}");
            Vec::new()
        }
    };
    app.world.runtime_or_default::<OverlayLines>().lines = lines;
}

fn v2(v: &Value) -> Option<[f32; 2]> {
    Some([v.get(0)?.as_f64()? as f32, v.get(1)?.as_f64()? as f32])
}

fn line(out: &mut Vec<DebugLine>, a: [f32; 2], b: [f32; 2], color: [f32; 4]) {
    out.push(DebugLine { a: [a[0], a[1], 0.0], b: [b[0], b[1], 0.0], color });
}

/// Lines (z = 0) for a `physics.debug_shapes` reply: circles as polygons with a radius line
/// that shows the rotation, polylines as they are, joints as body → anchor → anchor → body.
pub fn outline_lines(reply: &Value) -> Vec<DebugLine> {
    let mut out = Vec::new();
    for shape in reply["shapes"].as_array().into_iter().flatten() {
        let color = if shape["sensor"] == true {
            SENSOR
        } else {
            match shape["body"].as_str() {
                Some("dynamic") if shape["sleeping"] == true => SLEEPING,
                Some("dynamic") => DYNAMIC,
                Some(k) if k.starts_with("kinematic") => KINEMATIC,
                _ => FIXED,
            }
        };
        for o in shape["outlines"].as_array().into_iter().flatten() {
            match o["type"].as_str() {
                Some("circle") => {
                    let (Some(c), Some(r)) = (v2(&o["center"]), o["radius"].as_f64()) else { continue };
                    let (r, angle) = (r as f32, o["angle"].as_f64().unwrap_or(0.0) as f32);
                    let at = |k: usize| {
                        let a = angle + std::f32::consts::TAU * k as f32 / CIRCLE_SEGMENTS as f32;
                        [c[0] + r * a.cos(), c[1] + r * a.sin()]
                    };
                    for k in 0..CIRCLE_SEGMENTS {
                        line(&mut out, at(k), at(k + 1), color);
                    }
                    line(&mut out, c, at(0), color);
                }
                Some("polyline") => {
                    let pts: Vec<[f32; 2]> = o["points"].as_array().into_iter().flatten().filter_map(v2).collect();
                    for w in pts.windows(2) {
                        line(&mut out, w[0], w[1], color);
                    }
                    if o["closed"] == true
                        && pts.len() > 2
                        && let (Some(&first), Some(&last)) = (pts.first(), pts.last())
                    {
                        line(&mut out, last, first, color);
                    }
                }
                _ => {}
            }
        }
    }
    for j in reply["joints"].as_array().into_iter().flatten() {
        let p = |k: &str| v2(&j[k]);
        let (Some(ba), Some(aa), Some(ab), Some(bb)) = (p("body_a"), p("anchor_a"), p("anchor_b"), p("body_b")) else { continue };
        line(&mut out, ba, aa, JOINT);
        line(&mut out, aa, ab, JOINT);
        line(&mut out, ab, bb, JOINT);
    }
    out
}
