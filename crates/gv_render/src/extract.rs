//! Extraction: world → [`RenderFrame`] (Frame stage). Reads simulation state, never writes it;
//! only runtime caches (material table, mesh resolver, previous transforms) change.
//!
//! Interpolation: a PreTick system copies every `core.Transform2D` before the tick mutates it.
//! Extraction then draws `lerp(prev, current, alpha)` where `alpha = app.alpha()` (the
//! fraction of a tick accumulated but not simulated yet), so motion is smooth at any display
//! rate. While the sim is paused alpha is 1 (agents see exactly the current state).
use crate::{
    components::{Camera, Light, LightKind, Projection, Visual},
    frame::*,
    material::{MaterialId, MaterialTable},
    prim,
    settings::{DebugDraw, DebugLine, DebugText, DebugToggles, MAX_DEBUG_LINES, OverlayLines, RenderSettings},
};
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};
use gv_assets::{AssetId, AssetPath, Assets, LoadState, MeshData, Priority};
use gv_core::{App, Entity, Name, Transform2D};
use std::{collections::HashMap, sync::Arc};

/// Transforms captured at the start of the last tick (runtime; never serialized).
#[derive(Default)]
pub struct PrevTransforms {
    /// `world.tick` at capture time (u64::MAX = invalid).
    pub tick: u64,
    stamp: u32,
    slots: Vec<(u32, Entity, Transform2D)>,
}

impl PrevTransforms {
    pub fn capture<'a>(&mut self, tick: u64, it: impl Iterator<Item = (Entity, &'a Transform2D)>) {
        self.tick = tick;
        self.stamp = self.stamp.wrapping_add(1).max(1);
        for (e, t) in it {
            let i = e.index as usize;
            if i >= self.slots.len() {
                self.slots.resize(i + 1, (0, Entity { index: 0, generation: 0 }, Transform2D::default()));
            }
            self.slots[i] = (self.stamp, e, *t);
        }
    }
    pub fn invalidate(&mut self) {
        self.tick = u64::MAX;
        self.stamp = self.stamp.wrapping_add(1).max(1);
    }
    /// Transform of `e` at the previous tick, if captured exactly one tick ago.
    pub fn get(&self, e: Entity, world_tick: u64) -> Option<Transform2D> {
        if self.tick == u64::MAX || self.tick + 1 != world_tick {
            return None;
        }
        match self.slots.get(e.index as usize) {
            Some((s, pe, t)) if *s == self.stamp && *pe == e => Some(*t),
            _ => None,
        }
    }
}

/// Teleports farther than this (metres per tick) are not interpolated.
pub const SNAP_DISTANCE: f32 = 4.0;

/// Interpolate between two poses: position lerp, rotation along the shortest arc.
pub fn lerp_transform(a: &Transform2D, b: &Transform2D, alpha: f32) -> Transform2D {
    let d = Vec2::from(b.pos) - Vec2::from(a.pos);
    if d.length_squared() > SNAP_DISTANCE * SNAP_DISTANCE {
        return *b;
    }
    let mut dr = (b.rot - a.rot) % std::f32::consts::TAU;
    if dr > std::f32::consts::PI {
        dr -= std::f32::consts::TAU;
    } else if dr < -std::f32::consts::PI {
        dr += std::f32::consts::TAU;
    }
    Transform2D { pos: (Vec2::from(a.pos) + d * alpha).to_array(), rot: b.rot - dr * (1.0 - alpha) }
}

/// Generated primitive meshes, path lookups and decoded meshes unused for this many extractions
/// are dropped (regenerated or re-decoded on demand). Matches gv_gfx's GPU mesh eviction.
pub const MESH_CACHE_EVICT_FRAMES: u64 = 600;
/// Bytes of generated `builtin:/prim/...?k=v` meshes kept before the least recently used ones
/// (not drawn this frame) are dropped.
pub const PRIM_CACHE_BUDGET: usize = 64 << 20;
/// Bytes of cooked meshes decoded from `.gvmesh` bytes kept before the least recently used ones
/// (not drawn this frame) are dropped (decoded again when drawn).
pub const DECODED_CACHE_BUDGET: usize = 128 << 20;
/// Distinct material keys (valid + invalid) interned before the table is rebuilt from scratch.
pub const MAX_MATERIAL_KEYS: usize = 4096;
const SWEEP_EVERY: u64 = 60;

