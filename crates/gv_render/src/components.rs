//! Render components (simulation state: serialized, hashed, saved). They only *describe* what
//! to draw; nothing here touches the GPU.
use gv_core::{Component, Entity, JsonSchema};
use serde::{Deserialize, Serialize};

fn one3() -> [f32; 3] {
    [1.0; 3]
}
fn white() -> [f32; 4] {
    [1.0; 4]
}
fn yes() -> bool {
    true
}
fn one() -> f32 {
    1.0
}
fn all_layers() -> u32 {
    u32::MAX
}

/// What an entity looks like: a mesh asset drawn with a procedural material at the entity's
/// `core.Transform2D` (XY + rotation about Z), pushed to depth `z`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Visual {
    /// Mesh asset path, e.g. "builtin:/prim/gear", "builtin:/prim/gear?teeth=24&bore=0.1" or
    /// "core:/parts/crank.gvmesh". `render.prims` lists the built-in primitives.
    pub mesh: String,
    /// Material key "pm/<id>?k=v&...", e.g. "pm/steel_brushed?tint=#b0b4ba&rough=0.3".
    /// Empty = use the materials baked into the mesh. `render.materials` lists ids and params.
    #[serde(default)]
    pub material: String,
    /// Non-uniform scale applied to the mesh (metres per mesh unit), [x, y, z].
    #[serde(default = "one3")]
    pub scale: [f32; 3],
    /// Depth offset: world Z of the mesh origin in metres (+Z is toward the camera). Use it to
    /// layer parts (e.g. gear trains at z = 0, 0.1, 0.2).
    #[serde(default)]
    pub z: f32,
    /// Linear RGBA multiplier on the material colour; alpha < 1 draws the entity translucent.
    #[serde(default = "white")]
    pub tint: [f32; 4],
    /// Hidden entities are skipped by extraction.
    #[serde(default = "yes")]
    pub visible: bool,
    /// Render layer 0..31. A camera draws the layers set in its `layers` bit mask.
    #[serde(default)]
    pub layer: u8,
    /// Local offset [x, y] in metres, in the entity's rotated frame (mesh origin ≠ body origin).
    #[serde(default)]
    pub offset: [f32; 2],
    /// Extra local rotation (Euler XYZ, radians) applied before the entity's 2D rotation,
    /// e.g. [0, 1.5708, 0] lays a Z-axis cylinder along X (an axle seen from the side).
    #[serde(default)]
    pub euler: [f32; 3],
}

impl Default for Visual {
    fn default() -> Self {
        Visual {
            mesh: "builtin:/prim/box".into(),
            material: String::new(),
            scale: one3(),
            z: 0.0,
            tint: white(),
            visible: true,
            layer: 0,
            offset: [0.0; 2],
            euler: [0.0; 3],
        }
    }
}
impl Component for Visual {
    const NAME: &'static str = "render.Visual";
}

/// Camera projection. JSON: `{"perspective": {"fov_y": 0.6}}` or `{"ortho": {"height": 10}}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Projection {
    /// Orthographic: `height` = visible world height in metres (at zoom 1).
    Ortho { height: f32 },
    /// Perspective: `fov_y` = vertical field of view in radians.
    Perspective { fov_y: f32 },
}
impl Default for Projection {
    fn default() -> Self {
        Projection::Perspective { fov_y: 0.6 }
    }
}

fn cam_pos() -> [f32; 3] {
    [0.0, 0.0, 12.0]
}
fn near() -> f32 {
    0.05
}
fn far() -> f32 {
    500.0
}

/// A viewpoint. The highest-`priority` active camera renders (ties: first spawned). With no
/// camera, the renderer frames all visible parts automatically (straight-on perspective).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    #[serde(default)]
    pub projection: Projection,
    /// Eye position in world metres. With `follow`, relative to the followed entity's XY.
    #[serde(default = "cam_pos")]
    pub position: [f32; 3],
    /// Look-at point in world metres. With `follow`, relative to the followed entity's XY.
    #[serde(default)]
    pub target: [f32; 3],
    /// Entity whose (interpolated) `core.Transform2D` position the camera tracks.
    #[serde(default)]
    pub follow: Option<Entity>,
    /// Magnification: ortho height / zoom; perspective eye distance / zoom.
    #[serde(default = "one")]
    pub zoom: f32,
    /// Near clip distance in metres.
    #[serde(default = "near")]
    pub near: f32,
    /// Far clip distance in metres.
    #[serde(default = "far")]
    pub far: f32,
    /// Inactive cameras are ignored.
    #[serde(default = "yes")]
    pub active: bool,
    /// Higher priority wins when several cameras are active.
    #[serde(default)]
    pub priority: i32,
    /// Bit mask of `render.Visual.layer`s this camera draws (default: all).
    #[serde(default = "all_layers")]
    pub layers: u32,
}
impl Default for Camera {
    fn default() -> Self {
        Camera {
            projection: Projection::default(),
            position: cam_pos(),
            target: [0.0; 3],
            follow: None,
            zoom: 1.0,
            near: near(),
            far: far(),
            active: true,
            priority: 0,
            layers: all_layers(),
        }
    }
}
impl Component for Camera {
    const NAME: &'static str = "render.Camera";
}

/// Light type. JSON: `{"directional": {"dir": [-0.4, -0.6, -0.7]}}` or
/// `{"point": {"range": 4, "z": 1.5}}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LightKind {
    /// Sun-like light; `dir` = direction the light travels (from the light into the scene).
    Directional { dir: [f32; 3] },
    /// Omni light at the entity's XY and height `z`; fades to zero at `range` metres.
    Point {
        range: f32,
        #[serde(default = "point_z")]
        z: f32,
    },
}
fn point_z() -> f32 {
    1.5
}

fn white3() -> [f32; 3] {
    [1.0; 3]
}

/// A light source. Up to 2 directional lights (the first with `cast_shadows` gets the shadow map)
/// and 4 point lights (nearest to the view centre) are used per frame. With no lights the
/// renderer uses a default studio rig (`render.settings` `default_lights`).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Light {
    pub kind: LightKind,
    /// Linear RGB colour (multiplied by `intensity`).
    #[serde(default = "white3")]
    pub color: [f32; 3],
    /// Brightness multiplier (≈3 for a key sun, ≈1 for fills, point lights 2..10).
    #[serde(default = "one")]
    pub intensity: f32,
    /// Directional lights only: render a shadow map.
    #[serde(default)]
    pub cast_shadows: bool,
}
impl Default for Light {
    fn default() -> Self {
        Light { kind: LightKind::Directional { dir: [0.4, -0.6, -0.7] }, color: white3(), intensity: 3.0, cast_shadows: true }
    }
}
impl Component for Light {
    const NAME: &'static str = "render.Light";
}

pub(crate) fn register(world: &mut gv_core::World) {
    world
        .register::<Visual>(
            "Draw a mesh asset with a procedural material at the entity's Transform2D; z = depth (+Z toward camera). See render.prims / render.materials.",
        )
        .register::<Camera>(
            "Viewpoint: perspective{fov_y} or ortho{height}, eye position/target (relative to `follow` if set), zoom, near/far. Highest-priority active camera renders.",
        )
        .register::<Light>(
            "Light: directional{dir} (first shadow caster gets the shadow map) or point{range, z} at the entity's XY. No lights = default studio rig.",
        );
}
