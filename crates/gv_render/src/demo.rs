//! A showcase scene of primitives in every material family, used by the `shot` example, the
//! golden-image tests and as a quick visual smoke test (`gv_render::demo::spawn_showcase`), and
//! a test card for the unlit sprites ([`spawn_sprite_card`]).
use crate::{
    components::{Camera, Projection, Visual},
    sprite::{DrawSprite, SpriteBlend, SpriteShape},
};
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

fn sprite(pos: [f32; 3], half: [f32; 2], shape: SpriteShape, blend: SpriteBlend, color: [f32; 4]) -> DrawSprite {
    DrawSprite { pos, half_length: half[0], half_width: Some(half[1]), axis: None, shape, color, blend, layer: 0 }
}

/// The sprites of the test card ([`spawn_sprite_card`]), in the order they are submitted
/// (which is not back to front). The game's scale: millimetres, on depth layers 8 mm apart.
pub fn sprite_card() -> Vec<DrawSprite> {
    use SpriteBlend::{Add, Alpha};
    use SpriteShape::{Dot, Puff, Spark};
    let streak = |pos, color, blend| DrawSprite { axis: Some([1.0, 0.0]), ..sprite(pos, [0.012, 0.0035], Spark, blend, color) };
    let mut out = vec![
        // a quarter of the picture: a large veil of smoke between the back layer and the middle one
        sprite([0.065, -0.005, -0.004], [0.09, 0.09], Puff, Alpha, [0.78, 0.8, 0.82, 0.5]),
        // the depth test at the plate (z = 0) and the gear (z = +8 mm):
        // in front of the plate's corner, behind its other corner, and between the plate and the gear
        sprite([-0.15, 0.095, 0.004], [0.007, 0.007], Dot, Alpha, [0.9, 0.1, 0.08, 1.0]),
        sprite([-0.03, 0.095, -0.004], [0.007, 0.007], Dot, Alpha, [0.9, 0.1, 0.08, 1.0]),
        sprite([-0.036, 0.062, 0.004], [0.011, 0.011], Puff, Alpha, [0.45, 0.04, 0.5, 0.95]),
        sprite([-0.075, 0.03, 0.004], [0.009, 0.009], Puff, Add, [0.2, 0.9, 1.0, 1.0]),
        // every shape in both blends over the backdrop: alpha above, additive below
        sprite([0.0, 0.0, 0.0], [0.009, 0.009], Dot, Alpha, [0.92, 0.92, 0.88, 1.0]),
        sprite([0.03, 0.0, 0.0], [0.011, 0.011], Puff, Alpha, [0.03, 0.03, 0.035, 0.9]),
        streak([0.062, 0.0, 0.0], [1.0, 0.75, 0.2, 1.0], Alpha),
        sprite([0.0, -0.03, 0.0], [0.009, 0.009], Dot, Add, [0.1, 0.35, 1.0, 1.0]),
        sprite([0.03, -0.03, 0.0], [0.011, 0.011], Puff, Add, [1.0, 0.4, 0.08, 1.0]),
        streak([0.062, -0.03, 0.0], [8.0, 4.0, 1.0, 1.0], Add),
        // overlapping alpha sprites on three depth layers, submitted near, far, middle: the
        // nearest (red) has to end up on top, the farthest (blue) at the bottom
        sprite([-0.142, -0.028, 0.012], [0.011, 0.011], Dot, Alpha, [0.85, 0.08, 0.06, 0.85]),
        sprite([-0.118, -0.028, -0.004], [0.011, 0.011], Dot, Alpha, [0.08, 0.15, 0.85, 0.85]),
        sprite([-0.130, -0.038, 0.004], [0.011, 0.011], Dot, Alpha, [0.1, 0.7, 0.12, 0.85]),
    ];
    // streaks at twelve angles, heads outward, and two thin beams (dots with an axis)
    let fan = [-0.105f32, -0.095];
    for k in 0..12 {
        let a = k as f32 * PI / 6.0;
        let (c, s) = (a.cos(), a.sin());
        out.push(DrawSprite {
            axis: Some([c, s]),
            ..sprite([fan[0] + c * 0.017, fan[1] + s * 0.017, 0.004], [0.011, 0.002], Spark, Add, [6.0, 2.6, 0.6, 1.0])
        });
    }
    out.push(DrawSprite { axis: Some([0.94, 0.34]), ..sprite([-0.1, 0.0, 0.004], [0.04, 0.0012], Dot, Alpha, [0.2, 0.95, 0.9, 1.0]) });
    out.push(DrawSprite { axis: Some([0.94, -0.34]), ..sprite([-0.1, 0.0, 0.004], [0.04, 0.0012], Dot, Add, [1.0, 0.2, 0.9, 1.0]) });
    // on the dark block: an additive glow of rgb 8 (white-hot core), and two faint additive
    // puffs that overlap (brighter where they do)
    out.push(sprite([0.045, -0.095, 0.004], [0.016, 0.016], Puff, Add, [8.0, 3.0, 0.6, 1.0]));
    out.push(sprite([0.105, -0.095, 0.004], [0.014, 0.014], Puff, Add, [0.12, 0.3, 1.0, 1.0]));
    out.push(sprite([0.123, -0.095, 0.004], [0.014, 0.014], Puff, Add, [0.12, 0.3, 1.0, 1.0]));
    // smaller than a pixel of a 320 x 240 picture (1.16 mm) and up: white dots of 0.1 to 1.6 mm
    // half size, alpha blended above and additive below, in front of the dark box
    for (i, half) in [0.0001f32, 0.0002, 0.0004, 0.0008, 0.0016].into_iter().enumerate() {
        let x = 0.075 + i as f32 * 0.0125;
        out.push(sprite([x, 0.088, 0.0], [half, half], Dot, Alpha, [1.0, 1.0, 1.0, 1.0]));
        out.push(sprite([x, 0.076, 0.0], [half, half], Dot, Add, [1.0, 1.0, 1.0, 1.0]));
        out.push(sprite([x, 0.064, 0.0], [half, half], Puff, Add, [4.0, 4.0, 4.0, 1.0]));
    }
    out
}