/// A decoded cooked mesh (or why it is not one) of one asset generation.
struct Decoded {
    generation: u64,
    mesh: Result<Arc<MeshData>, String>,
    /// Extraction clock of the last use.
    used: u64,
    bytes: usize,
}

struct PathEntry {
    id: Result<AssetId, String>,
    /// Extraction clock of the last use.
    used: u64,
    /// Bytes of the primitive mesh this resolver generated and inserted into `Assets` (0 = not
    /// generated here), with the generation it got there.
    generated: usize,
    generation: u64,
}

/// Maps mesh paths to ids, generates parametric primitives and decodes cooked `.gvmesh` bytes
/// (cached for the asset's current generation only: a hot reload replaces the decoded mesh at
/// once). Everything it caches is bounded: entries unused for [`MeshResolver::evict_after`]
/// extractions are dropped, and generated primitives beyond [`MeshResolver::budget`] bytes and
/// decoded meshes beyond [`MeshResolver::decoded_budget`] bytes are dropped least recently used
/// first (generated ones leave `Assets` too; both come back when a visual uses them again).
pub struct MeshResolver {
    clock: u64,
    ids: HashMap<String, PathEntry>,
    decoded: HashMap<AssetId, Decoded>,
    generated_bytes: usize,
    decoded_bytes: usize,
    /// Byte budget for generated primitives (default [`PRIM_CACHE_BUDGET`]).
    pub budget: usize,
    /// Byte budget for decoded cooked meshes (default [`DECODED_CACHE_BUDGET`]).
    pub decoded_budget: usize,
    /// Extractions without use after which an entry is dropped (default [`MESH_CACHE_EVICT_FRAMES`]).
    pub evict_after: u64,
}

impl Default for MeshResolver {
    fn default() -> Self {
        MeshResolver {
            clock: 0,
            ids: HashMap::new(),
            decoded: HashMap::new(),
            generated_bytes: 0,
            decoded_bytes: 0,
            budget: PRIM_CACHE_BUDGET,
            decoded_budget: DECODED_CACHE_BUDGET,
            evict_after: MESH_CACHE_EVICT_FRAMES,
        }
    }
}

pub enum MeshLookup {
    Ready(AssetId, u64, Arc<MeshData>),
    Pending,
    Failed(String),
}

/// Primitive generation never takes the frame down: a generator panic (a bug) becomes a failed
/// mesh, reported in `render.stats` like any bad parameter.
fn generate_prim(spec: &str) -> Result<MeshData, String> {
    match std::panic::catch_unwind(|| prim::generate(spec)) {
        Ok(r) => r,
        Err(p) => {
            let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            Err(format!("primitive generator failed on '{spec}': {msg}"))
        }
    }
}

fn mesh_bytes(m: &MeshData) -> usize {
    std::mem::size_of_val(m.vertices.as_slice()) + std::mem::size_of_val(m.indices.as_slice())
}

impl MeshResolver {
    /// Start an extraction (advances the use clock).
    pub fn begin_frame(&mut self) {
        self.clock += 1;
    }

    pub fn stats(&self) -> MeshCacheStats {
        MeshCacheStats {
            paths: self.ids.len(),
            generated: self.ids.values().filter(|e| e.generated > 0).count(),
            generated_bytes: self.generated_bytes,
            decoded: self.decoded.len(),
            decoded_bytes: self.decoded_bytes,
        }
    }

