//! A showcase scene of primitives in every material family, used by the `shot` example, the
//! golden-image tests and as a quick visual smoke test (`gv_render::demo::spawn_showcase`).
use crate::components::{Camera, Projection, Visual};
use gv_core::{App, Entity, Transform2D};
use std::f32::consts::PI;

fn spawn(app: &mut App, name: &str, pos: [f32; 2], rot: f32, v: Visual) -> Entity {
    let e = app.world.spawn_named(name);
    app.world.insert(e, Transform2D { pos, rot });
    app.world.insert(e, v);
    e
}

const ONE: [f32; 3] = [1.0; 3];

fn vis(mesh: &str, material: &str, scale: [f32; 3], z: f32) -> Visual {
    Visual { mesh: mesh.into(), material: material.into(), scale, z, ..Visual::default() }
}

/// Spawn the showcase (≈6 × 3.5 m, centred on the origin) plus a camera. Returns the camera.
pub fn spawn_showcase(app: &mut App) -> Entity {
    // Two meshing gears: same module m = OD / (teeth + 2).
    let (n1, n2) = (24.0f32, 12.0f32);
    let od1 = 2.0;
    let m = od1 / (n1 + 2.0);
    let od2 = m * (n2 + 2.0);
    let center = m * (n1 + n2) * 0.5;
    let a = [-1.55, 0.35];
    spawn(app, "gear_big", a, 0.0, vis("builtin:/prim/gear?teeth=24", "pm/steel_brushed?brush=radial", [od1, od1, 1.0], 0.0));
    spawn(
        app,
        "gear_small",
        [a[0] + center, a[1]],
        PI / n2,
        vis("builtin:/prim/gear?teeth=12&bore=0.1", "pm/brass?brush=radial", [od2, od2, 1.0], 0.0),
    );
    spawn(app, "axle", a, 0.0, vis("builtin:/prim/cylinder?r=0.15&h=0.55", "pm/steel_brushed?rough=0.18&strength=0.3", ONE, 0.0));
    // Machine bed (cast iron) and things standing on it.
    spawn(app, "bed", [0.0, -1.6], 0.0, vis("builtin:/prim/box?w=5.6&h=0.5&d=0.9&bevel=0.04", "pm/steel_cast", ONE, -0.15));
    spawn(app, "block", [-2.25, -1.08], 0.0, vis("builtin:/prim/box?w=1.1&h=0.55&d=0.5&bevel=0.03", "pm/wood", ONE, 0.0));
    spawn(app, "ball", [2.45, -1.05], 0.0, vis("builtin:/prim/sphere?r=0.3", "pm/steel_brushed?rough=0.1&strength=0.15", ONE, 0.0));
    // Painted Meccano strip leaning across the scene.
    spawn(
        app,
        "strip",
        [1.05, -0.62],
        0.32,
        vis("builtin:/prim/plate?w=3&h=0.36&t=0.04&holes=9x1&hole_r=0.09", "pm/steel_painted?wear=0.25", ONE, 0.12),
    );
    // Wheel: rubber tyre on an aluminium hub.
    let w = [2.2, 0.85];
    spawn(app, "tyre", w, 0.0, vis("builtin:/prim/tube?r=0.575&inner=0.41&h=0.28", "pm/rubber", ONE, 0.0));
    spawn(app, "hub", w, 0.0, vis("builtin:/prim/cylinder?r=0.42&h=0.22&bevel=0.03", "pm/aluminium?brush=radial", ONE, 0.0));
    // Copper rod lying along X, an arrow, and an acrylic cover in front.
    let rod = vis("builtin:/prim/cylinder?r=0.06&h=1.7", "pm/copper", ONE, 0.1);
    spawn(app, "rod", [0.9, 1.45], 0.0, Visual { euler: [0.0, PI / 2.0, 0.0], ..rod });
    spawn(app, "arrow", [0.35, -1.0], PI / 2.0, vis("builtin:/prim/arrow?len=0.75&w=0.06&t=0.06", "pm/plastic", ONE, 0.25));
    spawn(app, "cover", [0.85, 0.3], 0.0, vis("builtin:/prim/box?w=1.1&h=0.8&d=0.04&bevel=0.01", "pm/acrylic", ONE, 0.5));
    let cam = app.world.spawn_named("camera");
    app.world.insert(
        cam,
        Camera {
            projection: Projection::Perspective { fov_y: 0.56 },
            position: [0.9, 1.4, 10.0],
            target: [0.0, -0.05, 0.0],
            ..Camera::default()
        },
    );
    cam
}
