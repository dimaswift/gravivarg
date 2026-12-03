//! Asset data types shared across crates. **CONTRACT**: gv_render/gv_gfx (meshes), gv_physics
//! (colliders), gv_script/gv_audio (bytes) depend on these. Don't rename or remove. Extending a
//! type stored in a postcard format (the cooked formats below, snapshots) is a breaking change:
//! postcard is positional, so `#[serde(default)]` only helps JSON readers; bump the format's
//! magic (and re-cook) instead.
//!
//! Coordinate convention (docs/ARCHITECTURE.md §5): engine space = glTF space: X right, Y up,
//! Z toward the camera, metres. Cooked assets are already converted (SolidCraft exports mm, Z-up;
//! the cooker fixes both).
use serde::{Deserialize, Serialize};
use std::fmt;

/// Stable id of an asset path: FNV-1a 64 of the canonical path string. Same on every platform and
/// every run, so it may appear in logs and tests (but persist *paths*, not ids).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AssetId(pub u64);
impl fmt::Debug for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AssetId({:016x})", self.0)
    }
}

/// `"<package>:/<path>"`, e.g. `"core:/meshes/gear_32.glb"`. The package id selects the mount;
/// packages loaded later (mods) may *override* the same path of an earlier package via their
/// manifest. `"/<path>"` without a package resolves through the override stack (topmost first).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct AssetPath {
    /// Empty = resolve through the override stack.
    pub package: String,
    /// Always starts with '/', forward slashes, no '..' segments.
    pub path: String,
}

impl AssetPath {
    pub fn parse(s: &str) -> Result<Self, String> {
        let (package, path) = match s.split_once(":/") {
            Some((p, rest)) => (p.to_string(), format!("/{rest}")),
            None if s.starts_with('/') => (String::new(), s.to_string()),
            None => {
                return Err(format!("bad asset path '{s}': expected '<package>:/<path>' or '/<path>'"));
            }
        };
        if !package.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.') {
            return Err(format!("bad package id '{package}' in '{s}' (allowed: a-z A-Z 0-9 _ - .)"));
        }
        if path.split('/').any(|seg| seg == ".." || seg == ".") || path.contains('\\') || path.contains("//") {
            return Err(format!("bad asset path '{s}': no '.', '..', '\\\\' or empty segments"));
        }
        Ok(AssetPath { package, path })
    }
    pub fn id(&self) -> AssetId {
        AssetId(gv_core::snapshot::fnv1a(self.to_string().as_bytes()))
    }
    /// Lower-case extension without the dot ("glb", "lua", "ogg").
    pub fn extension(&self) -> Option<String> {
        self.path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| !e.contains('/'))
    }
}
impl fmt::Display for AssetPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.package.is_empty() { write!(f, "{}", self.path) } else { write!(f, "{}:{}", self.package, self.path) }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", content = "error", rename_all = "snake_case")]
pub enum LoadState {
    /// Never requested.
    Unknown,
    Queued,
    Loading,
    Ready,
    Failed(String),
}

/// Load priority. `Critical` = simulation depends on it (colliders, scripts, scenes): the engine
/// does not advance ticks while any Critical asset is pending (the *loading gate*), which keeps
/// the simulation deterministic regardless of IO timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Critical,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
}

/// A range of `MeshData::indices` drawn with one material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubMesh {
    pub first_index: u32,
    pub index_count: u32,
    /// Material key, e.g. `"pm/brushed_steel?tint=#b0b4ba&scale=0.02"` (procedural material id +
    /// params, see docs/systems/render.md). Unknown keys render with the fallback material.
    pub material: String,
}

/// Triangle mesh in metres. No UVs: materials are procedural (object/world-space triplanar).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    /// All LODs share this buffer.
    pub indices: Vec<u32>,
    /// `lods[0]` = full detail. Each LOD lists its submeshes (ranges into `indices`).
    pub lods: Vec<Vec<SubMesh>>,
    /// [min, max]
    pub aabb: [[f32; 3]; 2],
}

impl MeshData {
    /// One LOD, one material.
    pub fn single(vertices: Vec<Vertex>, indices: Vec<u32>, material: &str) -> Self {
        let n = indices.len() as u32;
        let mut m = MeshData {
            vertices,
            indices,
            lods: vec![vec![SubMesh { first_index: 0, index_count: n, material: material.into() }]],
            aabb: [[0.0; 3]; 2],
        };
        m.compute_aabb();
        m
    }
    pub fn compute_aabb(&mut self) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for v in &self.vertices {
            for k in 0..3 {
                lo[k] = lo[k].min(v.pos[k]);
                hi[k] = hi[k].max(v.pos[k]);
            }
        }
        self.aabb = if self.vertices.is_empty() { [[0.0; 3]; 2] } else { [lo, hi] };
    }
    pub fn triangle_count(&self, lod: usize) -> usize {
        self.lods.get(lod).map_or(0, |l| l.iter().map(|s| s.index_count as usize / 3).sum())
    }
    /// Structural checks (index bounds, ranges, multiples of 3, finite positions).
    pub fn validate(&self) -> Result<(), String> {
        if self.lods.is_empty() {
            return Err("mesh has no LODs".into());
        }
        if !self.indices.len().is_multiple_of(3) {
            return Err(format!("index count {} is not a multiple of 3", self.indices.len()));
        }
        let nv = self.vertices.len() as u32;
        if let Some(bad) = self.indices.iter().find(|&&i| i >= nv) {
            return Err(format!("index {bad} out of range ({nv} vertices)"));
        }
        for (li, lod) in self.lods.iter().enumerate() {
            for s in lod {
                if s.first_index as u64 + s.index_count as u64 > self.indices.len() as u64 || !s.index_count.is_multiple_of(3) {
                    return Err(format!("lod {li} submesh {}+{} out of range or not triangles", s.first_index, s.index_count));
                }
            }
        }
        if self.vertices.iter().any(|v| v.pos.iter().chain(&v.normal).any(|x| !x.is_finite())) {
            return Err("non-finite vertex data".into());
        }
        Ok(())
    }
}