    pub fn resolve(&mut self, assets: &mut Assets, path: &str) -> MeshLookup {
        let clock = self.clock;
        let entry = self.ids.entry(path.to_string()).or_insert_with(|| PathEntry {
            id: AssetPath::parse(path).map(|p| p.id()),
            used: clock,
            generated: 0,
            generation: 0,
        });
        entry.used = clock;
        let id = match &entry.id {
            Ok(id) => *id,
            Err(e) => return MeshLookup::Failed(e.clone()),
        };
        if let Some(m) = assets.mesh(id) {
            return MeshLookup::Ready(id, assets.generation(id), m);
        }
        match assets.state(id) {
            LoadState::Unknown => {
                if let Some(spec) = path.strip_prefix(prim::PREFIX) {
                    // (re)generate; forget what an earlier generation of this path accounted for
                    self.generated_bytes -= std::mem::take(&mut entry.generated);
                    return match generate_prim(spec).and_then(|m| {
                        let bytes = mesh_bytes(&m);
                        assets.insert_mesh(path, m).map(|id| (id, bytes))
                    }) {
                        Ok((id, bytes)) => match assets.mesh(id) {
                            Some(m) => {
                                let generation = assets.generation(id);
                                entry.generated = bytes;
                                entry.generation = generation;
                                self.generated_bytes += bytes;
                                MeshLookup::Ready(id, generation, m)
                            }
                            None => MeshLookup::Failed("primitive vanished after insert".into()),
                        },
                        Err(e) => {
                            // Remember the failure so we don't regenerate every frame.
                            entry.id = Err(e.clone());
                            MeshLookup::Failed(e)
                        }
                    };
                }
                match assets.request(path, Priority::Normal) {
                    Ok(_) => self.after_request(assets, id),
                    Err(e) => MeshLookup::Failed(e),
                }
            }
            _ => self.after_request(assets, id),
        }
    }
    fn after_request(&mut self, assets: &Assets, id: AssetId) -> MeshLookup {
        match assets.state(id) {
            LoadState::Queued | LoadState::Loading | LoadState::Unknown => MeshLookup::Pending,
            LoadState::Failed(e) => MeshLookup::Failed(e),
            LoadState::Ready => {
                if let Some(m) = assets.mesh(id) {
                    return MeshLookup::Ready(id, assets.generation(id), m);
                }
                let generation = assets.generation(id);
                // one generation per asset: a reloaded file replaces the old decoded mesh now
                if self.decoded.get(&id).is_some_and(|d| d.generation != generation)
                    && let Some(old) = self.decoded.remove(&id)
                {
                    self.decoded_bytes -= old.bytes;
                }
                let d = match self.decoded.entry(id) {
                    std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        let mesh = match assets.bytes(id) {
                            Some(b) => gv_assets::decode_mesh(&b).map(Arc::new),
                            None => Err("asset is ready but holds neither a mesh nor bytes".into()),
                        };
                        let bytes = mesh.as_deref().map_or(0, mesh_bytes);
                        self.decoded_bytes += bytes;
                        v.insert(Decoded { generation, mesh, used: self.clock, bytes })
                    }
                };
                d.used = self.clock;
                match &d.mesh {
                    Ok(m) => MeshLookup::Ready(id, generation, m.clone()),
                    Err(e) => MeshLookup::Failed(format!("not a mesh: {e}")),
                }
            }
        }
    }

    /// End of an extraction: drop entries unused for `evict_after` extractions (checked every
    /// 60) and, past the byte budgets, generated primitives and decoded meshes not drawn this
    /// frame (least recently used first). Dropped primitives leave `Assets` too.
    pub fn end_frame(&mut self, assets: &mut Assets) {
        let now = self.clock;
        let over = self.generated_bytes > self.budget || self.decoded_bytes > self.decoded_budget;
        if !over && !now.is_multiple_of(SWEEP_EVERY) {
            return;
        }
        let ttl = self.evict_after.max(1);
        let stale: Vec<String> = self.ids.iter().filter(|(_, e)| now.saturating_sub(e.used) >= ttl).map(|(k, _)| k.clone()).collect();
        for k in stale {
            self.forget(&k, assets);
        }
        if self.generated_bytes > self.budget {
            let mut lru: Vec<(u64, String)> =
                self.ids.iter().filter(|(_, e)| e.generated > 0 && e.used < now).map(|(k, e)| (e.used, k.clone())).collect();
            lru.sort();
            for (_, k) in lru {
                if self.generated_bytes <= self.budget {
                    break;
                }
                self.forget(&k, assets);
            }
        }
        let mut freed = 0;
        self.decoded.retain(|_, d| {
            let keep = now.saturating_sub(d.used) < ttl;
            freed += if keep { 0 } else { d.bytes };
            keep
        });
        self.decoded_bytes -= freed;
        if self.decoded_bytes > self.decoded_budget {
            let mut lru: Vec<(u64, AssetId)> = self.decoded.iter().filter(|(_, d)| d.used < now).map(|(id, d)| (d.used, *id)).collect();
            lru.sort();
            for (_, id) in lru {
                if self.decoded_bytes <= self.decoded_budget {
                    break;
                }
                if let Some(d) = self.decoded.remove(&id) {
                    self.decoded_bytes -= d.bytes;
                }
            }
        }
    }

    fn forget(&mut self, path: &str, assets: &mut Assets) {
        let Some(e) = self.ids.remove(path) else { return };
        if e.generated > 0 {
            self.generated_bytes -= e.generated;
            // only the mesh we inserted (a game may have replaced it since)
            if let Ok(id) = e.id
                && assets.generation(id) == e.generation
            {
                assets.cancel(id);
            }
        }
    }
}

