//! `RenderFrame`: everything the GPU side needs for one frame, produced by extraction in the
//! `Frame` stage. Plain data, inspectable in tests without a GPU.
use crate::{
    components::Projection,
    material::{MaterialId, MaterialParams},
    settings::{DebugLine, DebugText, DebugToggles, RenderSettings},
    sprite::{SpriteInstance, SpriteStats},
};
use glam::{Mat4, Vec2, Vec3, Vec4, camera::rh::proj};
use gv_assets::{AssetId, MeshData};
use gv_core::{Entity, JsonSchema};
use serde::Serialize;
use std::sync::Arc;

/// Axis-aligned box in world space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Aabb {
    /// The corner with the smallest [x, y, z], metres.
    #[schemars(with = "[f32; 3]")]
    pub min: Vec3,
    /// The corner with the largest [x, y, z], metres.
    #[schemars(with = "[f32; 3]")]
    pub max: Vec3,
}
impl Aabb {
    pub fn empty() -> Self {
        Aabb { min: Vec3::splat(f32::INFINITY), max: Vec3::splat(f32::NEG_INFINITY) }
    }
    pub fn is_empty(&self) -> bool {
        self.min.x > self.max.x
    }
    pub fn grow(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }
    pub fn union(&mut self, o: &Aabb) {
        if !o.is_empty() {
            self.grow(o.min);
            self.grow(o.max);
        }
    }
    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }
    pub fn corners(&self) -> [Vec3; 8] {
        let (a, b) = (self.min, self.max);
        [
            Vec3::new(a.x, a.y, a.z),
            Vec3::new(b.x, a.y, a.z),
            Vec3::new(a.x, b.y, a.z),
            Vec3::new(b.x, b.y, a.z),
            Vec3::new(a.x, a.y, b.z),
            Vec3::new(b.x, a.y, b.z),
            Vec3::new(a.x, b.y, b.z),
            Vec3::new(b.x, b.y, b.z),
        ]
    }
    /// World AABB of a local box under `m`.
    pub fn transformed(local: &[[f32; 3]; 2], m: &Mat4) -> Aabb {
        let l = Aabb { min: Vec3::from(local[0]), max: Vec3::from(local[1]) };
        let mut out = Aabb::empty();
        for c in l.corners() {
            out.grow(m.transform_point3(c));
        }
        out
    }
    /// Ray (origin, unit dir) intersection distance, if any (slab test).
    pub fn ray(&self, o: Vec3, d: Vec3) -> Option<f32> {
        let inv = d.recip();
        let t0 = (self.min - o) * inv;
        let t1 = (self.max - o) * inv;
        let tmin = t0.min(t1).max_element();
        let tmax = t0.max(t1).min_element();
        (tmax >= tmin.max(0.0)).then_some(tmin.max(0.0))
    }
}

/// Resolved camera for this frame (zoom and follow already applied).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct CameraFrame {
    /// Where the camera is, [x, y, z] in world metres.
    #[schemars(with = "[f32; 3]")]
    pub eye: Vec3,
    /// The point it looks at.
    #[schemars(with = "[f32; 3]")]
    pub target: Vec3,
    /// Its up direction.
    #[schemars(with = "[f32; 3]")]
    pub up: Vec3,
    /// Zoom already folded in (ortho height divided by zoom).
    pub projection: Projection,
    pub near: f32,
    pub far: f32,
    /// Bit mask of visual layers to draw.
    pub layers: u32,
    /// The camera entity, None for the automatic camera.
    pub entity: Option<Entity>,
}