/// Exact 2D collision geometry of a part in the physics plane (XY, metres, part-local).
/// Produced by the cooker from the CAD silhouette: union of `convex_parts` == silhouette, with
/// holes preserved (never an approximate VHACD hull that fills holes).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Collider2D {
    /// Convex polygons, CCW, each ≥ 3 points.
    pub convex_parts: Vec<Vec<[f32; 2]>>,
    /// Outer boundary loops (CCW) and hole loops (CW), for debug drawing and area checks.
    #[serde(default)]
    pub outlines: Vec<Vec<[f32; 2]>>,
    /// Extent along Z in metres (depth slab): parts only collide if their slabs/layers overlap.
    #[serde(default)]
    pub z_range: [f32; 2],
    /// Silhouette area in m² (for density-derived mass when the CAD mass is absent).
    #[serde(default)]
    pub area: f32,
}

/// Cooked part manifest (`<name>.part.json`), produced by `cargo xtask cook` from a SolidCraft
/// design: what to draw, what collides, mass properties and named anchors (joint pivots).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartDef {
    pub name: String,
    /// Mesh asset path.
    pub mesh: String,
    /// Collider2D asset path.
    #[serde(default)]
    pub collider: Option<String>,
    /// Kilograms (from CAD volume × material density).
    #[serde(default)]
    pub mass: Option<f32>,
    /// Part-local XY.
    #[serde(default)]
    pub center_of_mass: Option<[f32; 2]>,
    /// kg·m² about Z through the centre of mass.
    #[serde(default)]
    pub inertia: Option<f32>,
    /// Named points in part-local XY (pivots, mounts), e.g. "axle" → [0, 0].
    #[serde(default)]
    pub anchors: std::collections::BTreeMap<String, [f32; 2]>,
    /// Source design + parameters it was cooked with (provenance for re-cooking).
    #[serde(default)]
    pub source: serde_json::Value,
}

// ------------------------------------------------------------------------------------------
// Cooked binary formats. CONTRACT between the cooker (tools/gv_cook) and the loader.
// Layout: 8-byte magic + postcard payload. Bump the magic's digits on breaking changes.

pub const MESH_MAGIC: &[u8; 8] = b"GVMESH01";
pub const COLLIDER_MAGIC: &[u8; 8] = b"GVCOL001";

fn encode<T: Serialize>(magic: &[u8; 8], v: &T) -> Vec<u8> {
    let mut out = magic.to_vec();
    out.extend(postcard::to_stdvec(v).expect("postcard encode"));
    out
}
fn decode<T: serde::de::DeserializeOwned>(magic: &[u8; 8], what: &str, b: &[u8]) -> Result<T, String> {
    let body = b.strip_prefix(&magic[..]).ok_or_else(|| {
        format!(
            "not a {what} file (bad magic {:?}, expected {:?})",
            String::from_utf8_lossy(&b[..b.len().min(8)]),
            String::from_utf8_lossy(magic)
        )
    })?;
    postcard::from_bytes(body).map_err(|e| format!("corrupt {what}: {e}"))
}
/// `.gvmesh`
pub fn encode_mesh(m: &MeshData) -> Vec<u8> {
    encode(MESH_MAGIC, m)
}
pub fn decode_mesh(b: &[u8]) -> Result<MeshData, String> {
    let m: MeshData = decode(MESH_MAGIC, "gvmesh", b)?;
    m.validate()?;
    Ok(m)
}
/// `.gvcol`
pub fn encode_collider(c: &Collider2D) -> Vec<u8> {
    encode(COLLIDER_MAGIC, c)
}
pub fn decode_collider(b: &[u8]) -> Result<Collider2D, String> {
    decode(COLLIDER_MAGIC, "gvcol", b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        let p = AssetPath::parse("core:/meshes/gear.glb").unwrap();
        assert_eq!(p.to_string(), "core:/meshes/gear.glb");
        assert_eq!(p.extension().as_deref(), Some("glb"));
        assert!(AssetPath::parse("core:/../x").is_err());
        assert!(AssetPath::parse("nope").is_err());
        assert_eq!(AssetPath::parse("/a/b.lua").unwrap().package, "");
    }
    #[test]
    fn cooked_roundtrip() {
        let v = |x: f32| Vertex { pos: [x, 0.0, 0.0], normal: [0.0, 0.0, 1.0] };
        let m = MeshData::single(vec![v(0.0), v(1.0), v(2.0)], vec![0, 1, 2], "pm/steel");
        assert_eq!(decode_mesh(&encode_mesh(&m)).unwrap(), m);
        let c = Collider2D { convex_parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]], ..Default::default() };
        assert_eq!(decode_collider(&encode_collider(&c)).unwrap(), c);
        assert!(decode_mesh(b"GVCOL001xx").is_err());
    }
}