/// Stable per-entity pattern seed (0..1000).
fn entity_seed(e: Entity) -> f32 {
    let h = gv_core::snapshot::fnv1a(&e.index.to_le_bytes());
    (h % 1000) as f32
}

/// Local → world matrix of a visual at pose `t`.
pub fn model_matrix(t: &Transform2D, v: &Visual) -> Mat4 {
    let base = Mat4::from_translation(Vec3::new(t.pos[0], t.pos[1], v.z)) * Mat4::from_rotation_z(t.rot);
    let local = Mat4::from_translation(Vec3::new(v.offset[0], v.offset[1], 0.0));
    let e = v.euler;
    let rot = if e == [0.0; 3] { Mat4::IDENTITY } else { Mat4::from_quat(Quat::from_euler(EulerRot::XYZ, e[0], e[1], e[2])) };
    let s = Vec3::from(v.scale);
    let s = Vec3::new(nz(s.x), nz(s.y), nz(s.z));
    base * local * rot * Mat4::from_scale(s)
}
fn nz(x: f32) -> f32 {
    if !x.is_finite() {
        1.0
    } else if x.abs() < 1e-6 {
        1e-6_f32.copysign(x)
    } else {
        x
    }
}

/// Default studio rig: warm key from upper-left-front (shadows) + cool fill from the right.
pub fn default_rig() -> (DirLight, DirLight) {
    (
        DirLight { dir: Vec3::new(0.42, -0.62, -0.66).normalize(), color: Vec3::new(1.0, 0.95, 0.88) * 3.2, shadows: true, entity: None },
        DirLight { dir: Vec3::new(-0.75, -0.2, -0.62).normalize(), color: Vec3::new(0.72, 0.82, 1.0) * 0.9, shadows: false, entity: None },
    )
}

/// Eye/target so that `bounds` fills the view, looking along `-back` (perspective or ortho).
/// Returns (eye, target, ortho_height).
pub fn fit_view(bounds: &Aabb, back: Vec3, up: Vec3, projection: Projection, aspect: f32, margin: f32) -> (Vec3, Vec3, f32) {
    let c = bounds.center();
    let back = back.try_normalize().unwrap_or(Vec3::Z);
    let right = up.cross(back).try_normalize().unwrap_or(Vec3::X);
    let upv = back.cross(right);
    let aspect = if aspect > 1e-3 { aspect } else { 16.0 / 9.0 };
    let mut max_xy = Vec2::ZERO;
    let mut max_z = 0.0f32;
    for p in bounds.corners() {
        let d = p - c;
        max_xy = max_xy.max(Vec2::new(d.dot(right).abs(), d.dot(upv).abs()));
        max_z = max_z.max(d.dot(back));
    }
    let max_xy = max_xy.max(Vec2::splat(0.05)) * margin;
    match projection {
        Projection::Perspective { fov_y } => {
            let t = (fov_y.clamp(0.05, 3.0) * 0.5).tan();
            let mut dist: f32 = 0.0;
            for p in bounds.corners() {
                let d = p - c;
                let z = d.dot(back);
                dist = dist.max(z + d.dot(right).abs() * margin / (t * aspect)).max(z + d.dot(upv).abs() * margin / t);
            }
            let dist = dist.max(max_z + 0.5);
            (c + back * dist, c, 0.0)
        }
        Projection::Ortho { .. } => {
            let h = (max_xy.y * 2.0).max(max_xy.x * 2.0 / aspect);
            (c + back * (max_z + 10.0), c, h)
        }
    }
}

/// Resolve the active camera entity (highest priority, then first in dense order).
pub fn active_camera(app: &App) -> Option<Entity> {
    let cams = app.world.store::<Camera>();
    let mut best: Option<(i32, Entity)> = None;
    for (e, c) in cams.iter() {
        if c.active && best.is_none_or(|(p, _)| c.priority > p) {
            best = Some((c.priority, e));
        }
    }
    best.map(|(_, e)| e)
}