impl Default for CameraFrame {
    fn default() -> Self {
        CameraFrame {
            eye: Vec3::new(0.0, 0.0, 12.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
            projection: Projection::default(),
            near: 0.05,
            far: 500.0,
            layers: u32::MAX,
            entity: None,
        }
    }
}

impl CameraFrame {
    /// Unit vector from target toward the eye (camera "back").
    pub fn back(&self) -> Vec3 {
        (self.eye - self.target).try_normalize().unwrap_or(Vec3::Z)
    }
    fn safe_up(&self) -> Vec3 {
        let b = self.back();
        if b.cross(self.up).length_squared() < 1e-8 { if b.y.abs() > 0.9 { Vec3::Z } else { Vec3::Y } } else { self.up }
    }
    pub fn view(&self) -> Mat4 {
        let eye = if (self.eye - self.target).length_squared() < 1e-12 { self.target + Vec3::Z } else { self.eye };
        glam::camera::rh::view::look_at_mat4(eye, self.target, self.safe_up())
    }
    /// Projection for `aspect` = width / height. `zero_to_one`: clip depth range 0..1 (Metal,
    /// WebGPU) vs -1..1 (GL).
    pub fn proj(&self, aspect: f32, zero_to_one: bool) -> Mat4 {
        let aspect = if aspect.is_finite() && aspect > 1e-4 { aspect } else { 16.0 / 9.0 };
        let near = self.near.max(1e-4);
        let far = self.far.max(near * 1.001);
        match self.projection {
            Projection::Perspective { fov_y } => {
                let f = fov_y.clamp(0.01, 3.0);
                if zero_to_one { proj::directx::perspective(f, aspect, near, far) } else { proj::opengl::perspective(f, aspect, near, far) }
            }
            Projection::Ortho { height } => {
                let h = height.abs().max(1e-4) * 0.5;
                let w = h * aspect;
                if zero_to_one {
                    proj::directx::orthographic(-w, w, -h, h, near, far)
                } else {
                    proj::opengl::orthographic(-w, w, -h, h, near, far)
                }
            }
        }
    }
    pub fn view_proj(&self, aspect: f32, zero_to_one: bool) -> Mat4 {
        self.proj(aspect, zero_to_one) * self.view()
    }
    /// World-space ray through normalized device coords (x, y in -1..1, +y up).
    pub fn ray(&self, ndc: Vec2, aspect: f32) -> (Vec3, Vec3) {
        let inv = self.view_proj(aspect, true).inverse();
        let a = inv * Vec4::new(ndc.x, ndc.y, 0.0, 1.0);
        let b = inv * Vec4::new(ndc.x, ndc.y, 1.0, 1.0);
        let (a, b) = (a.truncate() / a.w, b.truncate() / b.w);
        (a, (b - a).try_normalize().unwrap_or(-self.back()))
    }
    /// World point → pixel coordinates (top-left origin) and view depth; None if behind the eye.
    pub fn project(&self, p: Vec3, width: f32, height: f32) -> Option<(Vec2, f32)> {
        let c = self.view_proj(width / height, true) * p.extend(1.0);
        if c.w <= 1e-6 {
            return None;
        }
        let n = c.truncate() / c.w;
        let depth = -(self.view() * p.extend(1.0)).z;
        Some((Vec2::new((n.x * 0.5 + 0.5) * width, (0.5 - n.y * 0.5) * height), depth))
    }
}

/// A mesh used this frame. gv_gfx uploads `data` the first time it sees `(id, generation)`.
#[derive(Clone, Debug)]
pub struct FrameMesh {
    pub id: AssetId,
    pub generation: u64,
    pub path: String,
    pub data: Arc<MeshData>,
}

/// One drawn (entity, submesh). Instances are sorted so each [`Batch`] is a contiguous range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub entity: Entity,
    /// Index into `RenderFrame::meshes`.
    pub mesh: u32,
    pub submesh: u32,
    pub material: MaterialId,
    /// Local → world.
    pub model: Mat4,
    /// Linear RGBA multiplier.
    pub tint: [f32; 4],
    /// Visual.scale (the shader needs it for normals and pattern density).
    pub scale: [f32; 3],
    /// Per-entity pattern variation.
    pub seed: f32,
    /// View-space depth of the origin (sorting translucent instances).
    pub depth: f32,
}

/// Floats per instance in the GPU vertex buffer: 3 model rows + tint + (scale, seed).
pub const INSTANCE_FLOATS: usize = 20;

impl Instance {
    /// GPU layout (5 × vec4): model rows 0..2 (affine 3×4), tint, [scale.xyz, seed].
    pub fn gpu(&self) -> [f32; INSTANCE_FLOATS] {
        let r = self.model.transpose();
        let (r0, r1, r2) = (r.x_axis, r.y_axis, r.z_axis);
        [
            r0.x,
            r0.y,
            r0.z,
            r0.w,
            r1.x,
            r1.y,
            r1.z,
            r1.w,
            r2.x,
            r2.y,
            r2.z,
            r2.w,
            self.tint[0],
            self.tint[1],
            self.tint[2],
            self.tint[3],
            self.scale[0],
            self.scale[1],
            self.scale[2],
            self.seed,
        ]
    }
}