/// Spawn the sprite test card: lit parts on the three depth layers of the game (a steel plate at
/// z = 0, a brass gear in front of it at +8 mm, a painted box behind at -8 mm, a dark block), a
/// camera straight on (37 cm x 28 cm in view at 4:3), and the sprites of [`sprite_card`] drawn
/// through `render.draw` for an hour. Returns the camera.
pub fn spawn_sprite_card(app: &mut App) -> Entity {
    let part = |mesh: &str, material: &str, z: f32| vis(mesh, material, ONE, z);
    spawn(app, "plate", [-0.09, 0.06], 0.0, part("builtin:/prim/box?w=0.12&h=0.07&d=0.004&bevel=0.001", "pm/steel_brushed", 0.0));
    spawn(
        app,
        "gear",
        [-0.04, 0.035],
        0.1,
        vis("builtin:/prim/gear?teeth=14&bore=0.12", "pm/brass?brush=radial", [0.06, 0.06, 0.02], 0.008),
    );
    spawn(
        app,
        "box",
        [0.10, 0.07],
        0.0,
        part("builtin:/prim/box?w=0.09&h=0.06&d=0.004&bevel=0.001", "pm/steel_painted?tint=#1f4a3a&wear=0", -0.008),
    );
    spawn(app, "block", [0.09, -0.095], 0.0, part("builtin:/prim/box?w=0.16&h=0.045&d=0.004&bevel=0.001", "pm/rubber", 0.0));
    let cam = app.world.spawn_named("camera");
    app.world.insert(
        cam,
        Camera {
            projection: Projection::Perspective { fov_y: 0.6 },
            position: [0.0, 0.0, 0.45],
            target: [0.0, 0.0, 0.0],
            ..Camera::default()
        },
    );
    for (method, params) in [
        ("render.settings", serde_json::json!({"backdrop_z": -0.04, "grid_spacing": 0.01})),
        ("render.draw", serde_json::json!({"sprites": sprite_card(), "seconds": 3600})),
    ] {
        if let Err(e) = app.call(method, params) {
            log::error!(target: "render", "sprite card: {method} failed: {e:?}");
        }
    }
    cam
}