/// The pose a frame draws `e` at with interpolation factor `alpha`: between its pose a tick
/// ago and its pose now, as [`extract`] draws its visual (its pose now at alpha 1, and for an
/// entity that was not there a tick ago). For feeders that put sprites on an entity: what
/// they place with this is on the part in every frame, between ticks too.
pub fn drawn_pose(world: &gv_core::World, e: Entity, alpha: f32) -> Option<Transform2D> {
    let cur = *world.store::<Transform2D>().get(e)?;
    let before = if alpha < 1.0 { world.runtime::<PrevTransforms>().and_then(|prev| prev.get(e, world.tick)) } else { None };
    Some(match before {
        Some(p) => lerp_transform(&p, &cur, alpha),
        None => cur,
    })
}

/// Pose of `e` interpolated for this frame (current pose if no history).
fn pose(app: &App, prev: &PrevTransforms, e: Entity, alpha: f32) -> Option<Transform2D> {
    let cur = *app.world.store::<Transform2D>().get(e)?;
    Some(match prev.get(e, app.world.tick) {
        Some(p) if alpha < 1.0 => lerp_transform(&p, &cur, alpha),
        _ => cur,
    })
}

fn camera_frame(app: &App, prev: &PrevTransforms, e: Entity, alpha: f32) -> CameraFrame {
    let c = app.world.get_cloned::<Camera>(e).unwrap_or_default();
    camera_frame_of(app, prev, &c, Some(e), alpha)
}

fn camera_frame_of(app: &App, prev: &PrevTransforms, c: &Camera, e: Option<Entity>, alpha: f32) -> CameraFrame {
    let shift = c.follow.and_then(|f| pose(app, prev, f, alpha)).map_or(Vec3::ZERO, |t| Vec3::new(t.pos[0], t.pos[1], 0.0));
    let target = Vec3::from(c.target) + shift;
    let mut eye = Vec3::from(c.position) + shift;
    let zoom = if c.zoom.is_finite() && c.zoom > 1e-4 { c.zoom } else { 1.0 };
    let projection = match c.projection {
        Projection::Ortho { height } => Projection::Ortho { height: height / zoom },
        p @ Projection::Perspective { .. } => {
            eye = target + (eye - target) / zoom;
            p
        }
    };
    CameraFrame { eye, target, up: Vec3::Y, projection, near: c.near, far: c.far, layers: c.layers, entity: e }
}

/// Runtime aspect hint for the automatic camera (last rendered size, else 16:9).
fn aspect_hint(app: &App) -> f32 {
    app.world
        .runtime::<crate::settings::RendererStatus>()
        .filter(|s| s.width > 0 && s.height > 0)
        .map_or(16.0 / 9.0, |s| s.width as f32 / s.height as f32)
}

/// Build the frame. Pure w.r.t. simulation state (only runtime caches change).
pub fn extract(app: &mut App) -> RenderFrame {
    extract_impl(app, None)
}

/// The frame as it would look through camera `cam` (not necessarily in the world; `entity` is
/// the entity it belongs to, if any). `render.camera` validates edits with it before writing.
pub fn extract_with_camera(app: &mut App, cam: &Camera, entity: Option<Entity>) -> RenderFrame {
    extract_impl(app, Some((cam, entity)))
}

fn extract_impl(app: &mut App, cam: Option<(&Camera, Option<Entity>)>) -> RenderFrame {
    // Take runtime helpers out so we can borrow the world freely; they go back in even if the
    // extraction panics (a bug), so caches are not silently lost with the unwinding frame.
    let mut table = app.world.take_runtime::<MaterialTable>().unwrap_or_default();
    let mut resolver = app.world.take_runtime::<MeshResolver>().unwrap_or_default();
    let prev = app.world.take_runtime::<PrevTransforms>().unwrap_or_default();
    if table.len() + table.errors.len() > MAX_MATERIAL_KEYS {
        // bounded interning: material ids are only meaningful within one frame, so start over
        log::debug!(target: "render", "material table holds {} keys; rebuilding", table.len() + table.errors.len());
        table = MaterialTable::default();
    }
    resolver.begin_frame();
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build_frame(app, &mut table, &mut resolver, &prev, cam)));
    app.world.insert_runtime(table);
    app.world.insert_runtime(resolver);
    app.world.insert_runtime(prev);
    match out {
        Ok(f) => f,
        Err(p) => std::panic::resume_unwind(p),
    }
}