/// Instanced draw: `instance_count` instances of `mesh` indices `first_index..+index_count`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Batch {
    pub mesh: u32,
    pub submesh: u32,
    pub material: MaterialId,
    pub first_index: u32,
    pub index_count: u32,
    pub first_instance: u32,
    pub instance_count: u32,
    pub transparent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct DirLight {
    /// Unit direction the light travels.
    #[schemars(with = "[f32; 3]")]
    pub dir: Vec3,
    /// Linear RGB × intensity.
    #[schemars(with = "[f32; 3]")]
    pub color: Vec3,
    pub shadows: bool,
    pub entity: Option<Entity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PointLight {
    pub pos: Vec3,
    pub range: f32,
    /// Linear RGB × intensity.
    pub color: Vec3,
    pub entity: Option<Entity>,
}

pub const MAX_POINT_LIGHTS: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct FrameLights {
    /// Shadow-casting (or first) directional light.
    pub key: Option<DirLight>,
    /// Second directional light (no shadows).
    pub fill: Option<DirLight>,
    pub points: Vec<PointLight>,
    /// True when the default studio rig is used (no render.Light entities).
    pub default_rig: bool,
    /// Lights present but not used (over the per-frame limits).
    pub dropped: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MissingMesh {
    pub entity: Entity,
    pub mesh: String,
    /// "loading" or the error text.
    pub state: String,
    /// What to do about a failed mesh (`assets.info` / `assets.reload {path}` for files,
    /// `render.prims` for primitives). None while loading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl MissingMesh {
    /// A visual whose mesh failed: the error plus what to do about it.
    pub fn failed(entity: Entity, mesh: &str, error: String) -> Self {
        MissingMesh { entity, mesh: mesh.to_string(), state: error, hint: Some(failed_mesh_hint(mesh)) }
    }
}

/// The hint of a mesh that failed to load, decode or generate.
pub fn failed_mesh_hint(mesh: &str) -> String {
    if mesh.starts_with(crate::prim::PREFIX) {
        return "render.prims lists the primitives and their parameters".into();
    }
    let p = serde_json::to_string(mesh).unwrap_or_default();
    format!(
        "assets.info {{\"path\": {p}}} shows how the path resolves and why it failed; after fixing or adding the file, \
         assets.reload {{\"path\": {p}}} loads it again (drawn from the next frame)"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct FrameStats {
    /// Entities with render.Visual.
    pub visuals: usize,
    /// Visuals drawn (visible, on a camera layer, mesh ready).
    pub drawn: usize,
    pub hidden: usize,
    pub instances: usize,
    pub batches: usize,
    pub transparent_batches: usize,
    pub triangles: u64,
    pub meshes: usize,
    pub materials: usize,
    /// Visuals waiting for their mesh to load.
    pub pending_meshes: usize,
    /// First few visuals whose mesh is missing/failed/loading.
    pub missing: Vec<MissingMesh>,
    /// Material keys that failed to parse (they draw the magenta fallback).
    pub material_errors: Vec<String>,
    /// Live `render.draw` lines, texts and sprites (bounded by `MAX_DEBUG_LINES` /
    /// `MAX_DEBUG_TEXTS` / `MAX_DEBUG_SPRITES`).
    pub debug_lines: usize,
    pub debug_texts: usize,
    pub debug_sprites: usize,
    /// The unlit sprites of the frame: drawn, hidden by the camera's layers, dropped, invalid,
    /// and who fed them.
    pub sprites: SpriteStats,
    /// What the mesh resolver caches (generated primitives are evicted when unused).
    pub mesh_cache: MeshCacheStats,
    pub extract_ms: f64,
}

/// What the extraction's mesh resolver holds (`render.stats` → `stats.mesh_cache`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct MeshCacheStats {
    /// Paths with a cached lookup (ok or failed).
    pub paths: usize,
    /// Parametric primitives generated and currently held in `Assets`.
    pub generated: usize,
    pub generated_bytes: usize,
    /// Cooked meshes decoded from bytes (one per asset: the current generation).
    pub decoded: usize,
    /// Their vertex and index bytes (bounded by `MeshResolver::decoded_budget`).
    pub decoded_bytes: usize,
}

/// Everything gv_gfx needs for one frame. Stored as a runtime resource by extraction.
#[derive(Clone, Debug, Default)]
pub struct RenderFrame {
    /// Extraction counter (frames).
    pub frame: u64,
    pub tick: u64,
    /// Interpolation factor used (1.0 while paused).
    pub alpha: f32,
    pub camera: CameraFrame,
    /// True when no render.Camera is active and the view frames all parts automatically.
    pub auto_camera: bool,
    pub meshes: Vec<FrameMesh>,
    pub instances: Vec<Instance>,
    pub batches: Vec<Batch>,
    /// Material table snapshot, indexed by `MaterialId`.
    pub materials: Vec<MaterialParams>,
    pub lights: FrameLights,
    /// World bounds of all drawn instances (None if nothing is drawn).
    pub bounds: Option<Aabb>,
    pub settings: RenderSettings,
    pub debug: DebugToggles,
    /// Unlit sprites in the GPU layout ([`crate::sprite::SPRITE_FLOATS`] floats each), sorted
    /// back to front for `camera`; at most [`crate::sprite::MAX_SPRITES`]. The bounds, the
    /// shadows and picking do not know them.
    pub sprites: Vec<SpriteInstance>,
    pub lines: Vec<DebugLine>,
    pub texts: Vec<DebugText>,
    pub stats: FrameStats,
}

impl RenderFrame {
    pub fn material(&self, id: MaterialId) -> &MaterialParams {
        static FALLBACK: std::sync::OnceLock<MaterialParams> = std::sync::OnceLock::new();
        self.materials.get(id as usize).unwrap_or_else(|| FALLBACK.get_or_init(crate::material::fallback))
    }
}