fn build_frame(
    app: &mut App,
    table: &mut MaterialTable,
    resolver: &mut MeshResolver,
    prev: &PrevTransforms,
    cam: Option<(&Camera, Option<Entity>)>,
) -> RenderFrame {
    let t0 = gv_core::perf::now();
    let paused = app.control.paused;
    let alpha = if paused { 1.0 } else { app.alpha() };
    let settings = app.world.runtime::<RenderSettings>().map(|s| s.clone()).unwrap_or_default();
    let debug = app.world.runtime::<DebugToggles>().map(|s| s.clone()).unwrap_or_default();
    let aspect = aspect_hint(app);

    let (auto_camera, mut camera) = match cam {
        Some((c, e)) => (false, camera_frame_of(app, prev, c, e, alpha)),
        None => {
            let cam_entity = active_camera(app);
            (cam_entity.is_none(), cam_entity.map(|e| camera_frame(app, prev, e, alpha)).unwrap_or_default())
        }
    };

    let mut frame = RenderFrame { tick: app.world.tick, alpha, settings, debug, ..Default::default() };
    let mut mesh_index: HashMap<(AssetId, u64), u32> = HashMap::new();
    let mut bounds = Aabb::empty();
    let mut visual_boxes: Vec<(Entity, Aabb, Mat4)> = Vec::new();
    {
        let visuals = app.world.store::<Visual>();
        let transforms = app.world.store::<Transform2D>();
        let mut assets = app.world.runtime_mut::<Assets>();
        frame.stats.visuals = visuals.len();
        for (e, v) in visuals.iter() {
            if !v.visible || (camera.layers & (1u32 << (v.layer.min(31)))) == 0 {
                frame.stats.hidden += 1;
                continue;
            }
            let Some(assets) = assets.as_deref_mut() else {
                if frame.stats.missing.len() < 8 {
                    frame.stats.missing.push(MissingMesh {
                        entity: e,
                        mesh: v.mesh.clone(),
                        state: "no Assets runtime (add AssetsPlugin)".into(),
                        hint: Some("add gv_assets::AssetsPlugin before RenderPlugin (gv_engine does)".into()),
                    });
                }
                continue;
            };
            let (id, generation, data) = match resolver.resolve(assets, &v.mesh) {
                MeshLookup::Ready(id, g, d) => (id, g, d),
                MeshLookup::Pending => {
                    frame.stats.pending_meshes += 1;
                    if frame.stats.missing.len() < 8 {
                        frame.stats.missing.push(MissingMesh { entity: e, mesh: v.mesh.clone(), state: "loading".into(), hint: None });
                    }
                    continue;
                }
                MeshLookup::Failed(err) => {
                    if frame.stats.missing.len() < 8 {
                        frame.stats.missing.push(MissingMesh::failed(e, &v.mesh, err));
                    }
                    continue;
                }
            };
            let Some(lod) = data.lods.first() else { continue };
            let cur = transforms.get(e).copied().unwrap_or_default();
            let t = match prev.get(e, frame.tick) {
                Some(p) if alpha < 1.0 => lerp_transform(&p, &cur, alpha),
                _ => cur,
            };
            let model = model_matrix(&t, v);
            let mi = *mesh_index.entry((id, generation)).or_insert_with(|| {
                frame.meshes.push(FrameMesh { id, generation, path: v.mesh.clone(), data: data.clone() });
                (frame.meshes.len() - 1) as u32
            });
            let wb = Aabb::transformed(&data.aabb, &model);
            bounds.union(&wb);
            visual_boxes.push((e, wb, model));
            frame.stats.drawn += 1;
            let seed = entity_seed(e);
            for (si, sm) in lod.iter().enumerate() {
                if sm.index_count == 0 {
                    continue;
                }
                let material: MaterialId = if v.material.is_empty() { table.intern(&sm.material) } else { table.intern(&v.material) };
                frame.stats.triangles += sm.index_count as u64 / 3;
                frame.instances.push(Instance {
                    entity: e,
                    mesh: mi,
                    submesh: si as u32,
                    material,
                    model,
                    tint: v.tint,
                    scale: v.scale.map(nz),
                    seed,
                    depth: 0.0,
                });
            }
        }
        if let Some(assets) = assets.as_deref_mut() {
            resolver.end_frame(assets);
        }
    }
    frame.stats.mesh_cache = resolver.stats();
    frame.bounds = (!bounds.is_empty()).then_some(bounds);

    // Automatic camera: straight-on perspective framing everything.
    if auto_camera {
        frame.auto_camera = true;
        if let Some(b) = frame.bounds {
            let p = Projection::Perspective { fov_y: 0.6 };
            let (eye, target, _) = fit_view(&b, Vec3::Z, Vec3::Y, p, aspect, 1.08);
            camera = CameraFrame { eye, target, projection: p, far: ((eye - target).length() * 4.0).max(100.0), ..CameraFrame::default() };
        }
    }
    frame.camera = camera;

    // Sort: opaque by (material, mesh, submesh) for batching; translucent back to front.
    let view = camera.view();
    for inst in &mut frame.instances {
        inst.depth = -(view * inst.model.w_axis).z;
    }
    let is_transparent = |i: &Instance| i.tint[3] < 0.999 || table.get(i.material).is_transparent();
    frame.instances.sort_by(|a, b| {
        let (ta, tb) = (is_transparent(a), is_transparent(b));
        ta.cmp(&tb).then_with(|| {
            if ta {
                b.depth.total_cmp(&a.depth)
            } else {
                (a.material, a.mesh, a.submesh).cmp(&(b.material, b.mesh, b.submesh)).then(a.entity.cmp(&b.entity))
            }
        })
    });
    for (i, inst) in frame.instances.iter().enumerate() {
        let transparent = is_transparent(inst);
        let sm = &frame.meshes[inst.mesh as usize].data.lods[0][inst.submesh as usize];
        if let Some(last) = frame.batches.last_mut()
            && last.mesh == inst.mesh
            && last.submesh == inst.submesh
            && last.material == inst.material
            && last.transparent == transparent
        {
            last.instance_count += 1;
            continue;
        }
        frame.batches.push(Batch {
            mesh: inst.mesh,
            submesh: inst.submesh,
            material: inst.material,
            first_index: sm.first_index,
            index_count: sm.index_count,
            first_instance: i as u32,
            instance_count: 1,
            transparent,
        });
    }

    frame.lights = gather_lights(app, prev, alpha, &frame.settings, camera.target);
    frame.materials = table.params().to_vec();
    frame.stats.instances = frame.instances.len();
    frame.stats.batches = frame.batches.len();
    frame.stats.transparent_batches = frame.batches.iter().filter(|b| b.transparent).count();
    frame.stats.meshes = frame.meshes.len();
    frame.stats.materials = table.len();
    frame.stats.material_errors = table.errors.keys().take(16).cloned().collect();

    (frame.sprites, frame.stats.sprites) = crate::sprite::extract(app, &frame.camera);

    debug_geometry(app, &mut frame, &visual_boxes);

    frame.stats.extract_ms = (gv_core::perf::now() - t0) * 1000.0;
    frame
}

fn gather_lights(app: &App, prev: &PrevTransforms, alpha: f32, settings: &RenderSettings, focus: Vec3) -> FrameLights {
    let lights = app.world.store::<Light>();
    let mut out = FrameLights::default();
    if lights.is_empty() {
        if settings.default_lights {
            let (k, f) = default_rig();
            out.key = Some(k);
            out.fill = Some(f);
            out.default_rig = true;
        }
        return out;
    }
    let mut dirs: Vec<DirLight> = Vec::new();
    let mut points: Vec<PointLight> = Vec::new();
    for (e, l) in lights.iter() {
        let color = Vec3::from(l.color).max(Vec3::ZERO) * l.intensity.max(0.0);
        match l.kind {
            LightKind::Directional { dir } => {
                let d = Vec3::from(dir).try_normalize().unwrap_or(Vec3::new(0.0, -1.0, -1.0).normalize());
                dirs.push(DirLight { dir: d, color, shadows: l.cast_shadows, entity: Some(e) });
            }
            LightKind::Point { range, z } => {
                let p = pose(app, prev, e, alpha).unwrap_or_default();
                points.push(PointLight { pos: Vec3::new(p.pos[0], p.pos[1], z), range: range.max(0.01), color, entity: Some(e) });
            }
        }
    }
    // Key = first shadow caster (else first directional); fill = next directional.
    if let Some(i) = dirs.iter().position(|d| d.shadows) {
        out.key = Some(dirs.remove(i));
    } else if !dirs.is_empty() {
        out.key = Some(dirs.remove(0));
    }
    if !dirs.is_empty() {
        let mut f = dirs.remove(0);
        f.shadows = false;
        out.fill = Some(f);
    }
    out.dropped = dirs.len();
    points.sort_by(|a, b| a.pos.distance_squared(focus).total_cmp(&b.pos.distance_squared(focus)));
    if points.len() > MAX_POINT_LIGHTS {
        out.dropped += points.len() - MAX_POINT_LIGHTS;
        points.truncate(MAX_POINT_LIGHTS);
    }
    out.points = points;
    out
}

const RED: [f32; 4] = [1.0, 0.25, 0.2, 1.0];
const GREEN: [f32; 4] = [0.3, 1.0, 0.3, 1.0];
const CYAN: [f32; 4] = [0.3, 0.9, 1.0, 1.0];

fn box_lines(out: &mut Vec<DebugLine>, b: &Aabb, color: [f32; 4]) {
    let c = b.corners();
    for (i, j) in [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)] {
        out.push(DebugLine { a: c[i].to_array(), b: c[j].to_array(), color });
    }
}

fn debug_geometry(app: &mut App, frame: &mut RenderFrame, boxes: &[(Entity, Aabb, Mat4)]) {
    let d = frame.debug.clone();
    if d.aabbs {
        for (_, b, _) in boxes {
            box_lines(&mut frame.lines, b, CYAN);
        }
    }
    if d.origins {
        for (_, b, m) in boxes {
            let o = m.w_axis.truncate();
            let len = ((b.max - b.min).max_element() * 0.35).max(0.05);
            let x = m.x_axis.truncate().try_normalize().unwrap_or(Vec3::X) * len;
            let y = m.y_axis.truncate().try_normalize().unwrap_or(Vec3::Y) * len;
            frame.lines.push(DebugLine { a: o.to_array(), b: (o + x).to_array(), color: RED });
            frame.lines.push(DebugLine { a: o.to_array(), b: (o + y).to_array(), color: GREEN });
        }
    }
    if d.names {
        let names = app.world.store::<Name>();
        for (e, b, m) in boxes {
            if let Some(n) = names.get(*e) {
                let p = Vec3::new(m.w_axis.x, b.max.y, b.max.z);
                frame.texts.push(DebugText { pos: p.to_array(), text: format!("{} {e}", n.0), color: [1.0, 1.0, 1.0, 1.0] });
            }
        }
    }
    if d.lights {
        let c = frame.camera.target;
        for l in frame.lights.key.iter().chain(frame.lights.fill.iter()) {
            let a = c - l.dir * 1.5;
            let col = if l.shadows { [1.0, 0.9, 0.3, 1.0] } else { [0.6, 0.7, 1.0, 1.0] };
            frame.lines.push(DebugLine { a: a.to_array(), b: c.to_array(), color: col });
        }
        for p in &frame.lights.points {
            for k in 0..32 {
                let a0 = std::f32::consts::TAU * k as f32 / 32.0;
                let a1 = std::f32::consts::TAU * (k + 1) as f32 / 32.0;
                let q = |a: f32| (p.pos + Vec3::new(a.cos(), a.sin(), 0.0) * p.range).to_array();
                frame.lines.push(DebugLine { a: q(a0), b: q(a1), color: [1.0, 0.8, 0.4, 0.6] });
            }
        }
    }
    if d.camera {
        let t = frame.camera.target;
        let s = 0.15;
        for ax in [Vec3::X, Vec3::Y, Vec3::Z] {
            frame.lines.push(DebugLine { a: (t - ax * s).to_array(), b: (t + ax * s).to_array(), color: [1.0, 0.3, 1.0, 1.0] });
        }
        if let Some(b) = frame.bounds {
            box_lines(&mut frame.lines, &b, [1.0, 0.3, 1.0, 0.5]);
        }
    }
    if let Some(o) = app.world.runtime::<OverlayLines>() {
        frame.lines.extend(o.lines.iter().take(MAX_DEBUG_LINES).cloned());
    }
    if let Some(dd) = app.world.runtime::<DebugDraw>() {
        // (what a tick drew for one frame is in the picture of the world as that tick left it)
        let tick = app.world.tick;
        frame.lines.extend(dd.lines.iter().filter(|(_, u)| DebugDraw::shows(*u, tick)).map(|(l, _)| l.clone()));
        frame.texts.extend(dd.texts.iter().filter(|(_, u)| DebugDraw::shows(*u, tick)).map(|(t, _)| t.clone()));
        (frame.stats.debug_lines, frame.stats.debug_texts, frame.stats.debug_sprites) = dd.shown(tick);
    }
}

/// Used by `render.camera {fit}` and tests: union of world AABBs of all visible visuals whose
/// meshes are ready, without building a whole frame.
pub fn visible_bounds(app: &mut App) -> Option<Aabb> {
    extract(app).bounds
}
